'use strict';
const {test} = require('node:test');
const assert = require('node:assert/strict');
const {classifyNavigation:nav,allowExternal} = require('../policy.cjs');
const origin = 'http://127.0.0.1:41912';
test('only the authenticated dashboard and explicit native routes are interpretable', () => {
 for (const kind of ['reconnect','startup','data-dir']) assert.deepEqual(nav(origin+'/__native/'+kind,origin),{kind});
 assert.deepEqual(nav(origin+'/',origin),{kind:'page'});
 const ticket = 'Ab_-'.repeat(10)+'xyz';
 for (const kind of ['exports','app-update']) assert.deepEqual(nav(origin+'/__native/download/'+kind+'/'+ticket,origin),{kind,ticket});
 for (const origin2 of ['http://localhost:41912','https://127.0.0.1:41912','http://127.0.0.1:88888','http://127.0.0.1:00','file://','http://user@127.0.0.1:41912']) assert.equal(nav(origin2+'/',origin2),null);
 for (const target of ['/bootstrap?token=hello','/__native/startup?','//__native/startup','/#hello','/index.html','/__native/download/exports/'+ticket+'?','/__native/download/exports/'+ticket+'\n','/api/v1/exports/download/'+ticket,'/__native/download/exports/%2f','/__native/data-dir/','/../__native/startup']) assert.equal(nav(origin+target,origin),null);
 assert.equal(nav('http://127.0.0.1:42555/',origin),null);
});
test('GUI permits official informational links, not installer replacement', () => {
 for (const u of ['https://github.com/Xinghe-0203/FrpPilot','https://github.com/Xinghe-0203/FrpPilot/releases/tag/v1.0.0','https://github.com/fatedier/frp','https://gofrp.org/zh-cn/docs/']) assert.equal(allowExternal(u),true);
 for (const u of ['https://github.com/Xinghe-0203/FrpPilot/releases/tag/v1.0.0#','https://github.com/Xinghe-0203/FrpPilot/releases/tag/v1.0.0\n','https://github.com/Xinghe-0203/FrpPilot/releases/download/v1.0.0/FRP-Pilot-windows-x64.exe','https://gofrp.org.example/zh-cn/docs/','file:///','https://github.com.evil/fatedier/frp','https://example@github.com/fatedier/frp']) assert.equal(allowExternal(u),false);
});
