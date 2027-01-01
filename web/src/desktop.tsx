import React, { useCallback, useEffect, useRef, useState } from "react";
import { ArrowDownToLine, FolderOpen, Maximize2, Minus, Monitor, Network, RefreshCw, Server, Settings, Stethoscope, X } from "lucide-react";
import { Badge, Button, Card, Modal } from "./components";
import { redactDiagnostic } from "./operations";
import type { Profile } from "./api";

export type StartupState = {
  platform: string;
  manager?: { kind: "desktop" | "background"; recoveryResult?: string | null } | null;
  login: { supported: boolean; enabled: boolean; registered?: boolean; blockedByWindows?: boolean; error?: string };
  boot: {
    supported: boolean;
    enabled: boolean;
    registered: boolean;
    running: boolean;
    state: string;
    lastResult?: string;
    history?: { updatedAt: number; phase: string; result: string; failed: boolean; osCode: number | null } | null;
    error?: string;
    requiresElevation: boolean;
  };
  busy: boolean;
};
type BootCheck = { ok: boolean; code?: number; message: string };
type StartupChange = "set-login-startup" | "set-boot-startup" | "set-login-fallback";
type DesktopAction = StartupChange | "get-startup" | "test-boot-startup" | "install-update" |
  "remove-boot-startup" | "open-startup-settings" | "open-data-dir" | "hide-to-tray" | "minimize" | "toggle-maximize" | "close" | "start-drag" | "reconnect";
type DesktopBridge = {
  platform: string;
  customTitlebar: boolean;
  installUpdate?: boolean;
  request<T = unknown>(action: DesktopAction, payload?: { enabled: boolean } | { confirmed: true } | {ticket: string; version: string}): Promise<T>;
};
declare global {
  interface Window {
    __FRP_PILOT_DESKTOP__?: DesktopBridge;
    __FRP_PILOT_PENDING_STARTUP__?: boolean;
  }
}

// The native shell injects this bridge only into its own loopback dashboard.
// A public /health mode is never authority to invoke local system operations.
export function desktopBridge(): DesktopBridge | undefined {
  return window.__FRP_PILOT_DESKTOP__;
}

// FRP Pilot preflight exits and Windows Task Scheduler results share one field.
const windowsBootResults: Partial<Record<number, [string, string?]>> = {
  0: ["正常结束"],
  40: ["后台启动参数无效", "请确认安装完整，再移除并重新登记开机任务。"],
  41: ["不支持此运行账户", "请用日常登录的 Windows 用户账户重新登记，或改用「登录后启动」。"],
  42: ["后台拒绝了管理员权限", "建议改用「登录后启动」。如需登录前运行，请确认已将最新版安装在系统默认目录，再验证开机任务。"],
  43: ["运行身份不符合要求", "后台需要 Windows 中等完整性级别。建议改用「登录后启动」。"],
  44: ["无法查询运行身份", "请检查 Windows 账户状态，或改用「登录后启动」。"],
  45: ["数据目录不可用", "请检查本地数据目录能否访问，以及磁盘空间是否充足。"],
  46: ["无法确认数据目录归属", "请确认数据目录归当前 Windows 用户所有，并使用该账户登记任务。"],
  47: ["无法锁定数据目录", "请检查是否有其他管理器在使用同一数据目录，并确认当前账户有读写权限。"],
  48: ["无法降低运行权限", "计划任务无法建立受限身份。管理员账户建议改用「登录后启动」。"],
  49: ["无法启动或监管受限后台", "请检查程序安装和 Windows 事件日志，或改用「登录后启动」。"],
  50: ["无法创建独立后台桌面", "请检查 Windows 系统策略与资源，或改用「登录后启动」。"],
  51: ["受限子进程初始化失败", "计划任务已启动，但降权后的后台进程在初始化 DLL 时退出（0xC0000142）。请记录验证时间，并检查 Windows 应用程序事件日志。"],
  0xc0000142: ["后台进程初始化失败", "Windows 未能初始化所需的 DLL。仅凭此代码无法定位具体进程或 DLL，也不能判断账户密码有误。请按验证时间查看 Windows 应用程序事件日志。"],
  0x00041300: ["任务已就绪"],
  0x00041301: ["正在运行"],
  0x00041302: ["任务已禁用"],
  0x00041303: ["尚未运行", "任务还没有运行记录。下次重启 Windows 后，请刷新状态查看实际结果。"],
  0x00041306: ["任务已被终止", "请在 Windows 任务计划程序中查看任务历史记录。"],
  0x80070002: ["找不到文件", "请检查 FRP Pilot 安装是否完整，修复安装后重新登记任务。"],
  0x80070003: ["找不到路径", "请检查安装路径是否发生变化，修复安装后重新登记任务。"],
  0x80070005: ["访问被拒绝", "请检查任务账户对程序和数据目录的访问权限。"],
  0x8007052e: ["账户或密码错误", "请移除并重新登记开机任务，在系统凭据窗口输入当前 Windows 账户密码，不能使用 PIN。"],
  0x80070569: ["账户无批处理登录权限", "建议改用「登录后启动」，或请管理员检查「作为批处理作业登录」及相关拒绝策略。"],
};

