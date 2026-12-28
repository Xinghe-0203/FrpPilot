import type { NetworkInterface } from "./api";
import type { Sample } from "./components";

export type Reading = { nic: NetworkInterface; at: number };

// Time deltas come from the service so a suspended or slow WebView cannot
// create a fictitious spike. A counter reset starts a fresh observation.
export function rateBetween(a: Reading | undefined, b: Reading, interval: number): Sample | null {
  if (!a || a.nic.id !== b.nic.id || !a.nic.up || !b.nic.up) return null;
  const elapsed = b.at - a.at;
  const rx = b.nic.received_bytes - a.nic.received_bytes;
  const tx = b.nic.sent_bytes - a.nic.sent_bytes;
  if (!(elapsed > 0 && elapsed <= interval * 2.5 && rx >= 0 && tx >= 0)) return null;
  return { t: b.at, input: rx * 1000 / elapsed, output: tx * 1000 / elapsed };
}

export function pickInterface(all: NetworkInterface[], selected: string, previous?: string) {
  if (selected) return all.find(n => n.id === selected);
  const current = all.find(n => n.id === previous && n.up);
  if (current) return current;
  return all.filter(n => n.up).sort((a, b) =>
    (b.received_bytes + b.sent_bytes) - (a.received_bytes + a.sent_bytes)
  )[0];
}
