<p align="center"><img src="desktop/icons/128x128.png" width="88" height="88" alt="FRP Pilot"></p>
<h1 align="center">FRP Pilot</h1>
<p align="center">在 Windows、Linux 桌面和浏览器中管理 frpc 连接、代理与流量。</p>
<p align="center">
  <a href="https://github.com/Xinghe-0203/FrpPilot/releases/latest">下载正式版</a> ·
  <a href="docs/README.md">文档目录</a> ·
  <a href="docs/configuration.md#本机跑通一条-tcp-隧道">本机示例</a> ·
  <a href="docs/troubleshooting.md">故障排查</a> ·
  <a href="CHANGELOG.md">更新日志</a>
</p>

FRP Pilot 管理官方 [frpc](https://github.com/fatedier/frp) 客户端。你可以为多台服务器保存连接配置、启停隧道、检查代理注册，并从同一界面排查掉线原因。**frps 服务端需单独运行**。查看本机网速和客户端进程无需配置 Dashboard。

初次使用可从[安装指南](docs/install.md)开始。已经安装的用户可直接查看[旧版升级](#从旧版升级)、[开机启动](#开机启动与恢复)或[监控排查](docs/troubleshooting.md#监控没有数据)。

![FRP Pilot 的网络总览，图中使用演示数据](docs/screenshots/monitor-v107.png)

## 选择安装包

[正式发行页](https://github.com/Xinghe-0203/FrpPilot/releases/latest) 提供以下安装包和 [SHA256SUMS](https://github.com/Xinghe-0203/FrpPilot/releases/latest/download/SHA256SUMS)。绝大多数 Intel、AMD 电脑选 x64，使用 ARM 处理器的 Windows 设备或 Linux 主机选 ARM64。

| 使用场景 | x64 | ARM64 | 登录与后台 |
| --- | --- | --- | --- |
| Windows 桌面 | [中文 EXE](https://github.com/Xinghe-0203/FrpPilot/releases/latest/download/FRP-Pilot-windows-x64.exe) | [中文 EXE](https://github.com/Xinghe-0203/FrpPilot/releases/latest/download/FRP-Pilot-windows-arm64.exe) | 本机免登录、托盘、登录自启或登录前计划任务 |
| Linux 桌面 | [DEB](https://github.com/Xinghe-0203/FrpPilot/releases/latest/download/FRP-Pilot-linux-x64.deb) | [DEB](https://github.com/Xinghe-0203/FrpPilot/releases/latest/download/FRP-Pilot-linux-arm64.deb) | 本机免登录、桌面托盘、XDG 登录自启 |
| Linux 服务器 | [Web 归档](https://github.com/Xinghe-0203/FrpPilot/releases/latest/download/FRP-Pilot-web-linux-x64.tar.gz) | [Web 归档](https://github.com/Xinghe-0203/FrpPilot/releases/latest/download/FRP-Pilot-web-linux-arm64.tar.gz) | 浏览器密码认证、systemd 用户服务 |

v1.0.7 的正式包内置[官方 FRP v0.72.1](docs/bundled-frp.md)。首次使用时会检查本机核心，缺少可用核心时可离线安装。已有配置锁定的版本会保留。Windows 需要 WebView2，Linux 桌面需要 GTK3 和 WebKitGTK 4.1。飞牛 fnOS 尚待应用中心、签名与真机验收，正式版不提供未签名 FPK。

## 建立第一条连接

还没有远程服务器？可以在[本机跑通一条 TCP 隧道](docs/configuration.md#本机跑通一条-tcp-隧道)，通过映射端口访问示例网页。已有 frps 的用户按以下步骤操作。

1. 打开「连接与隧道 → 新建连接」，选择 frpc 版本。已有配置可导入可信的 frpc TOML。
2. 填写 frps 地址、控制端口和认证信息。添加代理，指定本地服务地址、端口和远端入口。
3. 勾选「启用配置」，保存并启动。先检查客户端登录和代理注册状态，再从实际访问端测试转发。
4. 希望重启后恢复连接时，勾选「服务启动时自动运行」，并按下节设置管理器的启动方式。

支持 TCP、UDP、HTTP、HTTPS、STCP、SUDP、XTCP 和 TCPMUX 配置。各类代理所需的服务端设置、访问端要求和测试范围见[配置指南](docs/configuration.md#代理类型)。

## 开机启动与恢复

桌面版进入「设置 / 关于 → 常规 → 启动与后台运行」。先确认「随服务启动的连接」已选中目标连接，再选择系统何时启动管理器。[查看启动设置示例与常见状态](docs/troubleshooting.md#开机后没有连接)

- **登录后运行**适合日常桌面使用。登录自启后，如果自管后台异常退出，启动器会有限次重试。Windows 点 × 会最小化到任务栏。退出托盘程序会停止由桌面托管的连接，独立后台管理的连接继续运行。
- **登录前运行**使用 [Windows 计划任务](docs/install.md#windows-开机启动登录前)或 [Linux Web 用户服务](packaging/linux/README.md#自启与恢复)。Windows 首次登记需要管理员授权和系统账户密码。验证任务身份后，还需在目标机器无人登录时从另一台设备验证实际转发。
- **先开机、后联网**时，默认策略会对临时网络错误退避重试。旧配置显式设置了 `loginFailExit = true` 时仍会在首次失败后退出。可在连接编辑器选择「默认 · 随服务启动时等待网络」。[查看三种策略](docs/configuration.md#断线恢复异常进程恢复与登录失败)
- **排查异常**请打开「运行日志 → 启动与诊断」。管理器保留最近 7 天的限量事件，支持按连接、级别筛选和脱敏导出。客户端实时输出仅保存在内存中。[按事件代码定位问题](docs/troubleshooting.md#连接失败或反复重试)

## 查看网络流量

「总览」可以切换「本机网卡」和「FRPS」。在本机视图直接选择网卡、采样间隔或立即采样。用鼠标、触摸或键盘查看历史点。网卡数字包含同一设备上其他程序的流量。

需要远端统计时，在「设置 / 关于 → 监控」填写 Dashboard 地址和账号，例如 `http://127.0.0.1:7500`。支持 HTTP 和 HTTPS。HTTP 不加密凭据，请通过可信网络或隧道访问。全局统计与按连接统计分别配置，按连接统计需要绑定监控源。[了解数据来源与缺失读数](docs/monitoring.md)

## 从旧版升级

先[导出完整备份](docs/configuration.md#配置导入导出与备份)，选择允许短暂中断转发的时段。打开「设置 / 关于 → 备份与更新 → 检查软件更新」。「FRP 版本」只管理 frpc 核心。

- **Windows v1.0.0 至 v1.0.6** 按旧版提示保存已校验的安装包，再运行它。安装器识别到原有的全机安装后会沿用原目录覆盖升级。手动升级完成后，从开始菜单打开 FRP Pilot 并检查连接状态。
- **Windows v0.1.0** 使用按用户安装的旧格式。请先备份、关闭登录自启、停止连接并退出，卸载旧版时保留用户数据，再[安装新版并核对配置](docs/install.md#更新备份与卸载)。
- **从 v1.0.7 开始**，Windows 桌面可点「立即下载并安装」。程序校验发行来源、版本、文件大小和 SHA-256，交给 Windows 授权。安装器成功启动后程序退出，升级完成后重新打开。也可仅下载，稍后手动运行。
- **Linux 桌面**使用同架构 DEB 升级。**Linux Web** 先停止用户服务，再用新包中的安装脚本[原地升级](packaging/linux/README.md#原地升级)。
- **修复工具**仅用于 Windows x64 旧程序文件已丢失、残留任务阻碍安装的情况。使用原登记账户运行 [FRP-Pilot-Repair.exe](https://github.com/Xinghe-0203/FrpPilot/releases/latest/download/FRP-Pilot-Repair.exe)，先核对工具显示的登记，再确认清理。[升级与卸载说明](docs/install.md#更新备份与卸载)

## Linux Web 快速部署

解压对应架构的 Web 包，在解压目录中使用普通用户执行以下命令。

```sh
./install-web.sh
systemctl --user enable --now frp-pilot.service
systemctl --user status frp-pilot.service --no-pager
```

默认监听 `127.0.0.1:8765`。首次密码见私有状态目录的 `initial-admin-password.txt`。[查看密码位置与 SSH 隧道用法](packaging/linux/README.md#登录与安全访问)。无人登录时运行需配置 [lingering](packaging/linux/README.md#自启与恢复)。

## 开发与反馈

前端使用 React，管理器使用 Rust，桌面端使用 Tauri。安装 Python 3.11+、Rust 和 Node.js 后可运行本地检查。

```sh
npm --prefix web ci
npm --prefix web test
npm --prefix web run build
cargo test --locked --all-targets
```

[开发说明](docs/development.md) · [构建和发布](packaging/RELEASING.md) · [平台验收记录](docs/verification.md) · [安全说明](docs/security.md) · [反馈问题](https://github.com/Xinghe-0203/FrpPilot/issues)

反馈时请附系统架构、程序版本、启动方式和脱敏诊断。请勿公开令牌、Dashboard 密码或完整备份。[诊断导出与反馈模板](docs/troubleshooting.md#保存诊断并反馈)

项目采用 [MIT 许可证](LICENSE)。随包官方 frpc 使用 [Apache-2.0 许可证](licenses/FRP-LICENSE.txt)。
