import React, { useState, useEffect } from "react";
import { Activity, Network, Info, Check, AlertCircle } from "lucide-react";
import { api, enc } from "./api";
import { Button, Badge } from "./components";
import { redactDiagnostic } from "./operations";
export type InspectorTab = "overview" | "proxies" | "telemetry";
const inspectorTabs = [
  ["overview", "概况", Info],
  ["proxies", "代理", Network],
  ["telemetry", "流量", Activity],
] as const;
export function InspectorTabs({
  value,
  onChange,
}: {
  value: InspectorTab;
  onChange: (value: InspectorTab) => void;
}) {
  return (
    <div
      className="settings-tabs inspector-tabs"
      role="tablist"
      aria-label="连接详情类别"
    >
      {inspectorTabs.map(([id, label, Icon], i) => (
        <button
          type="button"
          role="tab"
          key={id}
          id={"inspector-tab-" + id}
          aria-controls={"inspector-panel-" + id}
          aria-selected={value === id}
          tabIndex={value === id ? 0 : -1}
          onClick={() => onChange(id)}
          onKeyDown={(e) => {
            let next = i;
            if (e.key === "ArrowRight") next = (i + 1) % 3;
            else if (e.key === "ArrowLeft") next = (i + 2) % 3;
            else if (e.key === "Home") next = 0;
            else if (e.key === "End") next = 2;
            else return;
            e.preventDefault();
            const target = inspectorTabs[next][0];
            onChange(target);
            requestAnimationFrame(() =>
              document.getElementById("inspector-tab-" + target)?.focus(),
            );
          }}
        >
          <Icon size={15} />
          {label}
        </button>
      ))}
    </div>
  );
}
function probeError(value: string) {
  return value === "TCP handshake failed"
    ? "TCP 握手失败"
    : value === "TCP handshake timed out"
      ? "TCP 握手超时"
      : redactDiagnostic(value);
}
type ProbeResult = {
  ok: boolean;
  latency_ms: number | null;
  error: string | null;
};
export function ProfileProbe({
  id,
  endpoint,
}: {
  id: string;
  endpoint: string;
}) {
  const [busy, setBusy] = useState(false),
    [result, setResult] = useState<ProbeResult | null>(null),
    [err, setErr] = useState("");
  useEffect(() => {
    setResult(null);
    setErr("");
  }, [id]);
  const probe = async () => {
    setBusy(true);
    setResult(null);
    setErr("");
    try {
      setResult(
        await api<ProbeResult>("/profiles/" + enc(id) + "/probe", "POST", {}),
      );
    } catch (e) {
      setErr(redactDiagnostic(String(e)));
    } finally {
      setBusy(false);
    }
  };
  return (
    <div className="profile-probe">
      <div>
        <strong>服务器连通检测</strong>
        <p className="small muted">
          检测已保存 FRPS 的 TCP 握手；不代表认证、协议兼容或实际业务转发成功。
        </p>
      </div>
      <Button disabled={busy || endpoint === "—"} onClick={() => void probe()}>
        <Activity size={15} />
        {busy ? "正在检测…" : "检测服务器 TCP"}
      </Button>
      {(result || err) && (
        <div className="probe-result" role="status">
          {result?.ok ? (
            <>
              <Badge kind="good">TCP 握手成功</Badge>
              <strong>{result.latency_ms ?? "—"} ms</strong>
            </>
          ) : (
            <div className="line">
              <Badge kind="warn">未验证连通</Badge>
              <span className="small">{probeError(result?.error ?? err)}</span>
            </div>
          )}
        </div>
      )}
    </div>
  );
}

