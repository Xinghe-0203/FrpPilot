'use strict';
const test=require('node:test'),assert=require('node:assert/strict');
const {setVerified}=require('../login.cjs');
test('only expected off/on transition mutates exact user startup command',async()=>{
 let status='off',calls=0;
 const app={setLoginItemSettings(opts){assert.equal(opts.path,process.execPath);assert.deepEqual(opts.args,['--tray']);assert.equal(opts.name,'FrpPilotElectronExperiment');calls++;status=opts.openAtLogin?'on':'off';}};
 await setVerified(app,status,async()=>status);assert.equal(status,'on');
 await setVerified(app,status,async()=>status);assert.equal(status,'off');
 for(const value of ['disabled','conflict','on'])await assert.rejects(setVerified(app,'off',async()=>value));
 assert.equal(calls,2);
});
test('failed operation that actually applied restores only its exact state',async()=>{
 let status='off',writes=[];
 const app={setLoginItemSettings(opts){status=opts.openAtLogin?'on':'off';writes.push(status);if(writes.length===1)throw Error('unknown outcome');}};
 await assert.rejects(setVerified(app,'off',async()=>status));assert.deepEqual(writes,['on','off']);assert.equal(status,'off');
});
test('never restores over an externally changed entry',async()=>{
 let i=0,writes=0;const states=['off','disabled','conflict'];
 await assert.rejects(setVerified({setLoginItemSettings(){writes++;}},'off',async()=>states[i++]));
 assert.equal(writes,1);
});
test('a closing application cannot perform a late registry write after async probe',async()=>{
 let release,writes=0,canWrite=true;
 const pending=setVerified({setLoginItemSettings(){writes++;}},'off',()=>new Promise(r=>{release=r;}),()=>canWrite);
 canWrite=false;release('off');
 await assert.rejects(pending);assert.equal(writes,0);
});
test('orphaned known disabled registration can only be repaired explicitly; never enable via normal setter',async()=>{
 const {repairDisabled}=require('../login.cjs');
 let state='disabled_missing',writes=0;
 const read=async()=>state, repair=async()=>{writes++;state='disabled';return state;};
 await assert.rejects(setVerified({setLoginItemSettings(){assert.fail('must not enable');}},state,read));
 await assert.rejects(repairDisabled(state,read,()=>false,repair));assert.equal(writes,0);
 await repairDisabled(state,read,()=>true,repair);assert.equal(writes,1);assert.equal(state,'disabled');
 await assert.rejects(repairDisabled(state,read,()=>true,repair));assert.equal(writes,1);
});
test('disabled restoration refuses stale, foreign or unconfirmed state instead of enabling',async()=>{
 const {repairDisabled}=require('../login.cjs');
 let writes=0;
 await assert.rejects(repairDisabled('disabled_missing',async()=> 'conflict',()=>true,async()=>{writes++;return 'disabled';}));
 await assert.rejects(repairDisabled('disabled_missing',async()=> 'disabled_missing',()=>true,async()=>{writes++;return 'on';}));
 assert.equal(writes,1);
});
