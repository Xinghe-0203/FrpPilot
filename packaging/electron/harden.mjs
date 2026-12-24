import {flipFuses,getCurrentFuseWire,FuseVersion,FuseV1Options as F,FuseState} from '@electron/fuses';
const exe=process.argv[2];
const disabled=[F.RunAsNode,F.EnableNodeOptionsEnvironmentVariable,F.EnableNodeCliInspectArguments,F.GrantFileProtocolExtraPrivileges];
const config=Object.fromEntries(disabled.map(n=>[n,false]));
await flipFuses(exe,{version:FuseVersion.V1,...config,[F.EnableCookieEncryption]:true});
const state=await getCurrentFuseWire(exe);
if(!disabled.every(n=>state[n]===FuseState.DISABLE)||state[F.EnableCookieEncryption]!==FuseState.ENABLE)
  throw Error('Packaged Electron fuse verification failed');