type SavedProxy = {
  name: string;
  type: string;
  enabled: boolean;
  local_ip: string | null;
  local_port: number | null;
  remote_port: number | null;
};
type ProxyList = { proxies: SavedProxy[] };
type ProxyChangeResult = {
  ok: boolean;
  saved: boolean;
  restarted: boolean;
  proxies?: SavedProxy[];
  status?: import("./api").Runtime;
  error?: string | null;
};
export function ProfileProxyManager({
  id,
  runtime,
  globalBusy,
  onBusy,
  onRefresh,
}: {
  id: string;
  runtime?: import("./api").Runtime;
  globalBusy: boolean;
  onBusy: (value: boolean) => void;
  onRefresh: () => Promise<void>;
}) {
  const [proxies, setProxies] = useState<SavedProxy[] | null>(null),
    [selected, setSelected] = useState<string[]>([]),
    [busy, setBusy] = useState(false),
    [err, setErr] = useState(""),
    [result, setResult] = useState<ProxyChangeResult | null>(null),
    [probes, setProbes] = useState<Record<string, ProbeResult>>({}),
    [probeBusy, setProbeBusy] = useState<string | null>(null);
  useEffect(() => {
    const ctrl = new AbortController();
    setProxies(null);
    setSelected([]);
    setErr("");
    setResult(null);
    setProbes({});
    api<ProxyList>(
      "/profiles/" + enc(id) + "/proxies",
      "GET",
      undefined,
      ctrl.signal,
    )
      .then((v) => {
        if (!ctrl.signal.aborted) setProxies(v.proxies);
      })
      .catch((e) => {
        if (!ctrl.signal.aborted) setErr(redactDiagnostic(String(e)));
      });
    return () => ctrl.abort();
  }, [id]);
  const all = proxies ?? [],
    selection = new Set(selected),
    every = all.length > 0 && all.every((p) => selection.has(p.name)),
    checkbox = React.useRef<HTMLInputElement>(null);
  useEffect(() => {
    if (checkbox.current)
      checkbox.current.indeterminate = selected.length > 0 && !every;
  }, [selected, every]);
  const max = 512; // Same bound as the backend proxy-batch contract.
  const transition = ["starting", "stopping", "restarting"].includes(
    runtime?.state ?? "",
  );
  const running = runtime?.state === "running";
  async function change(enabled: boolean) {
    if (!selected.length || busy || globalBusy || transition) return;
    if (
      running &&
      !window.confirm(
        "该客户端正在运行。保存代理状态后，需要停止并重新启动客户端，现有连接将短暂中断。继续？",
      )
    )
      return;
    setBusy(true);
    onBusy(true);
    setErr("");
    setResult(null);
    try {
      const v = await api<ProxyChangeResult>(
        "/profiles/" + enc(id) + "/proxies/batch",
        "POST",
        { names: selected, enabled, restart: running },
      );
      setResult(v);
      if (Array.isArray(v.proxies)) setProxies(v.proxies);
      setProbes({});
      if (v.saved) setSelected([]);
      await onRefresh();
    } catch (e) {
      setErr(redactDiagnostic(String(e)));
      await onRefresh().catch(() => {});
    } finally {
      setBusy(false);
      onBusy(false);
    }
  }
  async function check(p: SavedProxy) {
    setProbeBusy(p.name);
    try {
      const v = await api<ProbeResult>(
        "/profiles/" + enc(id) + "/probe",
        "POST",
        { proxy_name: p.name },
      );
      setProbes((old) => ({ ...old, [p.name]: v }));
    } catch (e) {
      setProbes((old) => ({
        ...old,
        [p.name]: {
          ok: false,
          latency_ms: null,
          error: redactDiagnostic(String(e)),
        },
      }));
    } finally {
      setProbeBusy(null);
    }
  }
  return (
    <section aria-label="代理配置管理" className="proxy-manager">
      <div className="card-top">
        <div>
          <h3>代理配置管理</h3>
          <p className="small muted">
            配置启用状态与实际注册状态分别显示。修改运行中的代理需要确认重启客户端。
          </p>
        </div>
        <Badge>{all.length} 个配置代理</Badge>
      </div>
      {err && (
        <div className="banner error" role="alert">
          {err}
        </div>
      )}
      {result && (
        <div
          className={
            "banner " + (result.ok ? "success" : result.saved ? "" : "error")
          }
          role="status"
        >
          {result.ok
            ? "代理配置已应用" + (result.restarted ? "，客户端已重新启动" : "")
            : result.saved
              ? "配置已保存，但后续操作失败：" +
                redactDiagnostic(result.error ?? "重启失败")
              : redactDiagnostic(result.error ?? "未保存配置")}
        </div>
      )}
      {!proxies && !err && <p className="small muted">读取已保存代理配置…</p>}
      {!!all.length && (
        <>
          <div className="batch-toolbar">
            <div className="batch-selection">
              <span className="batch-count">{selected.length}</span>
              <div>
                <strong>已选择 {selected.length} 个代理</strong>
                <small>单次最多 {max} 项</small>
              </div>
            </div>
            <div className="actions">
              <Button
                disabled={
                  busy ||
                  globalBusy ||
                  transition ||
                  !selected.length ||
                  !all.some((p) => selection.has(p.name) && !p.enabled)
                }
                kind="primary"
                onClick={() => void change(true)}
              >
                批量启用代理
              </Button>
              <Button
                disabled={
                  busy ||
                  globalBusy ||
                  transition ||
                  !selected.length ||
                  !all.some((p) => selection.has(p.name) && p.enabled)
                }
                onClick={() => void change(false)}
              >
                批量禁用代理
              </Button>
              <Button
                kind="ghost"
                disabled={busy || !selected.length}
                onClick={() => setSelected([])}
              >
                清除代理选择
              </Button>
            </div>
          </div>
          <div className="table-wrap profile-table-wrap">
            <table className="table profile-table">
              <thead>
                <tr>
                  <th className="profile-check-cell">
                    <input
                      type="checkbox"
                      aria-label="选择全部配置代理"
                      ref={checkbox}
                      checked={every}
                      disabled={
                        busy || globalBusy || (!every && all.length > max)
                      }
                      onChange={() =>
                        setSelected(
                          every ? [] : all.map((p) => p.name).slice(0, max),
                        )
                      }
                    />
                  </th>
                  <th>代理名称</th>
                  <th>类型 / 本地端口</th>
                  <th>远端端口</th>
                  <th>配置状态</th>
                  <th>连通检测</th>
                </tr>
              </thead>
              <tbody>
                {all.map((p) => (
                  <tr
                    key={p.name}
                    className={selection.has(p.name) ? "row-checked" : ""}
                  >
                    <td className="profile-check-cell">
                      <input
                        type="checkbox"
                        aria-label={"选择代理 " + p.name}
                        checked={selection.has(p.name)}
                        disabled={
                          busy ||
                          globalBusy ||
                          (!selection.has(p.name) && selected.length >= max)
                        }
                        onChange={() =>
                          setSelected((old) =>
                            selection.has(p.name)
                              ? old.filter((n) => n !== p.name)
                              : [...old, p.name],
                          )
                        }
                      />
                    </td>
                    <td>
                      <strong>{p.name}</strong>
                    </td>
                    <td>
                      <div className="profile-cell-stack">
                        <strong>{p.type.toUpperCase()}</strong>
                        <small>
                          {p.local_ip ?? "—"}
                          {p.local_port ? ":" + p.local_port : ""}
                        </small>
                      </div>
                    </td>
                    <td>{p.remote_port ?? "—"}</td>
                    <td>
                      <Badge kind={p.enabled ? "good" : "neutral"}>
                        {p.enabled ? "配置已启用" : "配置已禁用"}
                      </Badge>
                    </td>
                    <td>
                      <div className="profile-cell-stack">
                        <Button
                          disabled={
                            busy ||
                            globalBusy ||
                            !!probeBusy ||
                            !["tcp", "http", "https"].includes(
                              p.type.toLowerCase(),
                            ) ||
                            (p.type.toLowerCase() === "tcp" && !p.remote_port)
                          }
                          onClick={() => void check(p)}
                        >
                          {probeBusy === p.name ? "检测中…" : "检测 TCP"}
                        </Button>
                        {probes[p.name] && (
                          <small>
                            {probes[p.name].ok
                              ? "握手成功 · " +
                                (probes[p.name].latency_ms ?? "—") +
                                " ms"
                              : redactDiagnostic(
                                  probes[p.name].error ?? "未核实连通",
                                )}
                          </small>
                        )}
                      </div>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
          <p className="small muted" style={{ marginTop: 8 }}>
            仅支持已保存固定远端端口的 TCP
            代理握手检测；不代表应用层可用、认证或业务数据成功。
          </p>
        </>
      )}
      {proxies?.length === 0 && (
        <p className="small muted">
          没有已保存的代理配置。使用编辑配置添加代理。
        </p>
      )}
    </section>
  );
}