function canTestBoot(state?: StartupState | null) {
  const boot = state?.boot;
  // Older launchers did not send manager information and still enforce
  // eligibility natively. A known independent or uncertain owner cannot test.
  return state?.platform === "windows" && (state.manager === undefined || state.manager?.kind === "desktop") &&
    boot?.supported && boot.registered &&
    boot.enabled && !boot.running && boot.state === "ready" && !boot.error;
}

function ManagerStatus({ manager }: { manager: StartupState["manager"] }) {
  if (manager === undefined) return null;
  if (!manager) return <p className="small muted">当前管理方式尚未确认，请刷新状态后再退出程序。</p>;
  const independent = manager.kind === "background";
  const fallback = !independent && manager.recoveryResult && /^0x[\da-f]{8}$/i.test(manager.recoveryResult)
    ? manager.recoveryResult : null;
  const Icon = independent ? Server : Monitor;
  return <section className="startup-owner" aria-label="当前管理方式">
    <Icon size={17} aria-hidden="true" />
    <div>
      <strong>{independent ? "独立后台正在管理连接" : fallback ? "桌面程序已接管连接" : "桌面程序正在管理连接"}</strong>
      <p className="small muted">
        {fallback && <>本次接管时的任务结果为 <code>{fallback}</code>。</>}
        {independent ? "退出桌面后，独立后台会继续运行。" : "从托盘退出程序会停止连接。关闭窗口或隐藏到托盘可保持连接。"}
      </p>
    </div>
  </section>;
}

function BackgroundHistory({ record }: { record: StartupState["boot"]["history"] }) {
  if (!record || !Number.isSafeInteger(record.updatedAt) || record.updatedAt <= 0) return null;
  const at = new Date(record.updatedAt);
  if (!Number.isFinite(at.valueOf())) return null;
  return <details className="startup-history small">
    <summary>
      独立后台最近记录 · <span className={record.failed ? "history-error" : ""}>{record.result}</span>
      {" "}<time dateTime={at.toISOString()}>{at.toLocaleString("zh-CN", { hour12: false })}</time>
    </summary>
    <p>记录阶段为{record.phase}{record.osCode != null && <>，系统错误码 <code>{record.osCode}</code></>}。</p>
    <p className="muted">这里保留上次后台写入的状态。验证任务身份不会更新此记录，服务就绪也无法证明登录前已成功转发。</p>
  </details>;
}

// HRESULTs may be signed i32 values. Don't turn malformed results into exit 0.
function bootCode(raw?: string | number) {
  if (typeof raw === "string" && !/^(?:0x[\da-f]{1,8}|-?\d+)$/i.test(raw)) return;
  const value = Number(raw);
  if (Number.isInteger(value) && value >= -0x80000000 && value <= 0xffffffff) return value >>> 0;
}

