<p align="center">
  <img src="desktop/icons/128x128.png" width="88" height="88" alt="FRP Pilot" />
</p>
<h1 align="center">FRP Pilot</h1>
<p align="center">管理 FRP 连接、代理、内核版本与真实流量的轻量客户端。</p>
<p align="center">
  <a href="https://github.com/Xinghe-0203/FrpPilot/releases">下载</a> ·
  <a href="docs/install.md">部署指南</a> ·
  <a href="docs/monitoring.md">监控说明</a> ·
  <a href="https://github.com/Xinghe-0203/FrpPilot/issues">问题反馈</a>
</p>

FRP Pilot 使用官方 [frpc](https://github.com/fatedier/frp) 执行转发，通过 Rust 管理进程和配置，提供 React 界面与 Tauri 桌面客户端。可以管理多台服务器和多份连接配置，也可以部署到 Linux 服务器或 NAS。

**当前稳定版 [v1.0.6](https://github.com/Xinghe-0203/FrpPilot/releases/tag/v1.0.6)** 改进了 Windows 自启动切换、Linux 桌面退出和备份恢复。重复应用相同的配置或代理状态会保持现有连接。桌面重连、文件导入和下载遇到异常时会给出处理提示。详见[更新日志](CHANGELOG.md)。

**开发版 v1.0.7 尚未发布。** 随服务启动时，默认配置会等待网络恢复。登录自启的桌面启动器可在确认自管后台崩溃后尝试恢复。「运行日志 → 启动与诊断」提供本机自检和跨重启的事件记录。详见[恢复策略](docs/configuration.md#断线恢复异常进程恢复与登录失败)、[诊断记录](docs/monitoring.md#启动与诊断)及[验收范围](docs/verification.md)。

旧版用户可在「设置 / 关于 → 备份与更新」点击「检查软件更新」，下载、校验并保存适用的安装包。检查结果最多缓存 5 分钟。升级前请备份配置，运行安装器期间转发会短暂中断。手动下载请到[发行页面](https://github.com/Xinghe-0203/FrpPilot/releases/latest)，用同版 `SHA256SUMS` 核对安装包及 Windows 修复工具。本次不提供未签名的 FPK。

![运行概览](docs/screenshots/overview.png)

## 为不同环境提供合适的体验

| 环境 | 界面与认证 | 启动与后台 | 分发形式 |
| --- | --- | --- | --- |
| Windows 桌面 | 本机自动认证，集成标题栏、启动设置和托盘 | 当前用户登录后启动，或登录前计划任务 | x64 / ARM64 原生 EXE 安装包 |
| Linux 桌面 | 本机自动认证，保留桌面环境的窗口行为 | XDG 登录自启动和托盘 | x64 / ARM64 DEB |
| Linux 服务器 | 浏览器登录，保留密码管理 | systemd 用户服务，可由管理员启用 lingering | 独立 Web 服务归档，不依赖图形组件 |
| 飞牛 fnOS（开发测试） | 计划通过 NAS 应用入口访问，保留 Web 登录 | 提供包生命周期脚本和私有 Unix 套接字 | x86 与 ARM 未签名 FPK 仅供隔离测试，尚未正式发布 |

[v1.0.5 云端验收记录](docs/cloud-qualification-v1.0.5.md) 说明了各平台的实测范围。Debian 13 x64 虚拟机中的 Web 服务随系统重启恢复，桌面测试退出时出现两条 WebKit 诊断。开发分支随后调整了退出顺序，在 Debian 13 x64 和 ARM64 容器中各复测 5 次，均未发现残留进程或新监听端口。原版在 x64 容器中也未复现该问题，详见[回归记录](docs/verification.md)。飞牛仍需验证真实应用中心、统一网关和签名。

业务功能共用，系统集成按平台适配。桌面端的自动认证来自本机启动器的私密握手；用普通浏览器打开服务端口仍需要登录。不会因为请求来自 `localhost` 就允许匿名管理。

Windows 的最小化、最大化和关闭与界面合并，启动设置直接在主界面内操作。正常启动不再展示独立启动窗口；后台启动进入托盘。Linux 保留适合桌面环境的原生窗口装饰，服务器与 NAS 不加载桌面功能。

## 快速开始

1. 在服务器部署官方 `frps`，准备服务器地址、端口和认证信息。
2. 安装对应系统和 CPU 架构的客户端，打开 FRP Pilot。桌面版自动连接本机管理服务。
3. 在「连接与隧道」新建连接，再在「代理管理」添加需要转发的服务。
4. 保存并启动，通过运行日志、代理注册状态及实际业务访问检查连接。
5. 如需随系统启动，在「设置 / 关于 → 常规 → 启动与后台运行」勾选要恢复的连接，再选择系统启动方式。修改勾选项不重启当前连接。

正式构建嵌入经 SHA-256 校验的官方 frpc v0.72.1，首次安装核心不依赖 GitHub API；「FRP 版本」中仍可联网安装和切换其他官方版本。Windows 需要 WebView2，Linux 桌面需要 WebKitGTK 4.1。

<details>
<summary>TCP 代理示例</summary>

```toml
serverAddr = "frps.example.com"
serverPort = 7000
auth.token = "替换为自己的令牌"
transport.tls.enable = true

[[proxies]]
name = "my-web"
type = "tcp"
localIP = "127.0.0.1"
localPort = 8080
remotePort = 18080
```

也可以在界面配置，无需手工编写 TOML。TLS 的证书验证选项应与实际 frps 证书和内核版本匹配。

</details>

## 自启动怎么选

**安装或升级**　新版安装器会先请求本账户的桌面程序退出，停止可核实的开机任务并等待托管连接释放。旧版卸载器仍提示冲突时，可在「启动与后台运行」移除开机任务后从托盘退出。程序已丢失且安装仍受阻时，用原账户普通双击 `FRP-Pilot-Repair.exe`，核对提示后确认移除，再重新安装。请保留数据目录。详见[修复步骤](docs/install.md#Windows-安装被残留开机任务阻止)。

**Windows 登录后启动**：当前用户登录桌面后静默进入托盘，不需要管理员权限。程序读取实际 HKCU 启动登记和 Windows 启动审批状态；如果被系统禁用，会显示原因和处理入口。

**Windows 登录前启动**：使用当前账户的 Windows 计划任务，后台以普通权限运行。第一次登记需要管理员确认及 Windows 账户凭据；凭据由 Windows 保管，FRP Pilot 不将密码保存到配置、命令行或日志。使用账户密码而非 Windows Hello PIN。登记后需在当前设备实际重启、登录前从另一台设备访问映射服务，才能确认该设备的开机启动成功。

启用登录前任务后，可在后台未运行时点击「验证开机任务」。程序会用真实计划任务检查账户权限和数据目录，保持当前连接。需要备用方式时，选「同时启用登录自启」。登录时若独立后台已运行，桌面会连接该后台。若系统确认任务已失败且没有运行实例，桌面会尝试接管连接。

如果显示「Windows 已禁用」，先点「恢复登录启动项」，再点「打开 Windows 启动设置」，在系统中打开 FRP Pilot。回到程序刷新状态。开机任务也已启用时，可以保留两项，或点「切换至登录自启」只用登录启动。无论哪种方式，都要勾选「随服务启动的连接」。

**关闭与托盘**　点击主窗口 × 或按 Alt+F4 会最小化到任务栏，继续转发。选择「隐藏到托盘」可收起任务栏图标。要结束桌面及其直接管理的连接，请从托盘菜单退出。由计划任务启动的独立后台会在桌面退出后继续运行。

**Linux 桌面**使用 XDG 登录自启动。无桌面的 Linux 服务器请选 Web 服务包，以 systemd 管理。**fnOS** 的开发包提供独立生命周期脚本，暂不建议在生产 NAS 上部署。

## 本地监控与远程 Dashboard

打开总览即可查看本机网卡的接收和发送速率，以及每个受管 frpc 的 TCP 连接数、CPU 和内存。网卡累计量包含其他应用，不能用来计算单条隧道流量。在「设置 / 关于 → 监控」可以选择网卡及采样间隔。服务器版展示运行管理服务的主机。

在「设置 / 关于 → 监控」填写实际 Dashboard 地址、用户名和密码，例如：

```text
http://frps.example.com:7500
https://frps.example.com
http://127.0.0.1:7500/metrics
```

全局统计和多服务器监控源都支持 HTTP / HTTPS。已有 Dashboard 只有 HTTP 时，直接填写 `http://`，无需改造服务器。HTTP 会明文传输 Dashboard 认证信息，请用于自己信任的网络或隧道；HTTPS 仍正常验证证书。程序不会为了兼容 HTTP 而忽略 HTTPS 证书错误，也不自动跟随重定向。

全局概览优先使用 Prometheus，缺少代理指标时读取同一 Dashboard 的服务器汇总和 V2 代理今日流量。按连接查看时，先新建监控源并绑定到对应连接。管理器会核对客户端标识或当前登录会话与代理归属。今日统计会跨日重置，只有连续有效的 Prometheus 样本才计算增量。详见[监控与流量语义](docs/monitoring.md)。

## 主要功能

- 多连接和多服务器管理，独立启停、批量操作与异常恢复。
- TCP、UDP、HTTP、HTTPS、STCP、SUDP、XTCP、TCPMUX 配置及代理管理。
- 表单和 TOML 编辑、校验、脱敏预览、导入导出与备份恢复。
- 官方 frpc 内核安装、校验、版本切换及旧版本保留。
- 运行状态、代理注册、日志搜索及多监控源流量统计。
- 浅色 / 深色主题、界面性能选项、托盘与本机系统设置。

## Linux 服务器部署

从对应架构的 Web 归档解压后，以普通用户运行：

```sh
./install-web.sh
systemctl --user enable --now frp-pilot.service
journalctl --user -u frp-pilot.service
```

随包服务监听 `127.0.0.1:8765`，通过本机浏览器或 SSH 隧道访问。首次管理员密码保存在该用户私有状态目录的 `initial-admin-password.txt`。需要在无人登录时运行，由管理员执行 `sudo loginctl enable-linger 用户名`。安装脚本采用事务式更新，卸载保留配置。

也可以直接运行 `./frp-pilot --bind 127.0.0.1:8877 --data-dir /absolute/private/path`。服务端始终保留登录保护；远程管理使用受保护的反向代理或 SSH 隧道。详见 [Linux 打包说明](packaging/linux/README.md)。

## 开发与分平台构建

需要 Python 3.11+、Rust、Node.js/npm。Windows 另需 Microsoft C++ Build Tools 与 Windows SDK；Linux 桌面需要 GTK3、WebKitGTK 4.1 及 AppIndicator 开发依赖。

```sh
cd web
npm ci
npm test
npm run build
cd ..
cargo test --locked --all-targets
```

使用明确的发行配置构建，不把桌面、服务器和 NAS 混成同一种包：

```sh
python packaging/build.py windows-desktop --check
python packaging/build.py windows-desktop --frp-archive /path/to/frp_0.72.1_windows_amd64.zip
python packaging/build.py linux-desktop --frp-archive /path/to/frp_0.72.1_linux_amd64.tar.gz
python packaging/build.py linux-server --frp-archive /path/to/frp_0.72.1_linux_arm64.tar.gz
python packaging/build.py fnos --frp-archive /path/to/native-frp-archive.tar.gz
```

在目标系统、目标 CPU 上构建。官方内核归档必须匹配目标，构建脚本会验证固定 SHA-256。输出位于 `artifacts/packages/配置-架构/`，附带 `SHA256SUMS`；fnOS 构建还需已验证的官方 `fnpack`。

Windows 与 Linux 的 Tauri 配置分别位于 `desktop/tauri.windows.conf.json` 和 `desktop/tauri.linux.conf.json`。CI 发行流程以 Debian 12 / glibc 2.36 为兼容基线，并分别验证目标发行版；本地构建使用当前发行版的运行库。DEB 格式不代表兼容所有 Linux，其他发行版可选服务器包或原生适配构建。当前不提供 macOS 正式发行包。

## 文档与反馈

- [安装、更新、卸载与数据目录](docs/install.md)
- [配置、代理与备份](docs/configuration.md)
- [监控与流量](docs/monitoring.md)
- [安全与故障排查](docs/security.md)
- [测试记录与平台验收边界](docs/verification.md)
- [开发架构](docs/development.md) · [发行维护](packaging/RELEASING.md)

反馈时请附系统版本、CPU 架构、程序版本、启动方式与脱敏日志。不要公开配置令牌、Dashboard 密码或完整备份。新版启动器会保存本机启动诊断，便于区分系统未启动程序、后台启动失败和 FRP 登录失败。

FRP Pilot 使用 [MIT](LICENSE)；随包官方 frpc 遵循 [Apache-2.0](licenses/FRP-LICENSE.txt)。感谢 [fatedier/frp](https://github.com/fatedier/frp)、Rust、Tokio、Axum、React 与 Tauri 社区。
