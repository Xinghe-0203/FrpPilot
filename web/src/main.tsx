import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { createRoot } from "react-dom/client";
import {
  Activity,
  ArrowDown,
  ArrowUp,
  Box,
  CircleAlert,
  CloudDownload,
  Copy,
  FileText,
  Gauge,
  Globe,
  HardDrive,
  LayoutDashboard,
  Menu,
  Moon,
  Network,
  Play,
  Plus,
  RefreshCw,
  Settings,
  Shield,
  Square,
  Sun,
  Terminal,
  Trash2,
  X,
  Edit3,
  LogOut,
  LockKeyhole,
  Check,
  Info,
  ChevronRight,
} from "lucide-react";
import {
  api,
  ApiError,
  enc,
  date,
  size,
  setToken,
  type Session,
  type Profile,
  type Input,
  type Runtime,
  type Version,
  type VersionProblem,
  profileReceipt, configApplyReceipt,
  type Health,
  type Metrics,
  type MetricSettings,
  type TelemetrySettings,
  type BatchAction,
  type BatchReport,
  type BatchResponse,
} from "./api";
import { defaultToml, readConfig, writeConfig, setProxyType } from "./config";
import {RuntimeStore,useRuntimeRows} from "./runtime-store";
import {LogWorkspace,type LogPreferences} from "./log-workspace";
import {ConfigPage} from "./config-page";
import {
  connectionCounts,
  connectionFilterOptions,
  filterConnections,
  redactDiagnostic,
  type ConnectionFilter,
} from "./operations";
import {
  Badge,
  Button,
  Empty,
  Head,
  Card,
  ConnectionTools,
  Pagination,
  Field,
  Status,
  ProcessStatus,
  Modal,
  ClientRegistry,
  TrafficChart,
  monitorNote,
  sum,
  type Notice,
  type Sample,
} from "./components";
import { ProfileEditor } from "./profile-editor";
import {
  InspectorTabs,
  ProfileProbe,
  ProfileProxyManager,
  type InspectorTab,
} from "./profile-tools";
import {
  ProfileManager,
  BATCH_LIMIT,
  batchLabels,
  profileEndpoint,
  canOperate,
} from "./profile-manager";
import { BackupPanel, AppUpdatePanel } from "./settings-panels";
import {
  TelemetrySourcesPanel,
  ProfileTelemetryPanel,
} from "./telemetry-panels";
import {usePageVisible,sameSnapshot} from "./hooks";
import "./styles.css";
import {electronMarker,useDesktopPreferences} from "./desktop-preferences";

