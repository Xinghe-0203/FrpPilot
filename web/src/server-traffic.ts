import type { Metrics } from "./api";
import type { Sample } from "./components";

export type ServerTraffic = {
  metrics: Metrics;
  samples: Sample[];
  input: number | null;
  output: number | null;
  connections: number | null;
};

function sum(m: Metrics, key: "traffic_in_bytes" | "traffic_out_bytes" | "current_connections") {
  if (m.source === "frps_dashboard") {
    const value = m.totals?.[key];
    return value != null && Number.isFinite(value) && value >= 0 ? value : null;
  }
  if (m.source !== "frps_prometheus" || !m.proxies?.length) return null;
  let total = 0;
  for (const row of m.proxies) {
    const value = row[key];
    if (value == null || !Number.isFinite(value) || value < 0) return null;
    total += value;
  }
  return Number.isFinite(total) ? total : null;
}

// Prometheus totals are sums of individual series. A newly added proxy
// with prior traffic or a reset hidden by another busy proxy must not turn
// into a made-up interval delta. Dashboard totals are independent counters.
function sameCounters(previous: Metrics, next: Metrics) {
  if (next.source !== "frps_prometheus") return true;
  if (previous.proxies.length !== next.proxies.length) return false;
  const key = (row: Metrics["proxies"][number]) => JSON.stringify([row.proxy_type, row.name]);
  const rows = new Map(previous.proxies.map(row => [key(row), row]));
  if (rows.size !== next.proxies.length) return false;
  return next.proxies.every(row => {
    const id = key(row);
    const prior = rows.get(id);
    return prior && rows.delete(id) &&
      prior.traffic_in_bytes != null && row.traffic_in_bytes != null && row.traffic_in_bytes >= prior.traffic_in_bytes &&
      prior.traffic_out_bytes != null && row.traffic_out_bytes != null && row.traffic_out_bytes >= prior.traffic_out_bytes;
  });
}

export function latestInterval(samples: Sample[]) {
  const start = samples.at(-2), end = samples.at(-1);
  if (!start || !end || end.t <= start.t || end.input < start.input || end.output < start.output) return null;
  return { seconds: (end.t - start.t) / 1000, input: end.input - start.input, output: end.output - start.output };
}

// Aggregate once per response. A paused view may resume from the service's
// five-second cache, or after a gap that requires a fresh chart baseline.
export function nextServerTraffic(previous: ServerTraffic | null, metrics: Metrics, interval: number): ServerTraffic {
  const input = sum(metrics, "traffic_in_bytes");
  const output = sum(metrics, "traffic_out_bytes");
  const connections = sum(metrics, "current_connections");
  const time = metrics.sampled_at;
  const t = time ? new Date(typeof time === "number" && time < 1e11 ? time * 1000 : time).valueOf() : NaN;
  let samples: Sample[] = [];
  if (input !== null && output !== null && Number.isFinite(t)) {
    const point = { t, input, output };
    const last = previous?.samples.at(-1);
    if (!previous || !last || previous.metrics.source !== metrics.source ||
        previous.metrics.server_started_at !== metrics.server_started_at ||
        t < last.t || t - last.t > interval * 2.5 || input < last.input || output < last.output ||
        !sameCounters(previous.metrics, metrics)) {
      samples = [point];
    } else if (t === last.t) {
      samples = input === last.input && output === last.output ? previous.samples : [point];
    } else {
      samples = [...previous.samples.slice(-59), point];
    }
  }
  return { metrics, samples, input, output, connections };
}
