'use strict';
// This is a parser, not an authority check. The main process must pin the
// live daemon identity and the requesting main frame before interpreting a link.
// Bootstrap is intentionally NOT a renderer-owned navigation.
const origins = /^http:\/\/127\.0\.0\.1:([1-9][0-9]{0,4})$/;
const ticketPattern = /^[A-Za-z0-9_-]{43}$/;
function validOrigin(origin) {
  if (typeof origin !== 'string') return false;
  const match = origins.exec(origin);
  return !!match && match[0] === origin && Number(match[1]) <= 65535;
}
function classifyNavigation(raw, origin) {
  if (!validOrigin(origin) || typeof raw !== 'string' || !raw.startsWith(origin + '/')) return null;
  const path = raw.slice(origin.length);
  if (path === '/') return {kind:'page'};
  for (const kind of ['reconnect','startup','data-dir']) if (path === '/__native/'+kind) return {kind};
  for (const kind of ['exports','app-update']) {
    const prefix = '/__native/download/' + kind + '/';
    if (!path.startsWith(prefix)) continue;
    const ticket = path.slice(prefix.length);
    if (ticket.length === 43 && ticketPattern.test(ticket)) return {kind,ticket};
  }
  return null;
}
const official = new Set([
  'https://github.com/fatedier/frp', 'https://gofrp.org/zh-cn/docs', 'https://gofrp.org/zh-cn/docs/',
  'https://github.com/Xinghe-0203/FrpPilot', 'https://github.com/Xinghe-0203/FrpPilot/releases'
]);
// The experiment is NOT a replacement for production FRP Pilot. The official
// releases overview and version pages are okay; no direct installer handoff.
function allowExternal(raw) {
  if (official.has(raw)) return true;
  if (typeof raw !== 'string') return false;
  const version = /^https:\/\/github\.com\/Xinghe-0203\/FrpPilot\/releases\/tag\/v(?:0|[1-9][0-9]{0,8})\.(?:0|[1-9][0-9]{0,8})\.(?:0|[1-9][0-9]{0,8})$/.exec(raw);
  return !!version && version[0] === raw;
}
// The diagnostics action needs a sanitized clipboard write. Never grant read,
// unsanitized clipboard, background/worker, iframe or foreign permissions.
// Electron 45 check handlers report requestingOrigin with or without a trailing slash;
// both check/request handlers identify the requesting main frame with metadata.
function allowClipboardWrite(permission, origin, details, requestingOrigin=origin) {
  return permission==='clipboard-sanitized-write' && validOrigin(origin) &&
    details?.isMainFrame===true && details.requestingUrl===origin+'/' &&
    (requestingOrigin===origin || requestingOrigin===origin+'/') &&
    (details.embeddingOrigin===undefined || details.embeddingOrigin===origin || details.embeddingOrigin===origin+'/');
}
module.exports = {validOrigin,classifyNavigation,allowExternal,allowClipboardWrite};