const nav = [
  ["overview", "总览", LayoutDashboard],
  ["profiles", "连接与隧道", Network],
  ["proxies","代理管理",Globe],
  ["config","配置文件",FileText],
  ["versions", "FRP 版本", Box],
  ["logs", "运行日志", Terminal],
  ["settings", "设置 / 关于", Settings],
] as const;
type Page = (typeof nav)[number][0];
type EditorSelection={id?:string;input:Input;focusProxy?:string;revision?:string};
const StableProfileEditor=React.memo(ProfileEditor);
function App() {
  const foreground=usePageVisible();
  const [runtimeStore]=useState(()=>new RuntimeStore());
  const logPrefs=useRef<LogPreferences>({search:"",level:"all",follow:false,paused:false});
  const leaveConfig=useRef<null|(()=>boolean)>(null);
  const refreshSequence=useRef(0),authEpoch=useRef(0),actionLock=useRef(false);
  const metricDraftVersion=useRef(0);
  const refreshFlight=useRef<{controller:AbortController;run:Promise<void>}|null>(null);
  const statusFlight=useRef<AbortController|null>(null);
  // Keep only a non-secret identity when a different client deletes a
  // profile while the raw editor still owns an unsaved draft.
  const [draftAnchor,setDraftAnchor]=useState<Profile|null>(null);
  const noteDraft=useCallback((id:string,name:string,dirty:boolean)=>{
    setDraftAnchor(old=>dirty?(old?.id===id?old:{id,name,enabled:false,auto_start:false,version:""}):old?.id===id?null:old);
  },[]);
  const [selectedProfileId, setSelectedProfileId] = useState("");
  const [inspectorTab, setInspectorTab] = useState<InspectorTab>("overview");
  const [batchSelected, setBatchSelected] = useState<string[]>([]),
    [batchPending, setBatchPending] = useState<BatchAction | null>(null),
    [batchReport, setBatchReport] = useState<BatchReport | null>(null),
    [batchError, setBatchError] = useState("");
  const batchLock = useRef(false);
  const [telemetrySettings, setTelemetrySettings] =
      useState<TelemetrySettings | null>(null),
    [telemetrySettingsError, setTelemetrySettingsError] = useState("");
  const [settingsTab, setSettingsTab] = useState<
    "general" | "monitor" | "security" | "backup" | "about"
  >("general");
  const [serviceMode,setServiceMode]=useState<string|null>(null);
  const [modeError,setModeError]=useState("");
  const [session, setSession] = useState<Session | null>(null),
    [authError, setAuthError] = useState(""),
    [password, setPassword] = useState(""),
    [page, setPage] = useState<Page>("overview"),
    [menu, setMenu] = useState(false),
    [notice, setNotice] = useState<Notice | null>(null),
    [profiles, setProfiles] = useState<Profile[]>([]),
    [installed, setInstalled] = useState<Version[]>([]),
    [catalogLoaded, setCatalogLoaded] = useState(false),
    [catalogError, setCatalogError] = useState(""),
    [catalogLoading,setCatalogLoading]=useState(false),
    [releases, setReleases] = useState<Version[]>([]),
    [metrics, setMetrics] = useState<Metrics | null>(null),
    [health, setHealth] = useState<Health | null>(null),
    [samples, setSamples] = useState<Sample[]>([]),
    [loadError, setLoadError] = useState(""),
    [loading, setLoading] = useState(true),
    [working, setWorking] = useState(""),
    [editor, setEditor] = useState<EditorSelection | null>(null),
    [confirm, setConfirm] = useState<{
      title: string;
      detail: string;
      run: () => Promise<void>;
    } | null>(null),
    [query, setQuery] = useState(""),
    [filter, setFilter] = useState<ConnectionFilter>("all"),
    [connectionPage, setConnectionPage] = useState(0),
    [serverProxyPage,setServerProxyPage]=useState(0),
    [serverProxySearch,setServerProxySearch]=useState(""),
    [releaseError, setReleaseError] = useState(""),
    [releaseSearch,setReleaseSearch]=useState(""),[releasePage,setReleasePage]=useState(0),
    [versionProblems,setVersionProblems]=useState<VersionProblem[]|null>(null),
    [problemBusy,setProblemBusy]=useState(false),[problemError,setProblemError]=useState(""),
    [releaseLoading, setReleaseLoading] = useState(false),
    [releaseRevision,setReleaseRevision]=useState(0),
    [versionStatus, setVersionStatus] = useState<{
      state: string;
      message?: string;
    } | null>(null),
    [metricConfig, setMetricConfig] = useState<MetricSettings>({
      server_url: "",
      username: "",
    }),
    [metricErr, setMetricErr] = useState(""),
    [metricCheck, setMetricCheck] = useState<Metrics | null>(null),
    [metricTesting, setMetricTesting] = useState(false),
    [passwordChange, setPasswordChange] = useState({
      old_password: "",
      new_password: "",
      confirmation: "",
    });
  const uiPreferences=useDesktopPreferences(serviceMode,!!session?.authenticated,()=>resetSession());
  const {theme,effects,metrics_interval_ms:sampling}=uiPreferences.preferences;
  const setTheme=(v:string)=>uiPreferences.change("theme",v);
  const setEffects=(v:string)=>uiPreferences.change("effects",v);
  const setSampling=(v:number)=>uiPreferences.change("metrics_interval_ms",v);
  const [media] = useState(()=>window.matchMedia("(prefers-color-scheme: dark)"));
  const mounted = useRef(true);
  const catalogInFlight = useRef<{
    run: Promise<void>;
    controller:AbortController;
    epoch:number;
  } | null>(null);
  const lastVersionStatus = useRef("");
  const navToggle = useRef<HTMLButtonElement>(null),
    navClose = useRef<HTMLButtonElement>(null);
  useEffect(()=>{
    localStorage.setItem("visualEffects",effects);
    document.documentElement.dataset.effects=(effects==="reduced"||(effects==="auto"&&health?.mode==="desktop"))?"reduced":"full";
  },[effects,health?.mode]);
  const getSession = useCallback(async () => {
    // /health is read-only and public, even when the session has expired.
    // Discover mode independently so an invalid desktop session never looks
    // like an ordinary remote Web login. Mode is presentation only.
    setModeError("");
    void api<Health>("/health").then(h=>{
      if(mounted.current){setServiceMode(h.mode??"web");setModeError("");}
    }).catch(()=>{if(mounted.current)setModeError("无法识别管理服务，请重试连接。");});
    try {
      const s = await api<Session>("/session");
      if (!mounted.current) return;
      setToken(s.csrf_token);
      setSession(s);
      setAuthError("");
    } catch (e) {
      setAuthError(String(e));
    }
  }, []);
  useEffect(() => {
    mounted.current = true;
    void getSession();
    return () => {
      mounted.current = false;
    };
  }, [getSession]);
  useEffect(() => {
    const apply = () =>
      (document.documentElement.dataset.theme =
        theme === "system"
          ? media.matches
            ? "dark"
            : "light"
          : theme);
    apply();
    localStorage.setItem("theme", theme);
    const m = media;
    m.addEventListener("change", apply);
    return () => m.removeEventListener("change", apply);
  }, [theme]);
  useEffect(() => {
    if (notice?.kind !== "success") return;
    const timer = setTimeout(
      () => setNotice((n) => (n === notice ? null : n)),
      4000,
    );
    return () => clearTimeout(timer);
  }, [notice]);
  const resetSession = () => {
    authEpoch.current++;refreshSequence.current++;refreshFlight.current?.controller.abort();statusFlight.current?.abort();catalogInFlight.current?.controller.abort();catalogInFlight.current=null;actionLock.current=false;batchLock.current=false;setWorking("");setBatchPending(null);
    setToken();setSession({authenticated:false,setup_required:false});
    setProfiles([]);runtimeStore.replace([]);setInstalled([]);setCatalogLoaded(false);
    setCatalogError("");setCatalogLoading(false);setHealth(null);lastVersionStatus.current="";setVersionStatus(null);setVersionProblems(null);setProblemError("");setProblemBusy(false);
    setMetrics(null);setSamples([]);logPrefs.current={search:"",level:"all",paused:false,follow:false};
    setTelemetrySettings(null);setTelemetrySettingsError("");
    // Never resurrect plaintext configuration, password fields or stale confirmations
    // from a previous login when a new session starts.
    setEditor(null);setConfirm(null);setPassword("");setPasswordChange({old_password:"",new_password:"",confirmation:""});
    setMetricConfig({server_url:"",username:""});setMetricCheck(null);setNotice(null);
    setSelectedProfileId("");setDraftAnchor(null);setBatchSelected([]);setBatchReport(null);
    setPage("overview");setMenu(false);setLoadError("");setLoading(true);
    setQuery("");setFilter("all");setConnectionPage(0);setServerProxySearch("");setServerProxyPage(0);setReleaseSearch("");setReleasePage(0);
  };
  const unauthorized = (e: unknown) => {
    if (e instanceof ApiError && e.status === 401) { resetSession(); return true; }
    return false;
  };
  const refreshTelemetrySettings = useCallback(async (signal?: AbortSignal) => {
    const epoch=authEpoch.current;
    try {
      const v = await api<TelemetrySettings>(
        "/telemetry/settings",
        "GET",
        undefined,
        signal,
      );
      if (!signal?.aborted&&epoch===authEpoch.current) {
        setTelemetrySettings(v);
        setTelemetrySettingsError("");
      }
    } catch (e) {
      if (!signal?.aborted&&epoch===authEpoch.current) {
        if (!unauthorized(e))
          setTelemetrySettingsError(redactDiagnostic(String(e)));
        throw e;
      }
    }
  }, []);
  useEffect(() => {
    if (!session?.authenticated) {
      setTelemetrySettings(null);
      setTelemetrySettingsError("");
      return;
    }
    if (
      page !== "profiles" &&
      (page !== "settings" || settingsTab !== "monitor")
    )
      return;
    const ctrl = new AbortController();
    void refreshTelemetrySettings(ctrl.signal).catch(() => {});
    return () => ctrl.abort();
  }, [session?.authenticated, page, settingsTab, refreshTelemetrySettings]);
  // The installed-version endpoint verifies cached binaries. Keep it off the 3.5-second process poll.
  const refreshCatalog = useCallback(
    async (signal?: AbortSignal, force = false) => {
      if(signal?.aborted)return;
      const epoch=authEpoch.current,pending=catalogInFlight.current;
      // Ordinary reads share a current flight. A post-mutation/manual refresh
      // cannot wait on an old result: cancel it before requesting a snapshot.
      if(!force&&pending&&pending.epoch===epoch&&!pending.controller.signal.aborted)return pending.run;
      pending?.controller.abort();
      const controller=new AbortController();
      const abort=()=>controller.abort(signal?.reason);
      signal?.addEventListener("abort",abort,{once:true});
      const current=()=>!controller.signal.aborted&&epoch===authEpoch.current;
      setCatalogLoading(true);
      setCatalogError("");
      const run=(async()=>{
        try {
          const [v,h]=await Promise.all([
            api<Version[]>("/versions/installed","GET",undefined,controller.signal),
            api<Health>("/health","GET",undefined,controller.signal),
          ]);
          if(!current())return;
          setInstalled(x=>sameSnapshot(x,v));
          setHealth(old=>sameSnapshot(old,h));setServiceMode(h.mode??"web");
          setCatalogLoaded(true);
        } catch(e) {
          if(current()&&!unauthorized(e)){
            setCatalogLoaded(false);setCatalogError(String(e));
          }
        } finally {
          if(current())setCatalogLoading(false);
          controller.abort();signal?.removeEventListener("abort",abort);
        }
      })();
      const entry={run,controller,epoch};
      catalogInFlight.current=entry;
      await run;
      if(catalogInFlight.current===entry){
        catalogInFlight.current=null;
        if(epoch===authEpoch.current)setCatalogLoading(false);
      }
    }, [],
  );
  const refresh = useCallback(
    async (signal?: AbortSignal) => {
      if(signal?.aborted)return;
      // Polls share an already active read, but an explicit user action always
      // starts a fresh observation (e.g. after committing a profile mutation).
      // Abort superseded reads instead of accumulating obsolete API work.
      const pending=refreshFlight.current;
      if(signal&&pending&&!pending.controller.signal.aborted)return pending.run;
      pending?.controller.abort();
      if(!signal)statusFlight.current?.abort();
      const controller=new AbortController();
      const abort=()=>controller.abort(signal?.reason);
      signal?.addEventListener("abort",abort,{once:true});
      const seq=++refreshSequence.current,epoch=authEpoch.current;
      const current=()=>!controller.signal.aborted&&seq===refreshSequence.current&&epoch===authEpoch.current;
      const run=(async()=>{
        try {
          const [p,r]=await Promise.all([
            api<Profile[]>("/profiles","GET",undefined,controller.signal),
            api<Runtime[]>("/runtime","GET",undefined,controller.signal),
          ]);
          if(!current())return;
          setProfiles(old=>sameSnapshot(old,p));
          runtimeStore.replace(r);
          setLoadError("");
          // Status refresh is independently single-flight: a slow optional
          // install observation must not hold process-state polling hostage.
          if(!signal||!statusFlight.current||statusFlight.current.signal.aborted){
            statusFlight.current?.abort();
            const statusController=new AbortController();
            statusFlight.current=statusController;
            const abortStatus=()=>statusController.abort(signal?.reason);
            signal?.addEventListener("abort",abortStatus,{once:true});
            void api<{state:string;message?:string}>("/versions/status","GET",undefined,statusController.signal)
              .then(x=>{
                if(statusController.signal.aborted||statusFlight.current!==statusController||epoch!==authEpoch.current)return;
                const key=x.state+":"+(x.message??"");
                const changed=lastVersionStatus.current!==key;
                lastVersionStatus.current=key;
                if(changed&&x.state==="ready")void refreshCatalog(signal,true);
                setVersionStatus(old=>sameSnapshot(old,x));
              }).catch(()=>{}).finally(()=>{
                signal?.removeEventListener("abort",abortStatus);
                if(statusFlight.current===statusController)statusFlight.current=null;
              });
          }
        } catch(e) {
          if(current()&&!unauthorized(e))setLoadError(String(e));
        } finally {
          if(current())setLoading(false);
          controller.abort(); // cancel any remaining member of a rejected Promise.all
          signal?.removeEventListener("abort",abort);
        }
      })();
      const entry={controller,run};
      refreshFlight.current=entry;
      await run;
      if(refreshFlight.current===entry)refreshFlight.current=null;
    },
    [refreshCatalog],
  );
  useEffect(() => {
    if (!session?.authenticated) {
      lastVersionStatus.current = "";
      setCatalogLoaded(false);
      setInstalled([]);
      setReleases([]);
      setReleaseError("");
      setHealth(null);
      setCatalogError("");
      return;
    }
    if(!foreground)return;
    const ctrl = new AbortController();
    let timer: ReturnType<typeof setTimeout>;
    const run = async () => {
      await refresh(ctrl.signal);
      if (!ctrl.signal.aborted) timer = setTimeout(run, 3500);
    };
    if(!catalogLoaded)void refreshCatalog(ctrl.signal);
    void run();
    return () => {
      ctrl.abort();
      clearTimeout(timer);
    };
  }, [session?.authenticated, foreground, refresh, refreshCatalog]);
  useEffect(() => {
    if (!session?.authenticated || page !== "overview" || !foreground) return;
    const ctrl = new AbortController();
    let timer: ReturnType<typeof setTimeout>;
    const run = async () => {
      try {
        const m = await api<Metrics>("/metrics", "GET", undefined, ctrl.signal);
        if (ctrl.signal.aborted) return;
        setMetrics(old=>sameSnapshot(old,m));
        const a = sum(m, "traffic_in_bytes"),
          b = sum(m, "traffic_out_bytes");
        if (a !== null && b !== null && m.sampled_at) {
          const t = new Date(
            typeof m.sampled_at === "number" && m.sampled_at < 1e11
              ? m.sampled_at * 1000
              : m.sampled_at,
          ).valueOf();
          if (Number.isFinite(t))
            setSamples((s) =>
              s.at(-1)?.t === t
                ? s
                : [...s.slice(-59), { t, input: a, output: b }],
            );
        } else setSamples(old=>old.length?[]:old);
      } catch (e) {
        if (!ctrl.signal.aborted) {
          setMetrics(null);
          setSamples([]);
          unauthorized(e);
        }
      }
      if (!ctrl.signal.aborted) timer = setTimeout(run, sampling);
    };
    void run();
    return () => {
      ctrl.abort();
      clearTimeout(timer);
    };
  }, [session?.authenticated, page, sampling,foreground]);
  useEffect(() => {
    if (page === "versions" && session?.authenticated) {
      const ctrl = new AbortController();
      setReleaseLoading(true);
      setReleaseError("");
      void refreshCatalog(ctrl.signal);
      api<Version[]>("/versions/releases", "GET", undefined, ctrl.signal)
        .then((v) => {
          if(ctrl.signal.aborted)return;
          setReleases(v);
          setReleaseError("");
        })
        .catch((e) => {
          if (!ctrl.signal.aborted) setReleaseError(String(e));
        })
        .finally(() => {
          if (!ctrl.signal.aborted) setReleaseLoading(false);
        });
      return () => ctrl.abort();
    }
  }, [page, session?.authenticated, refreshCatalog,releaseRevision]);
  useEffect(() => {
    if (page === "settings" && session?.authenticated) {
      const ctrl = new AbortController();
      const draftVersion=metricDraftVersion.current;
      api<MetricSettings | null>(
        "/metrics/settings",
        "GET",
        undefined,
        ctrl.signal,
      )
        .then((v) => {if(ctrl.signal.aborted||draftVersion!==metricDraftVersion.current)return;
          setMetricConfig({
            server_url: v?.server_url ?? "",
            username: v?.username ?? "",
            has_password: v?.has_password ?? false,
            password: undefined,
          });
        })
        .catch((e) => {
          if (!ctrl.signal.aborted) setMetricErr(String(e));
        });
      return () => ctrl.abort();
    }
  }, [page, session?.authenticated]);
  useEffect(() => {
    localStorage.setItem("metricsInterval", String(sampling));
  }, [sampling]);
  useEffect(() => {
    if (!menu) return;
    navClose.current?.focus();
    const m = window.matchMedia("(max-width:760px)");
    const close = () => {
      setMenu(false);
      requestAnimationFrame(() => navToggle.current?.focus());
    };
    const key = (e: KeyboardEvent) => {
      if (e.key === "Escape" && !e.isComposing && e.keyCode!==229) {
        e.preventDefault();
        close();
      }
    };
    const changed = (e: MediaQueryListEvent) => {
      if (!e.matches) setMenu(false);
    };
    document.addEventListener("keydown", key);
    m.addEventListener("change", changed);
    return () => {
      document.removeEventListener("keydown", key);
      m.removeEventListener("change", changed);
    };
  }, [menu]);
  useEffect(() => {
    setConnectionPage(0);
  }, [query, filter, page]);
  useEffect(() => {
    setSelectedProfileId(current=>profiles.some(p=>p.id===current)||(page==="config"&&draftAnchor?.id===current)?current:profiles[0]?.id??"");
  }, [profiles,page,draftAnchor]);
  useEffect(() => {
    const ids = new Set(profiles.map((p) => p.id));
    setBatchSelected((old) => {
      const next = old.filter((id) => ids.has(id));
      return next.length === old.length ? old : next;
    });
  }, [profiles]);
  useEffect(() => {
    if (!session?.authenticated) {
      setBatchSelected([]);
      setBatchReport(null);
      setBatchError("");
    }
  }, [session?.authenticated]);
  async function scanVersionProblems(){
    const epoch=authEpoch.current;
    setProblemBusy(true);setProblemError("");
    try{const v=await api<VersionProblem[]>("/versions/problems");if(epoch===authEpoch.current)setVersionProblems(v)}
    catch(e){if(epoch===authEpoch.current&&!unauthorized(e))setProblemError(redactDiagnostic(String(e)))}
    finally{if(epoch===authEpoch.current)setProblemBusy(false)}
  }
  async function runBatch(operation: BatchAction) {
    if (batchLock.current || actionLock.current || working) return;
    const ids = batchSelected
      .filter((id) => profiles.some((p) => p.id === id))
      .slice(0, BATCH_LIMIT);
    if (!ids.length) return;
    batchLock.current = true;const epoch=authEpoch.current;
    setBatchPending(operation);
    setWorking("batch-" + operation);
    setBatchReport(null);
    setBatchError("");
    setNotice(null);
    try {
      const response = await api<BatchResponse>("/profiles/batch", "POST", {
        action: operation,
        ids,
      });
      if(epoch!==authEpoch.current)return;
      setBatchReport({ response, requested: ids, finishedAt: Date.now() });
      void refresh();
    } catch (e) {
      if(epoch!==authEpoch.current)return;
      if (!unauthorized(e))
        setBatchError(
          "批量" +
            batchLabels[operation] +
            "未完成：" +
            redactDiagnostic(String(e)),
        );
      if(epoch===authEpoch.current)void refresh();
    } finally {
      if(epoch===authEpoch.current){batchLock.current = false;setBatchPending(null);setWorking("");}
    }
  }
  async function action(
    key: string,
    fn: () => Promise<unknown>,
    message = "操作成功",
  ) {
    if(actionLock.current||batchLock.current)return;
    actionLock.current=true;const epoch=authEpoch.current;
    setWorking(key);
    setNotice(null);
    try {
      await fn();
      if (key !== "logout") {if(epoch!==authEpoch.current)return;void refresh();}
      if (key === "delete") void refreshTelemetrySettings().catch(() => {});
      if (["latest", "install","bundled", "remove","quarantine"].includes(key))
        void refreshCatalog(undefined, true);
      if(epoch===authEpoch.current)setNotice({ kind: "success", text: message });
    } catch (e) {
      if (epoch===authEpoch.current&&!unauthorized(e)) setNotice({ kind: "error", text: String(e) });
    } finally {
      if(epoch===authEpoch.current){actionLock.current=false;setWorking("");}
    }
  }
  const coreDownloading=versionStatus?.state==="downloading";
  async function installCore(version:string,expectedDigest?:string){
    return api<Version>("/versions/install","POST",{version},undefined,undefined,(body)=>{
      if(!body||typeof body!=="object")return false;
      const v=body as Version;
      return typeof v.version==="string"&&/^\d+\.\d+\.\d+$/.test(v.version)&&
        (version==="latest"||v.version===version)&&typeof v.sha256==="string"&&/^[0-9a-f]{64}$/.test(v.sha256)&&
        (!expectedDigest||v.sha256===expectedDigest)&&typeof v.installed_at==="number"&&Number.isSafeInteger(v.installed_at)&&v.installed_at>=0;
    });
  }
  async function login(e: React.FormEvent) {
    e.preventDefault();
    setAuthError("");
    setWorking("login");
    try {
      await api("/login", "POST", { password });
      setPassword("");
      await getSession();
    } catch (e) {
      setAuthError(String(e));
    } finally {
      setWorking("");
    }
  }
  function create() {
    setMenu(false);
    setEditor({
      input: {
        name: "",
        enabled: true,
        auto_start: false,
        version: installed[0]?.version ?? "latest",
        config_toml: defaultToml,
      },
    });
  }
  function publishSavedProfile(row:Profile,epoch:number) {
    if(epoch!==authEpoch.current)return;
    const {config_toml:_,...summary}=row;
    // Ignore a pre-commit response that is already in flight.
    refreshSequence.current++;
    setProfiles(old=>old.some(p=>p.id===summary.id)?old.map(p=>p.id===summary.id?summary:p):[...old,summary]);
  }
  async function applyProfile(id:string,input:Input,revision?:string){
    if(!revision)throw Error("配置版本未知，请关闭编辑器，刷新后重新编辑。");
    const active=runtimeStore.get(id)?.state==="running";
    if(!active){const epoch=authEpoch.current;const row=await api<Profile>("/profiles/"+enc(id),"PATCH",input,undefined,revision,body=>profileReceipt(body,id));publishSavedProfile(row,epoch);return "连接配置已保存"}
    if(!window.confirm("客户端正在运行。应用配置需先验证，然后停止并重启客户端，现有连接将短暂中断。继续？"))throw Error("已取消应用配置");
    const epoch=authEpoch.current;
    const result=await api<{ok:boolean;saved:boolean;restarted:boolean;error?:string}>("/profiles/"+enc(id)+"/config-apply","POST",{profile:input,restart:true},undefined,revision,configApplyReceipt);
    if(result.saved&&epoch===authEpoch.current)refreshSequence.current++;
    if(!result.saved)throw Error(result.error??"配置未保存");
    return result.ok? "连接配置已保存"+(result.restarted?"；客户端已重新启动":""):"配置已保存，但客户端后续操作失败："+redactDiagnostic(result.error??"请检查状态");
  }
  async function edit(p: Profile, proxyName?:string, addType?:string) {
    const epoch=authEpoch.current;
    await action(
      "edit-" + p.id,
      async () => {
        const row = await api<Profile>("/profiles/" + enc(p.id),"GET",undefined,undefined,undefined,body=>profileReceipt(body,p.id));
        if(epoch!==authEpoch.current)return;
        let configToml=row.config_toml??"";
        if(addType){const c=readConfig(configToml); c.proxies??=[];let n=c.proxies.length+1;while(c.proxies.some((q:any)=>q.name==="proxy-"+n))n++;const proxy={name:"proxy-"+n,type:"",localIP:"127.0.0.1",localPort:8080};setProxyType(proxy,addType);c.proxies.push(proxy);if(Array.isArray(c.start)&&c.start.length)c.start=[...c.start.filter((q:any)=>q!=="__frp_pilot_no_proxy__"),proxy.name];proxyName=proxy.name;configToml=writeConfig(c)}
        setEditor({
          id: p.id,focusProxy:proxyName,revision:row.revision,
          input: {
            name: row.name,
            enabled: row.enabled,
            auto_start: row.auto_start,
            version: row.version,
            config_toml: configToml,
          },
        });
      },
      "已载入连接配置",
    );
  }
  const command = (p: Profile, cmd: string) =>
    action(
      cmd + p.id,
      async () => {const epoch=authEpoch.current;const result=await api<Runtime>("/profiles/" + enc(p.id) + "/" + cmd, "POST");
        if(epoch===authEpoch.current && result?.profile_id===p.id){refreshSequence.current++;runtimeStore.publish(result);}
      },
      {
        start: "已提交启动请求；以进程状态为准",
        stop: "已停止请求",
        restart: "已提交重启请求",
      }[cmd] ?? "操作成功",
    );
  const selectedExisting=profiles.find(p=>p.id===selectedProfileId);
  const orphaned=page==="config"&&!selectedExisting&&draftAnchor?.id===selectedProfileId?draftAnchor:null;
  const workspaceProfile=selectedExisting??orphaned??profiles[0];
  const runtime=useRuntimeRows(runtimeStore,page==="profiles"||page==="overview"?"all":page==="config"||page==="proxies"?"one":"none",workspaceProfile?.id??"");
  const runtimeIndex=useMemo(()=>new Map(runtime.map(r=>[r.profile_id,r])),[runtime]);
  const rt=(p:Profile)=>runtimeIndex.get(p.id);
  const metricAvailable = metrics?.source === "frps_prometheus";
  const running = runtime.filter((r) => r.process_ready).length;
  const activeProcesses = runtime.filter((r) =>
    ["running", "starting", "stopping"].includes(r.state),
  ).length;
  const counts = useMemo(()=>connectionCounts(profiles,runtime),[profiles,runtime]);
  const filteredProfiles = useMemo(()=>filterConnections(profiles,runtime,query,filter),[profiles,runtime,query,filter]);
  const serverRows=useMemo(()=>{const q=serverProxySearch.trim().toLowerCase();return (metrics?.proxies??[]).filter(p=>!q||p.name.toLowerCase().includes(q)||(p.status??"").toLowerCase().includes(q))},[metrics,serverProxySearch]);
  const safeServerPage=Math.min(serverProxyPage,Math.max(0,Math.ceil(serverRows.length/12)-1));
  const filteredReleases=useMemo(()=>releases.filter(v=>v.version.includes(releaseSearch.trim())),[releases,releaseSearch]);
  const safeReleasePage=Math.min(releasePage,Math.max(0,Math.ceil(filteredReleases.length/16)-1));
  const bundledCore=health?.bundled_core;
  const sameBundleVersion=installed.find(v=>v.version===bundledCore?.version);
  const bundleInstalled=!!bundledCore&&!!sameBundleVersion&&sameBundleVersion.sha256===bundledCore.sha256;
  const bundleConflict=!!sameBundleVersion&&!bundleInstalled;
  const pageSize = 12;
  const safePage = Math.min(
    connectionPage,
    Math.max(0, Math.ceil(filteredProfiles.length / pageSize) - 1),
  );
  const visibleProfiles=useMemo(()=>filteredProfiles.slice(safePage*pageSize,(safePage+1)*pageSize),[filteredProfiles,safePage]);
  const [profileRevision,setProfileRevision]=useState(0);
  const selectedProfile=workspaceProfile;
  const detailOutsidePage=!!selectedProfile&&!visibleProfiles.some(p=>p.id===selectedProfile.id);
  const profileOptions=useMemo(()=>profiles.map(p=><option key={p.id} value={p.id}>{p.name}</option>),[profiles]);
  // Stable editor props prevent dashboard status changes from re-rendering a
  // large controlled editor. Save still uses the latest lifecycle functions
  // and the editor's own revision/selection; do not capture stale runtime.
  const saveEditorRef=useRef(async(_selection:EditorSelection,_v:Input)=>{});
  saveEditorRef.current=async(selection,v)=>{
    const epoch=authEpoch.current;
    let outcome:string;
    if(selection.id)outcome=await applyProfile(selection.id,v,selection.revision);
    else{const row=await api<Profile>("/profiles","POST",v,undefined,undefined,body=>profileReceipt(body));publishSavedProfile(row,epoch);outcome="连接配置已保存";}
    if(epoch!==authEpoch.current)return;
    void refresh();
    setProfileRevision(x=>x+1);
    setNotice({kind:outcome.includes("失败")?"error":"success",text:outcome});
  };
  const closeEditor=useCallback(()=>setEditor(current=>current===editor?null:current),[editor]);
  const saveEditor=useCallback(async(v:Input)=>{
    if(editor)await saveEditorRef.current(editor,v);
  },[editor]);
  const verifyMetrics = async () => {
    setMetricTesting(true);
    setMetricCheck(null);
    setMetricErr("");
    try {
      const m = await api<Metrics>("/metrics");
      setMetricCheck(m);
    } catch (e) {
      setMetricErr(String(e));
    } finally {
      setMetricTesting(false);
    }
  };
  // V1 starts each new workspace at the heading. Never reset scroll for
  // process polling, filtering, or switching the profile within a page.
  React.useLayoutEffect(()=>{window.scrollTo(0,0)},[page]);
  function chooseProfile(id:string) {
    if(id!==workspaceProfile?.id && page==="config" && leaveConfig.current && !leaveConfig.current())return false;
    setSelectedProfileId(id);return true;
  }
  function go(p: Page) {
    if(page==="config" && page!==p && leaveConfig.current && !leaveConfig.current())return;
    setPage(p);
    setMenu(false);
    setNotice(null);
  }
  // The initial authenticated dashboard can render before the slower core
  // catalog finishes. Native exports must not accidentally use the Web
  // download route while the health snapshot is still waiting. The Electron
  // marker is only a temporary presentation hint, never an authorization.
  const desktopMode=serviceMode==="desktop"||health?.mode==="desktop"||(serviceMode===null&&electronMarker);
  // Presentation only. The desktop main process owns all policy decisions;
  // spoofing this token in a normal browser grants no native capabilities.
  const electronExperiment=desktopMode && electronMarker;
  if (!session?.authenticated)
    return (
      <div
        style={{
          minHeight: "100vh",
          display: "grid",
          placeItems: "center",
          padding: 20,
        }}
      >
        <div
          className="card"
          style={{ maxWidth: 420, width: "100%", padding: 30 }}
        >
          <div className="brand" style={{ marginBottom: 18, padding: 0 }}>
            <span className="brand-icon">
              <Network />
            </span>
            <div>
              <strong>FRP Pilot</strong>
              <small>安全连接管理</small>
            </div>
          </div>
          <h1 style={{ fontSize: 25 }}>
            {session&&serviceMode ? (desktopMode?"重新连接本机服务":"登录管理中心") : "正在连接服务"}
          </h1>
          <p className="muted" style={{ margin: "7px 0 20px" }}>
            {session&&serviceMode
              ? desktopMode
                ? "桌面管理会话已锁定或失效。点击重新连接，由本机程序安全建立会话，无需输入 Web 管理密码。不会停止已有 FRP 连接。"
                : "使用管理服务的私有凭据登录。首次使用请查阅部署文档。"
              : "请稍候，正在验证会话状态和服务类型。"}
          </p>
          {(authError||(!serviceMode&&modeError)) && (
            <div className="banner error" role="alert">
              {authError||modeError}
            </div>
          )}
          {session&&serviceMode==="desktop" ? (
            <a className="btn primary" href="./__native/reconnect">重新连接本机服务 <ChevronRight size={16}/></a>
          ) : session&&serviceMode ? (
            <form onSubmit={login}>
              <Field label="管理员密码">
                <input
                  type="password"
                  value={password}
                  onChange={(e) => setPassword(e.target.value)}
                  autoComplete="current-password"
                  required
                />
              </Field>
              <div style={{ marginTop: 18 }}>
                <Button kind="primary" type="submit" disabled={!!working}>
                  登录 <ChevronRight size={16} />
                </Button>
              </div>
            </form>
          ) : (
            <Button onClick={() => void getSession()}>重试连接</Button>
          )}
        </div>
      </div>
    );
  return (
    <div className="shell">
      <aside className={"sidebar " + (menu ? "open" : "")}>
        <div className="brand">
          <span className="brand-icon">
            <Network size={23} />
          </span>
          <div>
            <strong>FRP Pilot</strong>
            <small>网络连接管理器</small>
          </div>
          <button
            ref={navClose}
            className="icon-btn menu-toggle"
            aria-label="关闭菜单"
            onClick={() => {
              setMenu(false);
              requestAnimationFrame(() => navToggle.current?.focus());
            }}
          >
            <X size={16} />
          </button>
        </div>
        {(profiles.length > 0 || orphaned) && (
          <div className="sidebar-profile">
            <label htmlFor="quick-profile">快速定位配置</label>
            <select
              id="quick-profile"
              value={workspaceProfile?.id ?? ""}
              onChange={(e) => {
                const target = e.target.value;
                if (!target) return;
                if(!chooseProfile(target))return;
                if(page!=="overview"&&page!=="proxies"&&page!=="config"&&page!=="logs"){setQuery(target);setFilter("all");}
                setInspectorTab("overview");
                if(page!=="overview"&&page!=="proxies"&&page!=="config"&&page!=="logs")go("profiles");
              }}
            >
              <option value="">选择配置</option>
              {orphaned&&<option value={orphaned.id} disabled>{orphaned.name}（已删除）</option>}
              {profileOptions}
            </select>
          </div>
        )}
        <div className="sidebar-shortcuts"><Button onClick={create}><Plus size={14}/>快速新建配置</Button>{health?.mode==="desktop"&&<a href="./__native/startup" className="btn"><Settings size={14}/>启动设置</a>}</div>
        <div>
          <div className="nav-label">管理</div>
          <nav id="main-navigation" className="nav" aria-label="主导航">
            {nav.map(([id, name, Icon]) => (
              <button
                key={id}
                className={page === id ? "current" : ""}
                aria-current={page === id ? "page" : undefined}
                onClick={() => go(id)}
              >
                <Icon size={18} />
                {name}
              </button>
            ))}
          </nav>
        </div>
        <div className="sidebar-foot">
          <div className="foot-row">
            <span
              className="line"
              style={{ gap: 5, fontSize: 11, fontWeight: 650 }}
            >
              <span className="dot" style={{ color: "var(--good)" }} />
              管理会话
            </span>
            <span className="muted small">v{health?.version ?? "—"}</span>
          </div>
          <p className="small muted">
            {health?.platform ?? "—"} · {health?.arch ?? "—"}
          </p>
        </div>
      </aside>
      <main className="main" inert={menu}>
        <header className="topbar">
          <div className="breadcrumb">
            <button
              ref={navToggle}
              className="icon-btn menu-toggle"
              aria-label="打开菜单"
              aria-expanded={menu}
              aria-controls="main-navigation"
              onClick={() => setMenu(!menu)}
            >
              <Menu size={18} />
            </button>
            <span>FRP Pilot</span>
            <ChevronRight size={13} />
            <strong>{nav.find((n) => n[0] === page)?.[1]}</strong>
          </div>
          <div className="top-actions">
            <Badge kind={loadError ? "danger" : loading ? "warn" : "good"}>
              {loadError ? "状态更新失败" : loading ? "同步中" : "服务已连接"}
            </Badge>
            <div className="control-dock" role="group" aria-label="工作区操作">
              <button
                className="icon-btn"
                aria-label="刷新状态"
                disabled={!!working}
                onClick={() => {
                  void refresh();
                  void refreshCatalog(undefined, true);
                }}
              >
                <RefreshCw size={17} />
              </button>
              <button
                className="icon-btn"
                aria-label="切换明暗主题"
                disabled={uiPreferences.disabled}
                onClick={() =>
                  setTheme(
                    document.documentElement.dataset.theme === "dark"
                      ? "light"
                      : "dark",
                  )
                }
              >
                {document.documentElement.dataset.theme === "dark" ? (
                  <Sun size={17} />
                ) : (
                  <Moon size={17} />
                )}
              </button>
              <button
                className="icon-btn"
                aria-label={desktopMode?"锁定界面":"退出登录"}
                title={desktopMode?"锁定界面（保留后台连接）":"退出登录"}
                disabled={!!working}
                onClick={() => {
                  // Explicit lock/logout may discard only after warning. A
                  // session that expires must still immediately clear secrets.
                  if(page==="config"&&draftAnchor&&!window.confirm(
                    "锁定或退出将清除当前未保存的配置草稿。已提交的保存可能继续完成，重新连接后请核对。继续？"
                  ))return;
                  void action(
                    "logout",
                    async () => {
                      await api("/logout", "POST");
                      resetSession();
                    },
                    desktopMode?"界面已锁定":"已退出登录",
                  );
                }}
              >
                {desktopMode?<LockKeyhole size={16}/>:<LogOut size={16}/>}
              </button>
            </div>
          </div>
        </header>
        {(loadError || notice) && (
          <div
            className={
              (loadError ? "banner" : "notice-toast banner") +
              " " +
              (loadError ? "error" : notice?.kind)
            }
            role={loadError || notice?.kind === "error" ? "alert" : "status"}
          >
            <CircleAlert size={18} />
            {loadError || notice?.text}
            {!loadError && (
              <button aria-label="关闭通知" onClick={() => setNotice(null)}>
                <X size={15} />
              </button>
            )}
          </div>
        )}
        {page === "overview" && (
          <>
            <Head
              title="连接总览"
              detail="客户端、服务器流量与代理注册信息集中管理。"
              action={
                <Button kind="primary" onClick={create}>
                  <Plus size={17} />
                  新建连接
                </Button>
              }
            />
            {workspaceProfile && <section className="connection-hero" aria-label="当前连接">
              <div className="connection-hero-main">
                <span className="connection-hero-label">当前连接</span>
                <h2 className="connection-hero-title">{workspaceProfile.name}</h2>
                <div className="connection-hero-meta">
                  <span className="mono">{profileEndpoint(workspaceProfile)}</span>
                  <ProcessStatus state={rt(workspaceProfile)?.state}/><Status runtime={rt(workspaceProfile)}/>
                </div>
              </div>
              <div className="connection-hero-actions actions">
                <Button kind="primary" disabled={!!working||loading||!!loadError||!canOperate(workspaceProfile,rt(workspaceProfile),"start")} onClick={()=>void command(workspaceProfile,"start")}><Play size={16}/>启动连接</Button>
                <Button disabled={!!working||loading||!!loadError||!canOperate(workspaceProfile,rt(workspaceProfile),"stop")} onClick={()=>void command(workspaceProfile,"stop")}><Square size={16}/>停止连接</Button>
              </div>
            </section>}
            <div className="overview-grid">
              <section className="card usage-card">
                <div className="card-top">
                  <div>
                    <h2 className="section-heading">
                      <span className="section-symbol">
                        <Activity size={16} />
                      </span>{" "}
                      流量趋势
                    </h2>
                    <p className="small muted">
                      {metricAvailable && metrics?.sampled_at
                        ? "最新采样 · " + date(metrics.sampled_at)
                        : "等待有效服务器统计"}
                    </p>
                  </div>
                  <Badge kind={metricAvailable ? "good" : "neutral"}>
                    {metricAvailable
                      ? "服务器数据"
                      : metrics?.source === "unconfigured"
                        ? "未配置监控"
                        : "统计不可用"}
                  </Badge>
                </div>
                <div className="usage-metrics">
                  <div className="usage-metric">
                    <span className="metric-label">
                      <ArrowDown size={14} /> 服务器入站累计
                    </span>
                    <strong>{size(sum(metrics, "traffic_in_bytes"))}</strong>
                  </div>
                  <div className="usage-metric">
                    <span className="metric-label">
                      <ArrowUp size={14} /> 服务器出站累计
                    </span>
                    <strong>{size(sum(metrics, "traffic_out_bytes"))}</strong>
                  </div>
                </div>
                <div className="chart-region">
                  <TrafficChart samples={samples} />
                </div>
                <p className="chart-caption">
                  <Info
                    size={12}
                    style={{ verticalAlign: "-2px", marginRight: 4 }}
                  />
                  {metrics?.warning
                    ? monitorNote(metrics.warning)
                    : "FRPS 累计读数，可能随重启归零。未接入数据保持 —。"}
                </p>
              </section>
              <section className="card health-card">
                <div className="health-context">
                  <div>
                    <h2 className="section-heading">
                      <span className="section-symbol green">
                        <Gauge size={16} />
                      </span>{" "}
                      连接状态
                    </h2>
                    <p className="small muted">本地客户端</p>
                  </div>
                  <Badge kind={running ? "good" : "neutral"}>
                    {running ? "已登录" : "尚未登录"}
                  </Badge>
                </div>
                <div className="health-gauge">
                  <div
                    className="gauge-ring"
                    role="img"
                    aria-label={
                      running + " / " + profiles.length + " 个客户端已登录"
                    }
                    style={
                      {
                        "--ratio": profiles.length
                          ? Math.min(100, (running / profiles.length) * 100) +
                            "%"
                          : "0%",
                      } as React.CSSProperties
                    }
                  >
                    <span>{loading ? "—" : running}</span>
                  </div>
                  <div>
                    <strong>
                      {running} / {profiles.length} 个客户端已登录
                    </strong>
                    <p>登录成功不等于实际转发。</p>
                  </div>
                </div>
                <div className="health-kpis">
                  <div>
                    <span>配置总数</span>
                    <strong>{loading ? "—" : profiles.length}</strong>
                  </div>
                  <div>
                    <span>客户端进程</span>
                    <strong>{loading ? "—" : activeProcesses}</strong>
                  </div>
                  <div>
                    <span>已安装核心</span>
                    <strong>{catalogLoaded ? installed.length : "—"}</strong>
                  </div>
                  <div>
                    <span>服务器活动连接</span>
                    <strong>
                      {sum(metrics, "current_connections") ?? "—"}
                    </strong>
                  </div>
                </div>
                <div className="health-tail info-list">
                  <div className="info-row">
                    <span className="muted">管理服务</span>
                    <strong>
                      {health?.version ?? "—"} · {health?.platform ?? "—"} /{" "}
                      {health?.arch ?? "—"}
                    </strong>
                  </div>
                  <Button kind="ghost" onClick={() => go("profiles")}>
                    管理连接 <ChevronRight size={14} />
                  </Button>
                </div>
              </section>
            </div>
            <div className="overview-tables">
              <Card
                title="客户端连接"
                subtitle="进程和登录分别显示。"
                action={
                  <Button kind="ghost" onClick={() => go("profiles")}>
                    全部连接 <ChevronRight size={14} />
                  </Button>
                }
              >
                <ConnectionTools
                  query={query}
                  setQuery={setQuery}
                  state={filter}
                  setState={setFilter}
                  counts={counts}
                  total={filteredProfiles.length}
                />
                {visibleProfiles.length ? (
                  <div className="table-wrap">
                    <table className="table">
                      <thead>
                        <tr>
                          <th>名称</th>
                          <th>版本</th>
                          <th>进程状态</th>
                          <th>登录状态</th>
                          <th>PID</th>
                        </tr>
                      </thead>
                      <tbody>
                        {visibleProfiles.map((p) => (
                          <tr key={p.id}>
                            <td>
                              <span className="table-name">
                                <Network size={14} />
                                {p.name}
                              </span>
                            </td>
                            <td>{p.version}</td>
                            <td>
                              <ProcessStatus state={rt(p)?.state} />
                            </td>
                            <td>
                              <Status runtime={rt(p)} />
                            </td>
                            <td>{rt(p)?.pid ?? "—"}</td>
                          </tr>
                        ))}
                      </tbody>
                    </table>
                  </div>
                ) : (
                  <Empty
                    title={profiles.length ? "没有匹配的连接" : "尚未创建连接"}
                    detail={
                      profiles.length
                        ? "请调整搜索关键词或状态筛选。"
                        : "添加配置后可启动客户端并查看日志。"
                    }
                    action={
                      !profiles.length ? (
                        <Button onClick={create}>
                          <Plus size={15} />
                          创建连接
                        </Button>
                      ) : undefined
                    }
                  />
                )}
                <Pagination
                  page={safePage}
                  total={filteredProfiles.length}
                  limit={pageSize}
                  onPage={setConnectionPage}
                />
              </Card>
              <Card
                title="服务器代理信息"
                subtitle="FRPS 全局统计，与本地配置独立。"
              >
                {metrics?.proxies?.length ? (
                  <>
                  {metrics.proxies.length>12&&<Field label="筛选服务器代理"><input type="search" value={serverProxySearch} onChange={e=>{setServerProxySearch(e.target.value);setServerProxyPage(0)}} placeholder="名称或状态"/></Field>}
                  <div className="table-wrap">
                    <table className="table">
                      <thead>
                        <tr>
                          <th>代理名称</th>
                          <th>状态</th>
                          <th>入站</th>
                          <th>出站</th>
                          <th>活动连接</th>
                        </tr>
                      </thead>
                      <tbody>
                        {serverRows.slice(safeServerPage*12,(safeServerPage+1)*12).map((p, i) => (
                          <tr key={p.name + i}>
                            <td>
                              <span className="table-name">
                                <Globe size={14} />
                                {p.name}
                              </span>
                            </td>
                            <td>
                              {p.status ? (
                                <Badge
                                  kind={
                                    ["online", "running"].includes(
                                      p.status.toLowerCase(),
                                    )
                                      ? "good"
                                      : "neutral"
                                  }
                                >
                                  {p.status === "online" ? "在线" : p.status}
                                </Badge>
                              ) : (
                                "—"
                              )}
                            </td>
                            <td>{size(p.traffic_in_bytes)}</td>
                            <td>{size(p.traffic_out_bytes)}</td>
                            <td>{p.current_connections ?? "—"}</td>
                          </tr>
                        ))}
                      </tbody>
                    </table>
                  </div>
                  {!serverRows.length&&<p className="small muted">没有匹配的服务器代理。</p>}
                  <Pagination label="服务器代理分页" page={safeServerPage} total={serverRows.length} limit={12} onPage={setServerProxyPage}/>
                  </>
                ) : (
                  <Empty
                    icon={Globe}
                    title="无服务器代理读数"
                    detail="在设置中连接已启用 Dashboard API 的 FRPS。"
                    action={
                      <Button
                        kind="ghost"
                        onClick={() => {
                          setSettingsTab("monitor");
                          go("settings");
                        }}
                      >
                        设置监控
                      </Button>
                    }
                  />
                )}
              </Card>
            </div>
          </>
        )}
        {page === "profiles" && (
          <>
            <Head
              title="连接与隧道"
              detail="管理每组独立客户端、运行状态以及 TOML 代理配置。"
              action={
                <Button kind="primary" onClick={create}>
                  <Plus size={17} />
                  新建连接
                </Button>
              }
            />
            <Card
              title="多配置管理"
              subtitle="所有配置的服务器、核心、代理和真实运行状态；可选择多项统一操作。"
            >
              <div className="summary-grid">
                {connectionFilterOptions
                  .filter(([k]) => k !== "all")
                  .map(([key, label]) => (
                    <button
                      type="button"
                      key={key}
                      className={
                        "summary-tile " + (filter === key ? "selected" : "")
                      }
                      aria-pressed={filter === key}
                      onClick={() => setFilter(filter === key ? "all" : key)}
                    >
                      <strong>{counts[key]}</strong>
                      <span>{label}</span>
                    </button>
                  ))}
              </div>
              <ConnectionTools
                query={query}
                setQuery={setQuery}
                state={filter}
                setState={setFilter}
                counts={counts}
                total={filteredProfiles.length}
              />
              <ProfileManager
                allProfiles={profiles}
                visibleProfiles={visibleProfiles}
                runtime={runtime}
                focusId={selectedProfile?.id}
                selectedIds={batchSelected}
                onSelect={(ids) => setBatchSelected(ids.slice(0, BATCH_LIMIT))}
                onFocus={setSelectedProfileId}
                onCommand={(p, operation) => void command(p, operation)}
                onBatch={(operation) => void runBatch(operation)}
                onCreate={create}
                busy={!!working}
                pending={batchPending}
                report={batchReport}
                requestError={batchError}
                onClearReport={() => {
                  setBatchReport(null);
                  setBatchError("");
                }}
                filteredCount={filteredProfiles.length}
              />
              <Pagination
                page={safePage}
                total={filteredProfiles.length}
                limit={pageSize}
                onPage={setConnectionPage}
              />
            </Card>
            <div className="profile-detail-layout">
              <div className="profile-inspector">
                {detailOutsidePage&&<div role="status" className="banner"><span>当前详情仍为已选择的配置，不在本页筛选结果中。</span><Button kind="ghost" onClick={()=>{setQuery(selectedProfile!.id);setFilter("all");setConnectionPage(0)}}>定位所选配置</Button></div>}
                {(selectedProfile ? [selectedProfile] : []).map((p) => {
                  const r = rt(p);
                  return (
                    <Card
                      key={p.id}
                      className="profile-card"
                      title={p.name}
                      subtitle={
                        "FRP " +
                        p.version +
                        " · " +
                        (p.auto_start ? "自动启动" : "手动启动") +
                        (r?.process_ready ? " · 修改配置前请先停止" : "")
                      }
                      action={
                        <div className="line">
                          <ProcessStatus state={r?.state} />
                          <Status runtime={r} />
                        </div>
                      }
                    >
                      <div className="profile-actions">
                        <Button
                          kind="primary"
                          disabled={!!working || !canOperate(p, r, "start")}
                          onClick={() => void command(p, "start")}
                        >
                          <Play size={15} />
                          启动
                        </Button>
                        <Button
                          disabled={!!working || !canOperate(p, r, "stop")}
                          onClick={() => void command(p, "stop")}
                        >
                          <Square size={15} />
                          停止
                        </Button>
                        <Button
                          disabled={!!working || !canOperate(p, r, "restart")}
                          onClick={() => void command(p, "restart")}
                        >
                          <RefreshCw size={15} />
                          重启
                        </Button>
                        <Button
                          disabled={!!working}
                          onClick={() => void edit(p)}
                        >
                          <Edit3 size={15} />
                          编辑 / 切换版本
                        </Button>
                        <Button
                          disabled={!!working}
                          onClick={() =>
                            void action(
                              "clone",
                              () =>
                                api(
                                  "/profiles/" + enc(p.id) + "/clone",
                                  "POST",
                                ),
                              "配置已复制",
                            )
                          }
                        >
                          <Copy size={15} />
                          复制
                        </Button>
                        <Button
                          onClick={() => {
                            setSelectedProfileId(p.id);
                            go("logs");
                          }}
                        >
                          <FileText size={15} />
                          日志
                        </Button>
                        <Button
                          kind="danger"
                          disabled={
                            !!working ||
                            [
                              "running",
                              "starting",
                              "stopping",
                              "restarting",
                            ].includes(r?.state ?? "")
                          }
                          onClick={() =>
                            setConfirm({
                              title: "删除连接配置？",
                              detail:
                                "删除 " +
                                p.name +
                                " 的配置。运行中的连接必须先停止。",
                              run: () =>
                                action(
                                  "delete",
                                  () => api("/profiles/" + enc(p.id), "DELETE",undefined,undefined,p.revision),
                                  "配置已删除",
                                ),
                            })
                          }
                        >
                          <Trash2 size={15} />
                          删除
                        </Button>
                      </div>
                      <InspectorTabs
                        value={inspectorTab}
                        onChange={setInspectorTab}
                      />
                      {inspectorTab === "overview" && (
                        <div
                          role="tabpanel"
                          id="inspector-panel-overview"
                          aria-labelledby="inspector-tab-overview"
                        >
                          <div className="profile-facts">
                            <div className="info-row">
                              <span className="muted">服务器</span>
                              <strong className="mono">
                                {profileEndpoint(p)}
                              </strong>
                            </div>
                            <div className="info-row">
                              <span className="muted">传输 / 认证</span>
                              <strong>
                                {p.protocol?.toUpperCase() ?? "—"} /{" "}
                                {p.auth_method?.toUpperCase() ?? "—"}
                              </strong>
                            </div>
                            <div className="info-row">
                              <span className="muted">代理配置</span>
                              <strong>
                                {p.proxy_count ?? "—"} 个 ·{" "}
                                {p.proxy_types?.length
                                  ? p.proxy_types
                                      .map((t) => t.toUpperCase())
                                      .join(" / ")
                                  : "—"}
                              </strong>
                            </div>
                            <div className="info-row">
                              <span className="muted">配置启用</span>
                              <strong>{p.enabled ? "已启用" : "已禁用"}</strong>
                            </div>
                            <div className="info-row">
                              <span className="muted">进程 PID</span>
                              <strong>{r?.pid ?? "—"}</strong>
                            </div>
                            <div className="info-row">
                              <span className="muted">启动时间</span>
                              <strong>{date(r?.started_at)}</strong>
                            </div>
                            {r?.connection_state && (
                              <>
                                <div className="info-row">
                                  <span className="muted">最近登录成功</span>
                                  <strong>{date(r.last_connected_at)}</strong>
                                </div>
                                <div className="info-row">
                                  <span className="muted">最近断开连接</span>
                                  <strong>
                                    {date(r.last_disconnected_at)}
                                  </strong>
                                </div>
                                <div className="info-row">
                                  <span className="muted">登录尝试次数</span>
                                  <strong>{r.connect_attempts ?? "—"}</strong>
                                </div>
                                <div className="info-row">
                                  <span className="muted">初次登录失败</span>
                                  <strong>
                                    {r.login_fail_exit === false
                                      ? "按客户端机制自动重试"
                                      : r.login_fail_exit === true
                                        ? "退出客户端"
                                        : "—"}
                                  </strong>
                                </div>
                              </>
                            )}
                            {r?.crash_restarts !== undefined && (
                              <>
                                <div className="info-row">
                                  <span className="muted">崩溃恢复次数</span>
                                  <strong>{r.crash_restarts}</strong>
                                </div>
                                <div className="info-row">
                                  <span className="muted">最近异常退出</span>
                                  <strong>{date(r.last_crash_at)}</strong>
                                </div>
                                <div className="info-row">
                                  <span className="muted">下次恢复尝试</span>
                                  <strong>{date(r.next_retry_at)}</strong>
                                </div>
                              </>
                            )}
                            {r?.last_connection_error && (
                              <div className="banner">
                                历史连接错误：
                                {redactDiagnostic(r.last_connection_error)}
                              </div>
                            )}
                            {r?.last_error && (
                              <div
                                className="banner error"
                                style={{ overflowWrap: "anywhere" }}
                              >
                                {redactDiagnostic(r.last_error)}
                              </div>
                            )}
                          </div>
                          <p className="small muted" style={{ marginTop: 8 }}>
                            崩溃恢复：曾成功登录的客户端意外退出后按退避机制重启，最多连续
                            7 次。手动停止、认证或首次登录失败不会触发此恢复。
                          </p>
                          <ProfileProbe
                            key={p.id}
                            id={p.id}
                            endpoint={profileEndpoint(p)}
                            revision={p.revision}
                          />
                        </div>
                      )}
                      {inspectorTab === "proxies" && (
                        <div
                          role="tabpanel"
                          id="inspector-panel-proxies"
                          aria-labelledby="inspector-tab-proxies"
                        >
                          <ProfileProxyManager
                            key={p.id+"-"+profileRevision}
                            id={p.id}
                            observedRevision={p.revision}
                            runtime={r}
                            globalBusy={!!working}
                            onBusy={(value) => {
                              if (value) setWorking("proxy");
                              else
                                setWorking((old) =>
                                  old === "proxy" ? "" : old,
                                );
                            }}
                            onRefresh={() => refresh()}
                          />
                          {(r?.admin_ready ?? r?.process_ready) && (
                            <ClientRegistry id={p.id} />
                          )}
                        </div>
                      )}
                      {inspectorTab === "telemetry" && (
                        <div
                          role="tabpanel"
                          id="inspector-panel-telemetry"
                          aria-labelledby="inspector-tab-telemetry"
                        >
                          <ProfileTelemetryPanel
                            key={p.id}
                            profileId={p.id}
                            settings={telemetrySettings}
                            settingsError={telemetrySettingsError}
                            onRefresh={() => refreshTelemetrySettings()}
                            onOpenSettings={() => {
                              setSettingsTab("monitor");
                              go("settings");
                            }}
                          />
                        </div>
                      )}
                    </Card>
                  );
                })}
              </div>
            </div>
          </>
        )}
        {(page==="proxies"||page==="config")&&<>
          <Head title={page==="proxies"?"代理管理":"配置文件"} detail={page==="proxies"?"按连接管理代理、检测 TCP 握手、编辑与启停。":"查看脱敏配置、导入、编辑和导出完整 TOML。"}/>
          <Card title="选择客户端" action={<div className="actions">{workspaceProfile&&!orphaned&&<>
            <Button disabled={!!working||!workspaceProfile.enabled||["running","starting","stopping","restarting"].includes(rt(workspaceProfile)?.state??"")} onClick={()=>void command(workspaceProfile,"start")}><Play size={15}/>启动客户端</Button>
            <Button disabled={!!working||!["running","starting","restarting"].includes(rt(workspaceProfile)?.state??"")} onClick={()=>void command(workspaceProfile,"stop")}><Square size={15}/>停止客户端</Button></>}<Button onClick={create}><Plus size={15}/>新建配置</Button></div>}><Field label="当前配置"><select value={workspaceProfile?.id??""} onChange={e=>chooseProfile(e.target.value)}>{orphaned&&<option value={orphaned.id} disabled>{orphaned.name}（已删除）</option>}{profileOptions}</select></Field></Card>
          {workspaceProfile&&page==="config"&&<ConfigPage missing={!!orphaned} onDraftChange={noteDraft} leaveGuard={leaveConfig} desktop={desktopMode} key={workspaceProfile.id} profile={workspaceProfile} runtime={rt(workspaceProfile)} onSaved={async()=>{void refresh();setProfileRevision(x=>x+1)}}/>}
          {workspaceProfile&&page==="proxies"&&<Card title="代理工作区" subtitle="运行中修改代理需确认重启；转换状态期间禁止修改。">
            <div className="proxy-quick-add">{["tcp","udp","http","https","stcp","xtcp","sudp","tcpmux"].map(t=><Button key={t} disabled={!!working||["starting","stopping","restarting"].includes(rt(workspaceProfile)?.state??"")} onClick={()=>void edit(workspaceProfile,undefined,t)}><Plus size={15}/>{t.toUpperCase()}</Button>)}</div>
            <ProfileProxyManager key={workspaceProfile.id+"-"+profileRevision} id={workspaceProfile.id} observedRevision={workspaceProfile.revision} runtime={rt(workspaceProfile)} globalBusy={!!working} onBusy={v=>setWorking(v?"proxy":"")} onRefresh={()=>refresh()} onEdit={name=>void edit(workspaceProfile,name)} onDelete={(name,revision)=>{if(!window.confirm("删除代理 "+name+"？"))return;void action("delete-proxy",async()=>{const p=await api<Profile>("/profiles/"+enc(workspaceProfile.id));if(p.revision!==revision)throw Error("配置已在其他窗口修改，请刷新并重新检查后操作。");const c=readConfig(p.config_toml??"");c.proxies=c.proxies.filter((q:any)=>q.name!==name);if(Array.isArray(c.start)){const prior=c.start;c.start=prior.filter((q:any)=>q!==name);if(prior.length&&!c.start.length)c.start=["__frp_pilot_no_proxy__"];}const outcome=await applyProfile(p.id,{name:p.name,version:p.version,enabled:p.enabled,auto_start:p.auto_start,config_toml:writeConfig(c)},revision);setProfileRevision(x=>x+1);if(outcome.includes("失败"))throw Error(outcome)},"代理已删除")}}/>
            {(rt(workspaceProfile)?.admin_ready??rt(workspaceProfile)?.process_ready)&&<ClientRegistry id={workspaceProfile.id}/>}
          </Card>}
        </>}
        {page === "versions" && (
          <>
            <Head
              title="FRP 版本管理"
              detail="安装官方核心、保留多个版本，在连接编辑器中独立切换。跨版本升级建议先更新服务端 frps，再核对 frpc 兼容性。"
            />
            <div className="settings-stack">
              {versionStatus && (
                <div
                  className={
                    "banner " +
                    (versionStatus.state === "ready"
                      ? "success"
                      : versionStatus.state === "error"
                        ? "error"
                        : "")
                  }
                  role="status"
                >
                  <CloudDownload size={17} />
                  核心安装任务 ·{" "}
                  {(
                    {
                      idle: "待处理",
                      downloading: "正在安装",
                      ready: "已就绪",
                      error: "安装失败",
                    } as Record<string, string>
                  )[versionStatus.state] ?? versionStatus.state}
                  {versionStatus.message ? " · " + versionStatus.message : ""}
                  {versionStatus.state === "error" && installed.length>0 ? " · 已安装核心仍可使用" : ""}
                </div>
              )}
              <Card
                title="已安装版本"
                subtitle={
                  catalogError
                    ? "核心目录读取失败；已显示的旧结果可能过期，请刷新后核对。"
                    : catalogLoading?"正在读取当前核心目录…":"仅显示服务确认存在的核心。"
                }
                action={
                  <div className="actions">
                    <Button onClick={()=>void refreshCatalog(undefined,true)}><RefreshCw size={15}/>刷新本地核心</Button>
                    {bundledCore&&<Button disabled={!!working||coreDownloading||!!sameBundleVersion}
                      onClick={()=>void action("bundled",()=>installCore(bundledCore.version,bundledCore.sha256),"内置核心已安装")}>
                      <Box size={16}/>内置 {bundledCore.version} {bundleInstalled?"已安装":bundleConflict?"同版本摘要不同":"离线安装"}
                    </Button>}
                    <Button
                      kind="primary"
                      disabled={!!working||coreDownloading}
                      onClick={() =>
                        void action(
                          "latest",
                          ()=>installCore("latest"),
                          "最新核心安装请求完成",
                        )
                      }
                    >
                      <CloudDownload size={17} />
                      下载最新版
                    </Button>
                  </div>
                }
              >
                {catalogError && (
                  <div className="banner error" role="alert">
                    {catalogError}
                  </div>
                )}
                {bundleConflict&&<div className="banner" role="status">已有相同版本，但归档校验值与内置核心不同。不会自动覆盖；如需使用内置核心，请先确认没有配置引用旧核心，再移除并离线安装。</div>}
                {installed.length ? (
                  <div className="table-wrap">
                    <table className="table">
                      <thead>
                        <tr>
                          <th>版本</th>
                          <th>安装时间</th>
                          <th>校验信息</th>
                          <th></th>
                        </tr>
                      </thead>
                      <tbody>
                        {installed.map((v) => (
                          <tr key={v.version}>
                            <td>
                              <Box size={14} /> <strong>{v.version}</strong>
                            </td>
                            <td>{date(v.installed_at)}</td>
                            <td className="mono" title={v.sha256}>
                              {v.sha256 ? v.sha256.slice(0, 14) + "…" : "—"}
                            </td>
                            <td>
                              <Button
                                kind="danger"
                                disabled={
                                  !!working || coreDownloading || !catalogLoaded ||
                                  profiles.some(
                                    (p) =>
                                      p.version === v.version ||
                                      p.version === "latest",
                                  )
                                }
                                onClick={() =>
                                  setConfirm({
                                    title: "移除版本 " + v.version + "？",
                                    detail: "只能移除未被配置使用的版本。",
                                    run: () =>
                                      action(
                                        "remove",
                                        () =>
                                          api(
                                            "/versions/" + enc(v.version),
                                            "DELETE",undefined,undefined,undefined,
                                            body=>!!body&&typeof body==="object"&&(body as {ok?:unknown}).ok===true,
                                          ),
                                        "核心版本已移除",
                                      ),
                                  })
                                }
                              >
                                <Trash2 size={14} />
                                移除
                              </Button>
                            </td>
                          </tr>
                        ))}
                      </tbody>
                    </table>
                  </div>
                ) : (
                  <Empty
                    icon={Box}
                    title="没有已安装核心"
                    detail="安装完成后，连接配置可以选择该版本。"
                  />
                )}
              </Card>
              <Card title="核心完整性诊断" subtitle="手动核验本地缓存。损坏核心不会列入可用版本；隔离保留原文件，不删除或覆盖正在使用的核心。"
                action={<Button disabled={!!working||problemBusy} onClick={()=>void scanVersionProblems()}><Shield size={15}/>{problemBusy?"正在检查…":"扫描损坏核心"}</Button>}>
                {problemError&&<div role="alert" className="banner error">{problemError}</div>}
                {versionProblems===null?<p className="muted small">按需扫描本地版本，不影响后台客户端。</p>:versionProblems.length===0?<p role="status" className="small">未发现损坏的本地核心。</p>:<div className="table-wrap"><table className="table"><thead><tr><th>版本</th><th>检测结果</th><th>恢复操作</th></tr></thead><tbody>{versionProblems.map(p=><tr key={p.version}><td>{p.version}</td><td>{redactDiagnostic(p.reason)}{p.blocked_by_profiles&&<p className="small muted">仍被配置引用（包括 latest）。先切换相应配置。</p>}</td><td><Button kind="danger" disabled={!!working||coreDownloading||problemBusy||!p.can_quarantine||p.blocked_by_profiles} onClick={()=>{if(!window.confirm("隔离损坏核心 "+p.version+"？原文件会被保留而非删除；隔离后可重新下载可信版本。"))return;void action("quarantine",async()=>{await api("/versions/"+enc(p.version)+"/quarantine","POST",undefined,undefined,undefined,body=>!!body&&typeof body==="object"&&(body as {version?:unknown}).version===p.version&&(body as {status?:unknown}).status==="quarantined");await scanVersionProblems()},"损坏核心已隔离，可重新下载")}}>隔离损坏核心</Button></td></tr>)}</tbody></table></div>}
              </Card>
              <Card
                title="官方发布版本"
                subtitle="内置官方核心可离线安装；联网查询更多版本。只有成功查询官方发布源才会标记最新版。旧版本可能缺少安全修复。"
                action={<Button onClick={()=>setReleaseRevision(n=>n+1)}><RefreshCw size={15}/>{releaseLoading?"重新查询官方版本":"刷新官方版本"}</Button>}
              >
                {releaseError && (
                  <div className="banner error">{releaseError}</div>
                )}
                {releases.some(v=>v.catalog_warning) && (
                  <div className="banner" role="status">
                    {releases.some(v=>v.catalog_warning?.includes("does not match")) ? "联网返回的版本校验值与内置核心不一致；不会下载变化的文件。" : releases.some(v=>v.catalog_warning?.includes("rate limit")) ? "GitHub 接口暂时限流，未确认在线最新版本。内置官方核心仍可离线安装。" : "暂时无法获取在线官方版本。内置官方核心仍可离线安装。"}
                  </div>
                )}
                {releases.length ? (
                  <>
                  {releases.length>16&&<Field label="搜索核心版本"><input type="search" value={releaseSearch} onChange={e=>{setReleaseSearch(e.target.value);setReleasePage(0)}} placeholder="版本号，例如 0.50"/></Field>}
                  <div className="table-wrap">
                    <table className="table">
                      <thead>
                        <tr>
                          <th>版本</th>
                          <th>发布时间</th>
                          <th>资源大小</th>
                          <th></th>
                        </tr>
                      </thead>
                      <tbody>
                        {filteredReleases.slice(safeReleasePage*16,(safeReleasePage+1)*16).map((v) => (
                          <tr key={v.version}>
                            <td className="strong">
                              {v.version}{" "}
                              {v.is_latest && <Badge kind={releaseLoading||releaseError?"neutral":"good"}>{releaseLoading||releaseError?"上次核实最新":"联网核实最新"}</Badge>}
                              {v.verification_source==="bundled_official_archive"&&<Badge>内置 · 离线可用</Badge>}
                              {v.verification_source==="official_manifest_pending"&&<Badge>安装时校验官方清单</Badge>}
                            </td>
                            <td>{date(v.published_at)}</td>
                            <td>{size(v.asset_size)}</td>
                            <td>
                              <Button
                                disabled={
                                  !!working || coreDownloading ||
                                  installed.some((i) => i.version === v.version)
                                }
                                onClick={() =>
                                  void action(
                                    "install",
                                    ()=>installCore(v.version,v.sha256),
                                    "版本安装请求完成",
                                  )
                                }
                              >
                                <CloudDownload size={14} />
                                {installed.some((i) => i.version === v.version)
                                  ? (v.verification_source==="bundled_official_archive"&&bundleConflict?"同版本摘要不同":"已安装")
                                  : v.verification_source==="bundled_official_archive" ? "离线安装" : "下载并安装"}
                              </Button>
                            </td>
                          </tr>
                        ))}
                      </tbody>
                    </table>
                  </div>
                  {!filteredReleases.length&&<p className="muted small">没有匹配的核心版本。</p>}
                  <Pagination label="核心发布分页" page={safeReleasePage} total={filteredReleases.length} limit={16} onPage={setReleasePage}/>
                  </>
                ) : (
                  <Empty
                    icon={CloudDownload}
                    title={
                      releaseLoading
                        ? "正在获取官方版本…"
                        : "暂无可显示的发布数据"
                    }
                    detail={
                      releaseLoading
                        ? "正在查询官方发布源与对应平台的资源。"
                        : "若网络连接失败，请点击刷新官方版本重试。"
                    }
                  />
                )}
              </Card>
            </div>
          </>
        )}
        {page === "logs" && <LogWorkspace selectedLog={workspaceProfile?.id??""} setSelectedLog={setSelectedProfileId} profileOptions={profileOptions} preferences={logPrefs} desktop={desktopMode} action={action} unauthorized={unauthorized} setNotice={setNotice} working={!!working}/>}
        {page === "settings" && (
          <>
            <Head
              title="设置与关于"
              detail="调整界面外观、配置服务端统计来源，并查看软件信息。"
            />
            <div className="settings-tabs" role="tablist" aria-label="设置类别">
              {(
                [
                  ["general", "常规", Sun],
                  ["monitor", "监控", Activity],
                  ["security", "安全", Shield],
                  ["backup", "备份与更新", CloudDownload],
                  ["about", "关于", Info],
                ] as const
              ).map(([id, label, Icon]) => (
                <button
                  role="tab"
                  aria-selected={settingsTab === id}
                  key={id}
                  id={"settings-tab-" + id}
                  aria-controls={"settings-panel-" + id}
                  onClick={() => setSettingsTab(id)}
                  onKeyDown={(e) => {
                    const tabs = [
                      "general",
                      "monitor",
                      "security",
                      "backup",
                      "about",
                    ] as const;
                    const i = tabs.indexOf(id);
                    if (e.key === "ArrowRight" || e.key === "ArrowLeft") {
                      e.preventDefault();
                      const target =
                        tabs[
                          (i + (e.key === "ArrowRight" ? 1 : tabs.length - 1)) %
                            tabs.length
                        ];
                      setSettingsTab(target);
                      document
                        .getElementById("settings-tab-" + target)
                        ?.focus();
                    }
                  }}
                  tabIndex={settingsTab === id ? 0 : -1}
                >
                  <Icon size={15} />
                  {label}
                </button>
              ))}
            </div>
            <div
              className="settings-tabpanel"
              role="tabpanel"
              id="settings-panel-general"
              aria-labelledby="settings-tab-general"
              hidden={settingsTab !== "general"}
            >
              <Card title="外观" subtitle={electronExperiment?"实验版的主题、视觉效果和流量采样间隔保存在独立本机数据目录。":"主题选择仅保存在当前浏览器。"}>
                {uiPreferences.pending&&<p role="status" className="muted">正在同步本机界面设置…</p>}
                {uiPreferences.message&&<div className="banner error" role="alert">{uiPreferences.message} <Button onClick={uiPreferences.retry}>重新读取</Button> {uiPreferences.requiresReload&&<Button onClick={()=>{if(window.confirm("重新打开管理界面？未保存的编辑会丢失。"))window.location.reload();}}>重新打开界面</Button>}</div>}
                <div className="fieldrow">
                  {[
                    ["system", "跟随系统"],
                    ["light", "日间模式"],
                    ["dark", "夜间模式"],
                  ].map(([t, label]) => (
                    <Button
                      key={t}
                      kind={theme === t ? "primary" : ""}
                      disabled={uiPreferences.disabled}
                      onClick={() => setTheme(t)}
                    >
                      {t === "dark" ? (
                        <Moon size={15} />
                      ) : t === "light" ? (
                        <Sun size={15} />
                      ) : (
                        <HardDrive size={15} />
                      )}{" "}
                      {label}
                    </Button>
                  ))}
                </div>
              </Card>
              <div style={{marginTop:16}}><Card title="界面性能" subtitle="减少额外阴影与渐变，适合虚拟机、远程桌面及低性能显卡；不影响后台连接。"><Field label="视觉效果"><select value={effects} disabled={uiPreferences.disabled} onChange={e=>setEffects(e.target.value)}><option value="auto">自动（桌面减少效果）</option><option value="reduced">减少效果</option><option value="full">完整玻璃效果</option></select></Field></Card></div>
              {health?.mode === "desktop" && (
                <div style={{ marginTop: 16 }}>
                  <Card
                    title="桌面启动与存储"
                    subtitle="使用本机系统设置管理真实启动登记、后台服务、托盘及数据目录。"
                  >
                    <div className="actions">
                      <a className="btn" href="./__native/startup">
                        启动与托盘设置
                      </a>
                      <a className="btn" href="./__native/data-dir">
                        打开本地数据目录
                      </a>
                    </div>
                    <p className="small muted" style={{ marginTop: 8 }}>
                      {electronExperiment?"此 Electron 实验版使用独立数据目录，不登记或修改正式版的 Windows 登录前计划任务。关闭窗口与退出后台不同；实际选项请见启动与托盘设置。":health.platform.toLowerCase()==="windows"?"“登录后打开桌面”只在用户登录后生效。“未登录时后台运行”是单独的开机计划任务：需要受保护的计算机级安装、管理员登记独立标准账户，并在需要的配置中启用“服务启动时自动运行”。它不会在登录屏幕打开窗口。":"桌面模式支持登录后启动；Windows 登录前任务不适用于 Linux，Linux Web 版可使用系统服务。"}
                    </p>
                  </Card>
                </div>
              )}
            </div>
            <div
              className="settings-tabpanel"
              role="tabpanel"
              id="settings-panel-monitor"
              aria-labelledby="settings-tab-monitor"
              hidden={settingsTab !== "monitor"}
            >
              <Card
                title="FRPS 全局统计 · 概览"
                subtitle="填入您有权访问的 FRPS Dashboard URL 和账号；服务器全局统计未接入时不显示虚构统计。"
              >
                <form
                  onSubmit={(e) => {
                    e.preventDefault();
                    void action(
                      "metrics",
                      async () => {
                        await api("/metrics/settings", "PUT", {
                          server_url: metricConfig.server_url,
                          username: metricConfig.username || undefined,
                          password: metricConfig.password || undefined,
                        });
                        setMetricConfig((m) => ({
                          ...m,
                          has_password: !!m.password,
                          password: undefined,
                        }));
                        setSamples([]);
                        setMetricCheck(null);
                      },
                      "监控数据源已保存",
                    );
                  }}
                >
                  <div className="form-grid">
                    <Field
                      label="Dashboard URL"
                      full
                      help="使用安全受信任的地址，例如已启用 HTTPS 的服务器管理端点。"
                    >
                      <input
                        type="url"
                        placeholder="https://frps.example.com:7500"
                        value={metricConfig.server_url}
                        onChange={(e) => {metricDraftVersion.current++;
                          setMetricConfig({
                            ...metricConfig,
                            server_url: e.target.value,
                          });}
                        }
                      />
                    </Field>
                    <Field label="用户名">
                      <input
                        value={metricConfig.username}
                        onChange={(e) => {metricDraftVersion.current++;
                          setMetricConfig({
                            ...metricConfig,
                            username: e.target.value,
                          });}
                        }
                      />
                    </Field>
                    <Field
                      label="密码"
                      help={
                        metricConfig.has_password
                          ? "已保存密码；若修改设置请重新输入密码。"
                          : "无密码可留空。"
                      }
                    >
                      <input
                        type="password"
                        autoComplete="new-password"
                        value={metricConfig.password ?? ""}
                        onChange={(e) => {metricDraftVersion.current++;
                          setMetricConfig({
                            ...metricConfig,
                            password: e.target.value,
                          });}
                        }
                      />
                    </Field>
                  </div>
                  {metricErr && <p className="banner error">{metricErr}</p>}
                  <div className="actions" style={{ marginTop: 14 }}>
                    <Button
                      kind="primary"
                      type="submit"
                      disabled={
                        !!working ||
                        !metricConfig.server_url ||
                        !!metricConfig.username !== !!metricConfig.password ||
                        (!!metricConfig.has_password && !metricConfig.password)
                      }
                    >
                      <Check size={16} />
                      保存配置
                    </Button>
                    <Button
                      disabled={metricTesting || !!working}
                      onClick={() => void verifyMetrics()}
                    >
                      <Activity size={15} />
                      {metricTesting ? "正在检测…" : "检测已保存的监控"}
                    </Button>
                    <Button
                      kind="danger"
                      disabled={!!working}
                      onClick={() =>
                        setConfirm({
                          title: "关闭服务器监控？",
                          detail:
                            "清除监控服务器配置与凭据，不影响客户端连接。",
                          run: () =>
                            action(
                              "metrics-clear",
                              async () => {
                                await api("/metrics/settings", "PUT", null);
                                setMetricConfig({
                                  server_url: "",
                                  username: "",
                                });
                                setSamples([]);
                                setMetricCheck(null);
                              },
                              "已清除监控配置",
                            ),
                        })
                      }
                    >
                      关闭监控
                    </Button>
                  </div>
                </form>
                {metricCheck && (
                  <div
                    className={
                      "banner " +
                      (metricCheck.source === "frps_prometheus"
                        ? "success"
                        : "")
                    }
                    role="status"
                    style={{ marginTop: 16 }}
                  >
                    {metricCheck.source === "frps_prometheus"
                      ? "有效统计响应 · " +
                        metricCheck.proxies.length +
                        " 个代理 · " +
                        date(metricCheck.sampled_at)
                      : (metricCheck.warning ?? "暂无有效统计")}
                  </div>
                )}
                <div className="form-section">
                  <Field
                    label="流量采样间隔"
                    help="仅影响当前管理页面的统计请求，不改变 FRP 传输。"
                  >
                    <select
                      value={sampling}
                      disabled={uiPreferences.disabled}
                      onChange={(e) => setSampling(Number(e.target.value))}
                    >
                      {[5000, 10000, 30000, 60000].map((n) => (
                        <option key={n} value={n}>
                          {n / 1000} 秒
                        </option>
                      ))}
                    </select>
                  </Field>
                </div>
              </Card>
              <div style={{ marginTop: 13 }}>
                <TelemetrySourcesPanel
                  profiles={profiles}
                  settings={telemetrySettings}
                  settingsError={telemetrySettingsError}
                  onRefresh={() => refreshTelemetrySettings()}
                />
              </div>
            </div>
            <div
              className="settings-tabpanel"
              role="tabpanel"
              id="settings-panel-security"
              aria-labelledby="settings-tab-security"
              hidden={settingsTab !== "security"}
            >
              <Card
                title="管理员密码"
                subtitle="使用独立、强随机密码保护管理中心。"
              >
                <form
                  onSubmit={(e) => {
                    e.preventDefault();
                    if (
                      passwordChange.new_password !==
                      passwordChange.confirmation
                    ) {
                      setNotice({
                        kind: "error",
                        text: "两次输入的新密码不一致",
                      });
                      return;
                    }
                    void action(
                      "password",
                      async () => {
                        await api("/password", "POST", {
                          old_password: passwordChange.old_password,
                          new_password: passwordChange.new_password,
                        });
                        setPasswordChange({
                          old_password: "",
                          new_password: "",
                          confirmation: "",
                        });
                        await getSession();
                      },
                      "密码已更新",
                    );
                  }}
                >
                  <div className="form-grid">
                    <Field label="当前密码">
                      <input
                        type="password"
                        autoComplete="current-password"
                        required
                        value={passwordChange.old_password}
                        onChange={(e) =>
                          setPasswordChange({
                            ...passwordChange,
                            old_password: e.target.value,
                          })
                        }
                      />
                    </Field>
                    <Field label="新密码">
                      <input
                        type="password"
                        autoComplete="new-password"
                        minLength={12}
                        required
                        value={passwordChange.new_password}
                        onChange={(e) =>
                          setPasswordChange({
                            ...passwordChange,
                            new_password: e.target.value,
                          })
                        }
                      />
                    </Field>
                    <Field label="确认新密码">
                      <input
                        type="password"
                        autoComplete="new-password"
                        minLength={12}
                        required
                        value={passwordChange.confirmation}
                        onChange={(e) =>
                          setPasswordChange({
                            ...passwordChange,
                            confirmation: e.target.value,
                          })
                        }
                      />
                    </Field>
                  </div>
                  <div className="actions" style={{ marginTop: 14 }}>
                    <Button kind="primary" type="submit" disabled={!!working}>
                      更新管理员密码
                    </Button>
                  </div>
                </form>
              </Card>
            </div>
            <div
              className="settings-tabpanel settings-layout"
              role="tabpanel"
              id="settings-panel-backup"
              aria-labelledby="settings-tab-backup"
              hidden={settingsTab !== "backup"}
            >
              <BackupPanel active={settingsTab==="backup"} desktop={desktopMode} onImported={() => refresh()} />
              {electronExperiment
                ? <Card title="Electron 实验版更新" subtitle="这是独立的 Windows 桌面候选版，不会用正式版安装包覆盖实验版。"><p>此实验版尚无自动更新渠道。更新实验版请使用对应测试构建；FRP 核心仍可在核心管理中单独更新。</p><a className="btn" href="https://github.com/Xinghe-0203/FrpPilot/releases" target="_blank" rel="noopener noreferrer">查看正式版发行说明</a></Card>
                : <AppUpdatePanel desktop={desktopMode} />}
            </div>
            <div
              className="settings-tabpanel"
              role="tabpanel"
              id="settings-panel-about"
              aria-labelledby="settings-tab-about"
              hidden={settingsTab !== "about"}
            >
              <Card title="关于 FRP Pilot" subtitle="独立构建的轻量 FRP 管理器">
                <div className="info-list">
                  <div className="info-row">
                    <span className="muted">版本</span>
                    <strong>{health?.version ?? "—"}</strong>
                  </div>
                  <div className="info-row">
                    <span className="muted">项目主页</span>
                    <a
                      href="https://github.com/Xinghe-0203/FrpPilot"
                      target="_blank"
                      rel="noopener noreferrer"
                    >
                      Xinghe-0203/FrpPilot
                    </a>
                  </div>
                  <div className="info-row">
                    <span className="muted">发行说明</span>
                    <a
                      href="https://github.com/Xinghe-0203/FrpPilot/releases"
                      target="_blank"
                      rel="noopener noreferrer"
                    >
                      GitHub Releases
                    </a>
                  </div>
                  <div className="info-row">
                    <span className="muted">FRP 核心</span>
                    <a
                      href="https://github.com/fatedier/frp"
                      target="_blank"
                      rel="noreferrer"
                    >
                      fatedier/frp
                    </a>
                  </div>
                  <div className="info-row">
                    <span className="muted">官方配置文档</span>
                    <a
                      href="https://gofrp.org/zh-cn/docs/"
                      target="_blank"
                      rel="noreferrer"
                    >
                      gofrp.org
                    </a>
                  </div>
                  <div className="info-row">
                    <span className="muted">前端技术</span>
                    <strong>{electronExperiment ? "Electron · React · TypeScript · Lucide" : "React · TypeScript · Lucide"}</strong>
                  </div>
                </div>
                <p className="small muted" style={{ marginTop: 15 }}>
                  客户端就绪不能证明真实转发成功。使用服务器监控或您实际的业务连接验证服务可用性。
                </p>
              </Card>
            </div>
          </>
        )}
        {editor && (
          <StableProfileEditor
            initial={editor.input}
            desktop={desktopMode}
            focusProxy={editor.focusProxy}
            versions={installed}
            onClose={closeEditor}
            onSave={saveEditor}
          />
        )}
        {confirm && (
          <Modal title={confirm.title} onClose={() => setConfirm(null)}>
            <p className="muted">{confirm.detail}</p>
            <div className="modal-footer">
              <Button onClick={() => setConfirm(null)}>取消</Button>
              <Button
                kind="danger"
                onClick={() => {
                  const run = confirm.run;
                  setConfirm(null);
                  void run();
                }}
              >
                确认操作
              </Button>
            </div>
          </Modal>
        )}
      </main>
    </div>
  );
}
createRoot(document.getElementById("root")!).render(<App />);
