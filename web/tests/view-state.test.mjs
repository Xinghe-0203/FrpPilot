import test from 'node:test';
import assert from 'node:assert/strict';
import {emptyRing,updateRing} from '../src/log-model.ts';
import {RuntimeStore} from '../src/runtime-store.ts';
test('unrelated process changes keep individual / offscreen snapshots identical',()=>{
 const s=new RuntimeStore(),a={profile_id:'a',state:'running',process_ready:true},b={...a,profile_id:'b'};
 const none=s.snapshot('none','a');s.replace([a,b]);const selected=s.snapshot('one','a'),all=s.snapshot('all','');
 s.replace([{...a},{...b}]);assert.strictEqual(all,s.snapshot('all',''));
 s.publish({...b,state:'stopped'});assert.notStrictEqual(all,s.snapshot('all',''));assert.strictEqual(selected,s.snapshot('one','a'));assert.strictEqual(none,s.snapshot('none','a'));assert.equal(s.get('b').state,'stopped');
 s.replace([b]);assert.deepEqual(s.snapshot('one','a'),[]);assert.equal(s.get('a'),undefined);
});
test('log window preserves surviving records when timestamps repeat; no message in DOM keys',()=>{
 const line=c=>({timestamp:1,level:'INFO',message:c});
 const a=updateRing(emptyRing,[...'ABABC'].map(line));
 assert.strictEqual(updateRing(a,[...'ABABC'].map(line)),a);
 const b=updateRing(a,[...'ABCAB'].map(line));
 assert.deepEqual(b.rows.map(l=>l.key),[3,4,5,6,7]);
 assert.strictEqual(b.rows[0],a.rows[2]);
 assert(updateRing(b,Array(1000).fill(line('Z'))).rows.length===300);
 for(const l of b.rows)assert.equal(typeof l.key,'number');
});

import {readLocalText} from '../src/local-import.ts';
test('hung local file cancels or times out; stale success cannot consume a new draft',async()=>{
 let release;
 const delayed={text:()=>new Promise(resolve=>release=resolve)},controller=new AbortController();
 const job=readLocalText(delayed,controller.signal,100);
 await Promise.resolve();controller.abort();
 await assert.rejects(job,{name:'AbortError'});release('late old content');
 await assert.rejects(readLocalText({text:()=>new Promise(()=>{})},new AbortController().signal,8),/超时/);
 assert.equal(await readLocalText({text:async()=>'new draft'},new AbortController().signal),'new draft');
});
