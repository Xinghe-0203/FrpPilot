# FRP Pilot

用一个界面管理多组 FRP 隧道：选择服务器和代理、启动或停止连接、检查注册状态，并查看能归属到该连接的流量。实际转发由官方 **frpc** 完成；FRP Pilot 负责配置和管理，不提供公共中转服务器。

**日常使用：[下载 v1.0.0 正式版](https://github.com/Xinghe-0203/FrpPilot/releases/tag/v1.0.0)。** 想比较 Windows 上的输入和滚动手感？本分支另提供 [Windows x64 Electron 试用包与校验方法](docs/electron-experiment.md)。它不会替换正式版，也没有登录前计划任务。

![Electron 总览：测试连接已登录 FRPS；未配置监控，所以流量显示为空](docs/screenshots/electron-experiment-connected-2026-12-25.png)

*Linux 无头 Electron 中的真实回环连接。进程已运行、客户端已登录、流量仍未知，是三种不同的状态。此图不是 Windows 桌面截图。*

## 选哪个安装包？

| 用途 | Intel / AMD x64 | ARM64 |
|---|---|---|
| Windows 桌面（正式版，Tauri / WebView2） | [安装程序 .exe](https://github.com/Xinghe-0203/FrpPilot/releases/download/v1.0.0/FRP-Pilot-windows-x64.exe) | [安装程序 .exe](https://github.com/Xinghe-0203/FrpPilot/releases/download/v1.0.0/FRP-Pilot-windows-arm64.exe) |
| Linux 桌面（正式版，需要 WebKitGTK 4.1） | [安装包 .deb](https://github.com/Xinghe-0203/FrpPilot/releases/download/v1.0.0/FRP-Pilot-linux-x64.deb) | [安装包 .deb](https://github.com/Xinghe-0203/FrpPilot/releases/download/v1.0.0/FRP-Pilot-linux-arm64.deb) |
| Linux 无桌面 / Web（正式版） | [服务包 .tar.gz](https://github.com/Xinghe-0203/FrpPilot/releases/download/v1.0.0/FRP-Pilot-web-linux-x64.tar.gz) | [服务包 .tar.gz](https://github.com/Xinghe-0203/FrpPilot/releases/download/v1.0.0/FRP-Pilot-web-linux-arm64.tar.gz) |
| Windows Electron（实验版，独立安装） | [候选包、校验值和限制](docs/electron-experiment.md) | 不提供 |

正式版附件用同版本的 [SHA256SUMS](https://github.com/Xinghe-0203/FrpPilot/releases/download/v1.0.0/SHA256SUMS) 校验。Windows 安装包未作 Authenticode 签名；不要为安装关闭系统防护。v1.0.0 没有 macOS 或 fnOS FPK 正式附件。Linux 支持范围、Web 登录和升级步骤见[安装手册](docs/install.md)。

## 第一次连通：把本地网页映射到服务器

以下用本机已运行的测试网页 `127.0.0.1:8080` 举例。你需要一台自己管理或获授权使用的 **frps** 服务器，以及可用的远端端口；无需在客户端另装 Go、Rust 或 Node.js。

1. **先确认两端。** 在客户端本机打开测试网页。向服务器管理员确认 frps 地址、控制端口（例如 `7000`）、认证方式和允许映射的端口（例如 `18080`）。不要把未设访问控制的 NAS 管理页直接映射到公网。
2. **新建连接。** 打开「新建连接」，填写 frps 地址和认证信息。首次启动会从安装包校验并安装内置官方 frpc **0.72.1**，无需查询 GitHub；想改用其他版本，再进入「FRP 版本」。
3. **添加转发。** 在「代理管理」选择该连接，添加 **TCP** 代理：本地地址 `127.0.0.1`、本地端口 `8080`、远端端口 `18080`。保存后启动连接。
4. **验证结果。** 在总览看客户端是否登录 frps，在代理列表看是否已注册；最后，从获准访问服务器的设备打开 `http://你的服务器:18080`，应看到同一个网页。若代理已注册却打不开，先查映射端口、防火墙和本地应用，不要仅凭绿色状态反复重装。

多组配置可以同时运行：「连接与隧道」中勾选配置后批量启动、停止或重启，逐项看结果；某一组失败不代表其他组失败。修改运行中的代理时，先核对将重启的是哪一组。[配置与恢复手册](docs/configuration.md)

![代理管理：两条已注册的 TCP 代理，配置状态、注册状态和 TCP 检测分别显示](docs/screenshots/electron-experiment-proxies-2026-12-25.png)

*共享前端在 Linux Chromium 下的真实回环测试。TCP 握手成功不等于网页、认证或其他业务已经成功。*

## 常用操作

| 我想做什么 | 去哪里、看什么 |
|---|---|
| 配置压缩与加密 | 在对应代理中设置。压缩可减少部分数据的传输量，但会消耗 CPU；已启用全局 TLS 时一般不需要重复开启逐代理加密。TLS 不等于业务端有访问控制。[上游说明](https://gofrp.org/zh-cn/docs/features/common/network/network/) |
| 确认一条隧道用了多少流量 | 在「连接与隧道」选中连接，打开「流量」，将配置绑定至正确的 frps 监控源并设置唯一的 `clientID`。连续两次有效采样后才显示增量；未绑定、归属冲突、XTCP 直连均不会补算。不是宽带计费流量。[监控指南](docs/monitoring.md) |
| 修改或还原配置 | 「配置文件」可预览脱敏 TOML，编辑、校验并应用；「设置 / 关于」可备份并预览恢复。恢复的配置默认禁用；完整备份可能含密钥，请私下保存；任何导出都应检查后再分享。[操作说明](docs/configuration.md) |
| 换 frpc 版本 | 在「FRP 版本」安装官方版本，再为指定连接切换。GitHub 限流不影响已内置的版本。核心更新与管理器升级是两件事；实验版不会下载安装正式版来覆盖自己。[内置核心来源及校验](docs/bundled-frp.md) |
| 查掉线、卡顿或输入丢失 | 「运行日志」可暂停跟随，复制前检查私有信息。界面特效可切为「减少效果」。反馈时写清平台、桌面壳、版本和复现步骤；不要上传 Token、完整配置或备份。[故障处理](docs/security.md) |
| Windows 登录前后自启 | Electron 只支持**当前用户登录后启动**。Tauri v1.0.0 有独立标准账户的登录前计划任务；x64 / ARM64 已验证 Session 0 按需启动，均未实机验证断电后无人登录自动转发。[自启边界与验收](docs/windows-cold-boot.md) |

<details>
<summary>看一张有实际数据的流量表</summary>

![两份独立配置；选中连接在已验证采样区间内双向各增加 128 KiB](docs/screenshots/telemetry-connection.png)

这是早期共享前端在 Linux 测试环境的实际记录，不是本分支新截的 Windows 画面。选中连接的区间增量为 128 KiB，服务器累计为 129 KiB；这两列本来就不应相同。

</details>

## 验证与反馈

- [v1.0.0 正式包验证记录](docs/verification.md)：区分四架构原生安装、真实转发和未完成的物理冷启动验证。
- [Electron 候选包的证据与待测项](docs/electron-experiment.md)：按提交核对 Windows 安装测试、Linux 真实协议测试和仍待 Windows 实机确认的输入法及托盘体验。
- [报告问题](https://github.com/Xinghe-0203/FrpPilot/issues) · [更新日志](CHANGELOG.md) · [安装、升级与卸载](docs/install.md)

<details>
<summary>开发、构建与项目引用</summary>

**分工：** React / TypeScript 绘制界面，Rust 负责认证、按配置管理进程、日志与流量归属；Tauri 或 Electron 管理窗口和系统集成。转发路径是本地服务 ↔ frpc ↔ frps，不经过 React 或桌面壳。

- [本地开发与构建](docs/development.md) · [CI 与依赖审计](docs/dependency-audit.md) · [正式发行流程](packaging/RELEASING.md)
- 转发与配置：[fatedier/frp](https://github.com/fatedier/frp)、[FRP 官方手册](https://gofrp.org/zh-cn/docs/)。内置 frpc 使用其 [Apache-2.0 许可证](licenses/FRP-LICENSE.txt)；管理器源码采用 [MIT](LICENSE)。
- 后台：[Rust](https://www.rust-lang.org/)、[Tokio](https://tokio.rs/)、[Axum](https://github.com/tokio-rs/axum)。界面：[React](https://react.dev/)、[TypeScript](https://www.typescriptlang.org/)、[Vite](https://vite.dev/)、[Lucide 图标](https://lucide.dev/)。
- 桌面与分发：[Tauri](https://tauri.app/)、[Electron](https://www.electronjs.org/)、[Inno Setup](https://jrsoftware.org/isinfo.php)、[GitHub Actions](https://docs.github.com/actions)、[GitHub Releases](https://docs.github.com/repositories/releasing-projects-on-github/about-releases)。

</details>