function BootCheckResult({ result }: { result: BootCheck }) {
  const code = bootCode(result.code);
  const diagnosis = !result.ok && code !== undefined ? windowsBootResults[code] : undefined;
  return <div className={"banner startup-check " + (result.ok ? "success" : "error")} role={result.ok ? "status" : "alert"}>
    <strong>{result.ok ? "任务身份验证通过" : diagnosis?.[0] ?? "开机任务验证未完成"}
      {code !== undefined && "（0x" + code.toString(16).toUpperCase().padStart(8, "0") + "）"}</strong>
    <span>{diagnosis?.[1] ?? redactDiagnostic(result.message)}</span>
  </div>;
}

export function DesktopTitlebar() {
  const bridge = desktopBridge();
  const [error, setError] = useState("");
  const [nativeNotice, setNativeNotice] = useState<{message:string;kind:"info"|"error"}|null>(null);
  useEffect(() => {
    if (bridge?.customTitlebar) document.documentElement.dataset.desktopFrame = "true";
    return () => { delete document.documentElement.dataset.desktopFrame; };
  }, [bridge]);
  useEffect(() => {
    if (!bridge) return;
    const notify = (event: Event) => {
      const detail=(event as CustomEvent<unknown>).detail;
      if (!detail || typeof detail!=="object" || !("message" in detail) || typeof detail.message!=="string") return;
      setNativeNotice({message:redactDiagnostic(detail.message.slice(0,2000)),kind:"kind" in detail&&detail.kind==="error"?"error":"info"});
    };
    window.addEventListener("frp-pilot:notification",notify);
    return () => window.removeEventListener("frp-pilot:notification",notify);
  }, [bridge]);
  if (!bridge) return null;
  const command = (action: DesktopAction) => {
    setError("");
    void bridge.request(action).catch(e => setError(redactDiagnostic(String(e))));
  };
  return <>
    {bridge.customTitlebar&&<div className="desktop-titlebar" aria-label="应用窗口">
      <div className="desktop-drag-region"
        onPointerDown={e => { if (e.button === 0 && e.detail < 2) command("start-drag"); }}
        onDoubleClick={() => command("toggle-maximize")}>
        <Network size={15} aria-hidden="true" />
        <strong>FRP Pilot</strong>
      </div>
      <div className="desktop-window-controls" role="group" aria-label="窗口操作">
        <button onClick={() => command("hide-to-tray")} aria-label="隐藏到托盘" title="隐藏到托盘，保留当前连接"><ArrowDownToLine size={15} /></button>
        <button onClick={() => command("minimize")} aria-label="最小化" title="最小化"><Minus size={15} /></button>
        <button onClick={() => command("toggle-maximize")} aria-label="最大化或还原" title="最大化或还原"><Maximize2 size={13} /></button>
        <button className="desktop-window-close" onClick={() => command("close")} aria-label="关闭窗口，保留任务栏" title="最小化到任务栏，保持连接。可从托盘菜单退出。"><X size={17} /></button>
      </div>
    </div>}
    {error && <div className="desktop-window-error" role="alert">{error}<button onClick={() => setError("")} aria-label="关闭窗口提示"><X size={14} /></button></div>}
    {nativeNotice && <div className={"desktop-native-notice banner "+(nativeNotice.kind==="error"?"error":"success")}
      role={nativeNotice.kind==="error"?"alert":"status"}>
      {nativeNotice.message}<button onClick={()=>setNativeNotice(null)} aria-label="关闭系统通知"><X size={15}/></button>
    </div>}
  </>;
}

