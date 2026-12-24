// Only the main process holds the inherited pipe and can mint a dashboard bootstrap.
'use strict';
const { spawn } = require('node:child_process');
const { randomBytes } = require('node:crypto');
class ReconnectChannel {
  constructor(send,timeout=5000,now=()=>performance.now()) {
    this.send=send;this.timeout=timeout;this.now=now;this.pending=null;this.closed=false;this.recent=[];
  }
  request(origin) {
    if(this.closed)return Promise.reject(Error('本机服务会话恢复通道已断开，请重新启动实验版。现有隧道不会因此自动停止。'));
    if(this.pending)return Promise.reject(Error('本机服务繁忙，请稍后重试。'));
    const now=this.now();
    this.recent=this.recent.filter(t=>now-t<30000);
    // Service permits eight pending one-use tokens per 30s. Six attempts per
    // window leaves room for initialization and an already-issued stale token.
    if(this.recent.length>=6)return Promise.reject(Error('重新连接过于频繁，请稍后重试。'));
    this.recent.push(now);
    return new Promise((ok,no)=>{
      const p={nonce:randomBytes(16).toString('hex'),origin,ok,no};
      this.pending=p;
      p.timer=setTimeout(()=>{
        if(this.pending!==p)return;
        this.pending=null;
        p.no(Error('本机服务恢复会话超时，可再次尝试。现有隧道不会因此自动停止。'));
      },this.timeout);
      try{this.send(p.nonce,error=>{if(error)this.fail();});}catch{this.fail();}
    });
  }
  accept(line) {
    const m=/^FRP_PILOT_RECONNECT ([0-9a-f]{32}) ([0-9a-f]{64}|ERROR)$/.exec(line);
    // A timed-out request can still answer on stdout after the user retries.
    // Only its own nonce may settle the current request; never adopt a late token.
    if(!m || !this.pending || this.pending.nonce!==m[1])return;
    const p=this.pending;this.pending=null;clearTimeout(p.timer);
    if(m[2]==='ERROR')p.no(Error('本机服务拒绝恢复会话，请稍后重试。'));else p.ok(p.origin+'/bootstrap?token='+m[2]);
  }
  fail() {
    this.closed=true;
    if(this.pending){const p=this.pending;this.pending=null;clearTimeout(p.timer);p.no(Error('本机服务会话恢复通道已断开，请重新启动实验版。'));}
  }
}
class OwnedService {
  constructor(executable, data, smoke = false, spawnProcess = spawn) {
    this.origin = null; this.dead = false;
    this.token = randomBytes(24).toString('hex');
    const env = Object.fromEntries(Object.entries(process.env).filter(([k]) => !/^frp_pilot_/i.test(k)));
    env.FRP_PILOT_DESKTOP_TOKEN = this.token;
    this.ready = new Promise((ok, no) => { this.ok = ok; this.no = no; });
    this.closed = new Promise(ok => { this.done = ok; });
    this.child = spawnProcess(executable, ['--desktop', '--desktop-ui-preferences', '--bind', '127.0.0.1:0','--data-dir',data, ...(smoke ? ['--no-auto-download'] : [])], {env, windowsHide:true, shell:false, stdio:['pipe','pipe','ignore']});
    this.reconnects=new ReconnectChannel((nonce,callback)=>this.child.stdin.write(nonce,'ascii',callback));
    this.timer = setTimeout(() => { this.no(new Error('本机服务未在规定时间内就绪')); this.stop(); }, 30000);
    const end = (code,signal) => {
      if (this.dead) return;
      this.dead = true; this.cleanlyClosed = code===0 && !signal; this.token = null;
      clearTimeout(this.timer);
      this.no(new Error('本机服务未启动或已经停止'));
      this.reconnects.fail();
      this.onExit?.();
    };
    this.child.once('error', end); this.child.once('exit', end);
    // 'exit' invalidates all authority immediately. 'close' follows after
    // child's stdio has drained; it is the actual completion barrier for
    // a parent explicitly stopping its owned service.
    this.child.once('close',(code,signal)=>{
      end(code,signal);
      this.done();
    });
    this.child.stdin.on('error',()=>this.reconnects.fail());
    this.child.stdout.on('error',()=>this.reconnects.fail());
    let remainder = '', discarding=false;
    this.child.stdout.setEncoding('utf8');
    this.child.stdout.on('data', chunk => {
      // Do not kill a healthy tunnel because an unrelated stdout record is
      // oversized. Drop the entire malformed record, not a possibly valid-
      // looking suffix, and retain bounded parser state.
      for(const part of chunk.split(/(?<=\n)/)){
        const complete=part.endsWith('\n');
        if(!discarding){
          if(remainder.length+part.length>4096){remainder='';discarding=true;}
          else remainder+=part;
        }
        if(complete){
          if(!discarding)this.line(remainder.trimEnd());
          remainder='';discarding=false;
        }
      }
    });
  }
  live() { return !this.dead && !this.stopping && this.child.exitCode === null && this.child.signalCode === null && !!this.child.pid; }
  line(s) {
    if (!this.live()) return;
    if (!this.origin) {
      const m = /^FRP_PILOT_READY http:\/\/127\.0\.0\.1:([1-9][0-9]{0,4})\/$/.exec(s);
      if (!m || +m[1] > 65535) return;
      this.origin='http://127.0.0.1:'+m[1]; const url=this.origin+'/bootstrap?token='+this.token;
      this.token=null; clearTimeout(this.timer); this.ok(url); return;
    }
    this.reconnects.accept(s);
  }
  reconnect() {
    if (!this.live() || !this.origin) return Promise.reject(new Error('本机服务未就绪，请稍后重试。'));
    return this.reconnects.request(this.origin);
  }
  async stop() {
    if (!this.dead && !this.stopping) {
      this.stopping=true; this.reconnects.fail();
      // Inherited EOF asks Rust to stop only its own tunnels. If the pipe is
      // already closing/broken we still wait for the child close barrier.
      try{this.child.stdin.end();}catch{/* observed exit or timeout resolves status */}
    }
    return this.closed;
  }
}
module.exports={OwnedService,ReconnectChannel};
