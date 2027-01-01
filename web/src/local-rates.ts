import type { LocalSnapshot, NetworkInterface } from "./api";
import type { Sample } from "./components";

export type Reading = { nic: NetworkInterface; at: number };
export type LocalHistory = { reading?: Reading; samples: Sample[]; restart?: string };

const counter = (n: unknown): n is number => typeof n === "number" && Number.isFinite(n) && n >= 0;
const optionalCounter = (n: unknown) => n == null || counter(n);

// Reject corrupt samples before they can seed a later rate or break a render.
export function validLocalSnapshot(snapshot: LocalSnapshot): boolean {
  return counter(snapshot?.sampled_at) && snapshot.sampled_at > 0 && snapshot.sampled_at <= 8.64e15 &&
    Array.isArray(snapshot.interfaces) && snapshot.interfaces.every(n =>
      typeof n?.id === "string" && n.id && typeof n.name === "string" &&
      typeof n.up === "boolean" && counter(n.received_bytes) && counter(n.sent_bytes)) &&
    Array.isArray(snapshot.profiles) && snapshot.profiles.every(p =>
      typeof p?.profile_id === "string" && counter(p.pid) &&
      optionalCounter(p.cpu_percent) && optionalCounter(p.memory_bytes) && optionalCounter(p.tcp_connections));
}

export function nextLocalHistory(previous: LocalHistory, snapshot: LocalSnapshot, selected: string, interval: number): LocalHistory {
  const last = previous.reading;
  const nic = pickInterface(snapshot.interfaces, selected, last?.nic.id);
  const reading = nic && { nic, at: snapshot.sampled_at };
  // The local endpoint caches a sample for one second. A quick return can
  // legitimately yield the very same counters, with no new time interval.
  if (last && nic?.up && last.nic.up && last.nic.id === nic.id && last.at === snapshot.sampled_at &&
      last.nic.received_bytes === nic.received_bytes && last.nic.sent_bytes === nic.sent_bytes) {
    return previous;
  }
  const rate = reading && rateBetween(last, reading, interval);
  if (rate) return { reading, samples: [...previous.samples.slice(-59), rate] };
  const restart = !last || !nic?.up ? undefined
    : last.nic.id !== nic.id ? "已切换网卡，正在重新采样。"
    : !last.nic.up ? "网卡已恢复，正在重新采样。"
    : nic.received_bytes < last.nic.received_bytes || nic.sent_bytes < last.nic.sent_bytes
      ? "网卡计数已重置，正在重新采样。" : "采样间隔中断，正在重新采样。";
  return { reading, samples: [], restart };
}

// Time deltas come from the service so a suspended or slow WebView cannot
// create a fictitious spike. A counter reset starts a fresh observation.
export function rateBetween(a: Reading | undefined, b: Reading, interval: number): Sample | null {
  if (!a || a.nic.id !== b.nic.id || !a.nic.up || !b.nic.up) return null;
  if (![a.nic.received_bytes, a.nic.sent_bytes, b.nic.received_bytes, b.nic.sent_bytes].every(counter)) return null;
  const elapsed = b.at - a.at;
  const rx = b.nic.received_bytes - a.nic.received_bytes;
  const tx = b.nic.sent_bytes - a.nic.sent_bytes;
  if (!(elapsed > 0 && elapsed <= interval * 2.5 && rx >= 0 && tx >= 0)) return null;
  const input = rx * 1000 / elapsed, output = tx * 1000 / elapsed;
  return counter(input) && counter(output) ? { t: b.at, input, output } : null;
}

export function pickInterface(all: NetworkInterface[], selected: string, previous?: string) {
  if (selected) return all.find(n => n.id === selected);
  const current = all.find(n => n.id === previous && n.up);
  if (current) return current;
  return all.filter(n => n.up).sort((a, b) =>
    (b.received_bytes + b.sent_bytes) - (a.received_bytes + a.sent_bytes)
  )[0];
}