export function StartupPanel({ active, profiles, saving, onAutoStart, onDiagnostics }: {
  active: boolean;
  profiles: Profile[];
  saving: boolean;
  onAutoStart: (profile: Profile, enabled: boolean) => void;
  onDiagnostics: () => void;
}) {
  const [state, setState] = useState<StartupState | null>(null);
  const [pending, setPending] = useState(false);
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");
  const [removeConfirm, setRemoveConfirm] = useState(false);
  const [check, setCheck] = useState<BootCheck | "pending" | null>(null);
  const page = useRef(0);
  const alive = useRef(true);
  const operation = useRef(false);
  const read = useCallback(async (preserveMutationError = false) => {
    const bridge = desktopBridge();
    if (!bridge || operation.current) return;
    operation.current = true;
    setCheck(null);
    if (!preserveMutationError) setNotice("");
    setPending(true);
    try {
      const value = await bridge.request<StartupState>("get-startup");
      if (alive.current) { setState(value); if (!preserveMutationError) setError(""); }
      return value;
    } catch (e) {
      if (alive.current) {
        setState(null);
        setError(previous => preserveMutationError && previous ? previous : redactDiagnostic(String(e)));
      }
    } finally {
      operation.current = false;
      if (alive.current) setPending(false);
    }
  }, []);
  useEffect(() => { alive.current = true; return () => { alive.current = false; }; }, []);
  useEffect(() => {
    if (!active) {
      page.current++;
      setCheck(null);
      return;
    }
    void read();
    // Focusing a native window can occur immediately before its button click
    // (including Windows accessibility invocation). Starting a status query
    // in that gap disables the control and silently drops the action. Read on
    // entry, explicit refresh and after mutation, not on window focus.
  }, [active, read]);
  const change = async (action: StartupChange, enabled = true) => {
    const bridge = desktopBridge();
    if (!bridge || operation.current) return;
    operation.current = true;
    setPending(true); setError(""); setNotice(""); setCheck(null);
    let needsRead = true;
    try {
      const value = action === "set-login-fallback"
        ? await bridge.request<StartupState>(action)
        : await bridge.request<StartupState>(action, { enabled });
      if (!alive.current) return;
      setState(value);
      // The native mutation already reads back both registrations after
      // releasing its guard. A duplicate query starts two more PowerShell
      // processes and can leave the controls disabled for several seconds.
      needsRead = value.busy || !!value.login.error || !!value.boot.error;
      if (needsRead) {
        setError("系统启动状态尚未确认，请核对刷新后的登记结果。");
      } else if (action !== "set-boot-startup" && enabled && value.login.blockedByWindows) {
        // Windows owns the approval bit. Writing a Run value alone cannot enable it.
        setNotice("");
      } else if (action === "set-login-fallback") {
        if (value.login.enabled && value.boot.enabled) setNotice("已保留开机任务并启用登录自启。");
        else setError("未能同时启用两种启动方式，请核对系统登记状态。");
      } else if ((action === "set-boot-startup" ? value.boot.enabled : value.login.enabled) !== enabled) {
        setError("系统实际状态与请求不一致，请检查启动登记。");
      } else {
        setNotice(enabled ? "已更新系统启动登记。只有已启用且勾选「随服务启动」的连接会自动运行。" : "已关闭这项系统启动登记。");
      }
    } catch (e) {
      if (alive.current) setError(redactDiagnostic(String(e)));
    } finally {
      operation.current = false;
      if (alive.current) { setPending(false); if (needsRead) void read(true); }
    }
  };
  const busy = pending || state?.busy === true;
  const bootStateKnown = !!state && state.boot.state !== "unknown" && !state.boot.error;
  const windows = (state?.platform ?? desktopBridge()?.platform) === "windows";
  const blocked = windows && state?.login.blockedByWindows;
  const dualStartup = windows && state?.login.enabled && !state.login.error && !blocked && state.boot.enabled;
  const canAddLogin = windows && bootStateKnown && state?.boot.supported && state.boot.registered &&
    state.boot.enabled && state.login.supported && !state.login.error && !state.login.enabled && !blocked;
  const bootResult = bootStateKnown && state?.boot.registered ? state.boot.lastResult : undefined;
  const lastCode = bootCode(bootResult);
  const diagnosis = windows && lastCode !== undefined ? windowsBootResults[lastCode] : undefined;
  const testAvailable = canTestBoot(state);
  const queued = state?.boot.state === "queued";
  const taskRunning = !queued && state?.boot.running;
  // An enabled registration or a successful identity check does not prove that
  // the boot task is currently running, let alone that a tunnel is forwarding.
  const showLastHint = windows && bootResult && !taskRunning && !queued &&
    (!check || (check !== "pending" && check.code === undefined)) && (diagnosis?.[1] || !diagnosis);
  const autoCount = profiles.filter(p => p.enabled && p.auto_start).length;
  const testBoot = async () => {
    const bridge = desktopBridge();
    if (bridge?.platform !== "windows" || busy || operation.current || !testAvailable) return;
    const startedOn = page.current;
    operation.current = true;
    setPending(true); setError(""); setNotice(""); setCheck("pending");
    let result: BootCheck;
    try {
      result = await bridge.request<BootCheck>("test-boot-startup");
      if (typeof result?.ok !== "boolean" || typeof result.message !== "string" ||
          (result.ok && result.code !== 0) ||
          (result.code !== undefined && (!Number.isInteger(result.code) || bootCode(result.code) === undefined ||
            (!result.ok && result.code === 0)))) {
        throw new Error("无法识别验证结果，请更新桌面程序后重试。");
      }
    } catch (e) {
      const message = e instanceof Error ? e.message : String(e);
      result = { ok: false, message: message.includes("不支持的本机操作")
        ? "当前桌面版本不支持验证，请更新桌面程序。" : message };
    } finally {
      operation.current = false;
    }
    if (!alive.current) return;
    // The identity check updates Task Scheduler's last result. Reload it, but
    // drop late replies if the page or the registration is no longer current.
    const latest = await read();
    if (!alive.current || page.current !== startedOn || !latest) return;
    if (!canTestBoot(latest) || latest.busy ||
        (result.code !== undefined && bootCode(result.code) !== bootCode(latest.boot.lastResult))) {
      setError("开机任务状态已变化，本次验证结果已过期。请刷新后核对。");
      return;
    }
    setCheck(result);
  };
  const removeBoot = async () => {
    const bridge=desktopBridge();
    if (!bridge || operation.current) return;
    operation.current=true;setPending(true);setError("");setCheck(null);
    setNotice("正在停止并移除系统后台任务，桌面可能自动重新打开，请勿重复操作。");
    let needsRead = true;
    try {
      const value=await bridge.request<StartupState>("remove-boot-startup",{confirmed:true});
      if (!alive.current) return;
      setState(value);
      if (value.busy || value.boot.error || value.boot.registered || value.boot.state !== "missing") {
        throw new Error("尚未确认开机任务已移除，请核对系统登记。");
      }
      needsRead = false;
      setNotice("开机任务已移除。");setRemoveConfirm(false);
    } catch(e) {
      if (alive.current) { setError(redactDiagnostic(String(e)));setNotice("");setRemoveConfirm(false); }
    } finally {
      operation.current=false;
      if(alive.current){setPending(false);if (needsRead) void read(true);}
    }
  };
  return <div className="startup-settings" id="desktop-startup-settings">
    <Card title="启动与后台运行"
      subtitle="系统自启决定何时启动管理器。只有已启用且勾选「随服务启动」的连接才会自动运行。"
      action={<div className="actions startup-tools">
        <Button disabled={pending} onClick={onDiagnostics}><Stethoscope size={14} />启动与诊断</Button>
        <Button disabled={pending} onClick={() => { void read(); }}><RefreshCw size={14} />刷新状态</Button>
      </div>}>
      {!state && !error && <p className="small muted" role="status">正在读取系统启动状态…</p>}
      {error && <p className="banner error" role="alert">{error}</p>}
      {notice && <p className="banner success" role="status">{notice}</p>}
      {windows && state && <ManagerStatus manager={state.manager} />}
      {profiles.length > 0 && <section className="startup-option" aria-label="随服务启动的连接">
        <div className="startup-option-heading"><h3>随服务启动的连接</h3>
          <Badge kind={autoCount ? "good" : "warn"}>已选 {autoCount} / {profiles.length}</Badge>
        </div>
        <p className="small muted">{autoCount ? "下次服务启动时自动运行所选连接，修改不会重启当前连接。" : "还没有选择连接。即使开启系统自启，管理器启动后也不会自动连接。"}</p>
        <div className="startup-profiles">{profiles.map(profile =>
          <label className="check" key={profile.id}>
            <input type="checkbox" checked={profile.auto_start} disabled={saving || busy || !profile.enabled || !profile.revision}
              onChange={e => onAutoStart(profile, e.target.checked)} />
            <span>{profile.name}</span>
            {!profile.enabled && <span className="muted small">配置已禁用</span>}
          </label>
        )}</div>
      </section>}
      <div className="startup-option">
        <div className="startup-option-heading"><h3>登录后启动</h3>
          <Badge kind={blocked ? "warn" : state?.login.enabled ? "good" : "neutral"}>
            {!state ? "读取中" : state.login.error ? "状态未知" : blocked ? "Windows 已禁用" : state.login.enabled ? "已启用" : "已关闭"}
          </Badge></div>
        <p className="small muted">{windows && "Windows 管理员账户建议优先选择此方式。"}当前用户登录后，管理器在托盘运行。</p>
        {state?.login.error && <p className="banner error">{state.login.error}</p>}
        {blocked && <p className="banner" role="status">{state?.login.registered
          ? "已登记。请在 Windows 的「应用 → 启动」中打开 FRP Pilot，然后回到这里点「刷新状态」。"
          : "Windows 保留了禁用记录。请先恢复登录启动项，再到系统设置中启用 FRP Pilot。"}
          {state?.boot.enabled && " 登录前任务仍保持启用。"}</p>}
        {canAddLogin && <p className="small muted">「启用登录自启」会关闭开机任务。若要保留开机任务，并在它启动失败时由桌面程序接管，请选「同时启用登录自启」。</p>}
        {dualStartup && <p className="small muted">登录时管理器会连接已运行的独立后台，若开机任务失败则由桌面程序接管，避免重复运行。切换至登录自启会关闭开机任务，关闭登录自启则只保留开机任务。</p>}
        <div className="actions">
          {blocked && state?.login.registered ? <>
            <Button kind="primary" disabled={busy} onClick={() => {
              void desktopBridge()?.request("open-startup-settings").catch(e => setError(redactDiagnostic(String(e))));
            }}>打开 Windows 启动设置</Button>
            <Button disabled={busy} onClick={() => void change("set-login-startup", false)}>取消登录登记</Button>
          </> : <>
            {dualStartup && <Button kind="primary" disabled={busy} onClick={() => void change("set-login-startup", true)}>切换至登录自启</Button>}
            <Button kind={state?.login.enabled ? "" : "primary"}
              disabled={busy || !state?.login.supported || !!state.login.error} onClick={() => { void change("set-login-startup", !state?.login.enabled); }}>
              {blocked ? "恢复登录启动项" : state?.login.enabled ? "关闭登录自启" : "启用登录自启"}
            </Button>
            {canAddLogin && <Button disabled={busy} onClick={() => void change("set-login-fallback")}>同时启用登录自启</Button>}
          </>}
        </div>
      </div>
      {state?.boot.supported ? <div className="startup-option">
        <div className="startup-option-heading"><h3>开机启动（登录前）</h3>
          <Badge kind={!bootStateKnown ? "warn" : !state.boot.enabled ? "neutral" : taskRunning ? "good" : testAvailable && !!lastCode && lastCode !== 0x00041303 ? "warn" : "neutral"}>
            {!bootStateKnown ? "状态未知" : !state.boot.enabled ? (state.boot.registered ? "已登记，未启用" : "未登记")
              : queued ? "已启用 · 排队中" : taskRunning ? "任务运行中" : "已启用 · 任务未运行"}
          </Badge></div>
        <p className="small muted">{windows ? (state.boot.registered
          ? "Windows 计划任务负责在用户登录前启动独立后台。登记变更在下次启动时生效。"
          : "需要在无人登录时保持连接，可用 Windows 计划任务启动独立后台。首次登记须经管理员授权，并在系统凭据窗口输入 Windows 账户密码，不能使用 PIN。密码由 Windows 计划任务保管。")
          : "由本机后台服务在系统启动时运行，服务权限和生命周期由当前系统管理。"}</p>
        {bootStateKnown && <dl className="startup-facts">
          <div><dt>任务登记</dt><dd>{state.boot.registered ? "已登记" : "未登记"}</dd></div>
          <div><dt>计划任务</dt><dd>{queued ? "等待运行" : taskRunning ? "正在运行" : "未运行"}</dd></div>
          <div><dt>上次任务结果</dt><dd>
            {diagnosis ? <><span>{diagnosis[0]}</span> <code>{bootResult}</code></> : bootResult || "暂无记录"}
          </dd></div>
        </dl>}
        {bootStateKnown && state.boot.registered && <BackgroundHistory record={state.boot.history} />}
        {showLastHint &&
          <p className="small muted">{diagnosis?.[1] || "请在 Windows 任务计划程序中查看任务历史记录，核对上次运行时间和结果码。"}</p>}
        {state.boot.error && <p className="banner error">{state.boot.error}</p>}
        <div className="actions">
          {testAvailable && <Button kind="primary" disabled={busy} onClick={() => void testBoot()}>
            {check === "pending" ? "正在验证…" : "验证开机任务"}
          </Button>}
          <Button disabled={busy || !bootStateKnown} onClick={() => { void change("set-boot-startup", !state.boot.enabled); }}>
            {state.boot.enabled ? "关闭开机自启" : state.boot.requiresElevation ? "授权并启用开机自启" : "启用开机自启"}
          </Button>
          {windows && state.boot.registered && <Button kind="danger" disabled={busy || !bootStateKnown} onClick={() => setRemoveConfirm(true)}>移除开机任务</Button>}
        </div>
        {testAvailable && <p className="small muted startup-check-help">验证只检查任务的运行身份，会更新上次任务结果，不会重启 FRP 或断开连接。要确认开机自启是否成功，请重启 Windows 后查看后台状态和连接记录。</p>}
        {check && check !== "pending" && <BootCheckResult result={check} />}
        {testAvailable && <p className="small muted">{dualStartup
          ? "登录自启已启用。若开机任务失败，桌面程序会在登录后尝试接管连接。"
          : canAddLogin ? "如需在开机任务失败后自动恢复连接，请在上方选择「同时启用登录自启」。" : "若开机任务失败，可在登录后打开桌面程序，尝试恢复连接。"}</p>}
      </div> : state && <div className="startup-option"><h3>系统后台服务</h3><p className="small muted">Linux 桌面使用登录自启；服务器或 NAS 请安装对应 Web 发行包，由 systemd、OpenRC 或 NAS 套件管理后台和开机启动。</p></div>}
      {windows && <p className="small muted startup-footer">切换启动方式不会中断当前 FRP 连接。移除任务会停止独立系统后台。</p>}
      <div className="actions startup-storage"><Button onClick={() => {
        void desktopBridge()?.request("open-data-dir").catch(e => setError(redactDiagnostic(String(e))));
      }}><FolderOpen size={15} />打开本地数据目录</Button><span className="small muted"><Settings size={13} />{windows ? "点击 × 会最小化到任务栏并保持连接。需要退出时，请使用托盘菜单。" : "要保留当前连接，请选择「隐藏到托盘」。"}</span></div>
    </Card>
    {removeConfirm&&<Modal title="移除开机任务？" dismissible={!pending} onClose={()=>setRemoveConfirm(false)}>
      <p className="muted">若系统后台正在运行，将停止并移除任务，桌面会重新打开并接管，连接可能短暂重连。只想取消下次开机启动时，请使用「关闭开机自启」。</p>
      {pending&&<p className="banner" role="status">正在移除任务，请等待桌面重新打开，不要重复操作。</p>}
      <div className="modal-footer"><Button disabled={pending} onClick={()=>setRemoveConfirm(false)}>取消</Button><Button kind="danger" disabled={pending} onClick={()=>{void removeBoot();}}>{pending?"正在移除…":"确认停止并移除"}</Button></div>
    </Modal>}
  </div>;
}
