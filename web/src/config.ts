import { parse, stringify } from "smol-toml";
export type Obj = Record<string, any>;
export type Proxy = Obj & {
  name: string;
  type: string;
  localIP?: string;
  localPort?: number;
  remotePort?: number;
  customDomains?: string[];
  transport?: Obj;
  secretKey?: string;
};
export function readConfig(t: string): Obj {
  return parse(t) as Obj;
}
export function writeConfig(v: Obj): string {
  return stringify(v);
}
export function proxies(c: Obj): Proxy[] {
  return Array.isArray(c.proxies) ? c.proxies : [];
}
export const defaultToml =
  'serverAddr = "127.0.0.1"\nserverPort = 7000\n\n[auth]\nmethod = "token"\ntoken = ""\n';
