import React, { useCallback, useEffect, useRef, useState } from "react";
import { FolderOpen, Maximize2, Minus, Network, RefreshCw, Settings, X } from "lucide-react";
import { Badge, Button, Card, Modal } from "./components";
import { redactDiagnostic } from "./operations";

export type StartupState = {
  platform: string;
  login: { supported: boolean; enabled: boolean; error?: string };
  boot: {
    supported: boolean;
    enabled: boolean;
    registered: boolean;
    running: boolean;
    state: string;
    lastResult?: string;
    error?: string;
    requiresElevation: boolean;
  };
  busy: boolean;
};
type DesktopAction = "get-startup" | "set-login-startup" | "set-boot-startup" |
  "remove-boot-startup" | "open-data-dir" | "minimize" | "toggle-maximize" | "close" | "start-drag" | "reconnect";
type DesktopBridge = {
  platform: string;
  customTitlebar: boolean;
  request<T = unknown>(action: DesktopAction, payload?: { enabled: boolean } | { confirmed: true }): Promise<T>;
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
        <button onClick={() => command("minimize")} aria-label="最小化" title="最小化"><Minus size={15} /></button>
        <button onClick={() => command("toggle-maximize")} aria-label="最大化或还原" title="最大化或还原"><Maximize2 size={13} /></button>
        <button className="desktop-window-close" onClick={() => command("close")} aria-label="关闭到托盘" title="关闭到托盘，保留后台连接"><X size={17} /></button>
      </div>
    </div>}
    {error && <div className="desktop-window-error" role="alert">{error}<button onClick={() => setError("")} aria-label="关闭窗口提示"><X size={14} /></button></div>}
    {nativeNotice && <div className={"desktop-native-notice banner "+(nativeNotice.kind==="error"?"error":"success")}
      role={nativeNotice.kind==="error"?"alert":"status"}>
      {nativeNotice.message}<button onClick={()=>setNativeNotice(null)} aria-label="关闭系统通知"><X size={15}/></button>
    </div>}
  </>;
}

