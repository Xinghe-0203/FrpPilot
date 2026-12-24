import React,{useEffect,useLayoutEffect,useMemo,useRef,useState} from "react";
import {CloudDownload,Copy} from "lucide-react";
import {api,enc,date,exportText,type Log} from "./api";
import {Head,Card,Button,Field,Badge,type Notice} from "./components";
import {redactDiagnostic,safeLogText} from "./operations";
import {emptyRing,updateRing} from "./log-model";
import {usePageVisible} from "./hooks";

export type LogPreferences={search:string;level:string;paused:boolean;follow:boolean;profileId?:string};

const LogLine=React.memo(function LogLine({timestamp,level,message}:Log){
  return (
    <div className={"log-line log-"+level.toLowerCase().replace(/[^a-z]/g,"")}>
      <span className="muted">{date(timestamp)}</span> [{level}] {redactDiagnostic(message)}
    </div>
  );
});
export function LogWorkspace({selectedLog,setSelectedLog,profileOptions,preferences,desktop,action,unauthorized,setNotice,working}:{
  selectedLog:string;setSelectedLog:(id:string)=>void;profileOptions:React.ReactNode;preferences:React.RefObject<LogPreferences>;desktop:boolean;
  action:(key:string,run:()=>Promise<unknown>,message:string)=>Promise<void>;unauthorized:(e:unknown)=>boolean;setNotice:(notice:Notice)=>void;working:boolean;
}) {
  const foreground=usePageVisible();
  const mounted=useRef(true);useEffect(()=>{mounted.current=true;return ()=>{mounted.current=false}},[]);
  const latest=useRef({unauthorized});latest.current={unauthorized};
  const currentLog=useRef(selectedLog);currentLog.current=selectedLog;
  const logBox=useRef<HTMLDivElement>(null),lastLogRead=useRef({id:"",refresh:-1});
  // Namespacing protects the very first render of a newly selected client:
  // never show (or enable copying/clearing) the previous client's rows while
  // its request is being aborted and the new snapshot is loading.
  const [snapshot,setSnapshot]=useState({id:selectedLog,ring:emptyRing,error:""});
  const currentSnapshot=snapshot.id===selectedLog?snapshot:null;
  const logs=currentSnapshot?.ring.rows??emptyRing.rows,logError=currentSnapshot?.error??"";
  const resetRows=(id:string)=>setSnapshot({id,ring:emptyRing,error:""});
  const [logSearch,setLogSearch]=useState(preferences.current.search),[logLevel,setLogLevel]=useState(preferences.current.profileId===selectedLog?preferences.current.level:"all");
  const [logPaused,setLogPaused]=useState(preferences.current.profileId===selectedLog?preferences.current.paused:false),[logFollow,setLogFollow]=useState(preferences.current.follow),[logRefresh,setLogRefresh]=useState(0);
  const previousClient=useRef(selectedLog);
  const followArmed=useRef(logFollow); // A deliberate uncheck must not be undone by a layout scroll.
  // Both the sidebar and local selector drive the same ID. Per-client filters
  // must never silently carry across an ID change or a remount for another ID.
  useLayoutEffect(()=>{
    if(previousClient.current!==selectedLog){
      previousClient.current=selectedLog;setLogPaused(false);setLogLevel("all");
      preferences.current={search:logSearch,level:"all",paused:false,follow:logFollow,profileId:selectedLog};
    }else preferences.current={search:logSearch,level:logLevel,paused:logPaused,follow:logFollow,profileId:selectedLog};
  },[selectedLog,logSearch,logLevel,logPaused,logFollow,preferences]);
  useEffect(() => {
    if(!selectedLog){resetRows("");return;}
    if(!foreground)return;
    const previous=lastLogRead.current;
    if(previous.id!==selectedLog)resetRows(selectedLog);
    if(logPaused&&previous.id===selectedLog&&previous.refresh===logRefresh)return;
    lastLogRead.current={id:selectedLog,refresh:logRefresh};
    const ctrl = new AbortController();
    let timer: ReturnType<typeof setTimeout>;
    const run = async () => {
      try {
        const v = await api<Log[]>(
          "/profiles/" + enc(selectedLog) + "/logs",
          "GET",
          undefined,
          ctrl.signal,
        );
        if (!ctrl.signal.aborted&&currentLog.current===selectedLog) {
          setSnapshot(old=>{
            const ring=updateRing(old.id===selectedLog?old.ring:emptyRing,v);
            return old.id===selectedLog&&ring===old.ring&&!old.error?old:{id:selectedLog,ring,error:""};
          });
        }
      } catch (e) {
        if (!ctrl.signal.aborted&&currentLog.current===selectedLog&&!latest.current.unauthorized(e)) setSnapshot(old=>({id:selectedLog,ring:old.id===selectedLog?old.ring:emptyRing,error:String(e)}));
      }
      if (!ctrl.signal.aborted && !logPaused) timer = setTimeout(run, 2500);
    };
    void run();
    return () => {
      ctrl.abort();
      clearTimeout(timer);
    };
  }, [selectedLog,logPaused,logRefresh,foreground]);
  const availableLevels=useMemo(()=>[...new Set([...logs.map(l=>l.level.toLowerCase()),...(logLevel==="all"?[]:[logLevel])])].sort(),[logs,logLevel]);
  const needles=useMemo(()=>logs.map(l=>(l.message+" "+l.level).toLowerCase()),[logs]);
  const visibleLogs=useMemo(()=>{
    const term=logSearch.trim().toLowerCase();
    if(!term&&logLevel==="all")return logs;
    return logs.filter((l,i)=>(logLevel==="all"||logLevel===l.level.toLowerCase())&&(!term||needles[i].includes(term)));
  },[logs,needles,logSearch,logLevel]);
  const logRows=useMemo(()=>visibleLogs.map(l=><LogLine key={l.key} timestamp={l.timestamp} level={l.level} message={l.message}/>),[visibleLogs]);
  const copyOrSaveLogs = async (save: boolean) => {
    try {
      const text = safeLogText(visibleLogs);
      if (save) {
        await exportText("frp-pilot-diagnostics.txt",text,desktop);
      } else if (navigator.clipboard) {
        await navigator.clipboard.writeText(text);
      } else {
        throw Error("当前浏览器不支持安全剪贴板，请使用下载日志");
      }
      if(!mounted.current||currentLog.current!==selectedLog)return;
      setNotice({
        kind: "success",
        text: save
          ? "已提交脱敏日志下载，请检查保存结果后再分享"
          : "已复制脱敏诊断日志，请检查后再分享",
      });
    } catch (e) {
      if(!mounted.current||currentLog.current!==selectedLog)return;
      setNotice({ kind: "error", text: String(e) });
    }
  };

  useLayoutEffect(()=>{
    const el=logBox.current;
    if(logFollow&&el)el.scrollTop=el.scrollHeight;
  },[logs,logFollow,logSearch,logLevel]);
  return (
          <>
            <Head
              title="运行日志"
              detail="查看客户端运行日志，定位配置、认证及网络问题。"
            />
            <Card
              title="日志查看器"
              subtitle={
                logPaused
                  ? "已暂停自动轮询，当前日志快照保持不变。"
                  : "自动轮询，每次仅展示服务返回的日志内容。"
              }
              action={
                <Badge>
                  {visibleLogs.length} / {logs.length} 条记录
                </Badge>
              }
            >
              <div className="form-grid" style={{ marginBottom: 14 }}>
                <Field label="客户端">
                  <select
                    value={selectedLog}
                    onChange={(e) => {
                      setSelectedLog(e.target.value);
                      resetRows(e.target.value);
                      setLogPaused(false);
                      setLogLevel("all");
                    }}
                  >
                    <option value="">选择连接</option>
                    {profileOptions}
                  </select>
                </Field>
                <Field label="搜索日志">
                  <input
                    type="search"
                    placeholder="输入关键词或级别"
                    value={logSearch}
                    onChange={(e) => setLogSearch(e.target.value)}
                  />
                </Field>
                <Field label="日志级别">
                  <select
                    value={logLevel}
                    onChange={(e) => setLogLevel(e.target.value)}
                  >
                    <option value="all">全部级别</option>
                    {availableLevels.map((x) => (
                      <option key={x} value={x}>
                        {x.toUpperCase()}
                      </option>
                    ))}
                  </select>
                </Field>
                <div className="fieldrow">
                  <label className="check">
                    <input
                      type="checkbox"
                      checked={logFollow}
                      onChange={(e) => {followArmed.current=e.target.checked;setLogFollow(e.target.checked)}}
                    />
                    <strong>跟随最新日志</strong>
                  </label>
                  <Button disabled={!selectedLog} onClick={()=>setLogRefresh(x=>x+1)}>立即刷新</Button>
                  <Button kind="danger" disabled={!selectedLog||!!working||!logs.length} onClick={()=>{if(!window.confirm("清空当前客户端的日志缓冲区？"))return;void action("clear-logs",async()=>{const id=selectedLog;await api("/profiles/"+enc(id)+"/logs/clear","POST");if(mounted.current&&currentLog.current===id){resetRows(id);setLogRefresh(x=>x+1)}},"已清空发起操作时所选客户端的日志")}}>清空日志</Button>
                  <Button
                    kind={logPaused ? "primary" : ""}
                    onClick={() => setLogPaused(!logPaused)}
                  >
                    {logPaused ? "继续轮询" : "暂停轮询"}
                  </Button>
                </div>
              </div>
              {logError && <div className="banner error">{logError}</div>}
              <div
                ref={logBox}
                onScroll={e=>{const el=e.currentTarget;if(followArmed.current)setLogFollow(el.scrollHeight-el.clientHeight-el.scrollTop<48)}}
                className="log-box"
                tabIndex={0}
                role="region"
                aria-label="运行日志"
              >
                {visibleLogs.length ? (
                  logRows
                ) : (
                  <span className="muted">
                    {logs.length ? "没有匹配的日志记录。" : "没有日志记录。"}
                  </span>
                )}
              </div>
              <div className="actions" style={{ marginTop: 14 }}>
                <Button
                  disabled={!visibleLogs.length}
                  onClick={() => void copyOrSaveLogs(false)}
                >
                  <Copy size={15} />
                  复制脱敏日志
                </Button>
                <Button
                  disabled={!visibleLogs.length}
                  onClick={() => void copyOrSaveLogs(true)}
                >
                  <CloudDownload size={15} />
                  下载脱敏日志
                </Button>
              </div>
              <p className="small muted" style={{ marginTop: 10 }}>
                自动移除常见凭据字段，但无法识别任意自由文本中的秘密；分享前请检查域名、地址和其他隐私信息。
              </p>
            </Card>
          </>
  );
}
