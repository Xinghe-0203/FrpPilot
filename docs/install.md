# 安装与部署

## 选择对应的平台包

| 场景 | 安装包 | 系统集成 |
| --- | --- | --- |
| Windows 桌面 | `FRP-Pilot-windows-{x64,arm64}.exe` | WebView2、托盘、当前用户启动项和可选计划任务 |
| Linux 桌面 | `FRP-Pilot-linux-{x64,arm64}.deb` | WebKitGTK 4.1、GTK3、XDG 登录自启动 |
| Linux 无桌面服务器 | `FRP-Pilot-web-linux-{x64,arm64}.tar.gz` | systemd 用户服务，无图形依赖 |
| 飞牛 fnOS | 独立 FPK | NAS 网关、应用账号和包管理器生命周期 |

从 [Releases](https://github.com/Xinghe-0203/FrpPilot/releases) 获取实际已发布的附件及同版本 `SHA256SUMS`。源码分支与本地构建不等同于完成实机验收的正式发行。不要把 DEB 格式理解为兼容所有 Linux 发行版；构建基线和目标发行版验收应分别确认。当前不提供 macOS 安装包。

Windows 校验：`Get-FileHash .\安装包 -Algorithm SHA256`。Linux 校验：`sha256sum 安装包`。与发布的校验清单逐字符比较。

## Windows 与 Linux 桌面

Windows 运行 EXE 安装器，再从开始菜单打开 FRP Pilot。Linux 使用 `sudo apt install ./FRP-Pilot-linux-x64.deb`，ARM64 则选择对应包。Windows 需要 WebView2；Linux 桌面需要 GTK3、WebKitGTK 4.1，具体由软件包管理器检查依赖。

桌面启动器通过私密的一次性握手连接本机后台，自动建立管理会话。无需输入管理员密码，也不显示服务器版的密码管理或锁定入口。普通浏览器、服务器和 NAS 仍保留密码认证；本机桌面免登录不代表管理端口可以匿名访问。

正常启动直接进入主界面，托盘启动保持安静。Windows 使用集成标题栏，Linux 保留对应桌面环境的窗口行为。启动设置位于主界面，不再另外弹出设置窗口。若后台失败，程序提供恢复入口并保存启动诊断；不要将没有出现窗口直接理解为后台已正常启动。

新候选构建内置经校验的官方 frpc v0.72.1，首次本地安装核心不依赖 GitHub API。其他官方内核版本可在「FRP 版本」中下载安装。新建连接、添加代理、启用后，检查 frpc 登录、代理注册及实际业务转发。

### 登录后自动启动

在「设置 / 关于 → 常规 → 启动与后台运行」的「随服务启动的连接」中选中要恢复的配置，再选择启动方式。修改勾选项不重启当前连接。Windows 只写当前用户 HKCU 登录项，Linux 使用 XDG 桌面自启动。登录后进入托盘，只自动运行已经启用且勾选了自动启动的连接。

Windows 可能在重新安装后保留旧的禁用记录，导致启动应用列表里找不到 FRP Pilot。看到「Windows 已禁用」时按以下步骤恢复。

1. 若提供「恢复登录启动项」，点击它重新登记当前程序路径。已有开机任务会保持启用。
2. 点击「打开 Windows 启动设置」，在「应用 → 启动」或任务管理器的「启动应用」中启用 FRP Pilot。
3. 返回程序点「刷新状态」。若两种启动方式同时启用，可点「切换至登录自启」关闭开机任务，或关闭登录自启继续使用开机任务。

程序不会覆盖 Windows 的审批记录、其他程序的同名项或机器级启动项。计划任务的 `0x00041303` 表示任务登记后尚未运行。排查时可查看 `%LOCALAPPDATA%\io.frppilot.desktop\desktop-diagnostics.jsonl` 中的登录项写入、系统审批和任务切换结果。

点击主窗口 ×、按 Alt+F4 或选择「退出桌面程序」会结束桌面及其直接管理的连接。希望继续转发时，使用「隐藏到托盘」或最小化。Linux 桌面没有可见托盘时，可以再次打开应用显示已有主窗口，或运行 `frp-pilot-desktop --quit` 请求退出。

### Windows 开机启动（登录前）

使用 Windows 计划任务在无人登录时启动后台。支持本机标准账户，以及启用 UAC 的本地管理员账户在普通权限下运行；后台拒绝提升的管理员令牌、已启用的管理员组和非中等完整性令牌，不以 SYSTEM 执行 frpc。

第一次登记需在受保护的 Program Files 安装下，从程序内发起管理员授权。系统凭据窗口验证当前账户密码，Windows 计划任务保管凭据；FRP Pilot 不把密码写入配置、命令行、环境或日志。Windows Hello PIN 不能代替账户密码。系统策略限制批处理登录、账户密码变更或安装位置不符合条件时，应按界面错误处理。

启用前确保连接本身已启用并允许自动启动。界面显示任务是否登记、是否启用、运行状态和最近结果。登记或按钮成功不等同于真实冷启动成功：需在实际目标设备重启后、尚未登录 Windows 时，从另一设备访问映射服务验证。本文不将按需启动测试描述为冷启动验收。

独立后台与桌面界面通过同一账户的私密控制通道连接；同一个数据目录始终只有一个管理器。关闭桌面界面保留计划任务管理的后台，停止或关闭独立后台需使用相应操作。升级和卸载前应停止任务并移除登记，避免旧任务指向被替换的程序。

首次授权需要 Windows 的 UAC 和系统凭据对话框，这是操作系统的权限边界；常规启动、设置和窗口控制均在应用内完成。

### 数据与日志

Windows 默认桌面服务数据位于 `%LOCALAPPDATA%\io.frppilot.desktop\service`。使用「打开本地数据目录」访问当前实例的数据，避免修改其他程序或其他账户的目录。

配置、监控凭据、核心版本和备份属于私有数据。运行日志页展示内存中的 frpc 日志；启动器诊断和独立后台的 `desktop-startup-status.json` 用于定位启动阶段。分享前检查脱敏结果，不公开完整配置、密钥或备份。

## Linux Web

解压对应架构的 Web 服务归档，以实际运行服务的普通用户执行：

```sh
./install-web.sh
systemctl --user enable --now frp-pilot.service
systemctl --user status frp-pilot.service
journalctl --user -u frp-pilot.service
```

服务监听 `127.0.0.1:8765`。本机打开该地址，远程通过 SSH 隧道，例如 `ssh -L 8765:127.0.0.1:8765 user@host`。初始随机密码位于 `${XDG_STATE_HOME:-$HOME/.local/state}/frp-pilot/initial-admin-password.txt`；登录后修改密码。

systemd 用户服务通常在登录时启动。若需要无人登录时随系统启动，由管理员执行 `sudo loginctl enable-linger 用户名`。没有 systemd 的发行版请使用当地服务管理器管理同一后台命令，不运行桌面登录项。

也可直接启动：

```sh
./frp-pilot --bind 127.0.0.1:8877 --data-dir /absolute/private/frp-pilot
```

省略 `--bind` 时默认端口 8877；随包服务显式使用 8765，桌面使用随机本机端口。绑定非回环地址需要 `--allow-remote`。浏览器管理始终要求认证；若通过 HTTPS 反代访问，启用 `--secure-cookie` 并保留正确的 Host。初次部署可用私密环境变量 `FRP_PILOT_PASSWORD` 初始化密码（至少 12 字节；不会覆盖已有密码）。

安装和卸载脚本采用事务式更新；重新安装前停止服务。运行 `./uninstall-web.sh` 移除服务和程序，保留状态目录。更多见 [Linux 服务打包](../packaging/linux/README.md)。

## fnOS

独立 FPK 使用 `/app/frppilot/` 网关入口、非 root 应用账号和私有 Unix socket，不额外创建桌面启动项。包管理器负责启动、停止与更新。保留应用自己的认证，不信任任意身份 Header。

当前模板要求 fnOS 1.2.0401+。正式提供 FPK 前必须验证目标 NAS 的签名、网关权限、安装升级、系统重启、真实转发和卸载。打包成功不等同于 NAS 实机验收。详见 [fnOS 打包](../packaging/fnos/README.md)。

## 更新、备份与卸载

程序更新与 frpc 内核更新是独立功能。软件更新从本项目的正式 Release 选择当前系统及架构的安装包，验证大小和 SHA-256 后保存；不自动执行下载的安装器。下载提交成功不等于已写盘，请确认保存结果。

升级前导出备份，记录核心版本，停止托管连接并明确退出程序；Windows 独立后台另需停止并移除任务。备份可能包含明文凭据，应私密保存。导入恢复先预览，再明确启用需要运行的配置。不要让两个管理器同时操作一个数据目录。

Windows 使用系统的应用卸载入口；Linux 桌面使用软件包管理器；Web 服务运行随包卸载脚本；fnOS 使用 NAS 包管理器。卸载前关闭相应自启动项。私有数据默认保留，手动删除前确认已备份。
