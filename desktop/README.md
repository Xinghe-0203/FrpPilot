# 桌面端开发与排障

[安装和升级](../docs/install.md) · [后台与连接恢复](../docs/configuration.md) · [原生测试记录](../docs/verification.md)

桌面端使用 Tauri 2 和系统 WebView。Windows 集成自定义标题栏、计划任务和中文 NSIS 安装器。Linux 使用系统窗口装饰和 XDG 登录启动。Linux Web 服务与 fnOS 分别使用自己的启动脚本，不依赖桌面程序。

## 窗口与后台

[启动器](src/main.rs)区分自己启动的管理器和 Windows 计划任务管理的独立后台。这会影响关闭窗口、退出和故障恢复。

| 操作 | 预期行为 |
| --- | --- |
| 正常主窗口按 × 或 Alt+F4 | 最小化，保留任务栏入口和连接 |
| 托盘菜单「隐藏到托盘」 | 隐藏窗口，仍在后台运行。点托盘图标可恢复 |
| 托盘菜单「退出桌面程序」 | 请求退出桌面和它管理的后台，停止相应连接 |
| 托盘菜单「退出界面（保留后台连接）」 | 已接入独立任务，只退出界面。停止独立后台请用启动设置 |
| 关闭启动失败页面 | 请求退出。正常主窗口的最小化规则只应用于主界面 |

正常启动时等待主界面就绪再显示，登录自启以 `--tray-only` 进入托盘。托盘「系统启动设置…」或 `--startup-settings` 定位到主界面内的设置区域。运行第二个实例时，`--quit` 会向已运行的实例请求退出，不能把它当作只读探测。

- [自管后台恢复](src/owned_recovery.rs)仅在登录启动器确认自己的子进程异常退出时尝试重启。3 分钟内最多尝试 3 次。若发生正常退出、启动模式切换，或 Windows 任务状态不明确，则不抢占后台。
- [Windows 独立后台恢复](src/windows_recovery.rs)由计划任务负责重启。已经连接该任务的桌面在符合条件时最多等待 75 秒，重新核对任务实例、管理端点和认证。等待期间不会启动竞争实例。
- [Linux 退出处理](src/main.rs)在 GTK 事件循环仍可用时销毁 WebView，并限时等待窗口释放。回归测试见 [Debian 13 WebKit 检查](../packaging/linux/debian13-webkit.sh)。

## 会话与更新交接

桌面管理器仅绑定随机回环端口。桌面启动器使用一次性凭据建立会话，自管后台可通过私密继承管道重连。只有桌面会话会收到 `desktop_session: true` 并隐藏管理员密码、锁定等入口。浏览器仍需单独认证，管理器检查会话、来源和 CSRF。

[原生桥](src/native_bridge.rs)只接受来自受管主 WebView 精确来源的已知操作。外部页面不能借此运行命令或读取任意文件。[Windows 安装交接](src/native_download/install.rs)只接受当前会话的更新票据。安装前核对目标版本、架构对应的文件名、大小和摘要，锁住私有文件并再次校验。取消授权或安装器启动失败时当前桌面保持运行。

[安装钩子](installer-hooks.nsh)与[维护脚本](maintenance.ps1)核对同账户登记，临时停用任务，协调桌面退出，等待受管进程结束。已启用的有效任务在覆盖成功后恢复启用状态。跨账户、任务内容不符或无法确认进程已退出时会阻止操作。手动覆盖完成后从开始菜单打开应用并检查转发。应用内升级使用 `/UPDATE /P /R`，安装成功后请求重新打开。

## Windows 启动方式

[登录启动](src/windows_startup.rs)管理当前账户的 HKCU Run 项，尊重 Windows 的 StartupApproved 状态。若启动项被系统禁用，先在系统「启动应用」里启用，再返回程序刷新。若登记已丢失，可用程序提供的恢复操作重建。每条连接还需单独启用并设置「随服务启动」。

[登录前启动](src/windows_boot_task.rs)使用同账户、最低权限的 PASSWORD 类型开机触发任务。首次登记经 UAC 调用受保护安装目录下的[登记脚本](boot-enrollment.ps1)，需要 Windows 账户密码，不能使用 PIN。支持标准用户和以受限令牌运行的 UAC 管理员。桌面端拒绝已提权、管理员组已启用、内置身份或完整性级别不符合要求的运行环境。管理器和 frpc 均不以 SYSTEM 身份运行。

## 构建和验证

在仓库根目录执行与宿主系统匹配的一组命令。使用原生 x64 或 ARM64 工具链，归档路径需替换为[本机对应的官方版本](../docs/bundled-frp.md)。Windows 需要 MSVC 构建工具、Windows SDK 和运行时 WebView2。Linux 需要 GTK3、WebKitGTK 4.1 及相关开发包。

```powershell
python packaging/build.py windows-desktop --check
python packaging/build.py windows-desktop --frp-archive "C:\fixtures\frp_0.72.1_windows_amd64.zip"
```

```sh
python3 packaging/build.py linux-desktop --check
python3 packaging/build.py linux-desktop --frp-archive /path/to/frp_0.72.1_linux_amd64.tar.gz
```

共享设置见 [tauri.conf.json](tauri.conf.json)，平台覆盖见 [Windows](tauri.windows.conf.json) 和 [Linux](tauri.linux.conf.json)。打包脚本会构建 Web 和带核心的管理器，再运行 [prepare.py](../packaging/prepare.py) 将匹配架构的后台复制到 `desktop/binaries`。仅 `--check` 不会生成文件。准备好后台后，可在仓库根目录单独执行以下检查。

```sh
node --test desktop/tests/native_bridge.test.mjs
cargo test --manifest-path desktop/Cargo.toml --locked
```

安装、卸载、`--autostart-test` 和任务登记会实际操作系统状态，仅在隔离环境运行。模拟桥接无法验证系统授权弹窗。计划任务按需运行与非交互 Session 0 已有自动化覆盖，无人登录前的整机断电重启仍需[独立验收](../docs/windows-cold-boot.md)。
