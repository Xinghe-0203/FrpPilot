import {useEffect,useState} from "react";

/** Pause view-owned polling when the page is actually hidden. The Rust service
 * and FRP client lifecycle are independent of the frontend. */
export function usePageVisible(): boolean {
  const [visible,setVisible]=useState(()=>document.visibilityState!=="hidden");
  useEffect(()=>{
    const sync=()=>setVisible(document.visibilityState!=="hidden");
    document.addEventListener("visibilitychange",sync);
    sync();
    return ()=>document.removeEventListener("visibilitychange",sync);
  },[]);
  return visible;
}

/** Preserve identity for identical bounded service snapshots. Avoid repeatedly
 * rebuilding table rows and filtering on a heartbeat with no state change. */
export function sameSnapshot<T>(before:T,after:T):T {
  return before === after || JSON.stringify(before)===JSON.stringify(after)?before:after;
}
