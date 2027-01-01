import { useEffect, useRef, useState } from "react";
import { ArrowDown, ArrowUp, RefreshCw } from "lucide-react";
import { api, size, type LocalProcess, type LocalSnapshot, type Profile } from "./api";
import { Badge, Card, Empty, Field, Pagination, TrafficChart } from "./components";
import { nextLocalHistory, validLocalSnapshot, type LocalHistory } from "./local-rates";

type Observation = LocalHistory & {
  snapshot?: LocalSnapshot;
  error?: string;
};

export function useLocalMonitor(authenticated: boolean, active: boolean, interval: number) {
  const [selected, setSelected] = useState(() => localStorage.getItem("monitorInterface") || "");
  const [obs, setObs] = useState<Observation>({samples: []});
  const [refreshId, setRefreshId] = useState(0);
  const [pending, setPending] = useState(false);
  // Keep only the network history across pauses. Process rows always come
  // from the new request, and a new session or adapter starts from scratch.
  const history = useRef<LocalHistory>({samples: []});
  useEffect(() => {
    history.current = {samples: []};
    setObs({samples: []});
  }, [authenticated, selected]);
  useEffect(() => {
    if (!authenticated || !active) {
      setPending(false);
      setObs({samples: []});
      return;
    }
    const ctrl = new AbortController();
    let timer: ReturnType<typeof setTimeout>;
    let priming = 2;
    const run = async () => {
      let delay = interval;
      setPending(true);
      try {
        const snapshot = await api<LocalSnapshot>("/telemetry/local", "GET", undefined, ctrl.signal);
        if (ctrl.signal.aborted) return;
        if (!validLocalSnapshot(snapshot)) throw Error();
        // Collect a baseline and two rate points on entry. Waiting for two
        // full intervals would leave the chart empty for up to two minutes.
        const next = nextLocalHistory(history.current, snapshot, selected, interval);
        if (!next.samples.length && (history.current.samples.length || !history.current.reading?.nic.up)) priming = 2;
        history.current = next;
        if (next.reading?.nic.up && priming > 0 && next.samples.length < 2) { priming--; delay = 1500; }
        setObs({snapshot, ...next});
      } catch {
        if (!ctrl.signal.aborted) {
          history.current = {samples: []};
          setObs({samples: [], error: "本地监控暂时不可用，将自动重试。"});
          priming = 2;
          delay = Math.min(interval, 10000);
        }
      }
      if (!ctrl.signal.aborted) {
        setPending(false);
        timer = setTimeout(run, delay);
      }
    };
    void run();
    return () => { ctrl.abort(); clearTimeout(timer); };
  }, [authenticated, active, interval, selected, refreshId]);
  const select = (id: string) => {
    localStorage.setItem("monitorInterface", id);
    setSelected(id);
  };
  return {...obs, selected, select, pending, refresh: () => setRefreshId(n => n + 1)};
}

type Monitor = ReturnType<typeof useLocalMonitor>;
function adapterStatus(local: Monitor) {
  if (local.error) return local.error;
  if (!local.snapshot) return "正在读取本机网络状态…";
  if (!local.reading) return local.selected ? "所选网卡暂不可用。可切换为自动选择，或等待网卡恢复。" : "当前没有在线的非回环网卡。";
  if (!local.reading.nic.up) return "所选网卡已断开。恢复后会自动重新采样。";
  return "";
}

type Controls = { local: Monitor; interval: number; onInterval: (ms: number) => void };
function InterfaceOptions({local}: {local: Monitor}) {
  const interfaces = local.snapshot?.interfaces ?? [];
  return <>
    <option value="">自动选择在线网卡</option>
    {local.selected && !local.reading && <option value={local.selected}>所选网卡暂不可用</option>}
    {interfaces.map(n => <option key={n.id} value={n.id}>{n.name}{n.up ? "（在线）" : "（已断开）"}</option>)}
  </>;
}

const intervals = [5000, 10000, 30000, 60000].map(ms => <option key={ms} value={ms}>{ms / 1000} 秒</option>);

function LocalRefresh({local}: {local: Monitor}) {
  return <button type="button" className="icon-btn" onClick={local.refresh} disabled={local.pending}
    aria-label="立即采样本机网络" title="立即采样本机网络"><RefreshCw size={14}/></button>;
}

