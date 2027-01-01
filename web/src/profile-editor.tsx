import React, { useState } from "react";
import { Plus, Trash2, Check } from "lucide-react";
import { ApiError,exportText,type Input, type Version } from "./api";
import {
  readConfig,
  readConfigFile,
  configFileLimit,
  cloneConfig,
  writeConfig,
  proxies,
  versionSupports,
  setProxyType,
  setVisitorType,
  type Obj,
  type Proxy,
} from "./config";
import { Modal, Button, Field, Pagination } from "./components";
import { AdvancedTransport, AdvancedProxy, AdvancedVisitor, OidcFields, ListField } from "./advanced-config-editor";
export function ProfileEditor({
  initial,
  desktop=false,
  focusProxy,
  versions,
  onSave,
  onClose,
}: {
  initial: Input;
  desktop?:boolean;
  focusProxy?:string;
  versions: Version[];
  onSave: (input: Input) => Promise<void>;
  onClose: () => void;
}) {
  const [v, setV] = useState(initial),
    [draft, setDraft] = useState<Obj|null>(()=>{try{return readConfig(initial.config_toml)}catch{return null}}),
    [raw, setRaw] = useState(false),
    [dirty,setDirty]=useState(false),
    [err, setErr] = useState(""),
    [busy, setBusy] = useState(false),
    [importing,setImporting]=useState(false);
  const importFlight=React.useRef<AbortController|null>(null);
  React.useEffect(()=>()=>importFlight.current?.abort(),[]);
  const pageLimit=6;
  const [proxyPage,setProxyPage]=useState(()=>{try{return Math.max(0,Math.floor(proxies(draft??{}).findIndex(p=>p.name===focusProxy)/pageLimit))}catch{return 0}});
  const [visitorPage,setVisitorPage]=useState(0);
  const config=draft??{};
  const rawMode=raw||draft===null;
  const currentToml=()=>!rawMode&&dirty?writeConfig(config):v.config_toml;
  const proxyList=proxies(config),visitorList:Obj[]=Array.isArray(config.visitors)?config.visitors:[];
  const safeProxyPage=Math.min(proxyPage,Math.max(0,Math.ceil(proxyList.length/pageLimit)-1));
  const safeVisitorPage=Math.min(visitorPage,Math.max(0,Math.ceil(visitorList.length/pageLimit)-1));
  React.useEffect(()=>{if(focusProxy)requestAnimationFrame(()=>document.getElementById("editor-proxy-"+focusProxy)?.scrollIntoView({block:"center"}))},[focusProxy]);
  const latest=React.useRef(config);latest.current=config;
  const publish=React.useCallback((c:Obj)=>{latest.current=c;setDraft(c);setDirty(true)},[]);
  const update=React.useCallback((fn:(c:Obj)=>void)=>{
    try {
      const {proxies:priorProxies,visitors:priorVisitors,...rest}=latest.current;
      const c=cloneConfig(rest);
      // Root handlers can add/remove entries but never mutate existing items.
      // Entry handlers below copy just the targeted item and its nested data.
      if(priorProxies!==undefined)c.proxies=Array.isArray(priorProxies)?[...priorProxies]:cloneConfig(priorProxies);
      if(priorVisitors!==undefined)c.visitors=Array.isArray(priorVisitors)?[...priorVisitors]:cloneConfig(priorVisitors);
      fn(c);publish(c);
    } catch(e){setErr(String(e))}
  },[publish]);
  const updateProxy=React.useCallback((i:number,fn:(p:Proxy)=>void)=>{
    try {
      const config=latest.current;
      const next=[...proxies(config)],edited=cloneConfig(next[i]);
      const oldName=edited.name;fn(edited);next[i]=edited;
      const c:Obj={...config,proxies:next};
      if(oldName!==edited.name&&Array.isArray(c.start))c.start=c.start.map((name:string)=>name===oldName?edited.name:name);
      publish(c);
    }catch(e){setErr(String(e))}
  },[publish]);
  const updateVisitor=React.useCallback((i:number,fn:(p:Obj)=>void)=>{
    try {
      const config=latest.current;
      const next=[...config.visitors],edited=cloneConfig(next[i]);
      fn(edited);next[i]=edited;publish({...config,visitors:next});
    }catch(e){setErr(String(e))}
  },[publish]);
  async function submit(e: React.FormEvent) {
    e.preventDefault();
    if(busy||importFlight.current)return;
    setErr("");
    try {
      const source=currentToml();
      const verified=readConfig(source);
      // Paginated structured forms retain all values, including offscreen required inputs.
      if(!rawMode){
        const entries=proxies(verified);
        for(let i=0;i<entries.length;i++){const p=entries[i];
          if(!p.name||!Number.isInteger(p.localPort)||Number(p.localPort)<1||Number(p.localPort)>65535||(["tcp","udp"].includes(p.type)&&(!Number.isInteger(p.remotePort)||Number(p.remotePort)<0||Number(p.remotePort)>65535))){
            setProxyPage(Math.floor(i/pageLimit));throw Error("第 "+(i+1)+" 个代理名称或端口不完整，请检查。");
          }
        }
        const visitors=Array.isArray(verified.visitors)?verified.visitors:[];
        for(let i=0;i<visitors.length;i++){const visitor=visitors[i];
          if(!visitor.name||!visitor.serverName||visitor.bindAddr===""||!Number.isInteger(visitor.bindPort??9000)||(visitor.bindPort??9000)< -1||(visitor.bindPort??9000)>65535){
            setVisitorPage(Math.floor(i/pageLimit));throw Error("第 "+(i+1)+" 个访问者名称、服务代理或端口不完整，请检查。");
          }
        }
      }
      setBusy(true);
      await onSave({...v,config_toml:source});
      onClose();
    } catch (e) {
      setErr(e instanceof ApiError&&e.status===409?"配置已在其他窗口修改。保留当前草稿，请先导出，再关闭编辑器并重新载入最新配置。":String(e));
    } finally {
      setBusy(false);
    }
  }
  return (
    <Modal title="连接配置" onClose={onClose} dismissible={!busy}>
      <form onSubmit={submit}>
        <fieldset disabled={busy||importing} style={{border:0,padding:0,margin:0,minWidth:0}}>
        <div className="form-grid">
          <Field label="配置名称">
            <input
              required
              maxLength={128}
              value={v.name}
              onChange={(e) => setV({ ...v, name: e.target.value })}
            />
          </Field>
          <Field label="FRP 客户端版本">
            <select
              value={v.version}
              required
              onChange={(e) => setV({ ...v, version: e.target.value })}
            >
              <option value="">选择已安装版本</option>
              <option value="latest">首次运行固定为最新已安装版本</option>
              {!versions.some((x) => x.version === v.version) &&
                v.version &&
                v.version !== "latest" && (
                  <option value={v.version}>{v.version}（未列出）</option>
                )}
              {versions.map((x) => (
                <option key={x.version} value={x.version}>
                  {x.version}
                </option>
              ))}
            </select>
          </Field>
        </div>
        <div className="fieldrow">
          <label className="check">
            <input
              type="checkbox"
              checked={v.enabled}
              onChange={(e) => setV({ ...v, enabled: e.target.checked })}
            />
            <strong>启用配置</strong>
          </label>
          <label className="check">
            <input
              type="checkbox"
              checked={v.auto_start}
              onChange={(e) => setV({ ...v, auto_start: e.target.checked })}
            />
            <strong>服务启动时自动运行</strong>
          </label>
          <Button onClick={() => {try{if(rawMode){setDraft(readConfig(v.config_toml));setDirty(false);setRaw(false)}else{const text=currentToml();setV(x=>({...x,config_toml:text}));setDirty(false);setRaw(true)}setErr("")}catch(e){setErr(String(e))}}} kind="ghost">
            {rawMode ? "结构化编辑" : "原始 TOML"}
          </Button>
          <label className="btn" style={{ cursor: "pointer" }}>
            导入 TOML
            <input
              type="file"
              accept=".toml,text/plain"
              style={{ position: "absolute", width: 1, height: 1, opacity: 0 }}
              onChange={async (e) => {
                const f=e.currentTarget.files?.[0];
                e.currentTarget.value=""; // allow retrying the very same file
                if(!f||busy||importFlight.current)return;
                if(f.size>configFileLimit){setErr("文件超出 256 KiB 限制");return;}
                if(!window.confirm("导入将替换当前编辑器的配置内容，继续？"))return;
                const ctrl=new AbortController();
                importFlight.current=ctrl;setImporting(true);setErr("");
                try {
                  const text=await readConfigFile(f,ctrl.signal);
                  if(ctrl.signal.aborted)return;
                  setV(x=>({...x,config_toml:text}));setDirty(false);setRaw(true);
                }catch(e){if(!ctrl.signal.aborted)setErr(String(e))}
                finally{
                  if(importFlight.current===ctrl){importFlight.current=null;if(!ctrl.signal.aborted)setImporting(false);}
                }
              }}
            />
          </label>
          <Button
            kind="ghost" disabled={busy}
            onClick={async () => {
              if (
                !window.confirm(
                  "配置可能包含 Token 等明文凭据。仅下载到您信任的设备，继续？",
                )
              )
                return;
              setBusy(true);setErr("");
              try { await exportText("frpc.toml",currentToml(),desktop); }
              catch (e) {setErr("导出失败："+String(e));}
              finally{setBusy(false);}
            }}
          >
            导出 TOML
          </Button>
        </div>
        {rawMode ? (
          <Field
            label="原始 frpc.toml"
            help="支持手动填写完整官方配置。结构化编辑保留未知字段，但可能重新格式化注释。"
            full
          >
            <textarea
              rows={12}
              value={v.config_toml}
              onChange={(e) => setV({ ...v, config_toml: e.target.value })}
            />
          </Field>
        ) : (
          <>
            <div className="form-section">
              <h3>服务器与认证</h3>
              <div className="form-grid">
                <Field label="服务器地址">
                  <input
                    value={config.serverAddr ?? ""}
                    onChange={(e) =>
                      update((c) => (c.serverAddr = e.target.value))
                    }
                    required
                  />
                </Field>
                <Field label="服务器端口">
                  <input
                    type="number"
                    min={1}
                    max={65535}
                    value={config.serverPort ?? 7000}
                    onChange={(e) =>
                      update((c) => (c.serverPort = Number(e.target.value)))
                    }
                    required
                  />
                </Field>
                <Field
                  label="FRP 用户 (user)"
                  help="可选；服务器侧代理名可能带此前缀。"
                >
                  <input
                    value={config.user ?? ""}
                    onChange={(e) =>
                      update((c) => {
                        if (e.target.value) c.user = e.target.value;
                        else delete c.user;
                      })
                    }
                    maxLength={128}
                  />
                </Field>
                <Field
                  label="FRP 客户端标识 (clientID)"
                  help="可选。监控默认尝试匹配当前登录会话。若指定 clientID，请保持稳定且不要与其他客户端共用。"
                >
                  <input
                    value={config.clientID ?? ""}
                    onChange={(e) =>
                      update((c) => {
                        if (e.target.value) c.clientID = e.target.value;
                        else delete c.clientID;
                      })
                    }
                    maxLength={128}
                  />
                </Field>
                <Field label="认证方式">
                  <select
                    value={config.auth?.method ?? "token"}
                    onChange={(e) =>
                      update((c) => {
                        c.auth ??= {};
                        c.auth.method = e.target.value;
                      })
                    }
                  >
                    <option value="token">Token</option>
                    <option value="oidc">OIDC</option>
                  </select>
                </Field>
                {(config.auth?.method ?? "token") === "token" ? (
                  <Field label="Token">
                    <input
                      type="password"
                      value={config.auth?.token ?? ""}
                      onChange={(e) =>
                        update((c) => {
                          c.auth ??= {};
                          c.auth.token = e.target.value;
                        })
                      }
                      autoComplete="off"
                    />
                  </Field>
                ) : (
                  <OidcFields value={config} edit={update} />
                )}
                <Field label="传输协议">
                  <select
                    value={config.transport?.protocol ?? "tcp"}
                    onChange={(e) =>
                      update((c) => {
                        c.transport ??= {};
                        c.transport.protocol = e.target.value;
                      })
                    }
                  >
                    {["tcp", "kcp", "quic", "websocket", "wss"].map((p) => (
                      <option key={p}>{p}</option>
                    ))}
                  </select>
                </Field>
                <Field label="首次登录失败">
                  <select
                    value={config.loginFailExit === undefined ? "default" : String(config.loginFailExit)}
                    onChange={e => {
                      const choice = e.target.value;
                      update(c => {
                        if (choice === "default") delete c.loginFailExit;
                        else c.loginFailExit = choice === "true";
                      });
                    }}
                  >
                    <option value="default">默认 · 随服务启动时等待网络</option>
                    <option value="true">退出客户端</option>
                    <option value="false">由 frpc 自动重试</option>
                  </select>
                </Field>
                <label className="check">
                  <input
                    type="checkbox"
                    checked={config.transport?.tls?.enable !== false}
                    onChange={(e) =>
                      update((c) => {
                        c.transport ??= {};
                        c.transport.tls ??= {};
                        c.transport.tls.enable = e.target.checked;
                      })
                    }
                  />
                  <strong>TLS 加密连接</strong>
                </label>
                <p className="small muted" style={{ gridColumn: "1/-1" }}>
                  {config.loginFailExit === true
                    ? "首次登录失败后退出，即使随服务启动也不会等待网络恢复。"
                    : "随服务启动时，识别到临时网络故障会逐步延长间隔并持续重试。" +
                      (config.loginFailExit === false ? "手动启动最多尝试 30 次。" : "手动启动首次登录失败后退出。")}
                  明确的认证拒绝会停止重试，请先修正凭据。成功登录后的断线重连由 frpc 处理。
                  TLS 加密不自动证明服务器身份，托管模式对外部证书文件有限制。
                </p>
              </div>
              <AdvancedTransport value={config} edit={update}
                wireProtocolSupported={versionSupports(v.version, versions.map(x=>x.version), "0.69.0")} />
            </div>
            <div className="form-section">
              <div className="card-top">
                <h3>代理隧道 ({proxies(config).length})</h3>
                <Button
                  onClick={() => {
                    update((c) => {
                      c.proxies ??= [];
                      let n=c.proxies.length+1;while(c.proxies.some((p:Proxy)=>p.name==="proxy-"+n))n++;
                      const name="proxy-"+n;
                      c.proxies.push({
                        name,
                        type: "tcp",
                        localIP: "127.0.0.1",
                        localPort: 8080,
                        remotePort: 8080,
                      });
                      if(Array.isArray(c.start)&&c.start.length)c.start=[...c.start.filter((x:string)=>x!=="__frp_pilot_no_proxy__"),name];
                    });setProxyPage(Math.floor(proxyList.length/pageLimit));
                  }}
                >
                  <Plus size={16} /> 添加
                </Button>
              </div>
              {proxyList.slice(safeProxyPage*pageLimit,(safeProxyPage+1)*pageLimit).map((p, localIndex) => {const i=safeProxyPage*pageLimit+localIndex;return (
                <ProxyCard key={i} p={p} i={i} update={update} updateProxy={updateProxy} />
              )})}
              <Pagination label="编辑代理分页" page={safeProxyPage} total={proxyList.length} limit={pageLimit} onPage={setProxyPage}/>
            </div>
            <div className="form-section">
              <div className="card-top">
                <h3>访问者（私有隧道）</h3>
                <Button
                  onClick={() => {
                    update((c) => {
                      c.visitors ??= [];
                      let n=c.visitors.length+1;while(c.visitors.some((v:Obj)=>v.name==="visitor-"+n))n++;
                      c.visitors.push({
                        name: "visitor-" + n,
                        type: "stcp",
                        serverName: "",
                        secretKey: "",
                        bindAddr: "127.0.0.1",
                        bindPort: 9000,
                      });
                    });setVisitorPage(Math.floor(visitorList.length/pageLimit));
                  }}
                >
                  <Plus size={16} />
                  添加访问者
                </Button>
              </div>
              {visitorList.slice(safeVisitorPage*pageLimit,(safeVisitorPage+1)*pageLimit).map(
                (v: Obj, localIndex: number) => {const i=safeVisitorPage*pageLimit+localIndex;return (
                  <VisitorCard key={i} v={v} i={i} update={update} updateVisitor={updateVisitor} />
                )},
              )}
              <Pagination label="编辑访问者分页" page={safeVisitorPage} total={visitorList.length} limit={pageLimit} onPage={setVisitorPage}/>
            </div>
          </>
        )}
        </fieldset>
        {importing&&<p className="small muted" role="status">正在读取配置文件…</p>}
        {err && (
          <div className="banner error" role="alert">
            {err}
          </div>
        )}
        <div className="modal-footer">
          <Button disabled={busy} onClick={onClose}>取消</Button>
          <Button kind="primary" type="submit" disabled={busy||importing}>
            <Check size={16} />
            {busy ? "保存中…" : "保存配置"}
          </Button>
        </div>
      </form>
    </Modal>
  );
}