export function StartupPanel({ active }: { active: boolean }) {
  const [state, setState] = useState<StartupState | null>(null);
  const [pending, setPending] = useState(false);
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");
  const [removeConfirm, setRemoveConfirm] = useState(false);
  const alive = useRef(true);
  const operation = useRef(false);
  const read = useCallback(async (preserveMutationError = false) => {
    const bridge = desktopBridge();
    if (!bridge || operation.current) return;
    operation.current = true;
    setPending(true);
    try {
      const value = await bridge.request<StartupState>("get-startup");
      if (alive.current) { setState(value); if (!preserveMutationError) setError(""); }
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
    if (!active) return;
    void read();
    // Focusing a native window can occur immediately before its button click
    // (including Windows accessibility invocation). Starting a status query
    // in that gap disables the control and silently drops the action. Read on
    // entry, explicit refresh and after mutation, not on window focus.
  }, [active, read]);
  const change = async (action: "set-login-startup" | "set-boot-startup", enabled: boolean) => {
    const bridge = desktopBridge();
    if (!bridge || operation.current) return;
    operation.current = true;
    setPending(true); setError(""); setNotice("");
    try {
      const value = await bridge.request<StartupState>(action, { enabled });
      if (!alive.current) return;
      setState(value);
      setNotice(enabled ? "已更新系统启动登记。只有已启用且勾选「随服务启动」的连接会自动运行。" : "已关闭这项系统启动登记。");
    } catch (e) {
      if (alive.current) setError(redactDiagnostic(String(e)));
    } finally {
      operation.current = false;
      if (alive.current) { setPending(false); void read(true); }
    }
  };
  const busy = pending || state?.busy === true;
  const bootStateKnown = !!state && state.boot.state !== "unknown" && !state.boot.error;
  const windows = (state?.platform ?? desktopBridge()?.platform) === "windows";
  const removeBoot = async () => {
    const bridge=desktopBridge();
    if (!bridge || operation.current) return;
    operation.current=true;setPending(true);setError("");
    setNotice("正在停止并移除系统后台任务，桌面可能自动重新打开，请勿重复操作。");
    try {
      const value=await bridge.request<StartupState>("remove-boot-startup",{confirmed:true});
      if (alive.current) { setState(value);setNotice("开机任务已移除。");setRemoveConfirm(false); }
    } catch(e) {
      if (alive.current) { setError(redactDiagnostic(String(e)));setNotice("");setRemoveConfirm(false); }
    } finally {
      operation.current=false;
      if(alive.current){setPending(false);void read(true);}
    }
  };
  return <div className="startup-settings" id="desktop-startup-settings">
    <Card title="启动与后台运行"
      subtitle="在当前页面管理系统启动方式，登记结果直接来自本机系统。"
      action={<Button disabled={busy} onClick={() => { void read(); }}><RefreshCw size={14} />刷新状态</Button>}>
      {!state && !error && <p className="small muted" role="status">正在读取系统启动状态…</p>}
      {error && <p className="banner error" role="alert">{error}</p>}
      {notice && <p className="banner success" role="status">{notice}</p>}
      <div className="startup-option">
        <div className="startup-option-heading"><h3>登录后启动</h3>
          <Badge kind={state?.login.enabled ? "good" : "neutral"}>{state ? state.login.enabled ? "已启用" : "已关闭" : "读取中"}</Badge></div>
        <p className="small muted">当前用户登录后静默运行到托盘，自动恢复设为随服务启动的连接。</p>
        {state?.login.error && <p className="banner error">{state.login.error}</p>}
        <div className="actions"><Button kind={state?.login.enabled ? "" : "primary"}
          disabled={busy || !state?.login.supported} onClick={() => { void change("set-login-startup", !state?.login.enabled); }}>
          {state?.login.enabled ? "关闭登录自启" : "启用登录自启"}
        </Button></div>
      </div>
      {state?.boot.supported ? <div className="startup-option">
        <div className="startup-option-heading"><h3>开机启动（登录前）</h3>
          <Badge kind={state.boot.enabled ? "good" : "neutral"}>{state.boot.enabled ? "已启用" : state.boot.registered ? "已登记，未启用" : "未登记"}</Badge></div>
        <p className="small muted">{windows ? "由 Windows 计划任务在登录前启动独立后台。首次登记需管理员授权，并通过系统凭据窗口确认 Windows 账户密码（不是 PIN）；密码交由 Windows 计划任务保管。" : "由本机后台服务在系统启动时运行，服务权限和生命周期由当前系统管理。"}</p>
        <dl className="startup-facts">
          <div><dt>任务登记</dt><dd>{state.boot.registered ? "已登记" : "未登记"}</dd></div>
          <div><dt>后台运行</dt><dd>{state.boot.running ? "正在运行" : "未运行"}</dd></div>
          <div><dt>最近结果</dt><dd className="mono">{state.boot.lastResult || "暂无记录"}</dd></div>
        </dl>
        {state.boot.error && <p className="banner error">{state.boot.error}</p>}
        <div className="actions"><Button kind={state.boot.enabled ? "" : "primary"} disabled={busy || !bootStateKnown}
          onClick={() => { void change("set-boot-startup", !state.boot.enabled); }}>
          {state.boot.enabled ? "关闭开机自启" : state.boot.requiresElevation ? "授权并启用开机自启" : "启用开机自启"}
        </Button>{windows&&state.boot.registered&&<Button kind="danger" disabled={busy || !bootStateKnown} onClick={()=>setRemoveConfirm(true)}>移除开机任务</Button>}</div>
      </div> : state && <div className="startup-option"><h3>系统后台服务</h3><p className="small muted">Linux 桌面使用登录自启；服务器或 NAS 请安装对应 Web 发行包，由 systemd、OpenRC 或 NAS 套件管理后台和开机启动。</p></div>}
      <p className="small muted startup-footer">登录后自启与登录前自启互斥；启用或关闭登记不会中断当前 FRP 连接。移除任务会停止独立系统后台。请在重启后核对实际连接状态。</p>
      <div className="actions startup-storage"><Button onClick={() => {
        void desktopBridge()?.request("open-data-dir").catch(e => setError(redactDiagnostic(String(e))));
      }}><FolderOpen size={15} />打开本地数据目录</Button><span className="small muted"><Settings size={13} />关闭主窗口后可从系统托盘重新打开。</span></div>
    </Card>
    {removeConfirm&&<Modal title="移除开机任务？" dismissible={!pending} onClose={()=>setRemoveConfirm(false)}>
      <p className="muted">若系统后台正在运行，将停止并移除任务，桌面会重新打开并接管，连接可能短暂重连。只想取消下次开机启动时，请使用「关闭开机自启」。</p>
      {pending&&<p className="banner" role="status">正在移除任务，请等待桌面重新打开，不要重复操作。</p>}
      <div className="modal-footer"><Button disabled={pending} onClick={()=>setRemoveConfirm(false)}>取消</Button><Button kind="danger" disabled={pending} onClick={()=>{void removeBoot();}}>{pending?"正在移除…":"确认停止并移除"}</Button></div>
    </Modal>}
  </div>;
}