export function LocalTraffic({local, interval, onInterval}: Controls) {
  const nic = local.reading?.nic;
  const latest = local.samples.at(-1);
  const status = adapterStatus(local);
  return <>
    <div className="nic-controls">
      <select aria-label="总览网卡" value={local.selected} onChange={e => local.select(e.target.value)}>
        <InterfaceOptions local={local}/>
      </select>
      <select aria-label="总览采样间隔" value={interval} onChange={e => onInterval(Number(e.target.value))}>
        {intervals}
      </select>
      <LocalRefresh local={local}/>
    </div>
    <div className="usage-metrics local-rates">
      <div className="usage-metric">
        <span className="metric-label"><ArrowDown size={14}/> 接收速率</span>
        <strong>{latest ? size(latest.input) + "/s" : "—"}</strong>
        <span className="small muted">累计 {size(nic?.received_bytes)}</span>
      </div>
      <div className="usage-metric">
        <span className="metric-label"><ArrowUp size={14}/> 发送速率</span>
        <strong>{latest ? size(latest.output) + "/s" : "—"}</strong>
        <span className="small muted">累计 {size(nic?.sent_bytes)}</span>
      </div>
    </div>
    <div className="chart-region">
      {status || local.restart ? <p className="small muted" role="status">{status || local.restart}</p> :
        <TrafficChart samples={local.samples} rate />}
    </div>
    <p className="chart-caption">所选网卡包含其他应用的流量。速率按相邻两次采样计算。</p>
  </>;
}

export function LocalSettings({local, interval, onInterval}: Controls) {
  const nic = local.reading?.nic;
  const last = local.samples.at(-1);
  const status = adapterStatus(local);
  return <Card className="local-settings" title="本地监控"
    subtitle="无需 Dashboard。总览显示运行 FRP Pilot 的设备网速和各客户端进程状态。">
    <div className="form-grid">
      <Field label="本机网卡">
        <select value={local.selected} onChange={e => local.select(e.target.value)}>
          <InterfaceOptions local={local}/>
        </select>
      </Field>
      <Field label="流量采样间隔" help="控制本页和总览的采样频率，不改变 FRP 传输。">
        <select value={interval} onChange={e => onInterval(Number(e.target.value))}>
          {intervals}
        </select>
      </Field>
    </div>
    <div className="nic-preview">
      <Badge kind={nic?.up ? "good" : status && local.snapshot ? "warn" : "neutral"}>
        {nic?.up ? nic.name : local.pending ? "采样中" : "等待网卡"}
      </Badge>
      <span><ArrowDown size={13}/> 接收 {last ? size(last.input) + "/s" : "—"}</span>
      <span><ArrowUp size={13}/> 发送 {last ? size(last.output) + "/s" : "—"}</span>
      <LocalRefresh local={local}/>
    </div>
    <p className="small muted" role="status">{status || local.restart || `网卡累计接收 ${size(nic?.received_bytes)}，发送 ${size(nic?.sent_bytes)}。统计包含该网卡上的其他应用。`}</p>
  </Card>;
}

const cpu = (v: number | null) => v == null ? "—" : v.toFixed(1) + "%";
export function ProcessSummary({row}: {row?: LocalProcess}) {
  return <section className="local-process" aria-label="本地客户端监控">
    <h3>本地客户端监控</h3>
    {row ? <div className="health-kpis">
      <div><span>已建立 TCP 连接</span><strong>{row.tcp_connections ?? "—"}</strong></div>
      <div><span>CPU 占用</span><strong>{cpu(row.cpu_percent)}</strong></div>
      <div><span>驻留内存</span><strong>{size(row.memory_bytes)}</strong></div>
    </div> : <p className="small muted">等待运行中的客户端采样。</p>}
    <p className="small muted">TCP 包括控制链路和本地连接。单个代理的转发流量需通过下方 FRPS 统计查看。</p>
  </section>;
}

export function LocalProcesses({local, profiles}: {local: Monitor; profiles: Profile[]}) {
  const [page,setPage] = useState(0);
  const rows = local.snapshot?.profiles ?? [];
  const names = new Map(profiles.map(p => [p.id, p.name]));
  const current = Math.min(page, Math.max(0, Math.ceil(rows.length / 12) - 1));
  return <Card title="本地客户端监控" subtitle="仅统计由本程序管理的 frpc 进程。TCP 包括控制链路和本地连接。">
    {rows.length ? <>
      <div className="table-wrap"><table className="table">
        <thead><tr><th>客户端</th><th>已建立 TCP</th><th>CPU</th><th>驻留内存</th></tr></thead>
        <tbody>{rows.slice(current*12,current*12+12).map(row => <tr key={row.profile_id}>
          <td>{names.get(row.profile_id) ?? "PID " + row.pid}</td>
          <td>{row.tcp_connections ?? "—"}</td><td>{cpu(row.cpu_percent)}</td><td>{size(row.memory_bytes)}</td>
        </tr>)}</tbody>
      </table></div>
      <Pagination label="本地客户端分页" page={current} total={rows.length} limit={12} onPage={setPage}/>
    </> : <Empty title={local.error ?? (local.snapshot ? "没有运行中的客户端" : "正在读取进程状态")} detail="启动连接后可查看进程资源占用。"/>}
  </Card>;
}
