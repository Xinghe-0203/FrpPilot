// File.text() has no cancellation API. Stop waiting on timeout or dismissal;
// the eventual browser promise has no path back into the editor.
export function readLocalText(file:Pick<File,"text">,signal:AbortSignal,timeoutMs=10_000):Promise<string>{
  return new Promise((resolve,reject)=>{
    if(signal.aborted){reject(new DOMException("已取消导入","AbortError"));return;}
    const finish=(act:()=>void)=>{clearTimeout(timer);signal.removeEventListener("abort",abort);act()};
    const abort=()=>finish(()=>reject(new DOMException("已取消导入","AbortError")));
    const timer=setTimeout(()=>finish(()=>reject(new Error("读取配置文件超时，请重试。"))),timeoutMs);
    signal.addEventListener("abort",abort,{once:true});
    Promise.resolve().then(()=>file.text()).then(s=>finish(()=>resolve(s)),e=>finish(()=>reject(e)));
  });
}
