import type { Profile, Runtime, Log } from "./api";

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
