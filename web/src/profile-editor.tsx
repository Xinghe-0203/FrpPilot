import React, { useState } from "react";
import { Plus, Trash2, Check } from "lucide-react";
import { ApiError,exportText,type Input, type Version } from "./api";
import {
  readConfig,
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
    [raw, setRaw] = useState(()=>{try{readConfig(initial.config_toml);return false}catch{return true}}),
    [err, setErr] = useState(""),
    [busy, setBusy] = useState(false);
  const pageLimit=6;
  const [proxyPage,setProxyPage]=useState(()=>{try{return Math.max(0,Math.floor(proxies(readConfig(initial.config_toml)).findIndex(p=>p.name===focusProxy)/pageLimit))}catch{return 0}});
  const [visitorPage,setVisitorPage]=useState(0);
  const {config,parseError}=React.useMemo(()=>{if(raw)return {config:{} as Obj,parseError:""};try{return {config:readConfig(v.config_toml),parseError:""}}catch(e){return {config:{} as Obj,parseError:String(e)}}},[v.config_toml,raw]);
  const proxyList=proxies(config),visitorList:Obj[]=Array.isArray(config.visitors)?config.visitors:[];
  const safeProxyPage=Math.min(proxyPage,Math.max(0,Math.ceil(proxyList.length/pageLimit)-1));
  const safeVisitorPage=Math.min(visitorPage,Math.max(0,Math.ceil(visitorList.length/pageLimit)-1));
  React.useEffect(()=>{if(focusProxy)requestAnimationFrame(()=>document.getElementById("editor-proxy-"+focusProxy)?.scrollIntoView({block:"center"}))},[focusProxy]);
  const update = (fn: (c: Obj) => void) => {
    try {
      let c = readConfig(v.config_toml);
      fn(c);
      setV({ ...v, config_toml: writeConfig(c) });
    } catch (e) {
      setErr(String(e));
    }
  };
  const updateProxy = (i: number, fn: (p: Proxy) => void) =>
    update((c) => {const oldName=c.proxies[i].name;fn(c.proxies[i]);const newName=c.proxies[i].name;if(oldName!==newName&&Array.isArray(c.start))c.start=c.start.map((name:string)=>name===oldName?newName:name)});
  const updateVisitor = (i: number, fn: (p: Obj) => void) =>
    update((c) => fn(c.visitors[i]));
  async function submit(e: React.FormEvent) {
    e.preventDefault();
    if(busy)return;
    setErr("");
    try {
      const verified=readConfig(v.config_toml);
      // Paginated structured forms retain all values, including offscreen required inputs.
      if(!raw){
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
      await onSave(v);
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
          <Button onClick={() => {if(raw){try{readConfig(v.config_toml);setErr("")}catch(e){setErr(String(e));return}}setRaw(!raw)}} kind="ghost">
            {raw ? "结构化编辑" : "原始 TOML"}
          </Button>
          <label className="btn" style={{ cursor: "pointer" }}>
            导入 TOML
            <input
              type="file"
              accept=".toml,text/plain"
              style={{ position: "absolute", width: 1, height: 1, opacity: 0 }}
              onChange={async (e) => {
                const f = e.target.files?.[0];
                if (f) {
                  if (f.size > 262144) {
                    setErr("文件超出 256 KiB 限制");
                    return;
                  }
                  if (!window.confirm("导入将替换当前编辑器的配置内容，继续？"))
                    return;
                  setV((x) => ({ ...x, config_toml: "" }));
                  const text = await f.text();
                  setV((x) => ({ ...x, config_toml: text }));
                  setRaw(true);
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
              try { await exportText("frpc.toml",v.config_toml,desktop); }
              catch (e) {setErr("导出失败："+String(e));}
              finally{setBusy(false);}
            }}
          >
            导出 TOML
          </Button>
        </div>
        {raw || parseError ? (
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
                  help="按连接流量需要唯一、稳定且显式设置的 clientID；不要与其他客户端共用。"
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
                <label className="check">
                  <input
                    type="checkbox"
                    checked={config.loginFailExit !== false}
                    onChange={(e) =>
                      update((c) => (c.loginFailExit = e.target.checked))
                    }
                  />
                  <strong>首次登录失败自动退出（取消后最多尝试 30 次）</strong>
                </label>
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
                  TLS
                  加密不自动证明服务器身份；托管模式对外部证书文件有限制。初次登录重试上限为
                  30 次；曾登录成功后的网络恢复由 FRP
                  管理。已知认证错误需要修正配置后手动重试。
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
                )},
              )}
              <Pagination label="编辑访问者分页" page={safeVisitorPage} total={visitorList.length} limit={pageLimit} onPage={setVisitorPage}/>
            </div>
          </>
        )}
        {(err || parseError) && (
          <div className="banner error" role="alert">
            {err || parseError}
          </div>
        )}
        <div className="modal-footer">
          <Button disabled={busy} onClick={onClose}>取消</Button>
          <Button kind="primary" type="submit" disabled={busy || !!parseError}>
            <Check size={16} />
            {busy ? "保存中…" : "保存配置"}
          </Button>
        </div>
      </form>
    </Modal>
  );
}