// Stable row props and structural sharing keep unrelated advanced fields out
// of the typing render path, including polling-driven parent rerenders.
const ProxyCard=React.memo(function ProxyCard({p,i,update,updateProxy}:{
  p:Proxy;i:number;update:(fn:(c:Obj)=>void)=>void;updateProxy:(i:number,fn:(p:Proxy)=>void)=>void
}) {
  return (
                <div
                  key={i}
                  id={"editor-proxy-"+p.name}
                  className="card"
                  style={{ marginBottom: 12, boxShadow: "none", padding: 15 }}
                >
                  <div className="card-top">
                    <strong>{p.name || "未命名"}</strong>
                    <button
                      className="icon-btn"
                      aria-label="删除隧道"
                      type="button"
                      onClick={() => update((c) => {const [removed]=c.proxies.splice(i,1);if(Array.isArray(c.start)&&c.start.length){c.start=c.start.filter((x:string)=>x!==removed.name);if(!c.start.length)c.start=["__frp_pilot_no_proxy__"]}})}
                    >
                      <Trash2 size={16} />
                    </button>
                  </div>
                  <div className="form-grid">
                    <Field label="名称">
                      <input
                        required
                        value={p.name ?? ""}
                        onChange={(e) =>
                          updateProxy(i, (x) => (x.name = e.target.value))
                        }
                      />
                    </Field>
                    <Field label="类型" help="切换类型会清除不兼容的专属参数；共同参数与其他导入字段保留。">
                      <select
                        value={p.type}
                        onChange={(e) =>
                          updateProxy(i, (x) => setProxyType(x, e.target.value))
                        }
                      >
                        {[
                          "tcp",
                          "udp",
                          "http",
                          "https",
                          "stcp",
                          "xtcp",
                          "sudp",
                          "tcpmux",
                        ].map((t) => (
                          <option value={t} key={t}>
                            {t.toUpperCase()}
                          </option>
                        ))}
                      </select>
                    </Field>
                    <Field label="本地地址">
                      <input
                        value={p.localIP ?? ""}
                        onChange={(e) =>
                          updateProxy(i, (x) => (x.localIP = e.target.value))
                        }
                      />
                    </Field>
                    <Field label="本地端口">
                      <input
                        type="number"
                        min={1}
                        max={65535}
                        required
                        value={p.localPort ?? ""}
                        onChange={(e) =>
                          updateProxy(
                            i,
                            (x) => (x.localPort = Number(e.target.value)),
                          )
                        }
                      />
                    </Field>
                    {["tcp", "udp"].includes(p.type) && (
                      <Field label="远程端口">
                        <input
                          type="number"
                          min={0}
                          max={65535}
                          required
                          value={p.remotePort ?? ""}
                          onChange={(e) =>
                            updateProxy(
                              i,
                              (x) => (x.remotePort = Number(e.target.value)),
                            )
                          }
                        />
                      </Field>
                    )}
                    {["http", "https", "tcpmux"].includes(p.type) && (
                      <ListField value={p} edit={(fn)=>updateProxy(i, fn)}
                        path={["customDomains"]} label="域名（逗号分隔）" />
                    )}
                    {["stcp", "xtcp", "sudp"].includes(p.type) && (
                      <Field label="共享密钥">
                        <input
                          type="password"
                          value={p.secretKey ?? ""}
                          onChange={(e) =>
                            updateProxy(
                              i,
                              (x) => (x.secretKey = e.target.value),
                            )
                          }
                        />
                      </Field>
                    )}
                    <label className="check">
                      <input
                        type="checkbox"
                        checked={p.transport?.useEncryption === true}
                        onChange={(e) =>
                          updateProxy(i, (x) => {
                            x.transport ??= {};
                            x.transport.useEncryption = e.target.checked;
                          })
                        }
                      />
                      <strong>代理传输加密</strong>
                    </label>
                    <Field label="带宽上限" help="留空表示不指定，例如 1MB。">
                      <input
                        value={p.transport?.bandwidthLimit ?? ""}
                        onChange={(e) =>
                          updateProxy(i, (x) => {
                            x.transport ??= {};
                            if (e.target.value)
                              x.transport.bandwidthLimit = e.target.value;
                            else delete x.transport.bandwidthLimit;
                          })
                        }
                      />
                    </Field>
                    <label className="check">
                      <input
                        type="checkbox"
                        checked={p.transport?.useCompression === true}
                        onChange={(e) =>
                          updateProxy(i, (x) => {
                            x.transport ??= {};
                            x.transport.useCompression = e.target.checked;
                          })
                        }
                      />
                      <strong>代理传输压缩</strong>
                    </label>
                  </div>
                  <AdvancedProxy value={p} edit={(fn)=>updateProxy(i, fn)} kind={p.type} />
                </div>
  );
});
const VisitorCard=React.memo(function VisitorCard({v,i,update,updateVisitor}:{
  v:Obj;i:number;update:(fn:(c:Obj)=>void)=>void;updateVisitor:(i:number,fn:(p:Obj)=>void)=>void
}) {
  return (
                  <div
                    key={i}
                    className="card"
                    style={{ marginBottom: 12, boxShadow: "none", padding: 15 }}
                  >
                    <div className="card-top">
                      <strong>{v.name}</strong>
                      <Button
                        kind="danger"
                        onClick={() => update((c) => c.visitors.splice(i, 1))}
                      >
                        <Trash2 size={15} />
                        移除
                      </Button>
                    </div>
                    <div className="form-grid">
                      <Field label="访问者名称">
                        <input
                          required
                          value={v.name ?? ""}
                          onChange={(e) =>
                            updateVisitor(i, (x) => (x.name = e.target.value))
                          }
                        />
                      </Field>
                      <Field label="访问者类型" help="切换类型会清除不适用的打洞专属参数。">
                        <select
                          value={v.type}
                          onChange={(e) =>
                            updateVisitor(i, (x) => setVisitorType(x, e.target.value))
                          }
                        >
                          {["stcp", "xtcp", "sudp"].map((t) => (
                            <option key={t} value={t}>
                              {t.toUpperCase()}
                            </option>
                          ))}
                        </select>
                      </Field>
                      <Field label="服务代理名称">
                        <input
                          required
                          value={v.serverName ?? ""}
                          onChange={(e) =>
                            updateVisitor(
                              i,
                              (x) => (x.serverName = e.target.value),
                            )
                          }
                        />
                      </Field>
                      <Field label="访问密钥">
                        <input
                          type="password"
                          value={v.secretKey ?? ""}
                          onChange={(e) =>
                            updateVisitor(
                              i,
                              (x) => (x.secretKey = e.target.value),
                            )
                          }
                        />
                      </Field>
                      <Field label="监听地址">
                        <input
                          required
                          value={v.bindAddr ?? "127.0.0.1"}
                          onChange={(e) =>
                            updateVisitor(
                              i,
                              (x) => (x.bindAddr = e.target.value),
                            )
                          }
                        />
                      </Field>
                      <Field label="监听端口" help="-1 表示不监听物理端口，通常用作其他访问者的回退。">
                        <input
                          type="number"
                          min={-1}
                          max={65535}
                          required
                          value={v.bindPort ?? 9000}
                          onChange={(e) =>
                            updateVisitor(
                              i,
                              (x) => (x.bindPort = Number(e.target.value)),
                            )
                          }
                        />
                      </Field>
                    </div>
                    <AdvancedVisitor value={v} edit={(fn)=>updateVisitor(i, fn)} kind={v.type} />
                  </div>
  );
});
