import {usePageVisible} from "./hooks";
import React, { useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { Activity, Network, Search, X } from "lucide-react";
import { api, enc, date, size, type Runtime } from "./api";
import { connectionFilterOptions, dashboardAddress, type ConnectionFilter } from "./operations";
export type Notice = { kind: "error" | "success"; text: string };
export type Sample = { t: number; input: number; output: number };
export function Badge({
  children,
  kind = "neutral",
}: {
  children: React.ReactNode;
  kind?: string;
}) {
  return (
    <span className={"badge " + kind}>
      <span className="dot" />
      {children}
    </span>
  );
}
export function Button({
  children,
  onClick,
  kind = "",
  disabled = false,
  type = "button",
  "data-action": action,
}: {
  children: React.ReactNode;
  onClick?: () => void;
  kind?: string;
  disabled?: boolean;
  type?: "button" | "submit";
  "data-action"?: string;
}) {
  return (
    <button
      type={type}
      data-action={action}
      disabled={disabled}
      onClick={onClick}
      className={"btn " + kind}
    >
      {children}
    </button>
  );
}
export function Empty({
  icon: Icon = Network,
  title,
  detail,
  action,
}: {
  icon?: any;
  title: string;
  detail: string;
  action?: React.ReactNode;
}) {
  return (
    <div className="empty">
      <Icon />
      <strong>{title}</strong>
      <p>{detail}</p>
      {action}
    </div>
  );
}
export function Head({
  title,
  detail,
  action,
}: {
  title: string;
  detail: string;
  action?: React.ReactNode;
}) {
  return (
    <div className="page-head">
      <div>
        <h1>{title}</h1>
        <p>{detail}</p>
      </div>
      {action}
    </div>
  );
}
export function Card({
  title,
  subtitle,
  action,
  children,
  className = "",
}: {
  title: string;
  subtitle?: string;
  action?: React.ReactNode;
  children: React.ReactNode;
  className?: string;
}) {
  return (
    <section className={"card " + className}>
      <div className="card-top">
        <div>
          <h2>{title}</h2>
          {subtitle && <p className="small muted">{subtitle}</p>}
        </div>
        {action}
      </div>
      {children}
    </section>
  );
}
export function ConnectionTools({
  query,
  setQuery,
  state,
  setState,
  counts,
  total,
}: {
  query: string;
  setQuery: (s: string) => void;
  state: ConnectionFilter;
  setState: (s: ConnectionFilter) => void;
  counts: Record<ConnectionFilter, number>;
  total: number;
}) {
  return (
    <div className="connection-tools">
      <div className="filter-grid">
        <label className="search-field">
          <Search size={16} />
          <input
            aria-label="搜索连接"
            type="search"
            placeholder="搜索名称、版本或配置 ID"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
          />
        </label>
        <select
          className="select"
          aria-label="筛选连接状态"
          value={state}
          onChange={(e) => setState(e.target.value as ConnectionFilter)}
        >
          {connectionFilterOptions.map(([key, label]) => (
            <option value={key} key={key}>
              {label} ({counts[key]})
            </option>
          ))}
        </select>
      </div>
      <div className="line" style={{ justifyContent: "space-between" }}>
        <p className="small muted" role="status">
          显示 {total} / {counts.all} 个连接
        </p>
        {(query || state !== "all") && (
          <button
            className="text-button"
            onClick={() => {
              setQuery("");
              setState("all");
            }}
          >
            清除筛选
          </button>
        )}
      </div>
    </div>
  );
}
export function Pagination({
  page,
  total,
  onPage,
  limit,
  label="连接分页",
}: {
  page: number;
  total: number;
  onPage: (p: number) => void;
  limit: number;
  label?:string;
}) {
  const pages = Math.ceil(total / limit);
  if (pages <= 1) return null;
  return (
    <div className="pagination" aria-label={label}>
      <Button disabled={page <= 0} onClick={() => onPage(page - 1)}>
        上一页
      </Button>
      <span className="muted small">
        第 {page + 1} / {pages} 页
      </span>
      <Button disabled={page >= pages - 1} onClick={() => onPage(page + 1)}>
        下一页
      </Button>
    </div>
  );
}
export function DashboardField({ label, value, onChange, disabled = false }: {
  label: string;
  value: string;
  onChange: (address: string) => void;
  disabled?: boolean;
}) {
  const address = dashboardAddress(value);
  const id = React.useId();
  const invalid = !!value.trim() && !address;
  return <Field label={label} full>
    <input
      type="text"
      inputMode="url"
      aria-label={label}
      required
      autoCapitalize="off"
      autoComplete="off"
      spellCheck={false}
      maxLength={2048}
      disabled={disabled}
      value={value}
      aria-invalid={invalid}
      aria-describedby={id}
      onChange={e => onChange(e.target.value)}
      placeholder="frps.example.com:7500"
    />
    <span id={id} className={"small dashboard-hint" + (invalid ? " invalid" : "")}>
      {invalid ? "请填写主机名和端口或完整的 HTTP(S) 地址。仅支持根路径和 /metrics，请单独填写账号密码。" :
        address?.toLowerCase().startsWith("http://") ?
          <>{address !== value.trim() && "未填协议，将使用 http://。"}HTTP 会明文传输账号和密码，请仅在可信网络或受保护的隧道内使用。</> :
          "支持 HTTP 和 HTTPS。只填写主机名和端口时，默认使用 http://。"}
    </span>
  </Field>;
}

export function Field({
  label,
  children,
  help,
  full = false,
}: {
  label: string;
  children: React.ReactNode;
  help?: string;
  full?: boolean;
}) {
  return (
    <label className={"field " + (full ? "full" : "")}>
      <span>{label}</span>
      {children}
      {help && <small>{help}</small>}
    </label>
  );
}
export function Status({ runtime }: { runtime?: Runtime }) {
  if (!runtime) return <Badge>无运行记录</Badge>;
  const cs = runtime.connection_state;
  if (cs) {
    return (
      <Badge
        kind={
          cs === "connected"
            ? "good"
            : cs === "failed"
              ? "danger"
              : ["connecting", "reconnecting"].includes(cs)
                ? "warn"
                : "neutral"
        }
      >
        {(
          {
            idle: "未连接",
            connecting: "正在登录",
            connected: "已登录 FRPS",
            reconnecting: "正在重连",
            failed: "连接失败",
          } as Record<string, string>
        )[cs] ?? cs}
      </Badge>
    );
  }
  if (runtime.process_ready) return <Badge kind="good">进程就绪</Badge>;
  const st = runtime.state.toLowerCase();
  return (
    <Badge
      kind={
        ["failed", "error", "crashed"].includes(st)
          ? "danger"
          : st === "starting"
            ? "warn"
            : "neutral"
      }
    >
      {(
        {
          stopped: "已停止",
          starting: "启动中",
          restarting: runtime.retry_reason === "network" ? "等待网络重试" : "等待崩溃恢复",
          running: "进程运行",
          stopping: "停止中",
          failed: "失败",
          error: "异常",
          crashed: "已退出",
        } as Record<string, string>
      )[st] ?? runtime.state}
    </Badge>
  );
}
export function ProcessStatus({ state, reason }: { state?: string; reason?: Runtime["retry_reason"] }) {
  const st = state?.toLowerCase() ?? "stopped";
  return (
    <Badge
      kind={
        st === "running"
          ? "good"
          : ["starting", "stopping", "restarting"].includes(st)
            ? "warn"
            : ["failed", "error", "crashed", "exited"].includes(st)
              ? "danger"
              : "neutral"
      }
    >
      {(
        {
          stopped: "进程已停止",
          running: "进程运行",
          starting: "进程启动",
          restarting: reason === "network" ? "等待网络重试" : "等待崩溃恢复",
          stopping: "进程停止中",
          failed: "进程失败",
          error: "进程异常",
          crashed: "进程退出",
          exited: "进程退出",
        } as Record<string, string>
      )[st] ?? st}
    </Badge>
  );
}
const modalStack: HTMLDivElement[] = [];
export function Modal({
  title,
  onClose,
  children,
  dismissible=true,
}: {
  title: string;
  onClose: () => void;
  children: React.ReactNode;
  dismissible?:boolean;
}) {
  const closeRef=useRef({onClose,dismissible});closeRef.current={onClose,dismissible};
  const el = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const node=el.current;
    if(!node)return;
    const prior=document.activeElement as HTMLElement|null;
    modalStack.push(node);
    const top=()=>modalStack.at(-1)===node;
    const focusables=()=>Array.from(node.querySelectorAll<HTMLElement>(
      "button:not(:disabled),input:not(:disabled),select:not(:disabled),textarea:not(:disabled),a[href],summary,[tabindex]:not([tabindex='-1'])",
    )).filter(n=>n.tabIndex>=0&&n.getClientRects().length>0);
    const focusInside=()=>{(focusables()[0]??node).focus({preventScroll:true});};
    focusInside();
    const listener=(e:KeyboardEvent)=>{
      if(!top()||e.defaultPrevented||e.isComposing||e.keyCode===229)return;
      if(e.key==="Escape"&&closeRef.current.dismissible){e.preventDefault();closeRef.current.onClose();}
      if(e.key==="Tab"){
        const a=focusables(),i=a.indexOf(document.activeElement as HTMLElement);
        if(!a.length){e.preventDefault();node.focus();}
        else if(i<0||(e.shiftKey?i===0:i===a.length-1)){
          e.preventDefault();(e.shiftKey?a.at(-1):a[0])?.focus();
        }
      }
    };
    const restoreFocus=(e:FocusEvent)=>{if(top()&&!node.contains(e.target as Node))focusInside()};
    document.addEventListener("keydown",listener);
    document.addEventListener("focusin",restoreFocus);
    return ()=>{
      const wasTop=top(),i=modalStack.indexOf(node);
      if(i>=0)modalStack.splice(i,1);
      document.removeEventListener("keydown",listener);
      document.removeEventListener("focusin",restoreFocus);
      if(wasTop&&prior?.isConnected)prior.focus({preventScroll:true});
    };
  }, []);
  return createPortal(
    <div
      className="modal-backdrop"
      onMouseDown={(e) => {
        if (e.currentTarget === e.target&&dismissible) onClose();
      }}
    >
      <div
        ref={el}
        className="modal"
        role="dialog"
        aria-modal="true"
        tabIndex={-1}
        aria-label={title}
      >
        <div className="modal-header">
          <h2>{title}</h2>
          <button className="icon-btn" disabled={!dismissible} onClick={onClose} aria-label="关闭">
            <X size={18} />
          </button>
        </div>
        {children}
      </div>
    </div>, document.body
  );
}
export const ClientRegistry=React.memo(function ClientRegistry({ id }: { id: string }) {
  const foreground=usePageVisible();
  const [registryPage,setRegistryPage]=useState(0);
  const [open, setOpen] = useState(false),
    [snapshot, setSnapshot] = useState<{
      source: string;
      sampled_at: number;
      warning?: string;
      proxies: {
        name: string;
        proxy_type?: string;
        type?: string;
        status: string;
      }[];
    } | null>(null),
    [error, setError] = useState("");
  useEffect(()=>{setSnapshot(null);setError("");setRegistryPage(0)},[id]);
  useEffect(() => {
    if (!open || !foreground) return;
    const ctrl = new AbortController();
    let timer: ReturnType<typeof setTimeout>;
    const run = async () => {
      try {
        const v = await api<NonNullable<typeof snapshot>>(
          "/profiles/" + enc(id) + "/client-status",
          "GET",
          undefined,
          ctrl.signal,
        );
        if (!ctrl.signal.aborted) {
          setSnapshot(v);
          setError("");
        }
      } catch (e) {
        if (!ctrl.signal.aborted) {
          setSnapshot(null);
          setError(String(e));
        }
      }
      if (!ctrl.signal.aborted) timer = setTimeout(run, 7000);
    };
    void run();
    return () => {
      ctrl.abort();
      clearTimeout(timer);
    };
  }, [id, open,foreground]);
  const registrySafePage=Math.min(registryPage,Math.max(0,Math.ceil((snapshot?.proxies.length??0)/24)-1));
  return (
    <div
      style={{
        borderTop: "1px solid var(--border)",
        paddingTop: 13,
        marginTop: 12,
      }}
    >
      <div className="line" style={{ justifyContent: "space-between" }}>
        <div>
          <strong>客户端代理注册状态</strong>
          <p className="small muted">
            来自本地 frpc 管理接口；不代表公网端到端转发已验证。
          </p>
        </div>
        <Button kind="ghost" onClick={() => setOpen(!open)}>
          {open ? "收起" : "查看实时状态"}
        </Button>
      </div>
      {open && (
        <div style={{ marginTop: 12 }}>
          {error && <p className="banner error">{error}</p>}
          {snapshot?.warning && (
            <p className="banner">{monitorNote(snapshot.warning)}</p>
          )}
          {snapshot ? (
            <>
              <p className="small muted">
                采样时间：{date(snapshot.sampled_at)} · 客户端报告运行{" "}
                {
                  snapshot.proxies.filter((v) =>
                    ["running", "online"].includes(v.status.toLowerCase()),
                  ).length
                }{" "}
                / {snapshot.proxies.length} 个代理
              </p>
              {snapshot.proxies.length ? (
                <><div className="table-wrap">
                  <table className="table">
                    <thead>
                      <tr>
                        <th>代理</th>
                        <th>类型</th>
                        <th>客户端报告状态</th>
                      </tr>
                    </thead>
                    <tbody>
                      {snapshot.proxies.slice(registrySafePage*24,(registrySafePage+1)*24).map((v, i) => (
                        <tr key={v.name + i}>
                          <td>{v.name}</td>
                          <td>{v.proxy_type || v.type || "—"}</td>
                          <td>
                            <Badge
                              kind={
                                ["running", "online"].includes(
                                  v.status.toLowerCase(),
                                )
                                  ? "good"
                                  : "neutral"
                              }
                            >
                              {v.status}
                            </Badge>
                          </td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div><Pagination label="注册状态分页" page={registrySafePage} total={snapshot.proxies.length} limit={24} onPage={setRegistryPage}/></>
              ) : (
                <p className="small muted">接口暂未返回代理注册信息。</p>
              )}
            </>
          ) : (
            <p className="small muted">等待实时状态采样…</p>
          )}
        </div>
      )}
    </div>
  );
});
export function monitorNote(text?: string | null) {
  if (!text) return "";
  if (text.startsWith("Counters are FRPS-reported"))
    return "FRPS 上报的累计流量；重启可能归零，TCP 可能在连接关闭后记账。直连 XTCP 不经过 FRPS，未知值不是零。非实时速率。";
  if (text.startsWith("Configure an authorized FRPS"))
    return "尚未保存全局 Dashboard。下方按连接添加的数据源独立使用，不影响本地监控。";
  if (text.startsWith("telemetry endpoint returned HTTP 404"))
    return "未找到监控接口。请检查 Dashboard 地址以及 /metrics 或 /api/serverinfo 是否可用。";
  if (/^telemetry endpoint returned HTTP (401|403)/.test(text))
    return "Dashboard 拒绝访问，请核对监控账号、密码和访问权限。";
  if (text.startsWith("telemetry endpoint timed out")) return "Dashboard 请求超时，请检查地址和网络。";
  if (text.startsWith("telemetry connection failed")) return "无法连接 Dashboard，请核对地址、端口和 HTTP 或 HTTPS 协议。";
  if (text.startsWith("invalid FRPS Dashboard statistics")) return "未能读取 FRPS 统计。请检查地址是否指向 Dashboard。";
  if (text.startsWith("FRPC admin status reports"))
    return "此状态仅表示客户端代理注册情况，不代表实际端到端转发成功。";
  if (text.includes("The managed FRP admin listener is not ready"))
    return "客户端管理接口尚未就绪。";
  if (text.startsWith("Imported profiles have new IDs"))
    return "导入配置已分配新 ID 且处于禁用状态；启用前请检查配置并安装匹配核心。";
  return text;
}
const sampleClock = new Intl.DateTimeFormat("zh-CN", {
  hour: "2-digit", minute: "2-digit", second: "2-digit", hour12: false,
});

export const TrafficChart=React.memo(function TrafficChart({ samples, rate = false }: { samples: Sample[]; rate?: boolean }) {
  const [focusTime, setFocusTime] = useState<number>();
  const [width, setWidth] = useState(560);
  const graph = useRef<SVGSVGElement>(null);
  const visible = samples.length >= 2;
  useEffect(() => {
    if (!visible || !graph.current || typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(([entry]) => {
      if (entry.contentRect.width) setWidth(Math.max(240, Math.round(entry.contentRect.width)));
    });
    observer.observe(graph.current);
    return () => observer.disconnect();
  }, [visible]);
  const format = (n: number) => size(n) + (rate ? "/s" : "");
  if (samples.length < 2)
    return (
      <Empty
        icon={Activity}
        title="等待有效采样"
        detail={rate ? "连续采样后显示网卡收发速率趋势。" : "至少两次有效服务器读数后显示流量趋势。"}
      />
    );
  const w = width,
    h = 164,
    left = rate ? 78 : 57,
    right = 15,
    top = 11,
    bottom = 24,
    max = Math.max(1, ...samples.flatMap((s) => [s.input, s.output])),
    first = samples[0].t,
    last = samples.at(-1)!.t;
  const x = (s: Sample, i: number) =>
    left +
    (last > first ? (s.t - first) / (last - first) : i / (samples.length - 1)) *
      (w - left - right);
  const y = (s: Sample, k: "input" | "output") =>
    h - bottom - (s[k] / max) * (h - top - bottom);
  const series = (k: "input" | "output") =>
    samples.map((s, i) => x(s, i) + "," + y(s, k)).join(" ");
  const inputPoints = series("input");
  const outputPoints = series("output");
  const before = samples.findIndex(s => s.t === focusTime);
  const index = before < 0 ? samples.length - 1 : before;
  const active = samples[index];
  const inputLabel = rate ? "接收" : "入站";
  const outputLabel = rate ? "发送" : "出站";
  const inspect = (e: React.PointerEvent) => {
    const transform = graph.current?.getScreenCTM();
    if (!transform?.a) return;
    const px = (e.clientX - transform.e) / transform.a;
    const t = first + (last - first) * (px - left) / (w - left - right);
    // Samples are not equally spaced during warm-up and network recovery.
    const nearest = samples.reduce((best, s) => Math.abs(s.t - t) < Math.abs(best.t - t) ? s : best);
    setFocusTime(nearest.t);
  };
  const seek = (event: React.KeyboardEvent) => {
    const position = {ArrowRight: index + 1, ArrowUp: index + 1, ArrowLeft: index - 1,
      ArrowDown: index - 1, Home: 0, End: samples.length - 1}[event.key];
    if (position === undefined) return;
    event.preventDefault();
    setFocusTime(samples[Math.max(0, Math.min(samples.length - 1, position))].t);
  };
  return (
    <>
      <div className="chart-inspector">
      <svg
        ref={graph}
        className="chart"
        role="img"
        aria-label={rate ? "本机网卡速率趋势，接收实线，发送虚线" : "服务器累计流量采样趋势，入站实线，出站虚线"}
        viewBox={`0 0 ${w} ${h}`}
      >
        {[0, 0.5, 1].map((v) => {
          const yy = h - bottom - v * (h - top - bottom);
          return (
            <g key={v}>
              <line
                className="gridline"
                x1={left}
                x2={w - right}
                y1={yy}
                y2={yy}
              />
              <text x={left - 7} y={yy + 3} textAnchor="end">
                {format(v * max)}
              </text>
            </g>
          );
        })}
        <polygon
          className="area-in"
          points={`${x(samples[0], 0)},${h - bottom} ${inputPoints} ${x(samples.at(-1)!, samples.length - 1)},${h - bottom}`}
        />
        <polyline
          className="line-in"
          points={inputPoints}
          strokeWidth="2.7"
          strokeLinejoin="round"
          strokeLinecap="round"
          fill="none"
        />
        <polyline
          className="line-out"
          points={outputPoints}
          strokeWidth="2"
          strokeLinejoin="round"
          strokeLinecap="round"
          fill="none"
        />
        {samples.length <= 16 &&
          samples.map((s, i) => (
            <g key={s.t + i}>
              <circle
                cx={x(s, i)}
                cy={y(s, "input")}
                r="3"
                fill="var(--panel)"
                stroke="var(--chart-in)"
                strokeWidth="1.8"
              />
              <rect
                x={x(s, i) - 1.7}
                y={y(s, "output") - 1.7}
                width="3.4"
                height="3.4"
                fill="var(--chart-out)"
                transform={`rotate(45 ${x(s, i)} ${y(s, "output")})`}
              />
            </g>
          ))}
        {before >= 0 && <g className="sample-crosshair">
          <line x1={x(active,index)} x2={x(active,index)} y1={top} y2={h - bottom}
            stroke="var(--muted)" opacity=".55" strokeDasharray="2 3" />
          <circle cx={x(active,index)} cy={y(active,"input")} r="4" fill="var(--chart-in)"/>
          <circle cx={x(active,index)} cy={y(active,"output")} r="4" fill="var(--chart-out)"/>
        </g>}
        <text x={left} y={h - 5}>
          {sampleClock.format(first)}
        </text>
        <text x={w - right} y={h - 5} textAnchor="end">
          {sampleClock.format(last)}
        </text>
      </svg>
        <div className="sample-slider" role="slider" tabIndex={0} aria-label="查看历史采样"
          aria-valuemin={1} aria-valuemax={samples.length} aria-valuenow={index+1}
          aria-valuetext={`${sampleClock.format(active.t)}，${inputLabel} ${format(active.input)}，${outputLabel} ${format(active.output)}`}
          onPointerMove={inspect} onPointerDown={inspect}
          onPointerLeave={e => {if (e.pointerType === "mouse") setFocusTime(undefined);}}
          onBlur={() => setFocusTime(undefined)} onKeyDown={seek}/>
      </div>
      <div className="chart-legend">
        <span>
          <span className="legend-line" /> {inputLabel} {format(active.input)}
        </span>
        <span>
          <span className="legend-line out" /> {outputLabel} {format(active.output)}
        </span>
        <span className="sample-clock">{before < 0 ? "最新" : "采样"} {sampleClock.format(active.t)}</span>
      </div>
    </>
  );
});
