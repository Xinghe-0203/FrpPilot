'use strict';
const {test}=require('node:test');const assert=require('node:assert/strict');
const {allowClipboardWrite}=require('../policy.cjs');
const origin='http://127.0.0.1:12345';
const frame={isMainFrame:true,requestingUrl:origin+'/'};
test('allow only sanitized write from the exact pinned main document',()=>{
  assert.equal(allowClipboardWrite('clipboard-sanitized-write',origin,frame),true);
  assert.equal(allowClipboardWrite('clipboard-sanitized-write',origin,frame,origin+'/'),true);
  for(const p of ['clipboard-read','clipboard-read-write','deprecated-sync-clipboard-read','geolocation','media','notifications','unknown']){
    assert.equal(allowClipboardWrite(p,origin,frame),false,p);
  }
});
test('reject subframe, worker, foreign origin, query and missing metadata',()=>{
  for(const details of [undefined,null,{}, {...frame,isMainFrame:false},{...frame,requestingUrl:undefined},{...frame,requestingUrl:origin+'/bootstrap'},{...frame,requestingUrl:origin+'/?bad=1'},{...frame,requestingUrl:'https://example.invalid/'},{...frame,embeddingOrigin:'https://example.invalid'}]){
    assert.equal(allowClipboardWrite('clipboard-sanitized-write',origin,details),false);
  }
  assert.equal(allowClipboardWrite('clipboard-sanitized-write',origin,frame,'http://127.0.0.1:12346'),false);
  assert.equal(allowClipboardWrite('clipboard-sanitized-write',origin,frame,'null'),false);
});
