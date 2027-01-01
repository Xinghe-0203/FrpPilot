import type { Profile, Runtime, Log, TelemetryProxy } from "./api";

// Only aggregate a complete set of verified daily counters. A missing counter
// or direct XTCP proxy must not silently turn a partial reading into a total.
export function dailyProxyTotals(rows: TelemetryProxy[], expected: number) {
  let input = 0, output = 0, coverage = 0;
  for (const row of rows) {
    if (row.attribution !== "verified_current_owner" ||
        row.server_series_in_bytes == null || row.server_series_out_bytes == null) continue;
    input += row.server_series_in_bytes;
    output += row.server_series_out_bytes;
    coverage++;
  }
  const complete = expected > 0 && coverage === expected && expected === rows.length;
  return { input: complete ? input : null, output: complete ? output : null, coverage };
}

// Only a host with a port gets an implicit protocol. Never downgrade HTTPS.
export function dashboardAddress(input: string): string | null {
  const raw = input.trim();
  if (!raw || raw.length > 2048 || /[\\\s?#@]/.test(raw)) return null;
  const bare = /^(?:[\w.-]+|\[[a-f\d:.]+\]):\d{1,5}(?:\/(?:metrics)?)?$/i.test(raw);
  const address = bare ? "http://" + raw : raw;
  if (!/^https?:\/\/(?:\[[a-f\d:.]+\]|[^\s/:]+)(?::\d{1,5})?(?:\/(?:metrics)?)?$/i.test(address)) return null;
  try {
    const parsed = new URL(address);
    if (!parsed.hostname || parsed.port === "0" || !["/", "/metrics"].includes(parsed.pathname)) return null;
    return address;
  } catch {
    return null;
  }
}

// Older managers reported stdout as info and stderr as stderr. Only inspect
// the FRP header, never bracketed strings inside a proxy name or log message.
const headerLevels: Record<string, string> = {
  T: "trace", D: "debug", I: "info", W: "warn", E: "error", F: "fatal",
};
export function logSeverity({level, message}: Log): string {
  const kind = level.toLowerCase();
  if (kind === "warning") return "warn";
  if (["debug", "trace", "warn", "error", "fatal", "verify"].includes(kind)) return kind;
  const header = /^(?:\d{4}[/-]\d{2}[/-]\d{2}\s+(?:\d{2}:\d{2}:\d{2}(?:\.\d{1,9})?\s+)?)?\[([TDIWEF])\]\s+\[[\w./-]+\.go:\d+\]\s/.exec(message);
  if (header) return headerLevels[header[1]];
  return kind === "stderr" ? "stderr" : "info";
}

export type ConnectionFilter =
  "all" | "ready" | "busy" | "retry" | "stopped" | "error" | "disabled";
export const connectionFilterOptions: [ConnectionFilter, string][] = [
  ["all", "全部状态"],
  ["ready", "已登录 FRPS"],
  ["busy", "启动 / 停止中"],
  ["retry", "连接 / 重连中"],
  ["stopped", "已停止"],
  ["error", "异常退出"],
  ["disabled", "已禁用"],
];
export function classifyConnection(
  p: Profile,
  r?: Runtime,
): Exclude<ConnectionFilter, "all"> {
  if (!p.enabled) return "disabled";
  switch (r?.state?.toLowerCase()) {
    case "restarting":
      return "retry";
    case "starting":
    case "stopping":
      return "busy";
    case "failed":
    case "error":
    case "crashed":
    case "exited":
      return "error";
    default:
      if (r?.connection_state === "failed") return "error";
      if (["connecting", "reconnecting"].includes(r?.connection_state ?? ""))
        return "retry";
      return r?.process_ready ? "ready" : "stopped";
  }
}
export function filterConnections(
  profiles: Profile[],
  runtime: Runtime[],
  query: string,
  state: ConnectionFilter,
) {
  const map = new Map(runtime.map((r) => [r.profile_id, r]));
  const needle = query.trim().toLowerCase();
  return profiles.filter(
    (p) =>
      (state === "all" || classifyConnection(p, map.get(p.id)) === state) &&
      (!needle ||
        [
          p.name,
          p.version,
          p.id,
          p.server_addr ?? "",
          p.protocol ?? "",
          ...(p.proxy_types ?? []),
        ].some((v) => v.toLowerCase().includes(needle))),
  );
}
export function connectionCounts(profiles: Profile[], runtime: Runtime[]) {
  const count: Record<ConnectionFilter, number> = {
    all: profiles.length,
    ready: 0,
    busy: 0,
    retry: 0,
    stopped: 0,
    error: 0,
    disabled: 0,
  };
  const map = new Map(runtime.map((r) => [r.profile_id, r]));
  for (const p of profiles) count[classifyConnection(p, map.get(p.id))]++;
  return count;
}
/**
 * Secondary best-effort defense for exported/shared diagnostic snippets.
 * Actual known profile credentials are removed in Rust. Generic key-value, HTTP
 * authorization and URL userinfo are sanitized here. Arbitrary free-text secrets
 * cannot be detected reliably; UI still explicitly asks users to review.
 */
export function redactDiagnostic(message: string): string {
  return message
    .replace(
      /\b(Authorization\s*[:=]\s*["']?)(?:Bearer|Basic)\s+[^\s"',;]+/gi,
      "$1[REDACTED]",
    )
    .replace(/\b(Bearer|Basic)\s+[A-Za-z0-9._~+/=-]{6,}/gi, "$1 [REDACTED]")
    .replace(
      /(\b(?:https?|socks5h?|ftp):\/\/)[^\s/@]+(?::[^\s/@]*)?@/gi,
      "$1[REDACTED]@",
    )
    .replace(
      /((?:^|[\s,;?&{])["']?(?:auth\.token|access[_-]?token|refresh[_-]?token|secret[_-]?key|client[_-]?secret|api[_-]?key|token|password|passwd|passphrase|authorization|credential|secret)["']?\s*[:=]\s*)(?:"(?:[^"\\]|\\.)*"|'(?:[^'\\]|\\.)*'|[^\s,;}&]+)/gim,
      "$1[REDACTED]",
    )
    .replace(/(\b(?:Set-Cookie|Cookie)\s*[:=]\s*)[^\r\n]*/gi, "$1[REDACTED]");
}
export function safeLogText(logs: Log[]): string {
  return logs
    .map(
      (l) =>
        new Date(l.timestamp).toISOString() +
        " [" +
        l.level.replace(/[\r\n]/g, " ") +
        "] " +
        redactDiagnostic(l.message),
    )
    .join("\n");
}

export type DiagnosticCheck = {
  code: string;
  message: string;
  level: "info" | "warn" | "error";
  profile_id?: string | null;
};
export type DiagnosticEvent = DiagnosticCheck & { timestamp: number };
export type Diagnostics = {
  enabled: boolean;
  healthy: boolean;
  dropped: number;
  retention_days: number;
  daily_limit: number;
  max_bytes: number;
  checks: DiagnosticCheck[];
  events: DiagnosticEvent[];
};

/** Keep malformed responses and accidental extra server fields out of exports. */
export function readDiagnostics(data: Diagnostics): Diagnostics {
  const count = (n: number) => Number.isSafeInteger(n) && n >= 0;
  const invalid = () => new Error("诊断响应格式异常，请重新自检。");
  if (typeof data?.enabled !== "boolean" || typeof data.healthy !== "boolean" ||
      !count(data.dropped) || !count(data.retention_days) || !count(data.daily_limit) || !count(data.max_bytes) ||
      !Array.isArray(data.checks) || !Array.isArray(data.events) || data.events.length > 500) throw invalid();
  const clean = (row: DiagnosticCheck) => {
    if (!row || !["info", "warn", "error"].includes(row.level) ||
        typeof row.code !== "string" || !/^[a-zA-Z0-9_.-]{1,96}$/.test(row.code) ||
        typeof row.message !== "string" || !row.message.trim() ||
        (row.profile_id != null && (typeof row.profile_id !== "string" || !row.profile_id))) throw invalid();
    return {level: row.level, profile_id: row.profile_id, code: row.code,
      message: redactDiagnostic(row.message).replace(/[\r\n]+/g, " ")};
  };
  return {
    enabled: data.enabled, healthy: data.healthy, dropped: data.dropped,
    retention_days: data.retention_days, daily_limit: data.daily_limit, max_bytes: data.max_bytes,
    checks: data.checks.map(clean),
    events: data.events.map(event => {
      if (!count(event?.timestamp) || Number.isNaN(new Date(event.timestamp).valueOf())) throw invalid();
      return {...clean(event), timestamp: event.timestamp};
    }),
  };
}

/** One anonymous label per connection across checks and history. Display names
 * and service identifiers are unnecessary in a support attachment. */
export function diagnosticReport(checks: DiagnosticCheck[], events: DiagnosticEvent[]): string {
  const names = new Map<string, number>();
  const line = (row: DiagnosticCheck) => {
    const id = row.profile_id;
    if (id && !names.has(id)) names.set(id, names.size + 1);
    return `[${row.level}] [${id ? "连接 " + names.get(id) : "系统"}] [${row.code}] ${row.message}`;
  };
  const text = ["FRP Pilot · 启动与诊断", "当前自检", ...checks.map(line), "", "历史事件（UTC）",
    ...events.map(event => new Date(event.timestamp).toISOString() + " " + line(event))].join("\n");
  if (new TextEncoder().encode(text).length > 512 * 1024) {
    throw Error("诊断报告超过 512 KiB，请缩小连接或级别筛选范围。");
  }
  return text;
}
