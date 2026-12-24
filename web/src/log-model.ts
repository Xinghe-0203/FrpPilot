// The server returns a bounded ring, not IDs. Match its previous suffix to
// its new prefix in linear time even when many messages share a timestamp.
import type {Log} from "./api";
export type LogRow = Log & {key:number};
export const emptyRing:{rows:LogRow[];serial:number}={rows:[],serial:0};
const equal=(a:Log,b:Log)=>a.timestamp===b.timestamp&&a.level===b.level&&a.message===b.message;
export function updateRing(before:typeof emptyRing,input:Log[]) {
  const entries=input.slice(-300),prior=before.rows,n=entries.length;
  if(!n)return prior.length?{rows:[],serial:before.serial}:before;
  if(n===prior.length&&entries.every((x,i)=>equal(x,prior[i])))return before;
  const prefix=new Uint16Array(n);
  for(let i=1,k=0;i<n;i++){
    while(k&&!equal(entries[k],entries[i]))k=prefix[k-1];
    if(equal(entries[k],entries[i]))k++;
    prefix[i]=k;
  }
  let overlap=0;
  for(const item of prior){
    while(overlap&&(overlap===n||!equal(entries[overlap],item)))overlap=prefix[overlap-1];
    if(equal(entries[overlap],item))overlap++;
  }
  let serial=before.serial;
  return {rows:[...prior.slice(prior.length-overlap),...entries.slice(overlap).map(row=>({...row,key:++serial}))],serial};
}
