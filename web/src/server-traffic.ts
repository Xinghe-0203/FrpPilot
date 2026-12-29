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
  if (m.source === "frps_dashboard") return m.totals?.[key] ?? null;
  if (m.source !== "frps_prometheus" || !m.proxies?.length) return null;
  let total = 0;
  for (const row of m.proxies) {
    const value = row[key];
    if (value == null) return null;
    total += value;
  }
  return total;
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
        t < last.t || t - last.t > interval * 2.5 || input < last.input || output < last.output) {
      samples = [point];
    } else if (t === last.t) {
      samples = input === last.input && output === last.output ? previous.samples : [point];
    } else {
      samples = [...previous.samples.slice(-59), point];
    }
  }
  return { metrics, samples, input, output, connections };
}
