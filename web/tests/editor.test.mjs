import assert from "node:assert/strict";
import {test} from "node:test";
import {readConfig,writeConfig,cloneConfig,setConfigPath,configPath,versionSupports,setProxyType,setVisitorType} from "../src/config.ts";
test("advanced leaf edits preserve imported unknown configuration and remove only touched leaf",()=>{
  const root=readConfig('serverAddr="127.0.0.1"\n[transport.quic]\nkeepalivePeriod=10\n[metadatas]\ncustom="unchanged"\n');
  setConfigPath(root,["transport","wireProtocol"],"v2");
  setConfigPath(root,["transport","tcpMux"],false);
  setConfigPath(root,["transport","wireProtocol"],undefined);
  setConfigPath(root,["auth","oidc","clientSecret"],"fixture-secret");
  setConfigPath(root,["auth","oidc","clientSecret"],undefined);
  const result=readConfig(writeConfig(root));
  assert.equal(configPath(result,["transport","quic","keepalivePeriod"]),10);
  assert.equal(configPath(result,["transport","tcpMux"]),false);
  assert.equal(configPath(result,["transport","wireProtocol"]),undefined);
  assert.equal(configPath(result,["auth"]),undefined);
  assert.equal(configPath(result,["metadatas","custom"]),"unchanged");
});
test("unknown and older FRP versions do not declare wire v2 support",()=>{
  assert(!versionSupports("0.68.0",[],"0.69.0"));
  assert(versionSupports("0.69.0",[],"0.69.0"));
  assert(versionSupports("latest",["0.68.0","0.72.1"],"0.69.0"));
  assert(!versionSupports("latest",["0.68.2"],"0.69.0"));
  assert(!versionSupports("latest",[],"0.69.0"));
  assert(!versionSupports("0.72.1-preview",[],"0.69.0"));
});
test("known incompatible fields removed after explicit type switch, unknown values preserved",()=>{
  const proxy={type:"http",customDomains:["example.com"],httpUser:"fixture",locations:["/api"],transport:{useCompression:true},metadatas:{custom:"untouched"}};
  setProxyType(proxy,"tcpmux");
  assert.equal(proxy.multiplexer,"httpconnect");
  assert.equal(proxy.httpUser,"fixture");
  assert(!("locations" in proxy));
  assert.deepEqual(proxy.customDomains,["example.com"]);
  setProxyType(proxy,"stcp");
  assert(!("httpUser" in proxy));assert(!("multiplexer" in proxy));assert(!("customDomains" in proxy));
  assert.equal(proxy.transport.useCompression,true);
  assert.equal(proxy.metadatas.custom,"untouched");
  const visitor={type:"xtcp",protocol:"quic",fallbackTo:"fallback",transport:{useEncryption:true},unknown:"keep"};
  setVisitorType(visitor,"stcp");
  assert(!("protocol" in visitor));assert(!("fallbackTo" in visitor));
  assert.equal(visitor.transport.useEncryption,true);assert.equal(visitor.unknown,"keep");
});

test("deferred draft copy preserves unknown TOML data and date/time values",()=>{
 const original=readConfig('serverAddr="example.com"\n[custom]\nwhen=1979-05-27T07:32:00Z\nitems=[{name="keep",ports=[80,443]}]\n');
 const draft=cloneConfig(original);
 draft.custom.items[0].ports.push(8080);
 draft.custom.items[0].name="edited";
 assert.deepEqual(original.custom.items[0].ports,[80,443]);
 assert.equal(original.custom.items[0].name,"keep");
 const result=readConfig(writeConfig(draft));
 assert.equal(String(result.custom.when),String(original.custom.when));
 assert.deepEqual(result.custom.items[0].ports,[80,443,8080]);
});

test("TOML parser failures expose location but never private source fragments",()=>{
  const secret="very-private-unknown-field-secret";
  assert.throws(()=>readConfig('customPrivateKey="'+secret+'" trailing'), e=>{
    assert.match(e.message,/TOML 配置语法无效（第 1 行/);
    assert.ok(!String(e).includes(secret));
    assert.ok(!String(e).includes('customPrivateKey'));
    return true;
  });
});
