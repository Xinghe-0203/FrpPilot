import React, {useEffect,useState,useRef} from "react";
import {CloudDownload,FileText,Eye,Edit3,RefreshCw} from "lucide-react";
import {api,enc,ApiError,exportText,type Profile,type Runtime} from "./api";
import {Button,Card,Field} from "./components";
import {configFileLimit,readConfig,readConfigFile} from "./config";
import {redactDiagnostic} from "./operations";

export function ConfigPage({profile,runtime,onSaved,desktop=false}:{
  profile:Profile;runtime?:Runtime;onSaved:()=>Promise<void>;desktop?:boolean
}) {
  const [preview,setPreview]=useState(""),[raw,setRaw]=useState<string|null>(null),[err,setErr]=useState(""),[busy,setBusy]=useState(false),[revision,setRevision]=useState(0),[outcome,setOutcome]=useState("");
  const file=useRef<HTMLInputElement>(null);
  const importFlight=useRef<AbortController|null>(null);
  const [importing,setImporting]=useState(false);
  const [previewError,setPreviewError]=useState("");
  const original=useRef<Profile|null>(null);
  const running=runtime?.state==="running";
  const locked=["starting","stopping","restarting"].includes(runtime?.state??"");
  const generation=useRef(0);
  useEffect(()=>{
    const ctrl=new AbortController(); generation.current++;
    setPreview("");setPreviewError("");setRaw(null);setErr("");original.current=null;
    api<{config_toml:string;redacted:boolean}>("/profiles/"+enc(profile.id)+"/config-preview","GET",undefined,ctrl.signal).then(v=>{
      if(v?.redacted!==true||typeof v.config_toml!=="string"||!v.config_toml.trim())throw Error("未收到有效的脱敏副本。");
      if(!ctrl.signal.aborted)setPreview(v.config_toml)
    }).catch(e=>{if(!ctrl.signal.aborted)setPreviewError(redactDiagnostic(String(e)))});
    return ()=>{ctrl.abort();importFlight.current?.abort();generation.current++};
  },[profile.id,revision]);
  async function reveal(){
    if(!window.confirm("完整 TOML 可能含认证凭据，仅在可信设备查看。继续？"))return;
    const g=generation.current;setBusy(true);setErr("");setOutcome("");
    try{
      const p=await api<Profile>("/profiles/"+enc(profile.id));
      if(p?.id!==profile.id||typeof p.config_toml!=="string")throw Error("未能读取完整配置，请刷新后重试。");
      if(g===generation.current){setRaw(p.config_toml);original.current=p;}
    }
    catch(e){if(g===generation.current)setErr(redactDiagnostic(String(e)));}
    finally{if(g===generation.current)setBusy(false);}
  }
  function hide(){
    importFlight.current?.abort();
    importFlight.current=null;
    original.current=null;
    setImporting(false);setRaw(null);setErr("");setOutcome("");
  }
  async function importToml(e:React.ChangeEvent<HTMLInputElement>){
    const f=e.currentTarget.files?.[0];
    e.currentTarget.value="";
    if(!f||locked||busy||importFlight.current||raw===null)return;
    setErr("");setOutcome("");
    if(f.size>configFileLimit){setErr("文件超出 256 KiB 限制");return}
    if(!window.confirm("导入文件将替换当前编辑内容，尚未保存。继续？"))return;
    const ctrl=new AbortController();
    importFlight.current=ctrl;setImporting(true);
    try{
      const text=await readConfigFile(f,ctrl.signal);
      if(!ctrl.signal.aborted)setRaw(text);
    }catch(e){
      if(!ctrl.signal.aborted)setErr(redactDiagnostic(String(e)));
    }finally{
      if(!ctrl.signal.aborted){importFlight.current=null;setImporting(false)}
    }
  }
  async function save(){
    if(raw===null||locked||busy||importFlight.current)return;
    const saved=original.current;if(!saved?.revision){setErr("配置版本未知，请重新加载完整配置。");return}
    if(!window.confirm(running?"保存配置需要先验证并停止、重启客户端。现有连接将短暂中断，继续？":"保存完整配置将替换该客户端的配置内容。继续？"))return;
    setBusy(true);setErr("");setOutcome("");
    try{
      readConfig(raw);
      const input={name:saved.name,enabled:saved.enabled,auto_start:saved.auto_start,version:saved.version,config_toml:raw};
      let message="配置已保存";
      if(running){
        const v=await api<{ok:boolean;saved:boolean;restarted:boolean;error?:string}>(
          "/profiles/"+enc(profile.id)+"/config-apply","POST",{profile:input,restart:true},undefined,saved.revision);
        if(!v.saved)throw Error(v.error??"未保存配置");
        if(!v.ok)message+="，但后续操作失败："+redactDiagnostic(v.error??"请检查状态");
        else if(v.restarted)message+="，客户端已重新启动";
      }else{
        await api("/profiles/"+enc(profile.id),"PATCH",input,undefined,saved.revision);
      }
      original.current=null;setRaw(null);setRevision(x=>x+1);setOutcome(message);
      try{await onSaved()}catch{setOutcome(message+"。状态刷新失败，请手动刷新。")}
    }catch(e){
      setErr(e instanceof ApiError&&e.status===409?"配置已在别处修改。保留当前未保存内容；请先导出草稿，再重新加载和核对。":redactDiagnostic(String(e)));
    }finally{setBusy(false)}
  }
  async function download(value:string,name:string){
    if(busy||importFlight.current)return;
    setBusy(true);setErr("");setOutcome("");
    try{await exportText(name,value,desktop);setOutcome("已提交配置文件下载，请检查保存结果。")}
    catch(e){setErr("导出失败："+redactDiagnostic(String(e)))}
    finally{setBusy(false)}
  }
  return <Card title="frpc.toml" subtitle="默认仅显示服务端生成的脱敏副本。完整配置可能包含明文凭据；运行中保存需确认验证、停止和重启客户端。"
    action={<div className="actions">
      <Button disabled={busy||importing} onClick={()=>{
        if(raw!==null&&raw!==original.current?.config_toml&&!window.confirm("刷新将放弃尚未保存的编辑，继续？"))return;
        hide();setRevision(x=>x+1)
      }}><RefreshCw size={15}/>刷新脱敏预览</Button>
      <Button disabled={!preview||busy||importing} onClick={()=>void download(preview,"frpc.redacted.toml")}><CloudDownload size={15}/>导出脱敏</Button>
      <Button kind="primary" disabled={raw!==null||busy} onClick={()=>void reveal()}><Eye size={15}/>查看 / 编辑完整 TOML</Button>
    </div>}>
    {outcome&&<div role="status" className={"banner "+(outcome.includes("失败")?"error":"success")}>{outcome}</div>}
    {err&&<div role="alert" className="banner error">{err}</div>}
    {raw===null?<div className="toml-preview" tabIndex={0} role="region" aria-label="脱敏配置预览">
      {previewError?<p role="alert" className="banner error">脱敏预览读取失败，请刷新重试。{previewError}</p>:<RedactedPreview preview={preview}/>}
    </div>:<>
      <p className="banner" role="status">已显示完整配置，可能包含 Token、密码等敏感信息。关闭后恢复脱敏预览。</p>
      <Field label="完整 frpc.toml"><textarea className="toml-editor" rows={20} spellCheck={false} readOnly={locked||busy||importing} value={raw} onChange={e=>setRaw(e.target.value)}/></Field>
      {importing&&<p role="status" className="small muted">正在读取配置文件…</p>}
      <div className="actions" style={{marginTop:12}}>
        <Button disabled={locked||busy||importing} onClick={()=>file.current?.click()}><FileText size={15}/>导入 TOML</Button>
        <input ref={file} type="file" accept=".toml,text/plain" hidden onChange={importToml}/>
        <Button disabled={busy||importing} onClick={()=>{if(window.confirm("完整配置含潜在明文凭据。确认导出到可信设备？"))void download(raw,"frpc.toml")}}><CloudDownload size={15}/>导出完整配置</Button>
        <Button onClick={hide}>隐藏 / 放弃编辑</Button>
        <Button kind="primary" disabled={busy||locked||importing} onClick={()=>void save()}><Edit3 size={15}/>保存配置</Button>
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
