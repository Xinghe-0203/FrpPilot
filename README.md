<p align="center">
  <img src="desktop/icons/128x128.png" width="88" height="88" alt="FRP Pilot" />
</p>
<h1 align="center">FRP Pilot</h1>
<p align="center"><strong>轻量、可视化的 FRP 客户端管理器</strong><br>让复杂的内网穿透配置、版本维护和连接运维更简单。</p>
<p align="center">
  <a href="https://github.com/Xinghe-0203/FrpPilot/actions"><img alt="Native qualification" src="https://github.com/Xinghe-0203/FrpPilot/actions/workflows/build.yml/badge.svg" /></a>
  <a href="LICENSE"><img alt="MIT License" src="https://img.shields.io/badge/License-MIT-blue" /></a>
  <a href="https://github.com/Xinghe-0203/FrpPilot/releases">下载与发行</a> · <a href="docs/install.md">安装指南</a> · <a href="https://github.com/Xinghe-0203/FrpPilot/issues">反馈问题</a>
</p>

管理多台 FRP 服务器、批量启停连接、编辑代理、更新内核，以及查看实际连接与流量。使用官方 [frpc](https://github.com/fatedier/frp) 执行业务转发；Rust 管理后台、TypeScript 界面和 Tauri 桌面壳独立设计，不另造 FRP 协议。

> **[v1.0.0 正式版](https://github.com/Xinghe-0203/FrpPilot/releases/tag/v1.0.0)** 来自 `main`，为 Rust + Tauri 桌面版及 Linux Web 版，不含独立 .NET 客户端或飞牛 FPK。**Windows x64 / ARM64 均未实机验证断电再开机、无人登录时的自动转发**；请勿把登录前自启作为无人值守生产保障。

![FRP Pilot 实际运行总览](docs/screenshots/overview.png)

<details>
<summary>V1 交互体验重构（开发分支实测，尚未正式发行）</summary>

参考旧版 Frpc-desktop V1.0.1 的侧栏、当前配置和快捷启停体验，保留 Rust 管理器、Tauri 桌面壳和 TypeScript。以下为 Linux Chromium 中重构界面使用真实官方 frpc/frps 的隔离回环测试，TLS、压缩和加密启用，流量为测试实际观测；不代表 Windows WebView2 手感或登录前真实冷启动已验收。

![当前连接与流量总览](docs/screenshots/v1-experience-overview.png)
![代理管理](docs/screenshots/v1-experience-proxies.png)

</details>

> **Electron Windows x64 实验**：本分支另行试验独立 Electron 桌面壳，保持 Rust + React 架构不变；不替换当前正式发行，不支持原版任务注册迁移。请参阅[实验说明与对照测试方法](docs/electron-experiment.md)。

## 下载与安装

从下表选择系统和 CPU 架构。下载后用同版本 [SHA256SUMS](https://github.com/Xinghe-0203/FrpPilot/releases/download/v1.0.0/SHA256SUMS) 校验；Windows 安装程序未作 Authenticode 签名。安装不需要 Rust、Node.js 或 Go。

| 平台 | x64（Intel / AMD） | ARM64 |
|---|---|---|
| Windows 桌面 | [下载 exe](https://github.com/Xinghe-0203/FrpPilot/releases/download/v1.0.0/FRP-Pilot-windows-x64.exe) | [下载 exe](https://github.com/Xinghe-0203/FrpPilot/releases/download/v1.0.0/FRP-Pilot-windows-arm64.exe) |
| Linux 桌面 | [下载 deb](https://github.com/Xinghe-0203/FrpPilot/releases/download/v1.0.0/FRP-Pilot-linux-x64.deb) | [下载 deb](https://github.com/Xinghe-0203/FrpPilot/releases/download/v1.0.0/FRP-Pilot-linux-arm64.deb) |
| Linux Web | [下载 tar.gz](https://github.com/Xinghe-0203/FrpPilot/releases/download/v1.0.0/FRP-Pilot-web-linux-x64.tar.gz) | [下载 tar.gz](https://github.com/Xinghe-0203/FrpPilot/releases/download/v1.0.0/FRP-Pilot-web-linux-arm64.tar.gz) |

Windows 桌面需要 WebView2；Linux 桌面需要 WebKitGTK 4.1，原生系统验证使用 Ubuntu 24.04。Debian 12 容器验证不等于 Debian 12 整机服务或冷启动验收；本版无 macOS 安装包。见[安装、更新与卸载](docs/install.md)和[测试范围及历史版本差异](docs/verification.md)。

## 快速开始

1. **准备服务器：** 在自己控制的服务器运行[官方 frps](https://github.com/fatedier/frp/releases)，准备地址、端口、认证 Token，开放实际需要映射的端口。
2. **准备内核：** v1.0.0 安装包内置构建验收时的官方稳定版 frpc v0.72.1，初次启动在本地校验并安装，无需访问 GitHub API；「内核版本」仍可联网检查最新版及切换指定版本。旧版 v0.1.0 仍依赖联网安装。
3. **添加连接：** 在「连接管理」新建配置，填写服务器信息和认证，选择传输、TLS 参数。
4. **配置代理：** 在「代理管理」添加需要转发的本地服务，选择协议、远端端口、压缩与加密；保存并启动。
5. **验证业务：** 查看 frpc 登录、代理注册和运行日志；从授权访问端实际访问映射服务。进程启动和 TCP 握手成功不等于业务转发成功。

若有多组配置，可批量启动、停止或重启，每组显示独立结果。更多例子见[配置手册](docs/configuration.md)。

<details>
<summary>示例：TCP 映射本地 8080 到服务器 18080</summary>

```toml
serverAddr = "your-server.example.com"
serverPort = 7000
auth.token = "请替换为自己的令牌"
transport.tls.enable = true
transport.tls.useSystemCa = true # frpc >= 0.72.0，frps 须提供可信证书

[[proxies]]
name = "my-web"
type = "tcp"
localIP = "127.0.0.1"
localPort = 8080
remotePort = 18080
transport.useCompression = false
transport.useEncryption = false
```

默认自签名的 frps 证书不一定受系统 CA 信任。TLS 加密 frpc 与 frps 的链路，不替代应用 HTTPS 或服务认证。保存前请核对版本和服务端证书配置。

</details>

## 功能与使用场景

| 工作区 | 可以做什么 |
|---|---|
| 运行总览 | 连接状态、登录时间、代理注册、监控覆盖和真实观测流量 |
| 连接管理 | 多服务器配置、克隆、筛选、批量启停与重启（最多 32 组）、诊断、首连重试和有限的异常退出恢复 |
| 代理管理 | TCP、UDP、HTTP、HTTPS、STCP、SUDP、XTCP、TCPMUX 快捷配置；增删改、启用/禁用、连通检测、批量操作；压缩、加密、限速 |
| 配置文件 | 默认脱敏 TOML 预览、授权完整编辑、导入导出、严格校验和过期编辑冲突保护 |
| 内核版本 | 从官方发行版安装和切换、校验 SHA-256、保留旧内核回退 |
| 运行日志 | 最近 300 条搜索、暂停、刷新、清空和脱敏导出 |
| 监控源 | 多台 frps 监控、显式连接归属、实际区间流量增量及覆盖率 |
| 设置 | 明暗主题、备份与安全恢复预览、密码、自身发行版检查及校验下载 |
| 桌面后台 | 当前用户登录自启、托盘运行；Windows 登录前独立后台已实现，双架构原生计划任务按需转发通过；真正断电后无人登录的冷启动未实机验收，不建议作为唯一生产保障 |

**真实流量而非估算：** 需要配置 frps 监控接口；TCP 统计可能在连接关闭后才入账，XTCP 直连流量通常不经过 frps。连接级数据仅统计归属验证后的连续采样增量，不等同于服务器历史累计流量。未知或失败显示不可用。[监控说明](docs/monitoring.md)。

> 桌面交互稳定性也是发布门槛。状态刷新、编辑输入、异常请求和托盘窗口需分别验收，而不仅是后台转发测试。详见[桌面交互稳定性验收](docs/verification.md#桌面交互稳定性验收)。

**真实负载测试：** Linux 云环境的 v1.0.0 优化构建同时启动 32 个实际 frpc，120 秒重复测试内 10,976 次 64 KiB 的 TLS/压缩/加密回环数据校验通过，停止后无残留受管进程。管理后台 RSS 采样最大约 48 MiB（不含各 frpc、frps 与桌面 WebView）。[完整指标与测试边界](docs/verification.md#性能与稳定性)。

## 实际运行界面

以下来自真实 Linux Rust 后端、经校验的官方 frps/frpc 0.72.1 与回环 TCP 服务。监控数据为实际发送量；仅使用隔离测试配置和一次性凭据。不是 Windows/Linux 原生安装包、fnOS 实机或公开安装包升级验收截图。

| 夜间主题 | 多连接管理 |
|---|---|
| ![夜间主题](docs/screenshots/overview-dark.png) | ![连接管理](docs/screenshots/connections.png) |
| 代理管理 | 配置编辑 |
| ![代理管理](docs/screenshots/proxy-management.png) | ![配置编辑](docs/screenshots/editor.png) |

![实际多客户端并行运行及批量操作](docs/screenshots/multi-profiles.png)

<details>
<summary>更多实际截图：配置、日志、内核、监控和设置</summary>

| 脱敏配置预览 | 内核版本 |
|---|---|
| ![TOML 配置预览](docs/screenshots/config-preview.png) | ![官方内核版本](docs/screenshots/versions.png) |
| 运行日志 | 设置与备份 |
| ![运行日志](docs/screenshots/logs.png) | ![设置与备份](docs/screenshots/settings.png) |
| 按连接观测流量 | 监控源 |
| ![监控流量](docs/screenshots/telemetry-connection.png) | ![监控源](docs/screenshots/telemetry-sources.png) |

</details>

## 常见问题

- **无法连接？** 确认 frps 已运行、服务器监听端口可达、认证参数正确、TLS 证书可信；再检查代理注册及本地服务，不要只检查 PID。
- **运行中能改配置吗？** 可以编辑，但应用前须明确确认严格校验与重启。该组连接可能中断；其他组不需要重启。
- **更新会覆盖配置吗？** FRP 内核支持指定版本切换。管理器自身只校验并保存兼容安装包，不自动执行或提权；更新前应备份并退出。下载提交不等于已保存。
- **桌面界面不流畅怎么办？** 在「设置 / 关于 → 通用 → 界面性能」选择「减少效果」降低阴影与渐变（自动模式在桌面默认减少效果）；喜欢玻璃质感可手动选择完整静态玻璃效果。两种模式都不再使用实时背景模糊。启动设置和配置编辑不影响后台 FRP 转发。若操作提示结果未知，请先刷新核对状态，不要重复提交。
- **桌面版为什么出现登录界面？** 桌面启动时自动建立本机管理会话。若会话已过期或主动锁定，点击「重新连接本机服务」即可重新验证；不会重启现有 FRP 连接。独立 Linux Web 管理端仍使用管理员密码。
- **电脑没登录也能自启吗？** v0.1.0 桌面版仅支持登录后自启。v1.0.0 的 Windows 登录前启动方式采用独立本地标准用户的计划任务，管理员完成机器安装和专用账户登记后由同一标准用户启用。双架构实际已安装产品的独立账户 Session 0 任务按需转发与桌面接管已通过，但冷启动尚未验收，不建议用于生产环境。进展及待验证的冷启动证据请见[验收矩阵](docs/verification.md#windows-登录前计划任务验收v100)。Linux Web 可由管理员配置 systemd 用户服务及 lingering。
- **能备份迁移吗？** 支持脱敏模板和完整配置备份；恢复新配置默认禁用、不自动运行。完整备份可能含明文密钥，请私密保存。
- **目前哪些功能经过验证？** 真实回环 TCP、UDP、HTTP、STCP、监控、恢复和首次自动下载已有 Linux 测试记录；HTTPS、SUDP、XTCP/NAT、TCPMUX 等虽支持配置，不能等同于已完成实际协议测试。以同一提交的[验收矩阵](docs/verification.md)及 [GitHub Actions](https://github.com/Xinghe-0203/FrpPilot/actions) 判断目标平台是否合格。

## 用户手册

- [安装、启动、升级、卸载与数据目录](docs/install.md)
- [配置、代理管理、版本切换与备份](docs/configuration.md)
- [连接状态、监控与流量统计](docs/monitoring.md)
- [安全与故障处理](docs/security.md)
- [功能验证与测试边界](docs/verification.md)
- [更新日志](CHANGELOG.md)

<details>
<summary>开发者与贡献者</summary>

Rust + Tokio + Axum；React + TypeScript + Vite；Tauri 桌面壳。管理后台不处于业务数据转发路径。

- [架构、开发构建和真实测试](docs/development.md)
- [依赖安全审计与发布规则](docs/dependency-audit.md)
- [正式发行维护流程](packaging/RELEASING.md)

</details>

## 许可证与致谢

FRP Pilot 自身源码使用 [MIT 许可证](LICENSE)。官方 frpc 是独立程序，仍遵守其 [Apache-2.0 许可证](licenses/FRP-LICENSE.txt)，不因管理器的许可而改变。内置归档的来源、版本、四架构 SHA-256 和更新方式见[内置核心说明](docs/bundled-frp.md)。

### 项目引用

- [fatedier/frp](https://github.com/fatedier/frp)（Apache-2.0）：实际穿透内核，官方二进制及配置协议。
- [FRP 官方手册](https://gofrp.org/zh-cn/docs/)：配置与使用规范。
- [Rust](https://www.rust-lang.org/) · [Tokio](https://tokio.rs/) · [Axum](https://github.com/tokio-rs/axum)：服务管理与 Web API。
- [React](https://react.dev/) · [TypeScript](https://www.typescriptlang.org/) · [Vite](https://vite.dev/) · [Lucide](https://lucide.dev/)：界面、图标。
- [Tauri](https://tauri.app/)：桌面壳。
- [GitHub Actions](https://docs.github.com/actions) · [GitHub Releases](https://docs.github.com/repositories/releasing-projects-on-github/about-releases)：CI 与发行。

所有第三方依赖的许可及归属以其官方项目和发行包内的许可证为准。

- [Electron](https://www.electronjs.org/)：Windows x64 实验桌面壳；运行时遵守上游许可证。
