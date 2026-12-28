import React, { useEffect, useMemo, useRef, useState } from "react";
import {
  Activity,
  ArrowDown,
  ArrowUp,
  Edit3,
  Plus,
  Server,
  Trash2,
  Link2,
  Check,
  Info,
} from "lucide-react";
import {
  api,
  date,
  size,
  enc,
  type TelemetrySource,
  type Profile,
  type TelemetrySourceInput,
  type TelemetrySettings,
  type TelemetrySnapshot,
} from "./api";
import {
  Badge,
  Button,
  Pagination,
  Card,
  Empty,
  Field,
  DashboardField,
  Modal,
  monitorNote,
  type Notice,
} from "./components";
import { dailyProxyTotals, dashboardAddress, redactDiagnostic } from "./operations";

type Props = {
  settings: TelemetrySettings | null;
  settingsError: string;
  onRefresh: () => Promise<void>;
};
function telemetryNote(text: string | null | undefined) {
  if (!text) return "";
  const known: Record<string, string> = {
    "Direct XTCP traffic bypasses FRPS": "XTCP 直连流量不经过 FRPS，无法统计。",
    "Multiple configured profiles claim this source proxy name or client identity":
      "多个配置使用相同代理名称或客户端标识，归属存在冲突。",
    "Set an explicit unique FRP clientID to verify ownership":
      "尚未获取登录会话标识。请确认连接已登录，或设置稳定且唯一的 FRP clientID。",
    "Managed client registration is not verified":
      "尚未核实本地客户端代理注册状态。",
    "FRPS current proxy ownership not verified": "尚未核实 FRPS 当前代理归属。",
    "Verified proxy has no reported Prometheus counters":
      "已核实归属，但 FRPS 尚未上报计数。",
    "FRPS ownership and metric status disagree":
      "FRPS 归属与统计在线状态不一致。",
    "No server process start timestamp; cannot safely calculate delta":
      "缺少服务器进程启动时间，无法安全计算增量。",
    "Telemetry sample deadline exceeded": "统计采样超时。",
    "Telemetry settings changed during sampling; request a fresh observation":
      "采样期间配置发生变化，请等待重新采样。",
  };
  if (text.startsWith("Server series may include older owners"))
    return "Dashboard 代理读数为今日统计，Prometheus 为累计值，可能包含以前的使用者。只有连续且归属已验证的采样才计算观测期间增量，并非配置生命周期总量或物理网卡流量。TCP/HTTP 可能在连接关闭后记账；XTCP 直连未知。不同源可能是同一服务器的别名，不做全局合并。";
  return known[text] ?? monitorNote(redactDiagnostic(text));
}
function Attribution({ value }: { value: string }) {
  const map: Record<string, [string, string]> = {
    verified_current_owner: ["good", "归属已核实"],
    unconfigured: ["neutral", "未绑定"],
    unsupported_direct: ["neutral", "直连不可统计"],
    ambiguous: ["warn", "归属冲突"],
    client_id_missing: ["warn", "等待客户端标识"],
    unavailable: ["warn", "统计不可用"],
    client_unverified: ["warn", "本地注册未核实"],
    owner_unverified: ["warn", "服务器归属未核实"],
  };
  const [kind, label] = map[value] ?? ["neutral", "未核实"];
  return <Badge kind={kind}>{label}</Badge>;
}
function SourceEditor({
  source,
  onClose,
  onSaved,
}: {
  source?: TelemetrySource;
  onClose: () => void;
  onSaved: () => Promise<void>;
}) {
  const [name, setName] = useState(source?.name ?? ""),
    [url, setUrl] = useState(source?.server_url ?? ""),
    [username, setUsername] = useState(source?.username ?? ""),
    [password, setPassword] = useState(""),
    [clear, setClear] = useState(false),
    [busy, setBusy] = useState(false),
    [error, setError] = useState("");
  async function save(e: React.FormEvent) {
    e.preventDefault();
    const address = dashboardAddress(url);
    if (!address) return;
    setBusy(true);
    setError("");
    try {
      const input: TelemetrySourceInput = {
        name: name.trim(),
        server_url: address,
        clear_password: clear,
      };
      if (!clear) {
        if (username.trim()) input.username = username.trim();
        if (password) input.password = password;
      }
      await api(
        source ? "/telemetry/sources/" + enc(source.id) : "/telemetry/sources",
        source ? "PUT" : "POST",
        input,
      );
      setPassword("");
      await onSaved();
      onClose();
    } catch (e) {
      setError(redactDiagnostic(String(e)));
    } finally {
      setBusy(false);
    }
  }
  return (
    <Modal
      title={source ? "编辑连接监控源" : "新增连接监控源"}
      onClose={onClose}
    >
      <form onSubmit={save}>
        <div className="form-grid">
          <Field label="监控源名称" full>
            <input
              required
              maxLength={128}
              value={name}
              onChange={(e) => setName(e.target.value)}
              placeholder="例如 家用 FRPS"
            />
          </Field>
          <DashboardField label="FRPS Dashboard 地址" value={url} onChange={setUrl} disabled={busy} />
          <Field label="监控源用户名">
            <input
              value={username}
              disabled={clear}
              onChange={(e) => setUsername(e.target.value)}
              maxLength={256}
            />
          </Field>
          <Field
            label="监控源密码"
            help={
              source?.has_password
                ? "同一地址、同一用户留空可保留已保存密码；改变地址或用户名需重新填写。"
                : "如无需认证，用户名和密码均留空。"
            }
          >
            <input
              type="password"
              autoComplete="new-password"
              value={password}
              disabled={clear}
              onChange={(e) => setPassword(e.target.value)}
              maxLength={4096}
            />
          </Field>
          {source?.has_password && (
            <label className="check">
              <input
                type="checkbox"
                checked={clear}
                onChange={(e) => setClear(e.target.checked)}
              />
              <strong>清除已保存认证信息</strong>
            </label>
          )}
        </div>
        {error && (
          <div className="banner error" role="alert" style={{ marginTop: 12 }}>
            {error}
          </div>
        )}
        <div className="modal-footer">
          <Button onClick={onClose}>取消</Button>
          <Button
            kind="primary"
            type="submit"
            disabled={busy || !name.trim() || !dashboardAddress(url)}
          >
            <Check size={15} />
            {busy ? "保存中…" : "保存监控源"}
          </Button>
        </div>
      </form>
    </Modal>
  );
}
export function TelemetrySourcesPanel({
  settings,
  settingsError,
  onRefresh,
  profiles,
}: Props & { profiles: Profile[] }) {
  const [editing, setEditing] = useState<TelemetrySource | undefined>(
      undefined,
    ),
    [showEditor, setShowEditor] = useState(false),
    [notice, setNotice] = useState<Notice | null>(null),
    [busy, setBusy] = useState(false);
  const boundCount = (id: string) =>
    Object.values(settings?.bindings ?? {}).filter((x) => x === id).length;
  async function remove(s: TelemetrySource) {
    if (!window.confirm("删除监控源 " + s.name + "？请确认没有关联配置。"))
      return;
    setBusy(true);
    setNotice(null);
    try {
      await api("/telemetry/sources/" + enc(s.id), "DELETE");
      await onRefresh();
      setNotice({ kind: "success", text: "监控源已删除" });
    } catch (e) {
      setNotice({ kind: "error", text: redactDiagnostic(String(e)) });
    } finally {
      setBusy(false);
    }
  }
  async function unbind(profileId: string) {
    const label = profiles.find((p) => p.id === profileId)?.name ?? profileId;
    if (!window.confirm("解除 " + label + " 的监控关联？这不会停止 FRP 连接。"))
      return;
    setBusy(true);
    setNotice(null);
    try {
      await api("/telemetry/bindings/" + enc(profileId), "PUT", {
        source_id: null,
      });
      await onRefresh();
      setNotice({ kind: "success", text: "已解除监控关联" });
    } catch (e) {
      setNotice({ kind: "error", text: redactDiagnostic(String(e)) });
    } finally {
      setBusy(false);
    }
  }
  return (
    <Card
      title="按连接监控 · 数据源"
      subtitle="在「连接与隧道 → 流量」中关联客户端。优先使用明确的 clientID，未填写时尝试匹配登录会话。仅归属核验通过才显示按连接数据。监控源与全局统计相互独立。"
      action={
        <Button
          kind="primary"
          disabled={busy || !settings}
          onClick={() => {
            setEditing(undefined);
            setShowEditor(true);
          }}
        >
          <Plus size={15} />
          新增监控源
        </Button>
      }
    >
      {settingsError && (
        <div className="banner error" role="alert">
          {settingsError}
        </div>
      )}
      {notice && (
        <div className={"banner " + notice.kind} role="status">
          {notice.text}
        </div>
      )}
      {!settings && !settingsError && (
        <p className="small muted">读取监控源…</p>
      )}
      {settings?.sources.length ? (
        <div className="telemetry-source-list">
          {settings.sources.map((s) => (
            <div className="telemetry-source-row" key={s.id}>
              <span className="section-symbol">
                <Server size={15} />
              </span>
              <div className="telemetry-source-name">
                <strong>{s.name}</strong>
                <small className="mono">{s.server_url}</small>
                <span className="small muted">
                  {boundCount(s.id)} 个已关联客户端 ·{" "}
                  {s.has_password ? "已设置认证" : "无认证凭据"}
                </span>
              </div>
              <div className="actions">
                <Button
                  disabled={busy}
                  onClick={() => {
                    setEditing(s);
                    setShowEditor(true);
                  }}
                >
                  <Edit3 size={14} />
                  编辑
                </Button>
                <Button
                  kind="danger"
                  disabled={busy || boundCount(s.id) > 0}
                  onClick={() => void remove(s)}
                >
                  <Trash2 size={14} />
                  删除
                </Button>
              </div>
            </div>
          ))}
        </div>
      ) : (
        settings && (
          <Empty
            icon={Server}
            title="尚无按连接监控源"
            detail="新增监控源后，在连接详情关联数据源。未关联时不会轮询此接口。"
          />
        )
      )}
      {Object.keys(settings?.bindings ?? {}).length > 0 && (
        <div className="form-section">
          <h3>当前关联</h3>
          <div className="table-wrap">
            <table className="table">
              <thead>
                <tr>
                  <th>配置</th>
                  <th>监控源</th>
                  <th></th>
                </tr>
              </thead>
              <tbody>
                {Object.entries(settings?.bindings ?? {}).map(([pid, sid]) => (
                  <tr key={pid}>
                    <td>
                      {profiles.find((p) => p.id === pid)?.name ??
                        "未找到配置 · " + pid}
                    </td>
                    <td>
                      {settings?.sources.find((x) => x.id === sid)?.name ??
                        "未找到源"}
                    </td>
                    <td>
                      <Button
                        kind="ghost"
                        disabled={busy}
                        onClick={() => void unbind(pid)}
                      >
                        解除关联
                      </Button>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        </div>
      )}
      <p className="small muted" style={{ marginTop: 10 }}>
        删除源之前需在关联连接中解除绑定。全局概览监控与按连接监控独立；统计只覆盖服务器能够核实归属的代理。
      </p>
      {showEditor && (
        <SourceEditor
          source={editing}
          onClose={() => setShowEditor(false)}
          onSaved={async () => {
            await onRefresh();
            setNotice({ kind: "success", text: "监控源已保存" });
          }}
        />
      )}
    </Card>
  );
}
export function ProfileTelemetryPanel({
  profileId,
  settings,
  settingsError,
  onRefresh,
  onOpenSettings,
}: Props & { profileId: string; onOpenSettings: () => void }) {
  const bound = settings?.bindings[profileId] ?? "";
  const [telemetryPage,setTelemetryPage]=useState(0);
  const [draft, setDraft] = useState(bound),
    [busy, setBusy] = useState(false),
    [error, setError] = useState(""),
    [show, setShow] = useState(true),
    [snapshot, setSnapshot] = useState<TelemetrySnapshot | null>(null),
    [sampleError, setSampleError] = useState(""),
    [visible, setVisible] = useState(false),
    [foreground, setForeground] = useState(
      document.visibilityState === "visible",
    );
  const ref = useRef<HTMLElement>(null);
  const source = settings?.sources.find((s) => s.id === bound);
  useEffect(() => {
    setDraft(bound);setTelemetryPage(0);
    setSnapshot(null);
    setSampleError("");
    setError("");
  }, [profileId, bound]);
  useEffect(() => {
    const handler = () => setForeground(document.visibilityState === "visible");
    document.addEventListener("visibilitychange", handler);
    return () => document.removeEventListener("visibilitychange", handler);
  }, []);
  useEffect(() => {
    const node = ref.current;
    if (!node) return;
    if (typeof IntersectionObserver === "undefined") {
      setVisible(true);
      return;
    }
    const observer = new IntersectionObserver(
      ([entry]) => setVisible(entry.isIntersecting),
      { threshold: 0.01 },
    );
    observer.observe(node);
    return () => observer.disconnect();
  }, []);
  useEffect(() => {
    if (!bound || !source || !show || !visible || !foreground) {
      setSnapshot(null);
      return;
    }
    const ctrl = new AbortController();
    let timer: ReturnType<typeof setTimeout>;
    const run = async () => {
      try {
        const s = await api<TelemetrySnapshot>(
          "/telemetry",
          "GET",
          undefined,
          ctrl.signal,
        );
        if (!ctrl.signal.aborted) {
          setSnapshot(s);
          setSampleError("");
        }
      } catch (e) {
        if (!ctrl.signal.aborted) {
          setSampleError(redactDiagnostic(String(e)));
          setSnapshot(null);
        }
      }
      if (!ctrl.signal.aborted) timer = setTimeout(run, 8000);
    };
    void run();
    return () => {
      ctrl.abort();
      clearTimeout(timer);
    };
  }, [profileId, bound, !!source, show, visible, foreground]);
  async function saveBinding() {
    setBusy(true);
    setError("");
    try {
      await api("/telemetry/bindings/" + enc(profileId), "PUT", {
        source_id: draft || null,
      });
      await onRefresh();
      setSnapshot(null);
    } catch (e) {
      setError(redactDiagnostic(String(e)));
    } finally {
      setBusy(false);
    }
  }
  const profile = snapshot?.profiles.find((p) => p.profile_id === profileId),
    rows=useMemo(()=>snapshot?.proxies.filter(p=>p.profile_id===profileId&&p.source_id===bound)??[],[snapshot,profileId,bound]),
    status = snapshot?.sources.find((s) => s.source_id === bound);
  const safeTelemetryPage=Math.min(telemetryPage,Math.max(0,Math.ceil(rows.length/24)-1));
  const validSnapshot =
    !!snapshot &&
    snapshot.counter_scope === "frps_series_and_verified_observed_deltas";
  const daily = validSnapshot && status?.counter_scope === "dashboard_daily"
    ? dailyProxyTotals(rows, profile?.expected_proxies ?? 0) : null;
  const coverage = daily?.coverage ?? profile?.delta_coverage ?? 0;
  const inbound = daily ? "代理今日入站" : "观测期间入站增量";
  const outbound = daily ? "代理今日出站" : "观测期间出站增量";
  return (
    <section ref={ref} className="profile-telemetry" aria-label="连接使用流量">
      <div className="card-top">
        <div>
          <h3 className="section-heading">
            <span className="section-symbol">
              <Activity size={15} />
            </span>
            连接使用流量
          </h3>
          <p className="small muted">
            按当前代理归属核实，未绑定或无法核实时不统计。
          </p>
        </div>
        <Button kind="ghost" onClick={onOpenSettings}>
          <Server size={14} />
          管理监控源
        </Button>
      </div>
      <div className="telemetry-bind">
        <label className="field">
          <span>关联 FRPS 监控源</span>
          <select
            aria-label="关联 FRPS 监控源"
            value={draft}
            disabled={busy || !settings}
            onChange={(e) => setDraft(e.target.value)}
          >
            <option value="">未关联（不采样）</option>
            {settings?.sources.map((s) => (
              <option value={s.id} key={s.id}>
                {s.name}
              </option>
            ))}
          </select>
        </label>
        <Button
          disabled={busy || !settings || draft === bound}
          onClick={() => void saveBinding()}
        >
          <Link2 size={14} />
          保存关联
        </Button>
      </div>
      {settingsError && (
        <p className="banner error" role="alert">
          {settingsError}
        </p>
      )}
      {error && (
        <p className="banner error" role="alert">
          {error}
        </p>
      )}
      {!bound ? (
        <p className="small muted">
          先关联您拥有权限的监控源。未指定 clientID 时，将尝试用当前登录会话核实归属。
        </p>
      ) : !source ? (
        <p className="small muted">关联源未找到，请重新设置。</p>
      ) : (
        <>
          <div
            className="line telemetry-summary-title"
            style={{ justifyContent: "space-between" }}
          >
            <Badge
              kind={
                status?.status === "available"
                  ? "good"
                  : status?.status === "unavailable"
                    ? "warn"
                    : "neutral"
              }
            >
              {status?.status === "available"
                ? "监控源可用"
                : status?.status === "unavailable"
                  ? "监控源不可用"
                  : "等待采样"}
            </Badge>
            <Button kind="ghost" onClick={() => setShow(!show)}>
              {show ? "收起统计" : "显示统计"}
            </Button>
          </div>
          {show && (
            <>
              {sampleError && (
                <div className="banner error" role="alert">
                  {sampleError}
                </div>
              )}
              {status?.status === "unavailable" && status.warning && (
                <p className="small muted">{telemetryNote(status.warning)}</p>
              )}
              <div className="telemetry-usage">
                <div>
                  <span>
                    <ArrowDown size={13} />
                    {inbound}
                  </span>
                  <strong aria-label={inbound + "数值"}>
                    {validSnapshot
                      ? size(daily ? daily.input : profile?.observed_delta_in_bytes)
                      : "—"}
                  </strong>
                </div>
                <div>
                  <span>
                    <ArrowUp size={13} />
                    {outbound}
                  </span>
                  <strong aria-label={outbound + "数值"}>
                    {validSnapshot
                      ? size(daily ? daily.output : profile?.observed_delta_out_bytes)
                      : "—"}
                  </strong>
                </div>
                <div>
                  <span>归属已核实 / 配置代理</span>
                  <strong>
                    {validSnapshot && profile
                      ? profile.verified_proxies +
                        " / " +
                        profile.expected_proxies
                      : "—"}
                  </strong>
                </div>
                <div>
                  <span>{daily ? "今日读数覆盖" : "增量采样覆盖"}</span>
                  <strong>
                    {validSnapshot && profile
                      ? coverage +
                        " / " +
                        profile.expected_proxies
                      : "—"}
                  </strong>
                </div>
              </div>
              <p className="small muted">
                {snapshot && validSnapshot
                  ? "采样时间 · " + date(snapshot.sampled_at)
                  : "等待连续有效采样。"}{" "}
                {validSnapshot &&
                profile &&
                coverage < profile.expected_proxies
                  ? "未覆盖全部代理，仅列出可核实的读数。"
                  : ""}
              </p>
              {validSnapshot && rows.length > 0 && (
                <><div className="table-wrap" style={{ marginTop: 8 }}>
                  <table className="table">
                    <thead>
                      <tr>
                        <th>代理 / 归属</th>
                        {!daily && <th>观测增量（入 / 出）</th>}
                        <th>{daily ? "今日流量（入 / 出）" : "服务器读数（入 / 出）"}</th>
                        <th>活动连接</th>
                      </tr>
                    </thead>
                    <tbody>
                      {rows.slice(safeTelemetryPage*24,(safeTelemetryPage+1)*24).map((r, i) => (
                        <tr key={r.name + i}>
                          <td>
                            <strong>{r.name}</strong>{" "}
                            <Attribution value={r.attribution} />
                            <small className="telemetry-row-note">
                              {r.effective_name !== r.name
                                ? r.effective_name + " · "
                                : ""}
                              {r.proxy_type}
                            </small>
                            {r.warning && (
                              <small className="telemetry-row-note">
                                {telemetryNote(r.warning)}
                              </small>
                            )}
                          </td>
                          {!daily && <td>
                            <strong>
                              {size(r.observed_delta_in_bytes)} /{" "}
                              {size(r.observed_delta_out_bytes)}
                            </strong>
                            <small className="telemetry-row-note">
                              {r.interval_start_at && r.sampled_at
                                ? date(r.interval_start_at) +
                                  " → " +
                                  date(r.sampled_at)
                                : "连续有效采样待确认"}
                            </small>
                          </td>}
                          <td>
                            {size(r.server_series_in_bytes)} /{" "}
                            {size(r.server_series_out_bytes)}
                          </td>
                          <td>{r.current_connections ?? "—"}</td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div><Pagination label="流量代理分页" page={safeTelemetryPage} total={rows.length} limit={24} onPage={setTelemetryPage}/></>
              )}
              <p className="small muted telemetry-note">
                <Info size={12} />
                {daily ? "Dashboard 按服务器日期统计，跨日重置。今日流量可能包含同名代理先前使用者的流量。XTCP 直连不经过服务器。" : telemetryNote(snapshot?.warning) ||
                  "Dashboard 代理读数为今日统计，Prometheus 为累计值。观测增量不是配置生命周期总量，XTCP 直连未知。"}
              </p>
            </>
          )}
        </>
      )}
    </section>
  );
}
