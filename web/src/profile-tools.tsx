import React, { useState, useEffect, useMemo } from "react";
import { Activity, Network, Info, Check, AlertCircle } from "lucide-react";
import { api, enc, ApiError } from "./api";
import { Button, Badge, Field, Pagination } from "./components";
import {usePageVisible} from "./hooks";
import { redactDiagnostic } from "./operations";
export type InspectorTab = "overview" | "proxies" | "telemetry";
const inspectorTabs = [
  ["overview", "概况", Info],
  ["proxies", "代理", Network],
  ["telemetry", "流量", Activity],
] as const;
export function InspectorTabs({
  value,
  onChange,
}: {
  value: InspectorTab;
  onChange: (value: InspectorTab) => void;
}) {
  return (
    <div
      className="settings-tabs inspector-tabs"
      role="tablist"
      aria-label="连接详情类别"
    >
      {inspectorTabs.map(([id, label, Icon], i) => (
        <button
          type="button"
          role="tab"
          key={id}
          id={"inspector-tab-" + id}
          aria-controls={"inspector-panel-" + id}
          aria-selected={value === id}
          tabIndex={value === id ? 0 : -1}
          onClick={() => onChange(id)}
          onKeyDown={(e) => {
            let next = i;
            if (e.key === "ArrowRight") next = (i + 1) % 3;
            else if (e.key === "ArrowLeft") next = (i + 2) % 3;
            else if (e.key === "Home") next = 0;
            else if (e.key === "End") next = 2;
            else return;
            e.preventDefault();
            const target = inspectorTabs[next][0];
            onChange(target);
            requestAnimationFrame(() =>
              document.getElementById("inspector-tab-" + target)?.focus(),
            );
          }}
        >
          <Icon size={15} />
          {label}
        </button>
      ))}
    </div>
  );
}
function probeError(value: string) {
  return value === "TCP handshake failed"
    ? "TCP 握手失败"
    : value === "TCP handshake timed out"
      ? "TCP 握手超时"
      : redactDiagnostic(value);
}
type ProbeResult = {
  ok: boolean;
  latency_ms: number | null;
  error: string | null;
};
async function requestProbe(id:string,signal:AbortSignal,proxy?:string){
  const result=await api<ProbeResult>("/profiles/"+enc(id)+"/probe","POST",
    proxy===undefined?{}:{proxy_name:proxy},signal);
  if(typeof result?.ok!=="boolean"||(result.error!=null&&typeof result.error!=="string")||
      (result.ok&&(!Number.isFinite(result.latency_ms)||Number(result.latency_ms)<0))){
    throw Error("检测结果格式异常，请重试。");
  }
  return result;
}
export function ProfileProbe({
  id,
  endpoint,
}: {
  id: string;
  endpoint: string;
}) {
  const [busy, setBusy] = useState(false),
    [result, setResult] = useState<ProbeResult | null>(null),
    [err, setErr] = useState("");
  const pending = React.useRef<AbortController|null>(null);
  useEffect(() => {
    setBusy(false);
    setResult(null);
    setErr("");
    return () => {
      pending.current?.abort();
      pending.current=null;
    };
  }, [id,endpoint]);
  const probe = async () => {
    if(pending.current)return;
    const ctrl=new AbortController();
    pending.current=ctrl;
    setBusy(true);
    setResult(null);
    setErr("");
    try {
      const response=await requestProbe(id,ctrl.signal);
      if(!ctrl.signal.aborted)setResult(response);
    } catch (e) {
      if(!ctrl.signal.aborted)setErr(redactDiagnostic(String(e)));
    } finally {
      if(pending.current===ctrl){pending.current=null;setBusy(false)}
    }
  };
  return (
    <div className="profile-probe">
      <div>
        <strong>服务器连通检测</strong>
        <p className="small muted">
          检测已保存 FRPS 的 TCP 握手；不代表认证、协议兼容或实际业务转发成功。
        </p>
      </div>
      <Button disabled={busy || endpoint === "—"} onClick={() => void probe()}>
        <Activity size={15} />
        {busy ? "正在检测…" : "检测服务器 TCP"}
      </Button>
      {(result || err) && (
        <div className="probe-result" role="status">
          {result?.ok ? (
            <>
              <Badge kind="good">TCP 握手成功</Badge>
              <strong>{result.latency_ms ?? "—"} ms</strong>
            </>
          ) : (
            <div className="line">
              <Badge kind="warn">未验证连通</Badge>
              <span className="small">{probeError(result?.error ?? err)}</span>
            </div>
          )}
        </div>
      )}
    </div>
  );
}

