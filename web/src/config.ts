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
  try{return parse(t) as Obj;}
  catch(error){
    // smol-toml embeds a source code block in parser errors. Unknown TOML
    // keys can carry credentials, so do not display any raw parser excerpt.
    const pos=error as {line?:unknown;column?:unknown}|null;
    const line=pos?.line,col=pos?.column;
    const location=typeof line==="number"&&Number.isSafeInteger(line)&&line>0
      ? "（第 "+line+" 行"+(typeof col==="number"&&Number.isSafeInteger(col)&&col>0?"，第 "+col+" 列":"")+"）"
      : "";
    throw Error("TOML 配置语法无效"+location+"，请检查后重试。");
  }
}
export function writeConfig(v: Obj): string {
  return stringify(v);
}
/** Copy TOML containers without losing parser-specific immutable date/time
 * objects. Structured handlers mutate only the copied tables/arrays; deferred
 * serialization therefore retains unknown imported fields and exact types. */
export function cloneConfig<T>(value: T): T {
  if (Array.isArray(value)) return value.map(cloneConfig) as T;
  if (value && typeof value === "object") {
    const proto=Object.getPrototypeOf(value);
    if (proto===Object.prototype || proto===null)
      return Object.fromEntries(Object.entries(value).map(([key,v])=>[key,cloneConfig(v)])) as T;
  }
  return value;
}
export function proxies(c: Obj): Proxy[] {
  return Array.isArray(c.proxies) ? c.proxies : [];
}
export const defaultToml =
  'serverAddr = "127.0.0.1"\nserverPort = 7000\n\n[auth]\nmethod = "token"\ntoken = ""\n';

/** A structured edit changes only the requested leaf and preserves imported keys. */
export function configPath(root: Obj, path: readonly string[]): unknown {
  return path.reduce<unknown>((value, key) =>
    value !== null && typeof value === "object" && !Array.isArray(value)
      ? (value as Obj)[key]
      : undefined, root);
}
export function setConfigPath(
  root: Obj, path: readonly string[], value: unknown
): void {
  if (!path.length) throw new Error("Empty configuration path");
  const tables: { table: Obj; key: string }[] = [];
  let node = root;
  for (const key of path.slice(0, -1)) {
    const child = node[key];
    if (child === undefined) {
      if (value === undefined) return;
      node[key] = {};
    } else if (child === null || typeof child !== "object" || Array.isArray(child)) {
      throw new Error("Invalid configuration table: " + key);
    }
    tables.push({ table: node, key });
    node = node[key];
  }
  const leaf = path[path.length - 1];
  if (value !== undefined) {
    node[leaf] = value;
    return;
  }
  delete node[leaf];
  for (const { table, key } of tables.reverse()) {
    if (Object.keys(table[key]).length !== 0) break;
    delete table[key];
  }
}
/** Do not offer versioned schema options unless the selected release is known. */
export function versionSupports(selected: string, installed: readonly string[], min: string): boolean {
  function parts(version: string): number[] | undefined {
    const m = /^v?(\d+)\.(\d+)\.(\d+)$/.exec(version);
    return m?.slice(1).map(Number);
  }
  const minimum = parts(min);
  const available = selected === "latest" ? installed : [selected];
  if (!minimum) return false;
  return available.some((entry) => {
    const version = parts(entry);
    if (!version) return false;
    for (let i=0;i<3;i++) {
      if (version[i] !== minimum[i]) return version[i] > minimum[i];
    }
    return true;
  });
}

/** Type selection is explicit. Remove only schema keys that belong exclusively
 * to another FRP proxy/visitor type; retain all common and unknown fields. */
export function setProxyType(proxy: Obj, type: string): void {
  if (proxy.type === type) return;
  proxy.type = type;
  const remove = (keys: readonly string[]) => { for (const key of keys) delete proxy[key]; };
  if (["tcp","udp"].includes(type)) proxy.remotePort ??= 8080;
  else remove(["remotePort"]);
  if (!["http","https","tcpmux"].includes(type)) remove(["customDomains","subdomain"]);
  if (type !== "http") remove(["locations","hostHeaderRewrite","requestHeaders","responseHeaders"]);
  if (!["http","tcpmux"].includes(type)) remove(["httpUser","httpPassword","routeByHTTPUser"]);
  if (type === "tcpmux") proxy.multiplexer ??= "httpconnect";
  else remove(["multiplexer"]);
  if (!["stcp","xtcp","sudp"].includes(type)) remove(["secretKey","allowUsers"]);
  if (type !== "xtcp") remove(["natTraversal"]);
}
export function setVisitorType(visitor: Obj, type: string): void {
  if (visitor.type === type) return;
  visitor.type = type;
  if (type !== "xtcp") {
    for (const key of ["protocol", "keepTunnelOpen", "maxRetriesAnHour", "minRetryInterval", "fallbackTo", "fallbackTimeoutMs", "natTraversal"])
      delete visitor[key];
  }
}
