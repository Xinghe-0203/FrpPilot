# 功能验收矩阵

[文档目录](README.md) · [正式版下载](https://github.com/Xinghe-0203/FrpPilot/releases/tag/v1.0.7) · [安装与升级](install.md) · [故障排查](troubleshooting.md)

## v1.0.7 正式版

[PR #8](https://github.com/Xinghe-0203/FrpPilot/pull/8) 合并后的提交 [88364b4](https://github.com/Xinghe-0203/FrpPilot/commit/88364b4f2d31521ea317226cb605452ed08ae250) 对应标签 `v1.0.7`。[四平台构建](https://github.com/Xinghe-0203/FrpPilot/actions/runs/53203688716)和[依赖审计](https://github.com/Xinghe-0203/FrpPilot/actions/runs/53203688258)均通过。下方先列实际发行包的结果，再列发布前使用开发构建的测试，便于对照。

### 公开发行包升级

[发布后验证](https://github.com/Xinghe-0203/FrpPilot/actions/runs/53206384039)在临时主机上先安装 v1.0.6，用旧版更新接口识别、下载并核对 v1.0.7，再独立运行已核验的安装包。四个平台均通过。

| 系统 | 各架构运行日志 | 升级后检查 |
| --- | --- | --- |
| Windows 桌面 | [x64](https://github.com/Xinghe-0203/FrpPilot/actions/runs/53206384039/job/164764948675) · [ARM64](https://github.com/Xinghe-0203/FrpPilot/actions/runs/53206384039/job/164764948650) | 桌面文件版本、后台程序替换、实际窗口启动、用户数据标记保留 |
| Linux 桌面与 Web | [x64](https://github.com/Xinghe-0203/FrpPilot/actions/runs/53206384039/job/164764948333) · [ARM64](https://github.com/Xinghe-0203/FrpPilot/actions/runs/53206384039/job/164764948670) | DEB 升级、WebKit 原生窗口、Web 归档安装、systemd 服务启动、健康检查和状态标记保留 |

- **Windows 安装器**　在 main 的 [x64](https://github.com/Xinghe-0203/FrpPilot/actions/runs/53203688716/job/164756511861) 和 [ARM64](https://github.com/Xinghe-0203/FrpPilot/actions/runs/53203688716/job/164756511795) 构建中，额外验证 v0.1.0 用户级迁移、v1.0.6 无参数直接覆盖、原目录与配置标记保留、同版本修复、降级拦截及跨账户任务保护。
- **旧版识别范围**　另用 Windows x64 临时目录启动 v1.0.0 至 v1.0.6 的 7 个管理器，均识别 v1.0.7，下载文件均为 20,282,353 字节且 SHA-256 匹配。v1.0.2 使用留档的本地构建，其余六个样本取自对应 GitHub 附件。此项只测检测和下载。
- **发布来源**　[发布任务](https://github.com/Xinghe-0203/FrpPilot/actions/runs/53205860736)复用同一提交的原始构建产物。转为正式版并设为 Latest 前后，六个内置核心的包、Windows x64 修复工具和三份元数据文件的 ID、大小、摘要均一致。

| 发布附件 | 核对内容 |
| --- | --- |
| [构建清单](https://github.com/Xinghe-0203/FrpPilot/releases/download/v1.0.7/candidate-manifest.json) | 标签对应的源码提交、构建编号与七个二进制附件的 SHA-256 |
| [来源记录](https://github.com/Xinghe-0203/FrpPilot/releases/download/v1.0.7/release-provenance.json) | 构建、审计与发布工作流编号。`prerelease` 记录初始上传阶段 |
| [SHA256SUMS](https://github.com/Xinghe-0203/FrpPilot/releases/download/v1.0.7/SHA256SUMS) | 文件自身的 SHA-256 为 `5ee7df69c27c2715c4ba51af26d5c0f8ee95b1d9b89836a9fbf02ab92b78b596` |

### 发行包回环与性能复测

从正式的 Windows x64 安装包提取管理器，在临时目录安装随包 frpc v0.72.1。使用 [recovery_chain.py](../tests/recovery_chain.py) 的 `--peers 6 --cycles 5 --blackhole` 参数与隔离 frps 进行回环测试。

| 测试 | 结果 |
| --- | --- |
| 五轮中断并恢复测试 frps | 每轮 6 条隧道全部恢复，耗时 2.01 至 2.33 秒，客户端 PID 不变。另有 100 次 64 KiB 回显逐字节一致 |
| frpc 异常终止 | 1.49 秒后自动恢复转发 |
| 管理器异常终止 | 由测试脚本重启管理器后，1.53 秒恢复转发。该项验证配置恢复，不衡量操作系统拉起时间 |
| 模拟静默丢包 | 保留连接并丢弃数据，4.73 秒识别异常。放行后 12.68 秒恢复回显，客户端 PID 不变 |
| 停止和退出 | 取消重试，测试配置字节不变，未残留运行 TOML |
| 128 条不变配置、每组 500 对轮询请求 | 两个正式版各测两组。每组响应正文从 v1.0.6 的 44,682,000 字节降到 98,324 字节，1,000 次请求有 998 次返回 304。每对请求 P95 从 3.52 至 3.70 毫秒降至 0.49 至 0.55 毫秒 |

同样用正式版管理器验证了[本机 TCP 示例](configuration.md#本机跑通一条-tcp-隧道)。通过 18080 端口读到和 8080 端口相同的示例页面，停止该连接后只有 8080 仍可访问。[浏览器监控测试](https://github.com/Xinghe-0203/FrpPilot/actions/runs/53201500309/job/164749620812)另用两台隔离 FRPS 验证同名代理的流量归属，分别观测到 128 KiB 与 48 KiB 的增量。

### 尚未覆盖的场景

Windows 两种架构均已验证 Session 0 计划任务按需启动和桌面接管。**未验证断电开机后无人登录时的实际转发**，详见[独立冷启动方案](windows-cold-boot.md)。新版本的「立即下载并安装」已分段验证界面、原生交接和安装器。从 v1.0.7 升到后续正式版的完整 UAC 交互仍需在下一版发布后验证。未执行 fnOS 应用中心安装、签名或 NAS 真机验收，v1.0.7 不含 FPK。

## v1.0.7 · Windows x64 隔离回归

本轮从 v1.0.6（`f0bca69`）开始，在 Windows 10 x64 使用临时数据目录、回环端口和官方 frpc、frps 0.72.1。用 v1.0.6 的管理程序从内置归档安装核心、创建配置，再让本地编译的 v1.0.7 接手这一份测试数据。未向用户的正式服务发送控制指令，未修改其登录项、开机任务、配置或网卡。

### 启动、保活和异常恢复

| 场景 | 验证方式及本次结果 |
| --- | --- |
| 登录自启 | 在隔离的注册表配置单元中写入、读回、模拟系统禁用和恢复。检查程序路径引用、禁用任务仍有实例、登记超时和状态不确定时的处理。没有注销当前用户。 |
| Windows 计划任务 | 建立一个无触发器、使用当前交互账户的普通权限临时任务，按需启动独立后台。先验证身份、确认管理器在等待网络，再启动临时 frps。2.79 秒后 64 KiB 原文回显成功。通过认证接口停服，任务退出码 0，已删除并确认无同名临时登记。 |
| 12 条连接同时离线启动 | 确认每条都进入过网络重试。启动 frps 后 4.71 秒内，12 条独立客户端均完成实际 TCP 转发。启用 TLS 和代理加密、压缩。 |
| 已连接后反复断开 | 连续 10 次停止并重启测试 frps。每次均等待 12 条离线、重新登录并逐条回显成功。每轮从重启 frps 到全部回显用时 2.030 至 2.359 秒，客户端 PID 均未变，随后 100 次 64 KiB 回显逐字节比对全部通过。 |
| 连接未关闭但无法收发 | 单独的回环中继丢弃双向数据，保留 frps 和两端套接字。测试配置使用 1 秒心跳、5 秒超时。4.73 秒后观察到离线，放行后 12.59 秒恢复回显，客户端 PID 不变。此项记录的是应用层丢弃数据的模拟结果。 |
| 单条 frpc 异常终止 | 通过临时目录内可执行文件路径和同一进程句柄核对目标，再终止该测试进程。1.39 秒恢复转发，另外 11 条客户端 PID 未变。网络恢复计数未受影响。 |
| 管理服务崩溃 | 终止本轮创建的测试管理器，确认所有测试转发均停止。测试脚本重新启动独立后台，2.32 秒恢复全部回显并记录 `unclean_exit`。另用真实子进程验证登录启动器可自行替换崩溃的自管后台、重建会话，并尊重正常退出和不明确的计划任务状态。 |
| 停止和退出 | 网络退避中停止一条连接，网络恢复后该条保持停止，其他连接继续转发。模拟同时占满 8 个恢复名额，服务收到关停请求时排队任务取消。退出后检查业务端口、临时运行 TOML 及原配置文件，测试配置逐字节未变。 |
| 故障诊断 | 验证认证拒绝、运行文件被改、缺失核心、跨重启历史、清空后的异常退出、损坏文件降级、队列满及硬链接保护。Edge 实测筛选、脱敏下载、清空二次确认、窄屏和未授权请求拒绝。 |

**验证边界**　真实计划任务使用已登录的交互账户，未验证 Session 0 密码登录、整机重启或断电后无人登录恢复。没有在现有 Windows 安装上执行升级、卸载或修复，也未进行物理断网、跨公网长时间压力测试、Linux、ARM64 或 fnOS 实机复测。独立后台崩溃后的自动拉起仍依赖系统任务或服务管理器。上述时间均为本机单轮观测，实际取决于退避、心跳、系统负载和网络。

### 轮询性能对照

使用 [reliability_e2e.py](../tests/reliability_e2e.py)，同机按 v1.0.6、v1.0.7、v1.0.7、v1.0.6 的顺序各跑一组。每组使用同一份 128 条静止配置，发起 500 对经过会话校验的配置列表和运行状态请求。耗时含两次顺序请求和客户端 JSON 解码。首次读取计入正文，HTTP 头与 FRP 业务流量不计入。

| 版本 | 每组 JSON 正文字节 | 每组 HTTP 304 次数 | 每对请求的 P95 | 管理服务进程 CPU 时间 |
| --- | ---: | ---: | --- | --- |
| v1.0.6 | 44,682,000 | 0 / 1,000 | 3.817、4.806 ms | 953.125、1,171.875 ms |
| v1.0.7 | 98,324 | 998 / 1,000 | 0.790、0.787 ms | 140.625、46.875 ms |

此负载下 JSON 正文减少约 99.78%，约为原来的 1/454。变化频繁时需要返回新数据，批量结果不能推算实际隧道带宽、长期可用率或整个程序的加速倍数。额外的 300 行日志夹具中，内容不变时未重复执行脱敏，滑入一条新记录只新增一次脱敏。

### 复测入口与构建范围

- 服务端常规测试通过 127 项，常规命令跳过 15 项，其中 5 项真实 FRP 用例在配置已核验的本地核心后单独运行并通过。桌面端常规测试通过 34 项，另跑 1 项真实管理进程恢复。Web 单元测试 17 项、桌面桥接测试 7 项、Python 测试 17 项及 8 组 Edge 脚本通过。
- [recovery_chain.py](../tests/recovery_chain.py) 可使用 `--pilot` 指向当前管理器，`--archive` 指向固定摘要的官方归档。需要跨版本时，可用 `--seed` 指向含有相同核心的旧管理器。也可用 `--frps` 传入预先核验的服务端代替归档。上述 12 条隧道实测使用 `--peers 12 --cycles 10 --blackhole`。脚本只在回环地址上运行，明确终止自己创建的测试进程，不登记计划任务。
- [后台会话](../tests/background_session_e2e.py)、[桌面重连](../tests/desktop_reconnect_e2e.py)和[运行库检查](../packaging/check_runtime.py)通过。检查了 Windows 后台入口没有直接加载 USER32 或 SHELL32，验证了私密会话、单实例、过期授权拒绝和认证停服。
- 本地生成 Windows x64 NSIS 开发安装包和修复工具。开发包没有嵌入离线 FRP 归档。解包核对管理器、桌面程序、登记脚本、维护脚本和许可证。桌面文件包含 Tauri 写入的 NSIS 类型标记。再次用解包后的管理器验证真实子进程崩溃恢复及 3 条隧道连续断开 3 轮。在连接稳定时，运行状态条件查询 100 次均返回 304，每次离线和重连后均返回了新状态。此次模拟静默丢包 4.71 秒后识别离线，恢复收发后 0.28 秒完成回显。正式发行包由 GitHub Actions 在对应架构验证、构建并嵌入完整官方归档，和这份本地测试包分开。

### Windows 安装与网络交互

- [浏览器更新回归](../web/tests/browser_update.py)使用模拟原生桥，覆盖主动下载、取消、摘要不一致、仅保存、拒绝授权与再次尝试。在真实 Windows 原生代码测试中，用模拟安装器验证私有目录锁、会话、文件内容、版本及降级防护。未在本机执行升级。
- [Windows 覆盖测试](../tests/windows_upgrade.ps1)仅限 GitHub 托管临时环境。脚本校验 v1.0.6 原安装包摘要，检查无参数升级、原路径、配置标记、相同版本修复与降级限制。[发布后升级工作流](../.github/workflows/verify-upgrade.yml)在旧版程序中进行真实版本检查和下载，对照独立校验的正式附件，再安装并检查桌面与服务端状态。
- [界面集成测试](../web/tests/browser_fixture.py)使用本地演示数据，验证网卡选择、手动采样、设置页预览、读数交互和窄屏布局。README 中的示例画面也使用演示数据。

## v1.0.6 发布前的隔离回归

以下测试针对从 v1.0.5 迭代而来的开发提交。测试时使用隔离数据，后续发行包的提交和构建编号可在对应发行页及附件中核对。

- 以 `cef51aa` 为基线，先验证 [`ddbe3f1` 的四个平台](https://github.com/Xinghe-0203/FrpPilot/actions/runs/52684701719)，再合入 Dot 提供的两个补丁。三个目标文件应用前、后的 Git 对象短哈希均与补丁一致。原始归档未能读取，云端虚拟机数据引用 Dot 的[验收摘要](cloud-qualification-v1.0.5.md)。
- Windows x64 隔离测试通过 117 项常规后端测试及 4 项单独运行的真实 FRP 回环测试。桌面 Rust 23 项、原生桥接 6 项、前端 14 项、打包和校验工具 17 项分别通过。另用临时数据目录验证后台就绪、单实例、会话重连和认证关停。未触发正式计划任务。
- Chromium 使用编译后的页面和临时管理服务验证登录、创建、编辑回读、主题及删除。合成测试覆盖取消与重试、配置草稿、代理名称冲突、备份预演和安装包校验。补强后的性能测试要求 128 条本地遥测全部返回。300 行日志保持不变时新增脱敏调用为 0，滑动一行时新增 1 次。该指标仅衡量脚本处理次数。
- [桌面依赖审计](https://github.com/Xinghe-0203/FrpPilot/actions/runs/52684706964) 报告了 RUSTSEC-2026-0740 和 RUSTSEC-2026-0741。将 zbus、zvariant 分别锁定到 5.19.2 和 5.15.2 后，[`ee97532` 的六项依赖审计](https://github.com/Xinghe-0203/FrpPilot/actions/runs/52702711917)全部通过。
- [`ee97532` 的四平台原生验证](https://github.com/Xinghe-0203/FrpPilot/actions/runs/52702706046)通过。Windows x64、ARM64 均验证登录启动设置写入与还原、异常恢复、重装和卸载。两架构均记录了修改相同配置时 PID 不变、管理服务重启后恢复实际 TCP 转发。没有进行 Windows 无人登录冷启动，也没有运行发行步骤。
- [飞牛双架构隔离构建](https://github.com/Xinghe-0203/FrpPilot/actions/runs/52703171628)使用 `e9f7376`，相对 `ee97532` 仅增加生命周期测试。fnpack 1.3.4 生成的两个测试包均通过结构、网关配置、内嵌程序和 SHA-256 检查，未上传未签名包。在原生 Linux 测试进程中复核套接字属主和 0600 权限，确认匿名读取配置返回 401、无 TCP 监听。每种架构均通过三次启动标记写入失败回滚。这些结果不涵盖真实 fnOS 应用中心和网关。

### Linux 退出时序

开发分支仅在 Linux 显式退出时销毁剩余 WebView，等待 GTK 主线程处理完销毁事件，再关闭受管后台。等待上限是 3 秒，超时仍会执行后台清理并返回失败。最后一个窗口销毁引起的隐式退出不能抢先覆盖清理结果。主窗口 × 的最小化行为不变。

[原版 x64 对照](https://github.com/Xinghe-0203/FrpPilot/actions/runs/52702804207)和开发版使用 Debian 13 容器、WebKitGTK 2.54.5、Xvfb 与 D-Bus。每组运行两次窗口测试、一次登录自启读回和还原、两次异常恢复。登录自启入口不创建 WebView。[测试脚本](../tests/linux_webkit_exit.py)在主程序退出后保持显示和会话服务运行，最多观察 5 秒，检查应用所在进程会话中的存活进程、新增 TCP 监听以及标准输出和错误中的 WebKit 异常信息。

| 被测安装包 | 退出码为 0 | 未退出的同会话进程 | 新增 TCP 监听 | 匹配的 WebKit 诊断 |
| --- | ---: | ---: | ---: | ---: |
| v1.0.5 x64 | 5/5 | 0 | 0 | 0 |
| [开发版 x64](https://github.com/Xinghe-0203/FrpPilot/actions/runs/52702706046/job/163105810112) | 5/5 | 0 | 0 | 0 |
| [开发版 ARM64](https://github.com/Xinghe-0203/FrpPilot/actions/runs/52702706046/job/163105810274) | 5/5 | 0 | 0 | 0 |

原版在这组容器中也未复现 Dot 虚拟机中的两条诊断。原始报错全文和虚拟机中的时序尚未核实，不能据此确认根因已消除。

### Web 与转发

开发版 Linux x64 的浏览器回归使用真实管理服务和回环 FRP，覆盖登录、配置、内核安装、转发、监控、备份导入及更新页面。4 逻辑核测试机持续运行 32 个 frpc，30.13 秒内完成 2,880 次 64 KiB 逐字节回显。状态查询 P95 为 7.857 ms，回环 P95 为 19.07 ms，停止后残留受管子进程为 0。测试也验证了重复应用相同配置和代理状态不会改变 frpc PID。该次短时结果与 Dot 的虚拟机测试分别记录，不能直接推算跨环境性能提升。

## v1.0.5 正式版和升级

[正式版 v1.0.5](https://github.com/Xinghe-0203/FrpPilot/releases/tag/v1.0.5) 对应提交 [cef51aa](https://github.com/Xinghe-0203/FrpPilot/commit/cef51aa0cf6b21b0e38194f4711ae2220fd59681)。[原生构建](https://github.com/Xinghe-0203/FrpPilot/actions/runs/52562529063)、[依赖审计](https://github.com/Xinghe-0203/FrpPilot/actions/runs/52562528969)和[附件校验](https://github.com/Xinghe-0203/FrpPilot/actions/runs/52566125148)均已通过。转为正式版时沿用了原始文件，来源记录保留初次发布时的预发行标记。

- Windows x64 的 v1.0.0 到 v1.0.4 在临时数据目录中分别检测并下载了 v1.0.5，核对了 20,170,912 字节的安装包及 SHA-256。v1.0.0 按当时的会话接口验证。检测结果可缓存 5 分钟，保存后需手动运行安装器。
- [独立升级测试](https://github.com/Xinghe-0203/FrpPilot/actions/runs/52578252075) 在 Windows 和 Linux 的 x64、ARM64 环境依次安装了 v1.0.4 和 v1.0.5。Windows 验证桌面启动、管理进程替换和用户目录标记保留。Linux 验证桌面启动和 Web 服务健康检查。未进行无人登录冷启动或实际 NAS 网关验收。

### Linux、Web 与飞牛 FPK 云端验收

根据 Dot 于 2026-12-30 提供的[云端验收摘要](cloud-qualification-v1.0.5.md)，独立 Debian 13 x64 虚拟机补测通过了 Web 用户服务重启恢复和 FPK 私有 Unix 套接字。桌面测试退出码均为 0，但仍须核查两条 WebKit 退出诊断。ARM64 用户态仿真、同提交的 GitHub 原生测试与 fnOS 真机验收分开记录。以下历史记录中的旧版数据不应用于推断 v1.0.5 或后续版本的性能。

## v1.0.4 与后续修复

发布提交 [b40b9be](https://github.com/Xinghe-0203/FrpPilot/commit/b40b9bef1d912ebe8e833d23747fa164be0a5b3c) 通过了[四平台原生构建](https://github.com/Xinghe-0203/FrpPilot/actions/runs/52443879841)、[依赖审计](https://github.com/Xinghe-0203/FrpPilot/actions/runs/52443879805)和[发布附件核验](https://github.com/Xinghe-0203/FrpPilot/actions/runs/52446253428)。发布流程按预发行生成附件。下载页的 Latest 标记不代表已完成无人登录时的冷启动验收。

- 在 Windows 10 x64 上，无触发器的临时 S4U 任务运行了 `noninteractive_admin_probe`。Session 0 中的管理员进程创建了独立桌面，并指定该桌面启动受限子进程。子进程通过账户、用户目录和作业对象检查，返回专用确认码 27。测试结束后清理了临时任务与程序。此项没有使用正式任务的密码登录，也没有重启系统。
- 隔离的 Windows x64 桌面管理服务 v1.0.3 通过软件更新检查发现 v1.0.4，下载并校验了 20,161,457 字节。复测时先独立验证新版安装包，再执行 `python tests/desktop_reconnect_e2e.py --pilot <旧版管理服务路径> --check-update-against <新版安装包路径>`。仅显式传入该参数时才检查线上更新，测试不会运行安装器。
- 后续修复的桌面单元测试覆盖排队后失败、延迟就绪和任务归属不明。Windows 独立测试窗口使用模拟计划任务状态和真实管理服务，验证了任务延迟失败后接管、关闭窗口保留任务栏、重新打开原窗口和收到维护退出请求后停止。浏览器测试覆盖验证结果过期、来源切换、暂停后恢复和升级入口。真实回环测试覆盖转发、认证拒绝、重连以及两台 FRPS 的流量归属。分支上的回归结果与已发布安装包分开记录。

## 既往记录和复测入口

本文区分源码功能、真实测试、模拟或回归测试和生产发布门槛。既往 Linux 云端结果是该功能的历史真实验收，不是当前提交的所有平台合格证明。v0.1 基线在 [四架构原生工作流](https://github.com/Xinghe-0203/FrpPilot/actions/runs/51379195764) 和 [独立安全审计](https://github.com/Xinghe-0203/FrpPilot/actions/runs/51379195712) 均已通过；这些是基线记录而不是 v1.0.0 的验收结果。正式发行必须核对同一提交的 [Native qualification](https://github.com/Xinghe-0203/FrpPilot/actions/workflows/build.yml) 和依赖安全审计、实际附件及 SHA-256。

| 功能 | 可复现测试 | 已验证范围及剩余边界 |
|---|---|---|
| 首次启动、内置核心离线安装、配置自启 | `tests/first_launch_e2e.py` | 核对内置固定官方归档、回执和二进制哈希、重启自动实际转发；不等于系统冷启动或已知线上最新版本 |
| 配置、认证、真实 TCP 转发、管理和内核生命周期 | `tests/loopback_e2e.py`；`web/tests/browser_forwarding.py` | Linux x64 实际官方内核及回环数据，CSRF、备份、进程退出、管理注册及真实字节；没有公网实测 |
| UDP、HTTP vhost、STCP 访问者 | `tests/protocol_e2e.py` | Linux x64 实际字节、正确/错误 Host、停止后不转发；未验证实际公网 NAT、XTCP、HTTPS、TCPMUX、SUDP |
| 高级 TOML 及压缩、加密、传输配置 | `web/tests/browser_advanced_editor.py`；协议 E2E | 官方 frpc 验证配置，真实回环 TLS 和压缩/加密设置；未独立测量密码强度、压缩比或所有传输协议 |
| 多配置选择、批量操作、代理增删改、应用配置及修订保护 | `web/tests/browser_fixture.py`；`web/tests/browser_forwarding.py`；`web/tests/browser_telemetry.py`；Rust 回归 | 模拟交互和真实多客户端转发；已测试部分失败、不相互干扰、过期编辑保护；已补真实 32 个客户端并发短时压力测试（见下表），并非长时间公网验收 |
| 连接状态、失联重试、异常恢复 | `src/supervisor.rs` 的 `real_retry_reconnect_and_auth_fail_closed` 等 Rust 测试 | 真实 frps 故障、同 PID 恢复、错误认证停止；异常退出恢复和手动停止取消已验证；不能保证任何公网故障自动恢复 |
| 实际 Prometheus 流量、连接归属、隔离监控源 | `web/tests/browser_telemetry.py`；`src/telemetry.rs` 的实际/缓存/增量测试 | 两台真实回环 frps、同名代理、归属后的区间统计；未配置、计数器重置、离线等不可冒充零流量 |
| 安全备份恢复、配置预览和日志 | `src/backup.rs`、`src/store.rs` 等单元测试；实际 API 与浏览器 E2E | 原子恢复、脱敏、防止盲目覆盖和启动、授权完整编辑；日志清空当前客户端；仍需使用实际备份做目标机器迁移验收 |
| 管理器自身更新和附件下载 | `src/app_updates.rs`、桌面 `native_download.rs` 单元测试、桌面 `--smoke-test`；发布后 `tests/public_update_e2e.py` | 测试校验、会话票据、下载拒绝及本地真实写盘；公开 v0.1.0 已发布；v1.0.0 正式发布后再使用真实公共安装包验证版本检测与下载保存，不自动执行升级 |
| 桌面安装、卸载、托盘及登录项 | Native qualification 四架构安装、运行、再安装、卸载和 `--autostart-test` | 需同一提交各原生 runner 实际通过；登录项注册不等于真实注销/再登录、冷启动 |
| Windows 登录前独立后台 | `tests/boot_daemon_e2e.py`；Windows 计划任务验收 | Linux x64 已有独立后台真实转发及认证、退出回归；Windows 独立标准账户实际非交互转发及冷启动证据分别核对 |
| Linux Web 服务、fnOS | Linux 安装后的 systemd-user 验收；`packaging/fnos/test-lifecycle.sh` | Linux 用户服务、安装回滚故障注入、NAS 包装层各有独立测试；必须分别确认当前提交；fnOS 真机网关、非 root 权限、签名包安装/卸载仍须实际 NAS 验收 |

## Linux 发行包运行库兼容性

针对已发布的 v0.1.0，重新下载四个 Linux 资产，与同行发布的 `SHA256SUMS` 一致。原生发布 CI 使用 Ubuntu 24.04（两架构）；软件包名称不能证明较老发行版兼容。测试使用隔离云电脑，Debian 12 bookworm `libc6 2.36-9+deb12u14` 和 `libgcc-s1 12.2.0-14+deb12u1` 通过官方签名仓库索引与 SHA-256 验证后仅解包到临时目录，未修改系统运行库。

| 资产 | Debian 12 兼容性证据 |
| --- | --- |
| x64 Web / DEB 内置后台 | 两者后台二进制 SHA-256 相同；ELF 的 GLIBC_2.39 声明为弱依赖。使用 Debian 12 加载器及运行库能执行 `--version`（弱版本警告），进一步运行公开 v0.1.0 的真实官方 frpc/frps 回环测试通过：TLS、压缩、加密、认证、状态、重启、停止、监控及备份。宿主为 Debian 13 内核/用户空间，不是全新 Debian 12 主机，因此不代表完整系统服务或桌面支持。 |
| x64 DEB 桌面 | 启动器 ELF 中 GLIBC_2.39 为弱依赖；没有在完整 Debian 12 运行 WebKitGTK、安装包或 GUI，仍未验收。 |
| ARM64 Web / DEB 内置后台 | ARM64 两个包的后台二进制 SHA-256 相同；GLIBC_2.39 的 ELF 版本需求非弱。使用已校验的 Debian 12 AArch64 加载器和 QEMU 用户态模拟实际执行 `--version`，报 `version GLIBC_2.39 not found` 并退出 1；现有 ARM64 发行包不能在该运行库上启动。 |
| ARM64 DEB 桌面 | 启动器同样有非弱 GLIBC_2.39 版本需求，且内置后台已明确无法加载；没有 Debian 12 原生 GUI 运行证据。 |

### 1.0.0 未发布候选产物的 Debian 12 构建基线

根据 [Tauri 官方 Debian 打包兼容性指南](https://v2.tauri.app/distribute/debian/#limitations)，改用支持 WebKitGTK 4.1 的最老目标构建基线 Debian 12。构建在 GitHub Ubuntu 24.04 的 x64/ARM64 原生 CPU runner 上，以固定摘要的官方 Debian 12 Node 容器执行；未使用 QEMU 或替换系统 glibc。

历史候选提交 [9642802](https://github.com/Xinghe-0203/FrpPilot/commit/964280271ed7334b15321461a8229b1b1fd19f27) 的 [Debian 12 双架构试验](https://github.com/Xinghe-0203/FrpPilot/actions/runs/51488507564) 两项通过；随后 [5378413](https://github.com/Xinghe-0203/FrpPilot/commit/537841347619de30c82d9bc854f361c1c23f4a7a) 的 [整合原生验收](https://github.com/Xinghe-0203/FrpPilot/actions/runs/51490103520) 两项 Linux job 都通过（[x64](https://github.com/Xinghe-0203/FrpPilot/actions/runs/51490103520/job/159123612061)、[ARM64](https://github.com/Xinghe-0203/FrpPilot/actions/runs/51490103520/job/159123612025)）。整个工作流的 Windows 旧方案门槛仍未通过，不代表全平台合格或 1.0.0 已发布。

| 范围 | 候选 x64 / ARM64 实测 |
| --- | --- |
| Debian 12 容器构建与运行 | glibc 2.36；主程序与桌面 ELF 全部 GLIBC 版本要求不高于 2.36（包括弱依赖），动态库无缺失；93 Rust 单测通过、10 项环境依赖测试未在该单测阶段运行、桌面 6 项回归通过；真实 TCP/UDP/HTTP/STCP、TLS/压缩/加密、状态与精确字节统计、管理认证及备份；实际 DEB 安装、WebKitGTK GUI/自启动登记/恢复、重装与卸载 |
| 同一产物 Ubuntu 24.04 原生系统 | 从 Web tar.gz 提取的原始后台驱动协议、首次下载安装、批量操作、恢复及 fnOS 生命周期包装测试；DEB 实际安装的后台逐字节一致，GUI、登录项恢复、重装、卸载；Web 安装事务失败回滚、实际 systemd 用户服务启动/停止/重装/卸载及私有状态保留，已安装后台逐字节一致 |
| x64 额外测试 | 实际 Chromium 管理和传输、两台 FRPS 同名代理明确归属（128 KiB / 48 KiB）、32 个真实 FRP 客户端 30.32 秒验证 2,944 × 64 KiB 回显；状态 API P95 5.509 ms，管理器采样 RSS 峰值 34,696 KiB（不含 frpc、frps、GUI 或容器），受控子进程残留 0；独立后台真实 TLS/加密/压缩转发及认证接管 |
| 候选产物 | Linux DEB 和 Web tar.gz 在构建与原生系统验收后均再次通过同一 SHA-256 清单；不重建、不改变待交付字节，仅在合格 job 内形成候选附件 |

此结果证明该历史候选提交的 Debian 12 原生 CPU 用户空间兼容性与 Ubuntu 24.04 系统服务验收；不等于 Debian 12 整机 systemd、冷启动、公网/长期负载或飞牛真机验收。已发布 v0.1.0 的 ABI 边界没有改变；仍必须在最终候选提交重复全部验收，不能用历史结果替代最新提交发布门槛。

## 性能与稳定性

Rust 管理后台不参与 FRP 转发数据面；真实转发使用官方 frpc。早期 Linux x64 空闲后台的测量仅作为历史基线，不能代表当前版本、桌面 WebView 或多个业务进程。详见[开发手册](development.md)。现有代码回归覆盖日志及缓存上限、并发管理和网络请求取消/重试等行为，并非持续高负载基准。

v1.0.0 本地对比测试（Linux，debug 构建，人工合成输入）：

| 路径 | 输入规模 | 修改前 | 修改后 |
|---|---|---:|---:|
| 遥测代理归属处理 | 128 份配置 × 64 个代理 | 11.43 ms | 2.55 ms |
| 日志敏感字段脱敏 | 512 个模式、3000 条合成日志 | 462.60 ms | 0.993 ms |

这两项仅是本地对应算法的微基准，不包含真实业务转发、网络 I/O、桌面渲染或长期负载，不能用来推断实际吞吐提升、全部用户的响应时间或内存占用。遥测修改还通过了真实双 frps 多来源归属回归。

### 真实 32 客户端短时负载

Linux x86-64 云环境（9 个可用逻辑 CPU），v1.0.0 优化编译，本地一次官方 frps 与 32 个独立官方 frpc 0.72.1 进程，TLS、压缩、加密开启。每次发送 64 KiB 随机数据并核对回显；管理接口轮询并在各轮并发转发。`tests/multi_profile_stress.py` 是可复现的隔离回环测试。

| 指标 | 30.24 秒实测 | 120.15 秒重复实测 |
|---|---:|---:|
| 并发真实客户端 | 32 | 32 |
| 验证通过的回显负载 | 2,592 × 64 KiB | 10,976 × 64 KiB |
| 批量启动 / 停止 API | 1.064 s / 0.044 s | 1.141 s / 0.016 s |
| 状态 API P50 / P95 | 5.09 ms / 42.21 ms | 4.68 ms / 28.12 ms |
| 回环数据往返（建连 + 回显）P95 | 57.68 ms | 34.51 ms |
| 管理后台已安装内核、32组配置、未启动时 RSS | 46.05 MiB | 46.07 MiB |
| 管理后台运行期间已采样最大 RSS | 47.78 MiB | 47.48 MiB |
| 32个 frpc 进程 RSS 采样总和最大值 | 676.80 MiB | 683.53 MiB |
| 管理后台平均 CPU（单逻辑核=100%） | 0.63% | 0.62% |
| 停止后残留的受管进程 | 0 | 0 |

上表不包括桌面 WebView、frps 进程和操作系统内存；RSS 是样本最大值而非精确峰值，进程相加也可能包含共享页。当前结果是短时本地负载验证，尚非 24 小时稳定性或公网吞吐基准。实际数据面性能受官方 frpc/frps、网络、加密与压缩参数影响，不能将此数据推广到不同设备。

### 桌面渲染与编辑性能回归

在上个候选源码 ea0466c 与本轮修复源码上，构建实际 React 应用，使用本地模拟 HTTP 数据和 Chromium 复现。验证内容与工具：

- `web/tests/perf_state_bench.py`：128 份配置、300 条固定日志、3 轮独立运行状态刷新；验证日志不重复脱敏、滑动日志缓冲仅处理新增行，慢速可选版本状态请求最多一个在途，不阻塞主状态轮询。
- `web/tests/browser_editor_performance.py`：512 个代理、191455 字节 TOML；保持结构化编辑焦点及值、原始模式往返、真实保存请求与未知元数据一致，大型脱敏预览的 DOM 节点数受控。
- `web/tests/browser_input_resilience.py`：两种静态玻璃视觉模式检查构建后实际 CSS 计算结果无实时背景滤镜，并保留之前输入法组合、阻塞请求和重复提交防护。

- `web/tests/browser_performance.py`：同样 4 倍 CPU 限速的 Chromium 单轮对照（128 份配置、512 个代理、300 条滑动日志），输入事件至第二次动画帧中位响应：配置搜索 63.4→53.8 ms，代理搜索 37.5→18.8 ms，结构化编辑 175.9→33.8 ms，日志搜索 285.8→25.9 ms。日志阶段长任务 36→12。测量过程时长不同，不将总处理时间或网络请求总量直接解释为固定期间的吞吐。基准脚本检查功能、输出实测指标，不以不同硬件的绝对延迟作为 CI 阈值。

性能测量属于本次云端受控浏览器合成工作负载，不等同于真实 FRP 网络、Windows WebView2、系统输入法或低内存设备的性能保证。正式发布仍以同一提交的原生验收和真实系统交互为准。

## 桌面交互稳定性验收

桌面使用 Tauri 和系统 WebView，通过同源回环 HTTP 与 Rust 后台通讯；FRP 转发进程与窗口生命周期分离。原生启动、附件下载、托盘、计划任务测试，不能单凭退出码证明真实键盘输入和长时间交互稳定。桌面冻结 / 输入失效是发布阻断项。

回归入口：`web/tests/browser_input_resilience.py` 使用构建后的真实 React 页面及本地受控 HTTP 测试端点，验证紧凑布局输入、轮询、中文输入组合事件、保存后慢查询和重开窗口；原生桌面 `--smoke-test` 另在真实系统 WebView 中操作受控编辑器（DOM 事件）、跨轮询保持值及焦点，不写入测试配置。真正的中文输入法及系统键盘仍需实际交互验收。

额外的 `web/tests/browser_desktop_session.py` 验证失效桌面会话不会展示 Web 密码登录、主动锁定后不自动解锁、仅显式原生导航恢复，以及普通 Web 登录仍正常；浏览器模拟原生导航仅验证界面契约。原生 `--smoke-test` 另验证真实管理会话锁定、通过启动器重新验证并重新进入编辑器。

复测必须使用同一候选提交的实际安装包（标准用户、隔离电脑或可恢复虚拟机）：

1. 首次启动及重开托盘窗口，确认可直接点击和输入；在连接配置中连续键入、粘贴中文和英文，使用中文输入法组合输入、候选选择、Escape 取消组合及 Tab 移动焦点，确认草稿和光标不跳动。
2. 分别在配置编辑、日志、版本和设置页等待多个状态刷新周期，并快速切换页面、窗口最小化与恢复，确认后台刷新不会覆盖草稿、劫持焦点或阻塞导航。连续操作至少 30 分钟，记录发生时间和所在页面。
3. 在隔离测试后台模拟查询延迟、HTTP 错误、返回中断、离线以及恢复；请求超时后不能永久锁定界面，也不能自动重发未确认执行结果的写操作。先核对实际配置或进程状态再决定是否重试。
4. 打开启动设置、数据目录及托盘窗口，快速重复打开与关闭；确认安全校验不被绕过，背景 FRP 转发不因切换窗口而停止。
5. 仅在授权的隔离机检查原生系统键盘、输入法、WebView2/WebKit 版本和低性能渲染环境。若出现卡死，记录操作、持续时间、是否仅输入框失效、当前界面与系统 WebView 版本；不要上传服务器地址、Token 或配置原文。

浏览器模拟延迟回归、原生实际 WebView smoke 和上述系统交互验收应分别记录。Linux/Chromium 结果不能代替 Windows x64/ARM64 原生输入法、系统焦点和长期真实交互验收。

## 原生发行门

- Windows x64/ARM64、Linux x64/ARM64：同一 commit 四架构原生测试、打包、安装、再安装、卸载。
- Linux Web：同架构独立用户级 systemd 服务安装、重装和卸载，保留私有状态。
- fnOS：独立真机验收和签名；普通 Linux 的包装层测试不能替代实际飞牛网关。
- Release：完整预定资产、校验清单、同一 commit 的安全审计；创建准确版本 tag、逐字节核对草稿附件，禁止覆盖已发布资产。

更多流程见[发行操作手册](../packaging/RELEASING.md)。

Linux Web 在 v1.0.7 为最新正式版期间可在隔离环境运行 `python tests/public_update_e2e.py --from-tag v1.0.6 --to-tag v1.0.7`。脚本实际运行旧版、检测更新、下载并复核 SHA-256，不安装新版。后续复测需把目标改为届时可检测到的最新兼容正式版。

## Windows 登录前计划任务验收（v1.0.0）

> 以下是 v1.0.0 开发阶段的历史记录。当前发行版请看[上方结果](#v107-正式版)，实际配置方式见[安装指南](install.md#windows-开机启动登录前)。

**候选状态：历史双架构实际产品任务按需转发通过；最终集成与冷启动未验收、未正式发布。** 历史 Windows x64/ARM64 管理员 S4U/PASSWORD 任务获得提升令牌并被管理器拒绝（42）；独立标准账户任务曾因无有效批处理登录权限被拒绝（Win32 1385 / 0xc000015b）。后续仅对临时独立账户授予精确批处理登录权后的双架构实际调度器实验中，两种任务均运行于 Session 0，正确 SID，未提升，完整性 8192，且测试后撤销该权利并清理账户。[调度器诊断](https://github.com/Xinghe-0203/FrpPilot/actions/runs/51488862661)为此提供证据，但不是 FRP 转发与冷启动证明。

候选产品保留独立本地标准账户计划任务方案，采用 PASSWORD 非交互登录和受保护机器安装。Windows Task Scheduler 为该凭据提供系统级存储；FRP Pilot 不在参数、环境、文件和日志保存。生产登记工具核查实际批处理 token，不会自动授予或扩大权限。Linux x64 历史独立后台真实 FRP 回环转发已通过；Windows 当前提交的产品原生验收和实际重启冷启动必须分别核查。历史候选 e22670ad805472d1348877c6ba66d4b5e6f858a9 [原生验收 51501999395](https://github.com/Xinghe-0203/FrpPilot/actions/runs/51501999395) 四架构全部成功；Windows [x64](https://github.com/Xinghe-0203/FrpPilot/actions/runs/51501999395/job/159162607964) 与 [ARM64](https://github.com/Xinghe-0203/FrpPilot/actions/runs/51501999395/job/159162608004) 均通过实际已安装受保护登记工具的 SHA-256 绑定、严格任务 ACL、跨账户机器安装/卸载拒绝且文件/任务不变、v0.1.0 实际源账户导出与专用账户禁用导入再显式启用、Session 0 非交互任务真实官方 FRP TLS/加密/压缩 TCP 回环、实际原生桌面认证接管、关闭/停用/重新启用/启动/移除、临时精确账户权利撤销和原生重装卸载。该次证据是调度器按需启动，不是重启或登录前冷启动，也不是启动设置按钮的实际可访问性点击。最终集成提交须重新验收。 最终集成增加原生 Windows UI Automation 验收：只有通过系统提供的真实设置窗口可访问性控件执行启用、停止、启动和移除且分别验证真实任务/FRP 状态，才计为按钮通过。若托管桌面不可访问或无任何可访问性后代，明确标记为不可用，仍需人工隔离验收。双架构惰性登记诊断 [51496342966](https://github.com/Xinghe-0203/FrpPilot/actions/runs/51496342966) 已确认初次 COM 描述符省略 P 标记时实际任务文件 ACL 仍保护且三方权限精确，官方 SetSecurityDescriptor 恢复逻辑保护标记；该诊断未启动 FRP 应用，不替代产品验收。

Microsoft 文档规定，注册 BootTrigger 需要管理员权限；S4U 有 Windows 网络身份和 EFS 权限限制，因此候选产品以 PASSWORD 模式验收。不能仅凭计划任务登记成功推断可以进行 FRP 转发；不能以 LocalSystem 运行普通用户可修改的程序及配置。参考 [任务注册](https://learn.microsoft.com/en-us/windows/win32/api/taskschd/nf-taskschd-itaskfolder-registertaskdefinition)、[任务登录类型](https://learn.microsoft.com/en-us/windows/win32/api/taskschd/ne-taskschd-task_logon_type)、[任务安全上下文](https://learn.microsoft.com/en-us/windows/win32/taskschd/security-contexts-for-running-tasks)。

验收应仅在隔离、可恢复的 Windows 环境执行：

1. 初始没有 FRP Pilot 进程、登录项、计划任务。安装目标架构，建立独立测试数据目录，使用随机测试凭据、已校验官方 frps/frpc 和只绑定回环的 TCP 服务。
2. 显式同意管理员级登记，核查任务实际 Principal SID 与目标普通交互用户相同、BootTrigger、非交互登录类型、限制权限的 RunLevel、绝对程序路径、正确工作目录和数据目录；拒绝其他用户或异常任务。不要记录凭据或放在命令行。
3. 关闭桌面，直接由任务调度器启动。证明后台进程来自任务、运行于非交互安全上下文，而不是仍存活的桌面子进程；通过官方 frps 与独立 TCP 访问端往返实际随机字节，核对代理注册。管理器健康检查、Task Scheduler 返回 0 或出现 PID 不能替代验证。
4. 打开桌面，确认连接同一私有管理后台、无需第二个实例、不更换运行中 frpc PID，不暴露可由其他本地用户访问的管理凭据或非回环监听；按明确界面语义验证关闭窗口、退出前台、停止后台任务分别执行的动作。
5. 使用真实任务验证手动停止、启用/停用启动模式、重新启动后实际转发、无遗留 PID 和端口。注入任务更新、启动回执或私有目录写入失败，验证原任务及旧状态不会被误删；不可恢复时明确报告错误，而不是声称成功。
6. 在运行中按程序定义的安全流程重装、卸载；核查任务、系统登录项、后台和 frpc 清理，以及用户备份/私有数据保留策略。非本应用的任务不可更改。
7. **实际冷启动另行验收：** 重启隔离 Windows 虚拟机，在不登录桌面前从独立授权访问端进行真实转发测试；再登录并附着同一后台。普通 runner 的任务手动启动即使为非交互，也不能证明冷启动已验收。公网和依赖域凭据、EFS 的场景分别验证，不对所有网络环境作保证。

### 历史证据链（不是最后集成提交的通过证明）

| 提交 | 原生运行 | 证明和限制 |
|---|---|---|
| `a0a2e94290ac` | [51413467850](https://github.com/Xinghe-0203/FrpPilot/actions/runs/51413467850) | 受限管理员任务仍取得高完整性／启用管理员组，拒绝该模式 |
| `99583976b7a3` | [51488128051](https://github.com/Xinghe-0203/FrpPilot/actions/runs/51488128051) | 标准用户无有效批处理登录权，S4U/PASSWORD 真实拒绝，0xc000015b/1385 |
| `fe670d3ffab0` | [51488862661](https://github.com/Xinghe-0203/FrpPilot/actions/runs/51488862661) | 精确临时账户批处理权、双架构 Session 0 非提升令牌、权利撤销；惰性探针 |
| `880c236aa9c6` | [51496342966](https://github.com/Xinghe-0203/FrpPilot/actions/runs/51496342966) | 双架构受保护登记及类型化 ACL；惰性任务，无 FRP 转发 |
| `537841347619` | [51490103520](https://github.com/Xinghe-0203/FrpPilot/actions/runs/51490103520) | Debian 12 原生双架构用户空间，同一精确产物在 Ubuntu 24.04 安装及用户系统服务通过 |
| `e22670ad8054` | [51501999395](https://github.com/Xinghe-0203/FrpPilot/actions/runs/51501999395) | Windows 原生实际安装产品的双架构 Session0 按需任务及 FRP 转发、Linux 双架构成功；非冷启动 |
| `54a89bf8ec70` | [51504559158](https://github.com/Xinghe-0203/FrpPilot/actions/runs/51504559158) | 最终集成历史轮次四架构及两架构 Windows 环境成功；Windows [x64](https://github.com/Xinghe-0203/FrpPilot/actions/runs/51504559158/job/159171059767)、[ARM64](https://github.com/Xinghe-0203/FrpPilot/actions/runs/51504559158/job/159171059805) 均确认实际安装、独立标准账户真实按需任务转发、迁移与守卫；真实 UI Automation 尝试均明确为 HOSTED_UIA_UNAVAILABLE（window-not-accessible），不算真实按钮验收，不是冷启动。 |
