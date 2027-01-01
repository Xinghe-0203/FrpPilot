(() => {
  if (location.origin !== __OWNED_ORIGIN__) return;
  // A native worker may reply after a reload (notably after reconnect).
  // Start each document in a new 52-bit range, still within the native
  // parser's 16 decimal digits and JS's exact integer range.
  const seed = crypto.getRandomValues(new Uint32Array(2));
  let serial = (seed[0] & 0xfffff) * 0x100000000 + seed[1];
  const waiting = new Map();
  const actions = new Set(['get-startup', 'set-login-startup', 'set-boot-startup', 'test-boot-startup', 'set-login-fallback', 'remove-boot-startup', 'open-startup-settings', 'open-data-dir', 'hide-to-tray', 'minimize', 'toggle-maximize', 'close', 'start-drag', 'reconnect']);
  const platform = __PLATFORM__;
  const installUpdate = platform === 'windows';
  if (installUpdate) actions.add('install-update');
  const bridge = Object.freeze({
    platform, customTitlebar: __CUSTOM_TITLEBAR__, installUpdate,
    request(action, payload) {
      if (!actions.has(action)) return Promise.reject(new Error('不支持的本机操作'));
      const id = String(++serial);
      return new Promise((resolve, reject) => {
        const url = new URL('/__native/bridge/' + id + '/' + action, location.origin);
        if (payload !== undefined) {
          const body = JSON.stringify(payload);
          if (!body || new TextEncoder().encode(body).length > 128) throw new Error('本机操作参数无效');
          url.searchParams.set('payload', body);
        }
        const installing = action === 'install-update';
        const timer = setTimeout(() => {
          waiting.delete(id);
          reject(new Error(installing ? '安装启动状态未确认，请先检查 Windows 授权或安装窗口，避免重复操作' : '本机操作超时，请刷新核对系统状态'));
        }, installing ? 360000 : 180000);
        waiting.set(id, {resolve, reject, timer});
        try {
          location.href = url.href;
        } catch {
          waiting.delete(id);
          clearTimeout(timer);
          reject(new Error('无法提交本机操作，请重试'));
        }
      });
    }
  });
  Object.defineProperty(window, '__FRP_PILOT_DESKTOP__', {value: bridge});
  Object.defineProperty(window, '__frpPilotNativeReply', {value: (id, reply) => {
    const item = waiting.get(id); if (!item) return;
    waiting.delete(id); clearTimeout(item.timer);
    if (reply.ok) item.resolve(reply.value); else item.reject(new Error(reply.error || '本机操作失败'));
  }});
})();
