// Shared Web/Tauri clients retain browser-local preferences. Electron uses an
// authenticated, fixed-schema sidecar endpoint because its origin is ephemeral.
import {useEffect,useRef,useState} from "react";
import {api,ApiError} from "./api";
const route="/desktop-preferences";
export type DesktopPreferences={theme:"system"|"light"|"dark";effects:"auto"|"reduced"|"full";metrics_interval_ms:5000|10000|30000|60000};
const defaults:DesktopPreferences={theme:"system",effects:"auto",metrics_interval_ms:10000};
export function validatedPrefs(v:unknown):DesktopPreferences {
  if(!v || typeof v!=="object")throw Error("无效界面设置");
  const p=v as Record<string,unknown>;
  if(!["system","light","dark"].includes(p.theme as string)||!["auto","reduced","full"].includes(p.effects as string)||
      ![5000,10000,30000,60000].includes(p.metrics_interval_ms as number))throw Error("无效界面设置");
  return {theme:p.theme as DesktopPreferences["theme"],effects:p.effects as DesktopPreferences["effects"],metrics_interval_ms:p.metrics_interval_ms as DesktopPreferences["metrics_interval_ms"]};
}
function localPrefs():DesktopPreferences{
  try {
    const theme=localStorage.getItem("theme");
    const effects=localStorage.getItem("visualEffects");
    const interval=Number(localStorage.getItem("metricsInterval"));
    return validatedPrefs({theme:["system","light","dark"].includes(theme??"")?theme:"system",effects:["auto","reduced","full"].includes(effects??"")?effects:"auto",metrics_interval_ms:[5000,10000,30000,60000].includes(interval)?interval:10000});
  }catch{return defaults;}
}
// This marker selects a UI, not a permission. Rust must authorize both reads
// and writes even if a different browser sends the same User-Agent.
export const electronMarker=/(?:^| )FrpPilotElectron\/1(?: |$)/.test(navigator.userAgent);
export function useDesktopPreferences(mode:string|null, authenticated:boolean,onUnauthorized:()=>void){
  const native=electronMarker&&mode==="desktop", waitingMode=electronMarker&&mode===null;
  const [preferences,setPreferences]=useState(localPrefs);
  const ref=useRef(preferences);
  const [phase,setPhase]=useState<"idle"|"loading"|"ready"|"saving"|"error"|"readonly">("idle");
  const [message,setMessage]=useState("");
  const [retryKey,retry]=useState(0);
  const epoch=useRef(0),inflight=useRef(false),ready=useRef(false),blockedUntilReload=useRef(false);
  const unauthorized=useRef(onUnauthorized);unauthorized.current=onUnauthorized;
  const apply=(p:DesktopPreferences)=>{ref.current=p;setPreferences(p);};
  useEffect(()=>{
    // An earlier session's slow read must not replace preferences after lock,
    // reconnect, or retry, even if its promise resolves after cleanup.
    const id=++epoch.current;
    ready.current=false;inflight.current=false;
    if(!native||!authenticated){setPhase("idle");setMessage("");return;}
    const ctrl=new AbortController();setPhase("loading");setMessage("");
    void api<unknown>(route,"GET",undefined,ctrl.signal).then(p=>{
      if(ctrl.signal.aborted||epoch.current!==id)return;
      apply(validatedPrefs(p));
      if(blockedUntilReload.current){
        ready.current=false;setPhase("readonly");setMessage("已重新读取当前设置。之前的保存结果不确定，须重新打开管理界面后才能再次修改。");
      }else{ready.current=true;setPhase("ready");}
    }).catch((error:unknown)=>{
      if(ctrl.signal.aborted||epoch.current!==id)return;
      if(error instanceof ApiError&&error.status===401){unauthorized.current();return;}
      setPhase("error");setMessage("无法读取已保存的界面设置，请重新读取。");
    });
    return ()=>{ctrl.abort();++epoch.current;ready.current=false;inflight.current=false;};
  },[native,authenticated,retryKey]);
  function change(key:keyof DesktopPreferences,value:string|number){
    try {
      const next=validatedPrefs({...ref.current,[key]:value});
      if(waitingMode)return;
      if(!native){apply(next);return;}
      if(!authenticated||!ready.current||inflight.current||blockedUntilReload.current)return;
      const id=epoch.current;inflight.current=true;setPhase("saving");setMessage("");
      void api<unknown>(route,"PUT",next).then(result=>{
        if(id!==epoch.current)return;
        apply(validatedPrefs(result));setPhase("ready");
      }).catch((error:unknown)=>{
        if(id!==epoch.current)return;
        if(error instanceof ApiError&&error.status===401){unauthorized.current();return;}
        // The API's ambiguity gate remains active for the lifetime of this
        // renderer. Reconciliation must not pretend that it clears the gate.
        const definite=error instanceof ApiError&&error.status>=400&&error.status<500&&error.status!==408;
        if(!definite)blockedUntilReload.current=true;
        ready.current=false;setPhase("error");
        setMessage(definite?"保存请求未完成。请重新读取设置后再尝试。":"保存结果不确定，请重新读取。重新打开管理界面之前不能再次修改。");
      }).finally(()=>{if(id===epoch.current)inflight.current=false;});
    }catch{/* only the enumerated UI controls can request valid settings */}
  }
  return {preferences,disabled:waitingMode||(native&&phase!=="ready"),message,
          pending:native&&(phase==="loading"||phase==="saving"),requiresReload:native&&blockedUntilReload.current,retry:()=>retry(x=>x+1),change};
}
