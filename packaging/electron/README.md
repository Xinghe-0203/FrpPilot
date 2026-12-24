# Windows x64 Electron 实验安装包

这是独立实验，不是 v1.0.0 的更新。安装目标仅为当前用户的
`%LOCALAPPDATA%\Programs\FrpPilotElectronExperiment`。安装程序不注册系统服务、不请求管理员权限，不写入生产版目录、用户数据或开机计划任务。
从开始菜单打开 **FRP Pilot Electron Experiment**。不要将它安装到生产版目录，勿用管理员身份运行。升级或卸载前请从托盘完整退出实验版；安装器最多等待 5 秒处理短暂文件锁，不会终止进程或强制重启。安装/卸载期间不要再次打开实验版。当前独占文件预检查并不等同于覆盖安装全程的跨进程互斥锁，不能保证对同时启动应用的原子安全；完整共享互斥机制仍是后续正式发布前的验收项。

**安装和回退**：在实验分支的 [Actions](https://github.com/Xinghe-0203/FrpPilot/actions/workflows/electron-windows-x64.yml) 打开成功的运行，下载对应提交的 Windows x64 artifact，解压后用 `Get-FileHash -Algorithm SHA256 <安装包.exe>` 与随附 `SHA256SUMS` 对照。安装包未签名，不要关闭系统安全保护。可通过 Windows「设置 → 应用 → 已安装的应用」仅卸载本实验程序；不会删除用户配置和日志。回到原版只需打开原来的启动项。此分支不写 GitHub Releases，不会向生产用户推送更新。实验版没有独立的登录前任务，不能用它注册机器级任务；生产版既有任务不受影响。

**打包与验收**：源 [工作流](../../.github/workflows/electron-windows-x64.yml) 构建共享 React，再编译 `cargo build --release --locked --features bundled-frp`。仓库的 FRP 固定归档校验用于离线首启；运行时使用 [Electron 45.8.2](https://github.com/electron/electron/releases/tag/v45.8.2) Windows x64 的完整 ZIP 和 SHA-256，使用 [@electron/fuses](https://github.com/electron/fuses) 关闭 RunAsNode、Node 环境参数、Node CLI 调试和额外文件协议权限。仅打包列明的运行文件，测试、开发入口和上游 default_app 不入包；保留 Electron、Chromium、FRP、FrpPilot 许可证。[Inno Setup 6.7.4](https://github.com/jrsoftware/issrc/releases/tag/is-6_7_4) 编译安装包，编译器和运行时上游文件都由固定哈希校验。`BUILD-INFO.json` 标记源码提交和实际工具版本。输入固定，不声称两次构建字节完全一致。

Windows 原生工作流安装实际生成的 EXE 并检验安装后 Rust 和 Electron 文件，运行 GUI `--smoke-test`、官方核心离线首启和回环转发，以及重装、卸载、专属登录项清理及生产数据隔离。只有通过后上传 artifact。此流程不等同于 Windows 真机输入法、GPU、休眠或无人登录冷启动验收。CI 安装/卸载脚本只允许临时 Windows runner 执行；不要在业务机器上运行。
