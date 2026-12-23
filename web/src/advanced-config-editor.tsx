import React from "react";
import { Field } from "./components";
import { configPath, setConfigPath, type Obj } from "./config";

type Edit = (fn: (value: Obj) => void) => void;
type Scope = { value: Obj; edit: Edit };
type Base = Scope & { path: string[]; label: string; help?: string };
function change(edit: Edit, path: string[], value: unknown) {
  edit((root) => setConfigPath(root, path, value));
}
function StringField({ value, edit, path, label, help, secret = false, placeholder }: Base & { secret?: boolean; placeholder?: string }) {
  const current = configPath(value, path);
  return <Field label={label} help={help}>
    <input type={secret ? "password" : "text"} autoComplete={secret ? "off" : undefined}
      placeholder={placeholder} value={typeof current === "string" ? current : ""}
      onChange={e => change(edit, path, e.target.value || undefined)} />
  </Field>;
}
function NumberField({ value, edit, path, label, help, placeholder, min=0, max=2147483647 }: Base & {
  placeholder?: string; min?: number; max?: number;
}) {
  const current = configPath(value, path);
  return <Field label={label} help={help}>
    <input type="number" step={1} min={min} max={max} placeholder={placeholder}
      value={typeof current === "number" ? current : ""}
      onChange={e => change(edit, path, e.target.value === "" ? undefined : Number(e.target.value))} />
  </Field>;
}
function ChoiceField({ value, edit, path, label, help, options, defaultLabel = "未指定 · FRP 默认", disabled=false }: Base & {
  options: ReadonlyArray<readonly [string,string]>; defaultLabel?: string; disabled?: boolean;
}) {
  const current = configPath(value, path);
  const currentOption = typeof current === "string" ? current : "";
  return <Field label={label} help={help}>
    <select value={currentOption} disabled={disabled}
      onChange={e => change(edit, path, e.target.value || undefined)}>
      <option value="">{defaultLabel}</option>
      {currentOption && !options.some(([key]) => key===currentOption) &&
        <option value={currentOption}>{currentOption}（已导入）</option>}
      {options.map(([key, title]) => <option key={key} value={key}>{title}</option>)}
    </select>
  </Field>;
}
function BoolField({ value, edit, path, label, help, defaultLabel = "未指定 · FRP 默认" }: Base & { defaultLabel?: string }) {
  const current = configPath(value, path);
  return <Field label={label} help={help}>
    <select value={typeof current === "boolean" ? String(current) : ""}
      onChange={e => change(edit, path, e.target.value === "" ? undefined : e.target.value === "true")}>
      <option value="">{defaultLabel}</option>
      <option value="true">启用</option>
      <option value="false">禁用</option>
    </select>
  </Field>;
}
/** A trailing comma stays editable: clean the list on blur while preserving the
    distinction between omitted (default) and a populated field. */
export function ListField({ value, edit, path, label, help }: Base) {
  const current = configPath(value, path);
  const shown=Array.isArray(current) ? current.join(",") : "";
  const parse = (s: string) => s.split(",").map(part => part.trim());
  return <Field label={label} help={help}>
    <input value={shown}
      onChange={e => change(edit, path, e.target.value === "" ? undefined : parse(e.target.value))}
      onBlur={e => {
        const parts = parse(e.target.value).filter(Boolean);
        change(edit, path, parts.length ? parts : undefined);
      }} />
  </Field>;
}
function Advanced({ label, children }: { label: string; children: React.ReactNode }) {
  return <details className="advanced-fields">
    <summary className="small"><strong>{label}</strong></summary>
    <div className="form-grid" style={{paddingTop:12}}>{children}</div>
  </details>;
}

export function OidcFields(scope: Scope) {
  return <>
    <StringField {...scope} path={["auth","oidc","clientID"]} label="OIDC 客户端 ID" />
    <StringField {...scope} path={["auth","oidc","clientSecret"]} label="OIDC 客户端密钥" secret />
    <StringField {...scope} path={["auth","oidc","tokenEndpointURL"]} label="OIDC Token 端点 URL" placeholder="https://..." />
    <StringField {...scope} path={["auth","oidc","audience"]} label="OIDC Audience" />
    <StringField {...scope} path={["auth","oidc","scope"]} label="OIDC Scope" />
  </>;
}

export function AdvancedTransport(scope: Scope & { wireProtocolSupported:boolean }) {
  return <Advanced label="高级传输与连接参数">
    <ChoiceField {...scope} path={["transport","wireProtocol"]} label="FRP 内部协议版本"
      options={[["v1","v1"],["v2","v2"]]} disabled={!scope.wireProtocolSupported}
      defaultLabel="未指定 · v1"
      help="v0.69.0 及更高版本支持；需要匹配服务端。未知版本时不可修改，导入值仍保留。" />
    <NumberField {...scope} path={["transport","dialServerTimeout"]} label="服务器连接超时 (秒)" min={1} placeholder="10" />
    <NumberField {...scope} path={["transport","dialServerKeepalive"]} label="TCP 保活间隔 (秒)" min={-1} />
    <NumberField {...scope} path={["transport","poolCount"]} label="连接池大小" placeholder="1" />
    <BoolField {...scope} path={["transport","tcpMux"]} label="TCP 多路复用" defaultLabel="未指定 · 启用" />
    <NumberField {...scope} path={["transport","tcpMuxKeepaliveInterval"]} label="多路复用保活间隔 (秒)" min={1} />
    <NumberField {...scope} path={["transport","heartbeatInterval"]} label="心跳间隔 (秒)" min={-1} placeholder="30"
      help="-1 禁用 FRP 心跳；建议搭配多路复用保活。" />
    <NumberField {...scope} path={["transport","heartbeatTimeout"]} label="心跳超时 (秒)" min={-1} placeholder="90" />
    <StringField {...scope} path={["transport","connectServerLocalIP"]} label="绑定本机出口 IP" />
    <StringField {...scope} path={["natHoleStunServer"]} label="NAT STUN 服务器" placeholder="host:3478"
      help="仅用于 XTCP 打洞。服务端和访问者也需要正确设置。" />
    <StringField {...scope} path={["dnsServer"]} label="自定义 DNS 服务器" help="留空使用系统 DNS。" />
    <NumberField {...scope} path={["udpPacketSize"]} label="UDP 数据包大小 (字节)" min={1} max={65535} placeholder="1500"
      help="应与服务端设置一致。" />
    <ListField {...scope} path={["auth","additionalScopes"]} label="附加认证范围（逗号分隔）"
      help="仅使用 HeartBeats、NewWorkConns，并确保服务端配置一致。" />
  </Advanced>;
}

