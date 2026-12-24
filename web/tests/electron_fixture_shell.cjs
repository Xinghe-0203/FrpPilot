'use strict';
const {app,BrowserWindow}=require('electron'),fs=require('node:fs');
app.enableSandbox();
app.whenReady().then(async()=>{
 const url=process.env.QA_FIXTURE;
 if(!/^http:\/\/127\.0\.0\.1:[1-9]\d{0,4}\/$/.test(url))throw Error('Test fixture must be a loopback origin');
 const w=new BrowserWindow({width:1280,height:800,useContentSize:true,show:true,webPreferences:{sandbox:true,contextIsolation:true,nodeIntegration:false,backgroundThrottling:false}});
 w.webContents.session.webRequest.onBeforeRequest((d,c)=>c({cancel:!d.url.startsWith(url)}));
 await w.loadURL(url);
 w.webContents.enableDeviceEmulation({screenPosition:'desktop',screenSize:{width:1280,height:800},viewSize:{width:1280,height:800},deviceScaleFactor:1,scale:1});const value=await w.webContents.executeJavaScript(fs.readFileSync(process.env.QA_JS,'utf8'));
 fs.writeFileSync(process.env.QA_RESULT,JSON.stringify(value));app.quit();
}).catch(e=>{console.error(e.message);app.exit(1)});
