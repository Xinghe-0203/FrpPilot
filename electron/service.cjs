// Only the main process holds the inherited pipe and can mint a dashboard bootstrap.
'use strict';
const { spawn } = require('node:child_process');
const { randomBytes } = require('node:crypto');
class OwnedService {
  constructor(executable, data, smoke = false) {
    this.origin = null; this.dead = false; this.pending = null;
    this.token = randomBytes(24).toString('hex');
    const env = Object.fromEntries(Object.entries(process.env).filter(([k]) => !/^frp_pilot_/i.test(k)));
    env.FRP_PILOT_DESKTOP_TOKEN = this.token;
    this.ready = new Promise((ok, no) => { this.ok = ok; this.no = no; });
    this.closed = new Promise(ok => { this.done = ok; });
    this.child = spawn(executable, ['--desktop', '--bind', '127.0.0.1:0','--data-dir',data, ...(smoke ? ['--no-auto-download'] : [])], {env, windowsHide:true, shell:false, stdio:['pipe','pipe','ignore']});
    this.timer = setTimeout(() => { this.no(new Error('本机服务未在规定时间内就绪')); this.stop(); }, 30000);
    const end = (code,signal) => {
      if (this.dead) return;
      this.dead = true; this.cleanlyClosed = code===0 && !signal; this.token = null;
      clearTimeout(this.timer);
      this.no(new Error('本机服务未启动或已经停止'));
      if (this.pending) { clearTimeout(this.pending.timer); this.pending.no(new Error('本机服务已停止')); this.pending = null; }
      this.done(); this.onExit?.();
    };
    this.child.once('error', end); this.child.once('exit', end);
    this.child.stdin.on('error', () => {}); // exit/timeout resolves each pending request
    let remainder = '';
    this.child.stdout.setEncoding('utf8');
    this.child.stdout.on('data', chunk => {
      remainder += chunk;
      let i;
      while ((i = remainder.indexOf('\n')) >= 0) {
        this.line(remainder.slice(0,i).trimEnd()); remainder = remainder.slice(i+1);
      }
      if (remainder.length > 4096) { remainder=''; this.stop(); }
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
    const m=/^FRP_PILOT_RECONNECT ([0-9a-f]{32}) ([0-9a-f]{64}|ERROR)$/.exec(s);
    if (!m || !this.pending || this.pending.nonce !== m[1]) return;
    const p=this.pending; this.pending=null; clearTimeout(p.timer);
    if(m[2]==='ERROR') p.no(new Error('本机服务拒绝恢复会话')); else p.ok(this.origin+'/bootstrap?token='+m[2]);
  }
  reconnect() {
    if (!this.live() || !this.origin || this.pending) return Promise.reject(new Error('本机服务繁忙或未就绪'));
    const nonce=randomBytes(16).toString('hex');
    return new Promise((ok,no) => {
      const p={nonce,ok,no}; this.pending=p;
      // Do not send another frame on an ambiguous timeout. A late response drains it.
      p.timer=setTimeout(()=>no(new Error('本机服务恢复会话超时')),5000);
      this.child.stdin.write(nonce,'ascii');
    });
  }
  async stop() {
    if (this.dead) return;
    if (!this.stopping) {
      this.stopping=true; this.child.stdin.end(); // inherited EOF triggers graceful Rust shutdown, including owned frpc children.
    }
    return this.closed;
  }
}
module.exports={OwnedService};
