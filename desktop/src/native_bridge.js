(() => {
  if (location.origin !== __OWNED_ORIGIN__) return;
  let serial = 0;
  const waiting = new Map();
  const actions = new Set(['get-startup', 'set-login-startup', 'set-boot-startup', 'test-boot-startup', 'set-login-fallback', 'remove-boot-startup', 'open-startup-settings', 'open-data-dir', 'hide-to-tray', 'minimize', 'toggle-maximize', 'close', 'start-drag', 'reconnect']);
  const bridge = Object.freeze({
    platform: __PLATFORM__, customTitlebar: __CUSTOM_TITLEBAR__,
    request(action, payload) {
      if (!actions.has(action)) return Promise.reject(new Error('不支持的本机操作'));
      const id = String(++serial);
      return new Promise((resolve, reject) => {
        const timer = setTimeout(() => { waiting.delete(id); reject(new Error('本机操作超时，请刷新核对系统状态')); }, 180000);
        waiting.set(id, {resolve, reject, timer});
        const url = new URL('/__native/bridge/' + id + '/' + action, location.origin);
        if (payload !== undefined) url.searchParams.set('payload', JSON.stringify(payload));
        location.href = url.href;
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
