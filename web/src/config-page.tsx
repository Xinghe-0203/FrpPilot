import React, {useEffect,useState,useRef} from "react";
import {CloudDownload,FileText,Eye,Edit3,RefreshCw} from "lucide-react";
import {api,enc,ApiError,exportText,type Profile,type Runtime} from "./api";
import {Button,Card,Field} from "./components";
import {readConfig} from "./config";
import {redactDiagnostic} from "./operations";

export function ConfigPage({profile,runtime,onSaved,desktop=false}:{
  profile:Profile;runtime?:Runtime;onSaved:()=>Promise<void>;desktop?:boolean
}) {
  const [preview,setPreview]=useState(""),[raw,setRaw]=useState<string|null>(null),[err,setErr]=useState(""),[busy,setBusy]=useState(false),[revision,setRevision]=useState(0),[outcome,setOutcome]=useState("");
  const file=useRef<HTMLInputElement>(null);
  const original=useRef<Profile|null>(null);
  const running=runtime?.state==="running";
  const locked=["starting","stopping","restarting"].includes(runtime?.state??"");
  const generation=useRef(0);
  useEffect(()=>{
    const ctrl=new AbortController(); generation.current++;
    setPreview("");setRaw(null);setErr("");original.current=null;
    api<{config_toml:string}>("/profiles/"+enc(profile.id)+"/config-preview","GET",undefined,ctrl.signal).then(v=>{if(!ctrl.signal.aborted)setPreview(v.config_toml)}).catch(e=>{if(!ctrl.signal.aborted)setErr(redactDiagnostic(String(e)))});
    return ()=>{ctrl.abort();generation.current++};
  },[profile.id,revision]);
  async function reveal(){
    if(!window.confirm("完整 TOML 可能含认证凭据，仅在可信设备查看。继续？"))return;
    const g=generation.current;setBusy(true);setErr("");
    try{const p=await api<Profile>("/profiles/"+enc(profile.id));if(g===generation.current){setRaw(p.config_toml??"");original.current=p;}}
    catch(e){if(g===generation.current)setErr(redactDiagnostic(String(e)));}
    finally{if(g===generation.current)setBusy(false);}
  }
  async function save(){
    if(raw===null||locked||busy)return;
    const saved=original.current;if(!saved?.revision){setErr("配置版本未知，请重新加载完整配置。");return}
    if(!window.confirm(running?"保存配置需要先验证并停止、重启客户端。现有连接将短暂中断，继续？":"保存完整配置将替换该客户端的配置内容。继续？"))return;
    setBusy(true);setErr("");setOutcome("");
    try{try{readConfig(raw)}catch{throw Error("无法解析 TOML，请检查配置语法。")}const input={name:saved.name,enabled:saved.enabled,auto_start:saved.auto_start,version:saved.version,config_toml:raw};
    if(running){const v=await api<{ok:boolean;saved:boolean;restarted:boolean;error?:string}>("/profiles/"+enc(profile.id)+"/config-apply","POST",{profile:input,restart:true},undefined,saved.revision);if(!v.saved)throw Error(v.error??"未保存配置");setRaw(null);setRevision(x=>x+1);await onSaved();setOutcome(v.ok?"配置已保存"+(v.restarted?"；客户端已重新启动":""):"配置已保存，但后续操作失败："+redactDiagnostic(v.error??"请检查状态"));}
    else{await api("/profiles/"+enc(profile.id),"PATCH",input,undefined,saved.revision);setRaw(null);setRevision(x=>x+1);await onSaved();setOutcome("配置已保存")}}
    catch(e){setErr(e instanceof ApiError&&e.status===409?"配置已在别处修改。保留当前未保存内容；请先导出草稿，再重新加载和核对。":redactDiagnostic(String(e)));}finally{setBusy(false);}
  }
  async function download(value:string,name:string){
    if(busy)return;
    setBusy(true);setErr("");
    try{await exportText(name,value,desktop);setOutcome("已提交配置文件下载，请检查保存结果。")}
    catch(e){setErr("导出失败："+redactDiagnostic(String(e)))}
    finally{setBusy(false)}
  }
  return <Card title="frpc.toml" subtitle="默认仅显示服务端生成的脱敏副本。完整配置可能包含明文凭据；运行中保存需确认验证、停止和重启客户端。"
    action={<div className="actions">
      <Button disabled={busy} onClick={()=>{setRaw(null);setRevision(x=>x+1)}}><RefreshCw size={15}/>刷新脱敏预览</Button>
      <Button disabled={!preview||busy} onClick={()=>void download(preview,"frpc.redacted.toml")}><CloudDownload size={15}/>导出脱敏</Button>
      <Button kind="primary" disabled={raw!==null||busy} onClick={()=>void reveal()}><Eye size={15}/>查看 / 编辑完整 TOML</Button>
    </div>}>
    {outcome&&<div role="status" className={"banner "+(outcome.includes("失败")?"error":"success")}>{outcome}</div>}
    {err&&<div role="alert" className="banner error">{err}</div>}
    {raw===null?<div className="toml-preview" tabIndex={0} role="region" aria-label="脱敏配置预览">
      <RedactedPreview preview={preview}/>
    </div>:<>
      <p className="banner" role="status">已显示完整配置，可能包含 Token、密码等敏感信息。关闭后恢复脱敏预览。</p>
      <Field label="完整 frpc.toml"><textarea className="toml-editor" rows={20} spellCheck={false} readOnly={locked} value={raw} onChange={e=>setRaw(e.target.value)}/></Field>
      <div className="actions" style={{marginTop:12}}>
        <Button disabled={locked||busy} onClick={()=>file.current?.click()}><FileText size={15}/>导入 TOML</Button>
        <input ref={file} type="file" accept=".toml,text/plain" hidden onChange={async e=>{const f=e.target.files?.[0];e.target.value="";if(!f||locked)return;if(f.size>262144){setErr("文件超出 256 KiB 限制");return}if(window.confirm("导入文件将替换当前编辑内容，尚未保存。继续？"))setRaw(await f.text())}}/>
        <Button disabled={busy} onClick={()=>{if(window.confirm("完整配置含潜在明文凭据。确认导出到可信设备？"))void download(raw,"frpc.toml")}}><CloudDownload size={15}/>导出完整配置</Button>
        <Button onClick={()=>setRaw(null)}>隐藏 / 放弃编辑</Button>
        <Button kind="primary" disabled={busy||locked} onClick={()=>void save()}><Edit3 size={15}/>保存配置</Button>
      </div>
    </>}
    <p className="small muted" style={{marginTop:12}}>脱敏副本用于审阅，不用于完整恢复。完整配置不应公开分享；导入前检查来源。</p>
  </Card>
}

// The redacted server response is unchanged during runtime polling. For very
// large configurations preserve all selectable text without thousands of
// syntax-highlight DOM nodes (the raw editor is already a single textarea).
const RedactedPreview=React.memo(function RedactedPreview({preview}:{preview:string}){
  if(!preview)return <p className="muted">正在读取脱敏配置…</p>;
  const lines=preview.split("\n");
  if(lines.length>1000)return <pre style={{margin:0,padding:"0 16px",font:"inherit",whiteSpace:"pre",minWidth:"max-content"}}>{preview}</pre>;
  return <>{lines.map((line,i)=>{const m=line.match(/^(\s*)([^=]+)(=)(.*)$/);return <div key={i} className="toml-line"><span aria-hidden="true" className="toml-number">{i+1}</span><code>{line.trimStart().startsWith("#")?<span className="toml-comment">{line}</span>:line.trimStart().startsWith("[")?<span className="toml-table">{line}</span>:m?<>{m[1]}<span className="toml-key">{m[2]}</span>{m[3]}<span className="toml-value">{m[4]}</span></>:line}</code></div>})}</>;
});
