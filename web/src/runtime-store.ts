// One coherent process snapshot. Detached pages subscribe to nothing; a per-profile
// workspace observes only its selected process. Commands always read the live store.
import {useSyncExternalStore} from "react";
import type {Runtime} from "./api";

const EMPTY: Runtime[] = [];
function sameRow(a:Runtime|undefined,b:Runtime):boolean {
  if(!a)return false;
  const keys=Object.keys(b) as (keyof Runtime)[];
  return Object.keys(a).length===keys.length && keys.every(k=>Object.hasOwn(a,k)&&a[k]===b[k]);
}
export class RuntimeStore {
  private rows:Runtime[]=EMPTY;
  private byId=new Map<string,Runtime[]>();
  private listeners=new Set<()=>void>();
  subscribe=(fn:()=>void)=>{this.listeners.add(fn);return ()=>{this.listeners.delete(fn)}};
  get=(id:string)=>this.byId.get(id)?.[0];
  snapshot=(scope:"all"|"one"|"none",id:string)=>scope==="all"?this.rows:scope==="one"?(this.byId.get(id)??EMPTY):EMPTY;
  replace=(incoming: Runtime[])=>{
    let changed=this.rows.length!==incoming.length;
    const next=new Map<string,Runtime[]>();
    const rows=incoming.map((r,i)=>{
      const prior=this.byId.get(r.profile_id);
      const entry=prior&&sameRow(prior[0],r)?prior:[r];
      next.set(r.profile_id,entry);
      if(this.rows[i]!==entry[0])changed=true;
      return entry[0];
    });
    if(!changed)return;
    this.rows=rows;this.byId=next;
    this.listeners.forEach(fn=>fn());
  };
  publish=(r:Runtime)=>this.replace(this.byId.has(r.profile_id)?this.rows.map(v=>v.profile_id===r.profile_id?r:v):[...this.rows,r]);
}
export function useRuntimeRows(store:RuntimeStore,scope:"all"|"one"|"none",id:string) {
  return useSyncExternalStore(store.subscribe,()=>store.snapshot(scope,id));
}
