'use strict';
const http = require('node:http');
const fs = require('node:fs/promises');
const path = require('node:path');
const {randomUUID} = require('node:crypto');
const {classifyNavigation} = require('./policy.cjs');
const names = new Set(['frpc.toml','frpc.redacted.toml','frp-pilot-diagnostics.txt','frp-pilot-template.json','frp-pilot-private-backup.json']);
const limit = 16 * 1024 * 1024;
function readMetadata(headers) {
  const one = name => headers[name]?.length === 1 ? headers[name][0] : undefined;
  const disposition = one('content-disposition');
  const name = Array.from(names).find(allowed => disposition === 'attachment; filename="' + allowed + '"');
  const size = one('content-length');
  if (!name || !size || !/^(0|[1-9][0-9]{0,7})$/.test(size) || Number(size) > limit ||
      one('content-type') !== 'application/octet-stream' || one('cache-control') !== 'no-store' ||
      headers['transfer-encoding'] || headers['content-encoding']) throw Error('导出响应格式不正确');
  return {name, size:Number(size)};
}
// Use node:http directly for this single pinned loopback request: no browser
// session, PAC/ambient proxy, redirects, Referer, or unrelated cookie forwarding.
async function fetchExport(origin, ticket, cookie, check) {
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), 30_000);
  let bytes;
  try {
    check();
    const res = await new Promise((resolve, reject) => {
      const req = http.get(origin+'/api/v1/exports/download/'+ticket, {
        agent:false, signal:controller.signal, headers:{Cookie:'frppilot_session='+cookie},
      }, resolve);
      req.on('error', reject);
    });
    try {
      if (res.statusCode !== 200) throw Error();
      const {name,size} = readMetadata(res.headersDistinct);
      bytes = Buffer.alloc(size);
      let pos=0;
      for await (const chunk of res) {
        check();
        if (chunk.length > size-pos) throw Error();
        chunk.copy(bytes,pos); pos+=chunk.length;
      }
      if (!res.complete || pos !== size) throw Error();
      check();
      return {name,bytes};
    } finally { res.destroy(); }
  } catch {
    bytes?.fill(0);
    throw Error('本地导出请求未通过验证，请重新导出');
  } finally { clearTimeout(timer); }
}
// Verify the same browser-owned authentication identity even if the original
// manager/URL remains live. A logout/reconnect/password change may revoke the
// session after a one-shot ticket has already been fetched.
function sessionValue(jar) {
  if (jar.length !== 1 || jar[0].name !== 'frppilot_session' || !jar[0].httpOnly ||
      typeof jar[0].value !== 'string' || jar[0].value.length !== 64 ||
      !/^[a-f0-9]{64}$/i.test(jar[0].value)) throw Error('请重新连接本机服务');
  return jar[0].value;
}
async function verifySession(origin,cookie,check) {
  const controller=new AbortController();
  const timer=setTimeout(()=>controller.abort(),5000);
  let parts=[];
  try {
    check();
    const res=await new Promise((resolve,reject)=>{
      const req=http.get(origin+'/api/v1/session',{
        agent:false,signal:controller.signal,headers:{Cookie:'frppilot_session='+cookie},
      },resolve);
      req.on('error',reject);
    });
    try {
      if(res.statusCode!==200)throw Error();
      let received=0;
      for await (const chunk of res) {
        check();
        received+=chunk.length;
        if(received>4096)throw Error();
        parts.push(chunk);
      }
      if(!res.complete || JSON.parse(Buffer.concat(parts).toString('utf8')).authenticated!==true)throw Error();
      check();
    }finally{res.destroy();}
  }catch{throw Error('原导出会话已失效，请重新连接');}
  finally{clearTimeout(timer);for(const part of parts)part.fill(0);}
}
// Native directory picker only. The server's filename must be allowlisted and
// an existing file must never be replaced. No shell open, installer or elevation.
async function saveExport({origin,ticket,kind,session,window,assertOwned}, dialog) {
  if (kind !== 'exports' || typeof ticket !== 'string' || ticket.length !== 43 ||
      classifyNavigation(origin+'/__native/download/exports/'+ticket,origin)?.kind !== 'exports' ||
      typeof assertOwned !== 'function') throw Error('不支持的导出请求');
  const cookies=session.cookies;
  let invalidated=false;
  // Each main window has a private ephemeral session. Any auth-cookie change
  // during this operation invalidates this export, even if it is replaced
  // with another valid session before the next awaited check.
  const changed=(_e,c)=>{if(c.name==='frppilot_session')invalidated=true;};
  cookies.on('changed',changed);
  const check = () => { if (invalidated || assertOwned() === false || window.isDestroyed()) throw Error('原会话已关闭'); };
  const jar = () => cookies.get({url:origin+'/',name:'frppilot_session'});
  try {
    check();
    const initial=sessionValue(await jar());
    check();
    const verify=async()=>{
      check();
      if(sessionValue(await jar())!==initial)throw Error('原会话已经改变');
      check();
      await verifySession(origin,initial,check);
      check();
      if(sessionValue(await jar())!==initial)throw Error('原会话已经改变');
      check();
    };
    const {name,bytes} = await fetchExport(origin,ticket,initial,check);
    try {
      await verify();
      const selected = await (dialog || require('electron').dialog).showOpenDialog(window, {
        title:'选择导出目录：'+name, properties:['openDirectory','createDirectory'],
        buttonLabel:'保存到此目录',
      });
      if (selected.canceled || selected.filePaths.length !== 1) return null;
      await verify();
      const dir = selected.filePaths[0];
      if (!path.isAbsolute(dir)) throw Error('请选择本地绝对路径');
      const out = path.join(dir,name), tmp=path.join(dir,'.frppilot-'+randomUUID()+'.tmp');
      const file=await fs.open(tmp,'wx',0o600);
      try {
        try { await file.writeFile(bytes); await file.sync(); } finally { await file.close(); }
        await verify();
        // No further await between synchronous identity check and publish.
        check();
        await fs.link(tmp,out); // atomic, fails closed on collisions/unsupported filesystems
        return out;
      } catch (e) {
        if (e?.code === 'EEXIST') throw Error('目标文件已存在，请选择其他目录');
        throw Error('未能安全写入导出文件');
      } finally { await fs.unlink(tmp).catch(()=>{}); }
    } finally { bytes.fill(0); }
  } finally {cookies.removeListener('changed',changed);}
}
module.exports = {saveExport,readMetadata};