export function AdvancedProxy(scope: Scope & { kind: string }) {
  const { kind } = scope;
  const secret = ["stcp","xtcp","sudp"].includes(kind);
  const domain = ["http","https","tcpmux"].includes(kind);
  const healthType = configPath(scope.value, ["healthCheck","type"]);
  return <Advanced label="高级隧道参数">
    {domain && <StringField {...scope} path={["subdomain"]} label="子域前缀" help="须与服务端 subDomainHost 设置配合使用。" />}
    {kind === "http" && <>
      <ListField {...scope} path={["locations"]} label="HTTP 路径（逗号分隔）" help="例如 /api,/app；仅 HTTP 路由。" />
      <StringField {...scope} path={["hostHeaderRewrite"]} label="Host 请求头改写" />
    </>}
    {["http","tcpmux"].includes(kind) && <>
      {kind==="tcpmux" && <ChoiceField {...scope} path={["multiplexer"]} label="多路复用类型"
        options={[["httpconnect","HTTP CONNECT"]]} defaultLabel="未指定" />}
      <StringField {...scope} path={["httpUser"]} label="HTTP 认证用户名" />
      <StringField {...scope} path={["httpPassword"]} label="HTTP 认证密码" secret
        help={kind==="tcpmux" ? "建议同时填写用户名和密码；仅密码验证要求 FRP v0.72.1+。" : "HTTP Basic Auth 不等同于 HTTPS 加密。"} />
      <StringField {...scope} path={["routeByHTTPUser"]} label="按 HTTP 用户路由" />
    </>}
    {secret && <ListField {...scope} path={["allowUsers"]} label="允许访问的用户（逗号分隔）"
      help="默认为同一用户。* 允许任意用户，不建议用于私密服务。" />}
    <ChoiceField {...scope} path={["transport","bandwidthLimitMode"]} label="带宽限速位置"
      options={[["client","客户端"],["server","服务端"]]} defaultLabel="未指定 · 客户端" />
    <ChoiceField {...scope} path={["transport","proxyProtocolVersion"]} label="PROXY 协议版本"
      options={[["v1","v1"],["v2","v2"]]} help="只在本地服务支持 PROXY 协议时配置，以传递客户端原始地址。" />
    <StringField {...scope} path={["loadBalancer","group"]} label="负载均衡组" help="同组代理需配置一致的组密钥。" />
    <StringField {...scope} path={["loadBalancer","groupKey"]} label="负载均衡组密钥" secret />
    <ChoiceField {...scope} path={["healthCheck","type"]} label="本地服务健康检查"
      options={[["tcp","TCP"],["http","HTTP"]]} defaultLabel="未启用" />
    {["tcp","http"].includes(String(healthType)) && <>
      <NumberField {...scope} path={["healthCheck","timeoutSeconds"]} label="检查超时 (秒)" min={1} placeholder="3" />
      <NumberField {...scope} path={["healthCheck","intervalSeconds"]} label="检查间隔 (秒)" min={1} placeholder="10" />
      <NumberField {...scope} path={["healthCheck","maxFailed"]} label="连续失败阈值" min={1} placeholder="1" />
      {healthType==="http" && <StringField {...scope} path={["healthCheck","path"]} label="健康检查路径" placeholder="/health" />}
    </>}
  </Advanced>;
}
export function AdvancedVisitor(scope: Scope & {kind:string}) {
  return <Advanced label="高级访问者参数">
    <StringField {...scope} path={["serverUser"]} label="远端代理所属用户" help="未指定时使用当前客户端用户。" />
    <BoolField {...scope} path={["transport","useEncryption"]} label="访问者传输加密" />
    <BoolField {...scope} path={["transport","useCompression"]} label="访问者传输压缩" />
    {scope.kind==="xtcp" && <>
      <ChoiceField {...scope} path={["protocol"]} label="XTCP 底层协议"
        options={[["quic","QUIC"],["kcp","KCP"]]} defaultLabel="未指定 · QUIC" />
      <BoolField {...scope} path={["keepTunnelOpen"]} label="保持打洞隧道连接" />
      <NumberField {...scope} path={["maxRetriesAnHour"]} label="每小时尝试次数" min={1} placeholder="8" />
      <NumberField {...scope} path={["minRetryInterval"]} label="重试间隔 (秒)" min={1} placeholder="90" />
      <StringField {...scope} path={["fallbackTo"]} label="回退访问者名称" help="可指定已配置的 STCP 访问者作回退。" />
      <NumberField {...scope} path={["fallbackTimeoutMs"]} label="回退超时 (毫秒)" min={1} />
    </>}
  </Advanced>;
}
