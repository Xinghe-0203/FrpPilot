# Windows x64 Electron 试用指南

这套候选包只把 **Windows x64 的桌面壳**换成自带 Chromium 的 Electron；管理进程仍是 Rust，转发仍是官方 frpc。适合用隔离配置比较输入、滚动和多连接操作。它不是已发布的 v1.0.0 更新，不面向 ARM64，不接管 Tauri 安装、连接和计划任务。[返回项目首页](../README.md) · [不想试用？下载正式版](https://github.com/Xinghe-0203/FrpPilot/releases/tag/v1.0.0)

## 1. 下载并校验

下面是一份**固定提交的可复核样本**。以后重新构建时，请用新的提交、运行和配套校验清单，不要拿以下哈希去验别的构建。

| 项目 | 样本 |
|---|---|
| 源码 | [53aa54f4389b17320b0edccec465bfba24dfc6fa](https://github.com/Xinghe-0203/FrpPilot/commit/53aa54f4389b17320b0edccec465bfba24dfc6fa) |
| 下载 | [下载 Windows x64 实验包 ZIP](https://github.com/Xinghe-0203/FrpPilot/actions/runs/51655737087/artifacts/17796562966)；需要登录 GitHub。如入口失效，从[构建记录](https://github.com/Xinghe-0203/FrpPilot/actions/runs/51655737087)底部打开 **Artifacts**。此工作流只保留 30 天；已过期时请另选有产物的成功实验构建，而非把正式版当作实验版。 |
| ZIP 的 SHA-256 | `190e52141ad8febd4b935891a28dbfbeab7f963bb2997d406bab67e911ad0863` |
| 安装程序 | `FRP-Pilot-Electron-Experiment-windows-x64-setup.exe`（132,994,851 字节，未签名） |
| 安装程序的 SHA-256 | `29584f55c05b8c8f5ab0589452fbb8f8cde9a29597a6f169dfdc5f6d27a78e22` |

解压 ZIP 后，在该目录打开 PowerShell：

```powershell
Get-FileHash -Algorithm SHA256 .\FRP-Pilot-Electron-Experiment-windows-x64-setup.exe
Get-Content .\SHA256SUMS
Get-Content .\BUILD-INFO.json
```

只有 EXE 哈希与表格、随包 `SHA256SUMS` 一致，且清单中的 `commit` 与上表一致时，才继续安装。哈希能核对下载的字节，不能代替 Authenticode 签名；不要为试用关闭 Windows 安全防护。[GitHub 对下载权限和过期的说明](https://docs.github.com/en/actions/how-tos/manage-workflow-runs/download-workflow-artifacts) · [Get-FileHash 说明](https://learn.microsoft.com/en-us/powershell/module/microsoft.powershell.utility/get-filehash)

## 2. 用一条独立隧道试用

1. **安装。** 以自己的普通 Windows 用户运行安装程序。默认程序目录为 `%LOCALAPPDATA%\Programs\FrpPilotElectronExperiment`，专用数据放在 `%LOCALAPPDATA%\FrpPilot-Electron`。不要将这两个位置指向正式版目录或目录联接。安装或卸载前从托盘退出实验版，等它完全停止；期间不要重新打开它。
2. **离线初始化。** 打开 **FRP Pilot Electron Experiment**。内置官方 frpc 0.72.1 首次在本地校验，不需要 GitHub API；联网获取其他核心仍可能遇到限流。实验版没有管理器自动更新渠道，不能用 Tauri 正式安装包覆盖。
3. **连通。** 按[首页的 TCP 示例](../README.md#第一次连通把本地网页映射到服务器)新建连接，选一个没有被原版或其他客户端占用的远端端口。启动后实际访问测试网页；再勾选第二组连接，确认停掉第一组时第二组仍能访问。
4. **试手感。** 在配置编辑器用平时的中文输入法输入、移动光标；在长日志中上滚并等待刷新，确认阅读位置是否保持。切后台再回来，查看未保存的内容。比较 Tauri/Electron 时尽量用相同配置、分辨率和操作，不要让两个管理器同时占用同一转发端口。
5. **停止与卸载。** 正常情况下点窗口右上角的关闭按钮会收至托盘、继续转发。要停全部实验版连接，从托盘选「退出并停止实验版连接」并确认。退出后再次访问独立测试端口，应已不可达。卸载仅移除程序；本地数据保留，不自动迁移或清空。

![真实 Linux Electron 的实验连接：已登录 FRPS，但尚未绑定监控源](screenshots/electron-experiment-connected-2026-12-25.png)

图来自 Linux 的实际 Electron、Rust 管理器和本机 frpc/frps，不是 Windows 截图；此时未配监控，所以能观察到登录，但没有流量曲线。如何绑定、为什么服务器累计不等于当前连接增量，见[监控手册](monitoring.md)。

## 3. 登录启动与未登录开机是两件事

- **当前用户登录后自动打开：** 在候选版的「启动设置」中开启或关闭。若 Windows 已禁用该应用，到 **设置 → 应用 → 启动** 或任务管理器的「启动应用」更改；应用不擅自覆盖系统禁用状态。
- **卸载、重装后登记缺失，但 Windows 仍保留禁用选择：** 若对话框明确提供「恢复登记（仍禁用）」，该操作只恢复本应用的启动登记。需要实际自动打开时，再由你在 Windows 设置中启用。若提示记录冲突，保留原状态，不要手改未知登记。
- **无人登录时开机转发：** 这个实验版**不支持**。正式版有独立标准用户的计划任务，但托管测试机的 Session 0 按需启动不等于物理断电后的无人登录测试。不要依赖候选版或把这个限制写成已支持。

微软的[启动应用设置说明](https://support.microsoft.com/en-us/windows/experience/startup-boot/configure-startup-applications-in-windows)与 [Electron 登录项接口](https://www.electronjs.org/docs/latest/api/app#appgetloginitemsettingsoptions-macos-windows)解释的是桌面用户登录时的启动项，并非机器开机任务。

## 4. 已验证什么，还要测什么？

| 证据 | 能证明什么 | 不能证明什么 |
|---|---|---|
| 样本的 [Windows x64 / Linux 浏览器 CI](https://github.com/Xinghe-0203/FrpPilot/actions/runs/51655737087) | Windows runner 安装、重装、卸载、保留其他启动项，拒绝异常目录和占用；内置核心离线初始化、实际加密并压缩的 TCP 回环转发。Linux job 验证 Rust 和共享前端交互。 | 安装包所有者机器的 IME、系统托盘交互、实际系统登录或物理冷启动。 |
| 同提交[六项依赖审计](https://github.com/Xinghe-0203/FrpPilot/actions/runs/51655737075) | 这次 CI 的依赖检查通过。 | 不证明程序不存在问题，不代替原生操作或业务验收。 |
| [Linux Electron 真实回环记录](electron-verification-history.md) | Electron/Rust 交互与重启（21 + 2 组）、扩展协议和监控（17 组）：TCP、UDP、HTTP、HTTPS、TCPMUX、STCP、SUDP。测试用自己的服务与临时配置。 | 不验证真实 XTCP 跨 NAT 穿透；Linux 合成输入、文件选择替代与无头渲染不等于 Windows 实机输入、对话框、剪贴板或性能。 |

本轮再次检查发现在旧脱敏备份中 TCPMUX 缺少官方必需的 `multiplexer` 枚举，导致生成模板无法被官方 frpc 校验。已补充仅保留已知 `httpconnect` 的修复和原生 CI 回归，仍不复制认证信息；[上游 TCPMUX 文档](https://gofrp.org/en/docs/features/tcpmux/)。新提交验收应以对应运行结果为准。

2026-12-25 在独立 Linux 环境用官方校验的 Rust 1.100.1、Electron 45.8.2、FRP 0.72.1 重新编译并运行本轮业务源码：真实窗口操作 21 组、整进程重启 2 组，以及实际协议/监控 17 组全部通过。通过实际 API 导出的 TCPMUX 脱敏模板也由官方 frpc 验证。页面截图来自该次真实回环测试；未将云端输入或启动时间作为 Windows 性能证明。另修正真实浏览器转发测试的临时端口批内重复分配问题（同时持有四个端口再释放），未改变产品行为。

**怎样看 PR 的绿色检查：** 本仓库的实验分支向 `main` 发起 PR 时，PR 检查默认验证 GitHub 生成的预合并提交；它不会合并代码或上传下载包。需要取用候选安装包时，看 `main` 或实验分支 push / 手动运行成功的产物（分支合并并清理后，`main` 仍能继续构建），并核对该次运行的 `BUILD-INFO.json`。不能用上一提交的通过状态替新 PR 背书。若后来建立独立 Electron 预发行版，下载入口为 [GitHub Releases](https://github.com/Xinghe-0203/FrpPilot/releases)，只选择明确标注非生产就绪、与该次 `BUILD-INFO.json` 一致的 Electron 安装包。[GitHub 的 pull_request 事件语义](https://docs.github.com/en/actions/reference/workflows-and-actions/events-that-trigger-workflows#pull_request)

遇到卡顿时请记下：系统与架构、`BUILD-INFO.json` 的提交、正在编辑的页面、使用的输入法、是否正在刷新日志、最短复现步骤。不要公开上传完整备份、令牌或私人服务器信息。[反馈入口](https://github.com/Xinghe-0203/FrpPilot/issues)

<details>
<summary>开发与验证入口</summary>

- [Electron 进程模型](https://www.electronjs.org/docs/latest/tutorial/process-model)、[BrowserWindow](https://www.electronjs.org/docs/latest/api/browser-window)、[上游安全建议](https://www.electronjs.org/docs/latest/tutorial/security)：理解窗口、系统事件和渲染进程边界。
- [实验工作流](../.github/workflows/electron-windows-x64.yml)、[原生安装验收脚本](../packaging/electron/qualify.ps1)、[端到端交互](../tests/electron_real_flow.py)、[多协议实测](../tests/electron_protocol_flow.py)、[历史失败与修复记录](electron-verification-history.md)。
- 代理配置请按 [FRP 上游字段](https://gofrp.org/zh-cn/docs/reference/proxy/)及与内置版本相符的 [0.72.1 配置](https://github.com/fatedier/frp/tree/v0.72.1/conf)核对。不要把模拟夹具、TCP 握手或在云端测得的响应时间当成 Windows 实机端到端结果。

</details>
