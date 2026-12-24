(async()=>{
 const nav=name=>[...document.querySelectorAll('#main-navigation button')].find(x=>x.textContent.trim()===name);
 const delay=ms=>new Promise(r=>setTimeout(r,ms)), frame=()=>new Promise(r=>requestAnimationFrame(()=>requestAnimationFrame(r)));
 async function until(test){for(let i=0;i<400;i++){if(test())return;await delay(20)}throw Error('fixture did not render: '+test.toString()+' / '+document.body.innerText.slice(0,240));}
 await until(()=>innerWidth===1280&&innerHeight===800);
 await until(()=>nav('运行日志')&&document.querySelector('.connection-hero'));const samples=[];
 for(let i=0;i<6;i++){
   await delay(100);const start=performance.now();nav('运行日志').click();
   await until(()=>document.querySelectorAll('.log-line').length===300);await frame();
   if(i)samples.push(+(performance.now()-start).toFixed(1));
   const list=document.querySelector('.log-box');list.scrollTop=400;list.dispatchEvent(new Event('scroll'));
   const gap=()=>list.scrollHeight-list.clientHeight-list.scrollTop;
   const first=list.querySelector('.log-line').innerText;
   [...document.querySelectorAll('button')].find(x=>x.textContent.trim()==='立即刷新').click();
   await until(()=>list.querySelector('.log-line')?.innerText!==first);
   if(gap()<500)throw Error('lost reading position');
   nav('总览').click();await until(()=>document.querySelector('.connection-hero'));
 }
 return {samples_ms:samples,userAgent:navigator.userAgent};
})()
