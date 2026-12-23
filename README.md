<p align="center">
  <img src="desktop/icons/128x128.png" width="88" height="88" alt="FRP Pilot" />
</p>
<h1 align="center">FRP Pilot</h1>
<p align="center"><strong>轻量、可视化的 frpc 管理工具。</strong><br>让复杂的内网穿透配置、版本维护和连接运维更简单。</p>
<p align="center">
  <a href="https://github.com/Xinghe-0203/FrpPilot/actions"><img alt="Native qualification" src="https://github.com/Xinghe-0203/FrpPilot/actions/workflows/build.yml/badge.svg" /></a>
  <a href="LICENSE"><img alt="MIT License" src="https://img.shields.io/badge/License-MIT-blue" /></a>
  <a href="https://github.com/Xinghe-0203/FrpPilot/releases">正式发行版（验收中）</a> · <a href="docs/install.md">安装指南</a> · <a href="https://github.com/Xinghe-0203/FrpPilot/issues">反馈问题</a>
</p>

FRP Pilot 使用官方 [frpc](https://github.com/fatedier/frp) 执行穿透，由 Rust 后端负责配置、进程和版本管理，TypeScript 界面负责交互。无需另装 Node.js 或 Go 来运行正式软件包。

> 当前是新项目开发阶段。请以实际发布的资产、校验值和各平台验收记录为准；未验证的平台不宣称已可生产部署。

## 界面一览

以下均为在 Linux 云电脑中运行真实 Rust 后端、官方 frps/frpc 0.72.1 和本地 TCP 回显服务时截取的界面；流量来自实际 frps 监控，使用一次性测试凭据，无模拟运行数据。这不是 Windows/Linux 原生安装包或 fnOS 实机部署的验收截图。软件更新页展示实际查询时的暂无正式发行状态；不代表已通过公开安装包的实际升级验收。所有截图仅使用隔离回环测试配置，不包含用户私人服务器、日志或凭据。

<p align="center">
  <img src="docs/screenshots/overview.png" alt="FRP Pilot 实际运行总览：连接、流量、运行状态" width="100%" />
</p>

| 夜间总览 | 连接管理 |
|---|---|
| ![夜间总览](docs/screenshots/overview-dark.png) | ![连接管理](docs/screenshots/connections.png) |
| 配置编辑 | FRP 内核版本 |
| ![配置编辑](docs/screenshots/editor.png) | ![内核版本管理](docs/screenshots/versions.png) |
| 独立代理管理 | 脱敏配置文件预览 |
| ![独立代理管理](docs/screenshots/proxy-management.png) | ![默认脱敏 TOML 预览](docs/screenshots/config-preview.png) |
| 运行日志 | 设置与备份 |
| ![运行日志](docs/screenshots/logs.png) | ![设置与备份](docs/screenshots/settings.png) |
| 多服务器归属流量 | 监控源管理 |
| ![真实按连接观测流量](docs/screenshots/telemetry-connection.png) | ![监控源管理](docs/screenshots/telemetry-sources.png) |

**多配置批量管理：** 实际验收两个官方 frpc 同时转发，截图为批量启动操作返回与运行状态实时更新。在管理器中支持快速定位、批量操作和独立状态详情。

![实际多配置批量管理](docs/screenshots/multi-profiles.png)

## 从这里开始

| 场景 | 推荐使用方式 |
|---|---|
| Windows 10/11 x64、ARM64 | 桌面安装包（需要 WebView2） |
| Linux x64、ARM64 | 桌面客户端或 Web 服务 |
| 飞牛 fnOS NAS | 对应架构 FPK（须在真实 fnOS 上验收后发布） |
| 云服务器 | Linux Web 管理模式；自行部署 TLS 反向代理 |

安装包发布后从 **GitHub Releases** 下载对应架构及校验清单。不必从源码编译。暂不支持 macOS。详见[安装与部署](docs/install.md)。

## 主要功能

- 独立配置管理：保存多台 frps 配置、创建与复制、单独或批量启停和重启（每次最多 32 组配置，各自报告结果）；支持单份 TOML 导入导出、批量配置备份与安全恢复预览。
- 官方 frpc 内核管理：首次启动检查并尝试下载最新正式版本，可安装指定版本并在配置中切换，保留旧版用于回退。
- 支持 TOML 配置、TCP/UDP、HTTP/HTTPS、STCP/SUDP/XTCP 及 TCPMUX；不是另写网络协议。
- 按代理选择启用/禁用、批量管理隧道；运行中的配置先核验后显式确认重启，支持压缩、加密、限速、高级传输和 HTTP 代理参数。
- 网络诊断：测试已保存的 frps TCP 连接和支持的代理 TCP 握手耗时；不以握手成功冒充登录或业务端到端成功。
- 后台进程与服务器连接状态分离：记录连接次数、上下线时间、认证失败，支持可控首连重试、官方 frpc 的断线恢复和管理器有限退避式异常进程恢复。
- 独立代理管理、配置文件和运行日志工作区：快捷协议添加、单项/批量代理启停及检测、默认脱敏 TOML 预览、明确授权查看完整配置、最近 300 条日志的搜索/刷新/暂停/清空与脱敏导出；frpc 代理注册状态、版本与配置管理；可连接 frps 获取真实监控数据。
- 多服务器监控源和连接显式关联：验证代理的当前客户端归属，分别展示各连接的观测区间流量增量、代理状态和未知数据覆盖率。
- 全量配置备份、脱敏模板、导入预览、原子恢复（不覆盖原配置、不自动启动）。
- FRP Pilot 自身检测 GitHub 正式发行版，匹配平台与架构；支持用户主动下载、实际校验 SHA-256 后保存安装包，不自动运行、升级或提升权限。首次正式发行前仅有测试资产覆盖这一流程。
- 同一 Web 界面服务于桌面、Linux 浏览器及 NAS 应用部署。桌面壳支持当前用户登录后托盘启动、关闭窗口保留后台及明确退出；系统登录前独立服务尚未支持，具体平台须通过原生验收。

**流量不是估算值。** 需要配置 frps 监控端点后才能读取服务器真实统计；连接中的 TCP 流量可能延迟到连接关闭才入账，XTCP 直连数据通常不经过 frps。同名代理的服务器累计值可能含上一任客户端的历史数据；按连接统计仅显示归属验证通过后的连续采样增量。未配置或读取失败时应显示不可用，而不是伪造数值。详见[监控数据](docs/monitoring.md)。

## 三步使用

1. 在自己的云服务器运行官方 frps。准备服务器地址、监听端口和认证 Token；只开放所需端口。
2. 打开 FRP Pilot，等待官方内核下载完成，或手动选择所需版本。
3. 创建配置，填入连接参数和需要转发的本地服务；保存并启动，再从授权的测试端访问映射端口确认业务连通性。若有多组配置，可在连接管理器中筛选、勾选需要操作的配置并批量启动、停止或重启；查看分项结果及实际登录/代理注册状态。详见[多配置与批量管理](docs/configuration.md#多配置与批量管理)。

例如把本地 8080 的测试服务映射到 frps 的 18080 端口：

```toml
serverAddr = "your-server.example.com"
serverPort = 7000
auth.token = "请替换为自己的令牌"
transport.tls.enable = true
transport.tls.useSystemCa = true # frpc >= 0.72.0；服务端须提供可信证书

[[proxies]]
name = "my-web"
type = "tcp"
localIP = "127.0.0.1"
localPort = 8080
remotePort = 18080
transport.useCompression = false
transport.useEncryption = false
```

注意：frps 默认自动生成证书，不一定受系统 CA 信任。上例应搭配已部署可信证书的 frps；具体认证、网络和协议配置参阅[配置手册](docs/configuration.md)。TLS 加密 frpc 到 frps 的链路，不能替代应用端 HTTPS 或服务认证。

## 使用手册

- [安装、启动、升级、卸载与数据目录](docs/install.md)
- [配置、版本切换与故障回退](docs/configuration.md)
- [连接状态、监控与流量统计](docs/monitoring.md)
- [安全与故障处理](docs/security.md)
- [依赖安全审计与发布规则](docs/dependency-audit.md)
- [正式发行维护流程](packaging/RELEASING.md)
- [架构、开发构建与真实测试](docs/development.md)

<details>
<summary>开发者与贡献者</summary>

后端 Rust + Tokio + Axum，前端 React + TypeScript + Vite，桌面 Tauri。详细依赖、构建环境、测试流程及发布验收见[开发手册](docs/development.md)。仅在正式测试通过且发布产物已实际生成时提供安装链接。

</details>

## 许可证与致谢

FRP Pilot 自身源码使用 [MIT 许可证](LICENSE)。官方 frpc 是独立程序，仍遵守其 Apache-2.0 许可证，不因管理器的许可而改变。

### 项目引用

- [fatedier/frp](https://github.com/fatedier/frp)（Apache-2.0）：实际穿透内核，官方二进制及配置协议。
- [FRP 官方手册](https://gofrp.org/zh-cn/docs/)：配置与使用规范。
- [Rust](https://www.rust-lang.org/) · [Tokio](https://tokio.rs/) · [Axum](https://github.com/tokio-rs/axum)：服务管理与 Web API。
- [React](https://react.dev/) · [TypeScript](https://www.typescriptlang.org/) · [Vite](https://vite.dev/) · [Lucide](https://lucide.dev/)：界面、图标。
- [Tauri](https://tauri.app/)：桌面壳。
- [GitHub Actions](https://docs.github.com/actions) · [GitHub Releases](https://docs.github.com/repositories/releasing-projects-on-github/about-releases)：CI 与发行。

所有第三方依赖的许可及归属以其官方项目和发行包内的许可证为准。