type SavedProxy = {
  name: string;
  type: string;
  enabled: boolean;
  local_ip: string | null;
  local_port: number | null;
  remote_port: number | null;
  remote_domains?: string[];
  subdomain?: string|null;
};
type ProxyList = { proxies: SavedProxy[]; revision?:string };
function validProxyRows(rows:SavedProxy[]){
  return Array.isArray(rows)&&rows.every(p=>
    typeof p?.name==="string"&&typeof p.type==="string"&&typeof p.enabled==="boolean"
    &&(p.local_ip==null||typeof p.local_ip==="string")
    &&(p.local_port==null||Number.isInteger(p.local_port))
    &&(p.remote_port==null||Number.isInteger(p.remote_port))
    &&(p.subdomain==null||typeof p.subdomain==="string")
    &&(p.remote_domains==null||Array.isArray(p.remote_domains)&&p.remote_domains.every((d:unknown)=>typeof d==="string")));
}
async function readProxyList(id:string, signal?:AbortSignal){
  const list=await api<ProxyList>("/profiles/"+enc(id)+"/proxies","GET",undefined,signal);
  if(!validProxyRows(list?.proxies)||!list.revision||typeof list.revision!=="string")
    throw Error("代理列表或配置版本不完整，请刷新代理列表。");
  return list;
}
type ProxyChangeResult = {
  ok: boolean;
  saved: boolean;
  restarted: boolean;
  proxies?: SavedProxy[];
  status?: import("./api").Runtime;
  error?: string | null;
};
export function ProfileProxyManager({
  id,
  runtime,
  globalBusy,
  onBusy,
  onRefresh,
  onEdit,onDelete,
}: {
  id: string;
  runtime?: import("./api").Runtime;
  globalBusy: boolean;
  onBusy: (value: boolean) => void;
  onRefresh: () => Promise<void>;
  onEdit?: (name:string)=>void;
  onDelete?: (name:string,revision?:string)=>void;
}) {
  const foreground=usePageVisible();
  const [proxyQuery,setProxyQuery]=useState(""),[proxyPage,setProxyPage]=useState(0);
  const [proxies, setProxies] = useState<SavedProxy[] | null>(null),
    [selected, setSelected] = useState<string[]>([]),
    [busy, setBusy] = useState(false),
    [err, setErr] = useState(""),
    [result, setResult] = useState<ProxyChangeResult | null>(null),
    [probes, setProbes] = useState<Record<string, ProbeResult>>({}),
    [probeBusy, setProbeBusy] = useState<string | null>(null);
  const [revision,setRevision]=useState<string|undefined>();
  const [reload,setReload]=useState(0);
  const [checkingAll,setCheckingAll]=useState(false);
  const [probeProgress,setProbeProgress]=useState({done:0,total:0});
  const probeController=React.useRef<AbortController|null>(null);
  const cancelProbes=React.useCallback(()=>{
    probeController.current?.abort();
    probeController.current=null;
  },[]);
  useEffect(()=>cancelProbes,[id,reload,cancelProbes]);
  const [registry,setRegistry]=useState<Record<string,string>>({});
  useEffect(()=>{
    setRegistry(old=>Object.keys(old).length?{}:old);
    if(!foreground||!onEdit||!revision||!(runtime?.admin_ready??runtime?.process_ready))return;
    const ctrl=new AbortController();let timer:ReturnType<typeof setTimeout>;
    const poll=async()=>{
      try{const v=await api<{proxies:{name:string,status:string}[]}>("/profiles/"+enc(id)+"/client-status","GET",undefined,ctrl.signal);
        if(!ctrl.signal.aborted){
          const next=Object.fromEntries(v.proxies.filter(x=>typeof x?.name==="string"&&typeof x.status==="string").map(x=>[x.name,x.status]));
          setRegistry(old=>Object.keys(old).length===Object.keys(next).length&&Object.keys(next).every(key=>Object.hasOwn(old,key)&&old[key]===next[key])?old:next);
        }
      }catch{if(!ctrl.signal.aborted)setRegistry(old=>Object.keys(old).length?{}:old)}
      if(!ctrl.signal.aborted)timer=setTimeout(poll,7000)
    };void poll();return()=>{ctrl.abort();clearTimeout(timer)}
  },[id,!!onEdit,runtime?.admin_ready,runtime?.process_ready,foreground,reload,revision]);
  useEffect(() => {
    const ctrl = new AbortController();
    setProxies(null);setRevision(undefined);
    setSelected([]);
    setErr("");
    setResult(null);
    setProbes({});
    setProbeBusy(null);
    setCheckingAll(false);
    readProxyList(id,ctrl.signal)
      .then((v) => {
        if (!ctrl.signal.aborted) {setProxies(v.proxies);setRevision(v.revision)};
      })
      .catch((e) => {
        if (!ctrl.signal.aborted) setErr(redactDiagnostic(String(e)));
      });
    return () => ctrl.abort();
  }, [id,reload]);
  const all=useMemo(()=>proxies??[],[proxies]),needle=proxyQuery.trim().toLowerCase();
  const filtered=useMemo(()=>all.filter(p=>!needle||[p.name,p.type,p.local_ip??"",String(p.local_port??""),String(p.remote_port??""),...(p.remote_domains??[]),p.subdomain??""].some(v=>v.toLowerCase().includes(needle))),[all,needle]);
  const safePage=Math.min(proxyPage,Math.max(0,Math.ceil(filtered.length/24)-1));
  const shown=useMemo(()=>filtered.slice(safePage*24,(safePage+1)*24),[filtered,safePage]);
  const selection=useMemo(()=>new Set(selected),[selected]),
    every=useMemo(()=>filtered.length>0&&filtered.every(p=>selection.has(p.name)),[filtered,selection]),
    checkbox = React.useRef<HTMLInputElement>(null);
  useEffect(() => {
    if (checkbox.current)
      checkbox.current.indeterminate = filtered.some(p=>selection.has(p.name)) && !every;
  }, [selection, every, filtered]);
  const max = 512; // Same bound as the backend proxy-batch contract.
  const transition = ["starting", "stopping", "restarting"].includes(
    runtime?.state ?? "",
  );
  const running = runtime?.state === "running";
  async function change(enabled: boolean,names=selected) {
    if (!names.length || busy || globalBusy || transition || checkingAll) return;
    if(!revision){setErr("配置版本未知，请刷新后操作。");return}
    if (
      running &&
      !window.confirm(
        "该客户端正在运行。保存代理状态后，需要停止并重新启动客户端，现有连接将短暂中断。继续？",
      )
    )
      return;
    setBusy(true);
    onBusy(true);
    cancelProbes();
    setProbeBusy(null);
    setErr("");
    setResult(null);
    try {
      const v = await api<ProxyChangeResult>(
        "/profiles/" + enc(id) + "/proxies/batch",
        "POST",
        { names, enabled, restart: running },
        undefined,revision,
      );
      setResult(v);
      if (v.proxies&&validProxyRows(v.proxies)) setProxies(v.proxies);
      setProbes({});
      if (v.saved) setSelected([]);
      setRevision(undefined);
      try{
        const next=await readProxyList(id);
        setProxies(next.proxies);setRevision(next.revision);
      }catch{
        setErr((v.saved?"代理修改已保存，":"")+"无法获取最新代理列表。请刷新代理列表后再操作。");
      }
    } catch (e) {
      const conflict=e instanceof ApiError&&e.status===409;
      if(conflict)setRevision(undefined);
      setErr(conflict?"代理配置已被其他窗口修改。未保存任何修改，请刷新代理列表并重新选择。":redactDiagnostic(String(e)));
    } finally {
      setBusy(false);
      onBusy(false);
      void onRefresh().catch(() => {});
    }
  }
  const canProbe=(p:SavedProxy)=>["tcp","http","https"].includes(p.type.toLowerCase())&&(p.type.toLowerCase()!=="tcp"||!!p.remote_port);
  async function check(p: SavedProxy,signal:AbortSignal) {
    try {
      const v = await requestProbe(id,signal,p.name);
      if(!signal.aborted)setProbes((old) => ({ ...old, [p.name]: v }));
    } catch (e) {
      if(!signal.aborted)setProbes((old) => ({
        ...old,
        [p.name]: {
          ok: false,
          latency_ms: null,
          error: redactDiagnostic(String(e)),
        },
      }));
    }
  }
  async function checkOne(p:SavedProxy){
    if(probeController.current)return;
    const ctrl=new AbortController();
    probeController.current=ctrl;
    setProbeBusy(p.name);
    setProbes(old=>{const next={...old};delete next[p.name];return next});
    try{await check(p,ctrl.signal)}
    finally{if(probeController.current===ctrl){setProbeBusy(null);probeController.current=null}}
  }
  async function checkAll(){
    if(probeController.current)return;
    const items=all.filter(canProbe).slice(0,max);const ctrl=new AbortController();probeController.current=ctrl;
    setProbes({});
    setCheckingAll(true);setProbeProgress({done:0,total:items.length});let index=0;
    try{await Promise.all(Array.from({length:Math.min(3,items.length)},async()=>{while(index<items.length&&!ctrl.signal.aborted){const p=items[index++];await check(p,ctrl.signal);if(!ctrl.signal.aborted)setProbeProgress(x=>({...x,done:x.done+1}))}}))}
    finally{if(probeController.current===ctrl){setCheckingAll(false);probeController.current=null}}
  }
  return (
    <section aria-label="代理配置管理" className="proxy-manager">
      <div className="card-top">
        <div>
          <h3>代理配置管理</h3>
          <p className="small muted">
            配置启用状态与实际注册状态分别显示。修改运行中的代理需要确认重启客户端。
          </p>
        </div>
        <div className="actions"><Badge>{all.length} 个配置代理</Badge><Button disabled={busy||globalBusy||checkingAll} onClick={()=>setReload(x=>x+1)}>刷新代理列表</Button></div>
      </div>
      {err && (
        <div className="banner error" role="alert">
          {err}
        </div>
      )}
      {result && (
        <div
          className={
            "banner " + (result.ok ? "success" : result.saved ? "" : "error")
          }
          role="status"
        >
          {result.ok
            ? "代理配置已应用" + (result.restarted ? "，客户端已重新启动" : "")
            : result.saved
              ? "配置已保存，但后续操作失败：" +
                redactDiagnostic(result.error ?? "重启失败")
              : redactDiagnostic(result.error ?? "未保存配置")}
        </div>
      )}
      {!proxies && !err && <p className="small muted">读取已保存代理配置…</p>}
      {!!all.length && (
        <>
          {all.length>24&&<Field label="搜索代理"><input type="search" value={proxyQuery} onChange={e=>{setProxyQuery(e.target.value);setProxyPage(0)}} placeholder="名称、类型、地址或端口"/></Field>}
          {all.length>24&&<p className="small muted">显示 {filtered.length} / {all.length} 个代理 · 选择跨页保留，表头选择当前筛选结果。</p>}
          <div className="batch-toolbar">
            <div className="batch-selection">
              <span className="batch-count">{selected.length}</span>
              <div>
                <strong>已选择 {selected.length} 个代理</strong>
                <small>单次最多 {max} 项</small>
              </div>
            </div>
            <div className="actions">
              <Button
                disabled={
                  busy ||
                  globalBusy ||
                  checkingAll || !revision ||
                  transition ||
                  !selected.length ||
                  !all.some((p) => selection.has(p.name) && !p.enabled)
                }
                kind="primary"
                onClick={() => void change(true)}
              >
                批量启用代理
              </Button>
              <Button
                disabled={
                  busy ||
                  globalBusy ||
                  checkingAll || !revision ||
                  transition ||
                  !selected.length ||
                  !all.some((p) => selection.has(p.name) && p.enabled)
                }
                onClick={() => void change(false)}
              >
                批量禁用代理
              </Button>
              {onEdit&&<Button disabled={busy||globalBusy||!!probeBusy||checkingAll||!all.some(canProbe)} onClick={()=>void checkAll()}>{checkingAll?"检测 "+probeProgress.done+"/"+probeProgress.total:"全部 TCP 检测"}</Button>}
              {checkingAll&&<Button kind="ghost" onClick={()=>probeController.current?.abort()}>取消检测</Button>}
              <Button
                kind="ghost"
                disabled={busy || !selected.length}
                onClick={() => setSelected([])}
              >
                清除代理选择
              </Button>
            </div>
          </div>
          <div className="table-wrap profile-table-wrap">
            <table className="table profile-table">
              <thead>
                <tr>
                  <th className="profile-check-cell">
                    <input
                      type="checkbox"
                      aria-label={proxyQuery?"选择全部筛选代理":"选择全部配置代理"}
                      ref={checkbox}
                      checked={every}
                      disabled={
                        busy || globalBusy || (!every && selected.length+filtered.filter(p=>!selection.has(p.name)).length>max)
                      }
                      onChange={() =>
                        setSelected(
                          every ? selected.filter(n=>!filtered.some(p=>p.name===n)) : [...new Set([...selected,...filtered.map(p=>p.name)])].slice(0,max),
                        )
                      }
                    />
                  </th>
                  <th>代理名称</th>
                  <th>类型 / 本地端口</th>
                  <th>远端端口 / 域名</th>
                  <th>配置状态</th>
                  {onEdit&&<th>客户端注册</th>}
                  <th>连通检测</th>
                  {onEdit&&<th>操作</th>}
                </tr>
              </thead>
              <tbody>
                {shown.map((p) => {
                  // User-defined proxy names can coincide with Object.prototype keys.
                  const state=Object.hasOwn(registry,p.name)?registry[p.name]:"未核实";
                  const probe=Object.hasOwn(probes,p.name)?probes[p.name]:undefined;
                  return (
                  <tr
                    key={p.name}
                    className={selection.has(p.name) ? "row-checked" : ""}
                  >
                    <td className="profile-check-cell">
                      <input
                        type="checkbox"
                        aria-label={"选择代理 " + p.name}
                        checked={selection.has(p.name)}
                        disabled={
                          busy ||
                          globalBusy ||
                          (!selection.has(p.name) && selected.length >= max)
                        }
                        onChange={() =>
                          setSelected((old) =>
                            selection.has(p.name)
                              ? old.filter((n) => n !== p.name)
                              : [...old, p.name],
                          )
                        }
                      />
                    </td>
                    <td>
                      <strong>{p.name}</strong>
                    </td>
                    <td>
                      <div className="profile-cell-stack">
                        <strong>{p.type.toUpperCase()}</strong>
                        <small>
                          {p.local_ip ?? "—"}
                          {p.local_port ? ":" + p.local_port : ""}
                        </small>
                      </div>
                    </td>
                    <td>{p.remote_port ?? (p.remote_domains?.join(", ")||p.subdomain||"—")}</td>
                    <td>
                      <Badge kind={p.enabled ? "good" : "neutral"}>
                        {p.enabled ? "配置已启用" : "配置已禁用"}
                      </Badge>
                    </td>
                    {onEdit&&<td><Badge kind={["running","online"].includes(state.toLowerCase())?"good":"neutral"}>{state}</Badge></td>}
                    <td>
                      <div className="profile-cell-stack">
                        <Button
                          disabled={
                            busy ||
                            globalBusy ||
                            !!probeBusy || checkingAll ||
                            !["tcp", "http", "https"].includes(
                              p.type.toLowerCase(),
                            ) ||
                            (p.type.toLowerCase() === "tcp" && !p.remote_port)
                          }
                          onClick={() => void checkOne(p)}
                        >
                          {probeBusy === p.name ? "检测中…" : "检测 TCP"}
                        </Button>
                        {probe && (
                          <small>
                            {probe.ok
                              ? "握手成功 · " +
                                (probe.latency_ms ?? "—") +
                                " ms"
                              : probeError(
                                  probe.error ?? "未核实连通",
                                )}
                          </small>
                        )}
                      </div>
                    </td>
                    {onEdit&&<td><div className="actions proxy-row-actions">
                      <Button disabled={!revision||busy||globalBusy||transition||checkingAll} onClick={()=>void change(!p.enabled,[p.name])}>{p.enabled?"禁用":"启用"}</Button>
                      <Button disabled={busy||globalBusy||transition||checkingAll} onClick={()=>onEdit(p.name)}>编辑</Button>
                      <Button kind="danger" disabled={!revision||busy||globalBusy||transition||checkingAll} onClick={()=>onDelete?.(p.name,revision)}>删除</Button>
                    </div></td>}
                  </tr>
                )})}
              </tbody>
            </table>
          </div>
          {!filtered.length&&<p className="small muted">没有匹配的代理。</p>}
          <Pagination label="代理分页" page={safePage} total={filtered.length} limit={24} onPage={setProxyPage}/>
          <p className="small muted" style={{ marginTop: 8 }}>
            仅支持已保存固定远端端口的 TCP 代理或具体 HTTP(S) 域名握手检测；不代表应用层可用、认证或业务数据成功。
          </p>
        </>
      )}
      {proxies?.length === 0 && (
        <p className="small muted">
          没有已保存的代理配置。使用编辑配置添加代理。
        </p>
      )}
    </section>
  );
}
