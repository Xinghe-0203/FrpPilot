import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import {test} from 'node:test';
import vm from 'node:vm';

const origin = 'http://127.0.0.1:12345';
const source = readFileSync(new URL('../src/native_bridge.js', import.meta.url), 'utf8')
  .replaceAll('__OWNED_ORIGIN__', JSON.stringify(origin))
  .replaceAll('__CUSTOM_TITLEBAR__', 'true');
function fixture(currentOrigin = origin, seed = [0, 0], platform = 'windows') {
  const timers = new Map();
  const context = {
    window: {}, URL, TextEncoder, location: {origin: currentOrigin, href: origin},
    crypto: { getRandomValues(array) { array.set(seed); return array; } },
    setTimeout(callback) {const id = timers.size + 1; timers.set(id, callback); return id;},
    clearTimeout(id) {timers.delete(id);},
  };
  vm.runInNewContext(source.replaceAll('__PLATFORM__', JSON.stringify(platform)), context);
  return {...context, timers};
}

test('update handoff is Windows only and reports consent cancellation', async () => {
  const other = fixture(origin, [0, 0], 'linux').window.__FRP_PILOT_DESKTOP__;
  assert.equal(other.installUpdate, false);
  await assert.rejects(other.request('install-update'), /不支持/);
  const state = fixture();
  const bridge = state.window.__FRP_PILOT_DESKTOP__;
  assert.equal(bridge.installUpdate, true);
  const payload = {ticket: 'a'.repeat(43), version: '999.0.1'};
  const operation = bridge.request('install-update', payload);
  const url = new URL(state.location.href);
  assert.equal(url.pathname, '/__native/bridge/1/install-update');
  assert.deepEqual(JSON.parse(url.searchParams.get('payload')), payload);
  state.window.__frpPilotNativeReply('1', {ok: false, error: '已取消 Windows 安装授权'});
  await assert.rejects(operation, /已取消/);
  assert.equal(state.timers.size, 0);
});

test('bridge is absent in a foreign page, another loopback port and null origin', () => {
  for (const foreign of ['https://example.test', 'http://127.0.0.1:12346', 'null']) {
    assert.equal(fixture(foreign).window.__FRP_PILOT_DESKTOP__, undefined);
  }
});

test('bridge allows fixed operations and delivers each result to its own request', async () => {
  const state = fixture();
  const bridge = state.window.__FRP_PILOT_DESKTOP__;
  assert.equal(bridge.platform, 'windows');
  assert.equal(bridge.customTitlebar, true);
  assert.ok(Object.isFrozen(bridge));
  await assert.rejects(bridge.request('shell', {command: 'whoami'}));
  assert.equal(state.timers.size, 0);
  const first = bridge.request('get-startup');
  assert.equal(new URL(state.location.href).pathname, '/__native/bridge/1/get-startup');
  const second = bridge.request('set-login-startup', {enabled: true});
  const url = new URL(state.location.href);
  assert.equal(url.origin, origin);
  assert.deepEqual(JSON.parse(url.searchParams.get('payload')), {enabled: true});
  state.window.__frpPilotNativeReply('2', {ok: true, value: {enabled: true}});
  state.window.__frpPilotNativeReply('1', {ok: false, error: 'denied'});
  assert.deepEqual(await second, {enabled: true});
  await assert.rejects(first, /denied/);
  assert.equal(state.timers.size, 0);
});

test('hiding to tray, quitting and opening startup settings are distinct fixed requests', async () => {
  const state = fixture();
  const bridge = state.window.__FRP_PILOT_DESKTOP__;
  for (const [index, action] of ['hide-to-tray', 'close', 'open-startup-settings', 'test-boot-startup', 'set-login-fallback'].entries()) {
    const pending = bridge.request(action);
    const id = String(index + 1);
    assert.equal(state.location.href, origin + '/__native/bridge/' + id + '/' + action);
    state.window.__frpPilotNativeReply(id, {ok: true, value: null});
    assert.equal(await pending, null);
  }
  assert.equal(state.timers.size, 0);
});

test('timeouts reject once and late replies cannot resolve a newer request', async () => {
  const state = fixture();
  const pending = state.window.__FRP_PILOT_DESKTOP__.request('get-startup');
  state.timers.get(1)();
  await assert.rejects(pending, /超时/);
  state.window.__frpPilotNativeReply('1', {ok: true, value: 'late'});
});

test('reload cannot deliver a late reconnect result to the new page', async () => {
  const old = fixture(origin, [1, 2]);
  const current = fixture(origin, [0xffffffff, 0xffffffff]);
  const reconnect = old.window.__FRP_PILOT_DESKTOP__.request('reconnect');
  const status = current.window.__FRP_PILOT_DESKTOP__.request('get-startup');
  const id = state => new URL(state.location.href).pathname.split('/')[3];
  assert.match(id(current), /^\d{1,16}$/);
  assert.notEqual(id(old), id(current));
  current.window.__frpPilotNativeReply(id(old), {ok:true, value:null});
  assert.equal(current.timers.size, 1);
  current.window.__frpPilotNativeReply(id(current), {ok:true, value:'fresh'});
  assert.equal(await status, 'fresh');
  old.window.__frpPilotNativeReply(id(old), {ok:false, error:'本机服务恢复会话超时'});
  await assert.rejects(reconnect, /恢复会话超时/);
});

test('serialization, native byte limit and navigation errors leave no pending timer', async () => {
  const state = fixture();
  const bridge = state.window.__FRP_PILOT_DESKTOP__;
  const circular = {};
  circular.self = circular;
  await assert.rejects(bridge.request('set-login-startup', circular));
  await assert.rejects(bridge.request('set-boot-startup', '中'.repeat(43)), /参数无效/);
  assert.equal(state.timers.size, 0);
  Object.defineProperty(state.location, 'href', {set() {throw Error('unavailable');}});
  await assert.rejects(bridge.request('reconnect'), /无法提交/);
  assert.equal(state.timers.size, 0);
});
