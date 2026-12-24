export type Session = {
  csrf_token?: string;
  authenticated: boolean;
  setup_required: boolean;
};
export type Profile = {
  id: string;
  name: string;
  enabled: boolean;
  auto_start: boolean;
  version: string;
  config_toml?: string;
  revision?: string;
  server_addr?: string | null;
  server_port?: number;
  protocol?: string;
  auth_method?: string;
  proxy_count?: number;
  proxy_types?: string[];
};
export type Input = Pick<
  Profile,
  "name" | "enabled" | "auto_start" | "version"
> & {
  config_toml: string;
};
// The manager returns a full Profile + current revision from create/PATCH.
// Check the successful receipt before dismissing a private draft.
export function profileReceipt(body:unknown,expectedId?:string):boolean{
  if(!body||typeof body!=="object")return false;
  const p=body as Profile;
  return typeof p.id==="string"&&p.id.length>0&&(!expectedId||p.id===expectedId)&&
    typeof p.name==="string"&&typeof p.version==="string"&&typeof p.enabled==="boolean"&&
    typeof p.auto_start==="boolean"&&typeof p.config_toml==="string"&&typeof p.revision==="string"&&
    /^[0-9a-f]{64}$/.test(p.revision);
}
export function configApplyReceipt(body:unknown):boolean{
  if(!body||typeof body!=="object")return false;
  const value=body as {ok?:unknown;saved?:unknown;restarted?:unknown;error?:unknown};
  return typeof value.ok==="boolean"&&typeof value.saved==="boolean"&&typeof value.restarted==="boolean"&&
    (!value.ok||value.saved)&&(!value.restarted||(value.ok&&value.saved))&&
    (value.error===undefined||value.error===null||typeof value.error==="string");
}
export type Runtime = {
  profile_id: string;
  state: string;
  pid?: number | null;
  started_at?: number | null;
  last_error?: string | null;
  process_ready: boolean;
  connection_state?: string;
  last_connected_at?: number | null;
  last_disconnected_at?: number | null;
  last_connection_error?: string | null;
  connect_attempts?: number;
  login_fail_exit?: boolean;
  admin_ready?: boolean;
  crash_restarts?: number;
  last_crash_at?: number | null;
  next_retry_at?: number | null;
};
export type Version = {
  version: string;
  installed_at?: number;
  sha256?: string;
  published_at?: string;
  asset_size?: number;
  is_latest?: boolean;
  verification_source?:"github_api_digest"|"official_manifest_pending"|"official_publisher_manifest"|"bundled_official_archive";
  catalog_warning?: string;
};
export type VersionProblem={version:string;reason:string;can_quarantine:boolean;blocked_by_profiles:boolean};
export type Log = { timestamp: number; level: string; message: string };
export type Metrics = {
  source: string | null;
  sampled_at: number | string | null;
  proxies: {
    name: string;
    traffic_in_bytes: number | null;
    traffic_out_bytes: number | null;
    current_connections: number | null;
    status: string | null;
  }[];
  warning?: string | null;
  counter_scope?: string;
  server_started_at?: number | null;
};
export type Health = {
  version: string;
  platform: string;
  arch: string;
  setup_required: boolean;
  mode?: string;
  bundled_core?: Version | null;
};
export type MetricSettings = {
  server_url: string;
  username: string;
  password?: string;
  has_password?: boolean;
};
let token = "";
// A timed-out write may already have committed. Do not submit it twice from
// the same UI session; the user must reconcile observed state first.
const uncertainWrites = new Set<string>();
export function setToken(t?: string) {
  token = t ?? "";
}
export class ApiError extends Error {
  constructor(
    public status: number,
    message: string,
  ) {
    super(message);
  }
}
export function apiUrl(path: string): URL {
  return new URL("api/v1/" + path.replace(/^\//, ""), document.baseURI);
}
export async function api<T>(
  path: string,
  method = "GET",
  data?: unknown,
  signal?: AbortSignal,
  revision?: string,
  validate?: (body:unknown)=>boolean,
): Promise<T> {
  const headers: Record<string, string> = { Accept: "application/json" };
  if (data !== undefined) headers["Content-Type"] = "application/json";
  if(revision)headers["If-Match"]='"'+revision+'"';
  if (method !== "GET" && method !== "HEAD" && token)
    headers["X-CSRF-Token"] = token;
  // Bound both headers and response-body reads. A cancelled mutation may still
  // finish in the service: never retry automatically or report it as failed.
  // This one POST validates a plan without committing any profiles. It still
  // needs CSRF authentication; a failed preview cannot have written data.
  // A reachability probe is also observational; aborting it cannot commit
  // configuration or leave an ambiguous write. Keep POST/CSRF authorization.
  const readOnly = method === "GET" || method === "HEAD" ||
    (method === "POST" && /^\/profiles\/[^/]+\/probe$/.test(path)) ||
    (method === "POST" && path === "/backup/import" && data!==null &&
      typeof data==="object" && (data as {dry_run?:unknown}).dry_run===true);
  const writeKey=method+" "+path;
  if(!readOnly&&uncertainWrites.has(writeKey))throw new ApiError(408,"上一次操作结果未知。请核对实际状态，重新打开管理界面后再决定是否提交。");
  const deadline = readOnly ? (
    path === "/versions/releases" ? 165_000 :
    path === "/app-update" ? 90_000 : 30_000
  ) : path === "/profiles/batch" ? 600_000
    : path === "/versions/install" || path === "/app-update/prepare" ? 240_000
    : /\/(config-apply|proxies\/batch|restart|start|stop)$/.test(path) ? 90_000
    : 45_000;
  const controller = new AbortController();
  const abort = () => controller.abort(signal?.reason);
  if (signal?.aborted) abort();
  else signal?.addEventListener("abort", abort, {once:true});
  let expired = false;
  const timer = setTimeout(() => {expired=true;controller.abort();},deadline);
  let receivedStatus:number|undefined;
  try {
    const r = await fetch(apiUrl(path), {
      method,
      credentials: "same-origin",
      cache:"no-store",
      headers,
      signal:controller.signal,
      ...(data === undefined ? {} : { body: JSON.stringify(data) }),
    });
    receivedStatus=r.status;
    const body = r.status === 204 ? null : await r.json().catch(error => {
      if(controller.signal.aborted || r.ok)throw error;
      return null;
    });
    if (!r.ok) throw new ApiError(r.status, body?.error ?? "HTTP " + r.status);
    if(validate&&!validate(body))throw Error("响应结构异常");
    return body as T;
  } catch(error) {
    // A response with a definite 4xx status rejects the operation; transport
    // loss, malformed success and server-side 5xx are potentially post-commit.
    if(!readOnly && (receivedStatus===undefined || receivedStatus<400 || receivedStatus>=500)){
      uncertainWrites.add(writeKey);
      throw new ApiError(expired?408:502,"操作响应异常，结果未知；请先刷新并核对实际状态，不要重复提交。");
    }
    if(expired)throw new ApiError(408,"服务响应超时，请稍后刷新。");
    if(receivedStatus!==undefined&&receivedStatus<400&&!(error instanceof ApiError))throw new ApiError(502,"服务响应格式异常，请刷新后核对状态。");
    throw error;
  } finally {
    clearTimeout(timer);
    signal?.removeEventListener("abort",abort);
  }
}
export const enc = encodeURIComponent;
// Constructing an Intl formatter for every line causes long tasks when a log
// view opens. Use the same locale/options for every timestamp in this session.
const logDate=new Intl.DateTimeFormat("zh-CN",{year:"numeric",month:"numeric",day:"numeric",hour:"numeric",minute:"numeric",second:"numeric",hour12:false});
export function date(v: number | string | null | undefined) {
  if (v === null || v === undefined) return "—";
  const d = new Date(typeof v === "number" && v < 100000000000 ? v * 1000 : v);
  return Number.isNaN(d.valueOf())
    ? "—"
    : logDate.format(d);
}
export function size(v: number | null | undefined) {
  if (v === null || v === undefined || !Number.isFinite(v)) return "—";
  const units = ["B", "KiB", "MiB", "GiB", "TiB"];
  let i = 0,
    n = v;
  while (n >= 1024 && i < units.length - 1) {
    i++;
    n /= 1024;
  }
  return n.toFixed(i === 0 ? 0 : 1) + " " + units[i];
}

export type Backup = {
  schema_version: number;
  redacted: boolean;
  profiles: Input[];
};
export type BackupImport = {
  dry_run: boolean;
  imported: { id?: string; name: string }[];
  skipped: { name: string; reason: string }[];
  warnings: string[];
};
export type AppUpdate = {
  current_version: string;
  latest_version: string | null;
  compatible_version?: string | null;
  update_available: boolean;
  release_url: string | null;
  published_at: string | null;
  asset: {
    name: string;
    url: string;
    size: number;
    sha256: string;
    checksums_url: string | null;
  } | null;
  status: string;
};

export type TelemetrySource = {
  id: string;
  name: string;
  server_url: string;
  username: string | null;
  has_password: boolean;
};
export type TelemetrySettings = {
  sources: TelemetrySource[];
  bindings: Record<string, string>;
};
export type TelemetrySourceInput = {
  name: string;
  server_url: string;
  username?: string;
  password?: string;
  clear_password: boolean;
};
export type TelemetrySourceStatus = {
  source_id: string;
  name: string;
  status: string;
  sampled_at: number | null;
  server_started_at: number | null;
  warning: string | null;
};
export type TelemetryProfile = {
  profile_id: string;
  expected_proxies: number;
  verified_proxies: number;
  delta_coverage: number;
  observed_delta_in_bytes: number | null;
  observed_delta_out_bytes: number | null;
};
export type TelemetryProxy = {
  profile_id: string;
  source_id: string | null;
  name: string;
  effective_name: string;
  proxy_type: string;
  attribution: string;
  warning: string | null;
  status: string | null;
  current_connections: number | null;
  server_series_in_bytes: number | null;
  server_series_out_bytes: number | null;
  observed_delta_in_bytes: number | null;
  observed_delta_out_bytes: number | null;
  sampled_at: number | null;
  interval_start_at: number | null;
};
export type TelemetrySnapshot = {
  sampled_at: number;
  sources: TelemetrySourceStatus[];
  profiles: TelemetryProfile[];
  proxies: TelemetryProxy[];
  counter_scope: string;
  warning: string;
};

export type BatchAction = "start" | "stop" | "restart";
export type BatchItem =
  | { id: string; ok: true; status: Runtime }
  | { id: string; ok: false; error: string };
export type BatchResponse = { action: BatchAction; results: BatchItem[] };
export type BatchReport = {
  response: BatchResponse;
  requested: string[];
  finishedAt: number;
};

export type PreparedUpdate = {
  ticket: string;
  name: string;
  size: number;
  sha256: string;
  expires_in_seconds: number;
};

/** Same-origin authenticated, session-bound attachment; avoids Blob downloads
 * that native WebKit may save without invoking its download handler. */
export function attachmentUrl(kind:"exports"|"app-update", ticket:string,desktop=false): URL {
  if (!/^[A-Za-z0-9_-]{43}$/.test(ticket)) throw Error("无效下载凭据");
  // Native launcher intercepts this exact, same-window local route. Headless
  // web/NAS uses ordinary HTTP Content-Disposition on the service endpoint.
  return desktop
    ? new URL("__native/download/"+kind+"/"+enc(ticket),document.baseURI)
    : apiUrl("/"+kind+"/download/"+enc(ticket));
}
export async function exportText(name: string, text?: string,desktop=false): Promise<void> {
  const result = await api<{ticket:string;name:string;expires_in_seconds:number}>("/exports/prepare","POST",{name,text});
  if (!/^[A-Za-z0-9_-]{43}$/.test(result.ticket) || result.name !== name) {
    throw new Error("导出凭据不匹配，已停止下载");
  }
  const link = document.createElement("a");
  link.href = attachmentUrl("exports",result.ticket,desktop).href;
  link.hidden = true;
  document.body.appendChild(link);
  try { link.click(); } finally { link.remove(); }
}
