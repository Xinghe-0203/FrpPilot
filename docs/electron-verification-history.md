# Electron Windows x64：历轮验证记录

> 这里保留早期实验、修复和失败的原始时间线，不代表每一条都是当前状态。下载、最近一次成功验收和仍未覆盖的场景请看[实验版使用指南](electron-experiment.md)。

## 目标与技术方案

用户反馈旧 Frpc-desktop V1 在 Windows 的实际窗口操作、输入和滚动更顺畅。本实验保留当前 FRP Pilot 的 React、TypeScript、CSS 界面与 Rust/Tokio/Axum 管理服务，只替换 Windows x64 桌面壳为 Electron（自带 Chromium）。官方 Go frpc 仍是唯一业务转发程序；并非将 FRP 数据流改走 JavaScript。

- Electron 主进程负责窗口、系统托盘、受限本机操作、桌面管理服务进程生命周期。
- React 通过当前已认证的本地服务接口操作，不向网页暴露任意 Node.js、系统命令、文件路径或特权接口。
- 原生服务及其官方内置 FRP 核心仍需执行安全校验，保留已有配置、多连接、日志、版本等功能的契约。
- 实验安装与数据目录独立，避免改写已安装 Tauri 的配置、注册信息和正式发行资产。

## 试用前

1. 先保存并备份原有连接配置。不要在现有生产配置上直接测试。
2. 使用 Windows x64 的独立测试环境或临时测试配置。若同时使用原版，不要让两套客户端抢占相同的本地或远程端口，也不要让两套计划任务启动同一个配置。
3. 仅从本仓库对应实验提交的 GitHub Actions 下载候选包，并核对提供的 SHA-256。测试包未经 Authenticode 签名，不要为了运行而关闭系统防护。
4. 手动添加一组测试连接，验证输入、保存、启停、滚动、缩放、窗口关闭及重新打开。退出实验软件后核实测试 frpc 进程已按预期停止。

现有 Tauri 版本的登录前无人值守任务采用受保护的独立标准账户计划任务。不能把其权限、注册项或已有任务直接借给可并行安装的 Electron 实验版。此实验中的登录前自启不作为已支持、已验证功能；如需要无人值守，保留原版部署，不通过降低权限检查实现。

## 对照测试记录

应在同一台 Windows x64 机器、同一份 React 构建、相同 Rust 服务与测试配置下比较。至少记录：

| 项目 | 如何验证 |
|---|---|
| 冷/热启动 | 从实际启动到可操作首页，记录多轮中位数及最慢情况 |
| 输入与滚动 | 中文输入法、连续输入、长日志手动上滚、拖动窗口；验证光标/滚动位置 |
| CPU 与内存 | 记录桌面壳及其子进程合计，另列 Rust 和 frpc，不能只比主进程 |
| 业务 | 真实 TLS/压缩/加密回环传输、启停、重连以及错误提示 |
| 生命周期 | 托盘隐藏/恢复、再次启动、退出、崩溃恢复、安装/卸载不影响原版 |

Linux 云测试可补充验证 Electron 与 Rust 接口及真实转发，但不能证明 Windows WebView2 与 Electron 的输入延迟或真实冷启动优劣。CI 未能提供的实机指标应明确留空。

## 参考

- [Electron Process Model](https://www.electronjs.org/docs/latest/tutorial/process-model)
- [Electron Security](https://www.electronjs.org/docs/latest/tutorial/security)
- [Tauri Process Model](https://v2.tauri.app/concept/process-model/)
- [官方 frp](https://github.com/fatedier/frp)

### 云端实测（不等于 Windows 实机）

在 Linux Ozone headless 环境中运行真实 Electron 45.8.2（Chromium 156.0.8078.159）与 PR #5 的 Linux x64 原生 Rust CI 产物，保持渲染沙箱和 Node 隔离，无对外调试端口。通过实际本机认证、中文合成输入测试、启停、重启、界面锁定及恢复、日志访问、退出释放转发。官方 frpc/frps TLS、压缩、加密的实际 TCP 回环校验双向各 384 KiB。该云环境没有原生托盘、目录选择和 Windows 输入法验收；单实例系统锁因云端 Unix socket 限制未测，正式应用仍启用。

![Electron 实际连接总览](screenshots/electron-experiment-connected.png)

同一份 React 编译资源、128 个配置、300 行滚动日志、1280×800 视口，交替各测 10 次，包含两帧绘制的日志打开中位数：Electron 42.55 ms，Linux Headless Chromium 41.75 ms，均保留手动阅读位置。**这不是 Windows WebView2 对照，不能证明 Electron 更快。** 实验快照中入口至可操作约 549 ms，合成文本写入并读回中位数 3.5 ms；4 个 Electron 进程工作集求和约 491 MiB（含共享页、不是独占内存，不含 Rust/frpc）。这些是单次样本而非跨机器性能承诺。

回归脚本见 `tests/electron_real_flow.py` 和 `web/tests/electron_fixture_bench.py`。测试 harness 使用隔离数据、回环网络和随机测试令牌，不应在正式用户配置上运行。最终实验安装包需以同一提交的 Windows CI 原生构建/安装验证为准。

## 第二轮全流程复查

初次 Windows 原生构建（`0f1f566`，[CI 51638954869](https://github.com/Xinghe-0203/FrpPilot/actions/runs/51638954869)）已生成 Inno 安装程序，但在验收脚本中读取缺失的注册表值异常，流程停止，未上传候选包。后续仅以通过本分支最终提交的 Windows 验收包为准。

本轮修复和回归范围：

- 安装与卸载：区分注册表值不存在、读取错误及值类型；只删除确认为本实验的启动项；运行中拒绝覆盖或卸载；检查重解析点（目录联接等）并拒绝异常路径。测试覆盖已有配置不受影响和测试用联接目标保持不变。
- 后台生命周期：Windows 使用独立的 `%LOCALAPPDATA%\FrpPilot-Electron` 数据目录，不在 Roaming 目录同步核心或配置；旧实验 Roaming 数据不自动迁移。正常退出后卸载只移除程序，不删除配置。不要手动将原版目录指向实验版。
- 认证与窗口：重连超时后不保留失效状态、过滤迟到 nonce、保护单实例启动意图；损坏或失效的本机服务不伪装为成功退出。
- 配置与备份：取消、离开页面或选择新文件后不接受旧读取结果；预演绑定准确文件与重复处理选项，真正导入结果未知时禁止盲目重试，预演失败可以重试；手动锁定前提醒未保存草稿；TOML 校验错误不显示可能含密钥的原文。
- 自动测试：实验专用工作流增加原生 Rust 测试、共享 React 全套浏览器回归及安装隔离验证。云沙箱禁止 AF_UNIX socket，相关单项原生测试保留在源码/常规 CI，不能据此宣称通过。

上述安装防护并非提升安全权限，也不提供针对同一用户恶意修改文件系统的绝对保护。升级或卸载前请从托盘完整退出实验版，操作期间不要再次启动。安装器只对已知短暂文件共享冲突最多等待 5 秒，不能取得独占访问即拒绝，不杀进程、不强制重启；预检查并非覆盖安装全程的原子跨进程互斥，正式集成前仍需要独立共享启动/安装门禁验收。实际登录前后台仍需要独立受保护的标准账户方案，不能用实验版托盘启动替代。

主题、界面效果和采样间隔仅在实验启动器显式启用的 Rust 接口持久化，保持原版 Web/Tauri 行为；新接口仅接受三个固定枚举/数值字段，需已认证的会话与 CSRF 校验，不接受凭据。保存结果未知时允许重新读取真实值，但保持禁止再次写入，直至重新打开界面。若该非秘密偏好文件损坏，请先退出实验版，备份后移除独立数据目录中的 `desktop-ui-preferences.json` 再启动；不要删除配置、内核、日志等其他数据。

剪贴板只允许当前受信任 Electron 窗口的固定本机主文档进行 Chromium 已净化写入；复制日志入口仍需正常会话，拒绝读取、嵌入页面和外部来源。云端 headless 实测浏览器复制调用通过，操作系统剪贴板实际读回仍属 Windows 实机验收项。

第二轮最终云端实际验收：Rust 99 项通过（10 项原有忽略、1 项 Unix socket 云环境权限限制未通过，未修改测试）；前端单元 10 项、Electron/真实 Rust 组合测试 19 项、打包单元 3 项、浏览器功能回归及偏好重启测试通过。真实 Electron 深测 21 组功能及安全检查、2 组整进程重启检查，共双向各至少 1,703,936 字节真实回环数据；两条独立隧道中模拟终止一条自有 frpc 后恢复，另一条不中断。验证导出、完整备份与禁用恢复、中文长 TOML、锁定取消/重新认证、偏好重启保持和退出清理。末轮发现并修复重新认证后目录尚在加载时错误走 Web 下载入口的问题，新增确定性回归。

以上云 Linux 测试使用实际构建的 Rust 调试服务及本轮编译的 React 资源；安装包由 CI 全新编译正式优化的嵌入资源。原生目录选择框在云测试中使用隔离替代，不声称 Windows 原生对话框、系统剪贴板、真实输入法、物理重启或正式安装已验收。新分支原生 Windows 构建通过才提供安装候选。

最终另在云端构建同一整合源码的优化版 Rust 可执行文件（包含编译嵌入的界面和官方核心），其 SHA-256 为 `9352c6fb4111180393bbabf131bf71adecdf9f6c2cc8209b4cf8f40f3953567b`。完整 Electron 21+2 组复测再次通过，约 16.38 秒；首次启动与完整重开实际读取 JS/CSS 的 SHA-256 均与本次前端构建字节相符。仍不等同于 Windows 安装包验收。

第三次 CI 修订：此前 Linux 浏览器及 Rust 验收、Windows Rust 原生编译与 18/19 Node 回归通过，唯一失败是 Windows 临时目录短路径别名先触发预期的 LocalAppData 安全拒绝，导致测试未到达目标联接检查。修正测试夹具，使用其新建目录的真实路径并另外检查父目录联接；生产拒绝非规范、不可访问或重定向 LocalAppData 的逻辑不变。若系统使用重定向或非规范旧式路径，实验版将明确拒绝启动，不会自动迁移。Windows 安装验收另要求实际安全拒绝日志和已安装程序的路径检查，以避免把无关错误当作防护成功。

### 第四轮验收：官方文档与原生行为对照

第三轮 Windows 原生 [CI 51647232724](https://github.com/Xinghe-0203/FrpPilot/actions/runs/51647232724) 的安装器成功编译并实际完成安装、重装、路径联接拒绝、运行中拒绝、内置核心离线初始化、启动恢复和真实 TCP 加密/压缩转发；最后一次普通卸载却收到 BUSY 拒绝。旧日志不能确定实际文件锁持有者。新增安装器诊断、仅对共享/映射锁错误的限时复检，以及等待 Electron 进程树退出的验收；持续占用或其他访问错误仍然拒绝，绝不强杀进程或绕过防护。相关依据：[PowerShell Start-Process -Wait](https://learn.microsoft.com/powershell/module/microsoft.powershell.management/start-process)、[CreateFileW 文件共享](https://learn.microsoft.com/windows/win32/api/fileapi/nf-fileapi-createfilew)、[Inno 安装器事件](https://jrsoftware.org/inno-setup/documentation/topic_scriptevents.htm)。短时独占打开只证明检查当时无文件占用，并不是贯穿安装和应用启动的共享互斥锁；安装/卸载开始后不要再次打开实验版。

同一第三轮业务源码对应嵌入优化版 Rust 服务的独立 Linux 压测记录：32 条真实 FRP 隧道，120.07 秒内 11,040 次 64 KiB 随机数据双向回显均完全一致，批量启动 0.715 秒，全部停止 0.017 秒，状态 API P95 15.84 ms，管理服务 RSS 采样峰值 44,772 KiB（不含桌面壳、FRP 客户端/服务端），受管子进程残留 0。该样本并不代表广域网速度、Windows 输入延迟或实际桌面总内存。实际官方 frpc 通过 UI 生成的高级 TOML 验证；512 个代理、191,455 字节的大配置结构化编辑与原文往返通过。另外真实 UDP、HTTP 路由、STCP 私有访问者及停止清理通过；两个真实 FRPS 使用同名代理也能按不同来源和显式 clientID 区分 128 KiB 与 48 KiB 流量观测增量。相关依据：[FRP 通信安全和优化](https://gofrp.org/en/docs/features/common/network/network/)、[FRP TLS 与证书](https://gofrp.org/en/docs/features/common/network/network-tls/)、[FRP 监控](https://gofrp.org/en/docs/features/common/monitor/)。对应高级编辑、协议、流量归属回归纳入实验分支 CI，并在该分支的每次提交运行既有 RustSec/依赖审计。最终仍以新提交对应的 CI 及实际安装候选验收为准。

核心管理修复：离线恢复内置版本后立即更新已安装目录；新刷新取消旧请求，并按认证会话阻止迟到结果覆盖；自动安装期间限制重复核心操作，旧的联网版本列表显示为上次核实而非当前最新。配置创建、更新和应用必须返回完整且符合当前配置身份或修订号的服务端回执才会清空用户草稿。成功状态的损坏回执保留草稿、阻止重复提交，要求重新核对。已新增确定性浏览器回归。参考 [React Effects 请求取消与忽略过期结果](https://react.dev/learn/synchronizing-with-effects) 和 [官方 FRP 版本兼容建议](https://gofrp.org/en/docs/overview/)。

Windows 注销、关机与重启不保证触发常规退出事件；已确认的 `session-end` 只同步发起私有 Rust 管道关闭，尽力停止自有连接，不阻止系统关机，也不询问用户或强杀其他进程。普通退出对 Node 子进程同时检查退出事件与标准管道关闭，避免提前报告后台已清理。参考 [Electron app 生命周期](https://www.electronjs.org/docs/latest/api/app/#event-before-quit)、[BrowserWindow session-end](https://www.electronjs.org/docs/latest/api/browser-window#event-session-end-windows)、[Node child_process close/exit](https://nodejs.org/api/child_process.html#event-close)。

用户先在 Windows 设置禁用实验版登录启动、卸载，再重装时，可能遗留系统禁用标记。本轮区分明确可识别的禁用且无 Run 登记与冲突/不确定状态。只在用户明确选择“恢复登记（仍禁用）”时补回精确的当前用户 Run 值，不修改 StartupApproved、不自动启用；之后如确实需要登录启动，由用户在 Windows 启动应用中启用。其他程序、其他用户及未知类型记录不修改。该功能不等于未登录计划任务；参考 [Electron 登录项 API](https://www.electronjs.org/docs/latest/api/app/#appsetloginitemsettingssettings-macos-windows) 与 [固定 45.8.2 Windows 实现](https://github.com/electron/electron/blob/v45.8.2/shell/browser/browser_win.cc)。

TCP 探测属于只读观测；取消或超时不应触发配置写入结果未知的锁定，仍保留会话和 CSRF 检查。当前配置身份或服务器地址改变时取消旧探测、清理旧结果，防止将上一个地址的握手成功显示为当前结果。HTTP(S) 探测仅为具体域名默认 80/443 TCP 握手，不代表自定义 vhost 端口或业务响应。新增真实交互回归。

扩展 Electron 真实协议测试 `tests/electron_protocol_flow.py` 使用官方固定 0.72.1 核心和仅回环的测试数据，覆盖 TCP、UDP、HTTP、HTTPS（可信测试证书和错误 SNI）、TCPMUX（0.72.1 密码认证）、STCP（错误密钥拒绝）、SUDP、Dashboard 流量界面与权限失败、批量启停、删除及端口清理，共 17 组。依据 [官方代理配置](https://gofrp.org/en/docs/reference/proxy/) 与 [服务端配置](https://gofrp.org/en/docs/reference/server-configures/)；0.72.0+ 的独立 `metricsServer` 可以用于全局统计，旧 Dashboard 的 `enablePrometheus` 已弃用。但按连接归属需要同一经过授权的 Dashboard 来源同时提供 `/metrics` 与 `/api/v2/proxies`，只存在独立指标时明确显示无法验证归属，不推测。XTCP 实际 NAT 穿透不在此次验收范围。

另一并发复现：外部修改同一连接的代理地址或端口时，后台状态轮询会返回新修订号；代理表与探测曾显示旧端口的成功状态。代理列表现绑定观测到的配置修订号，修订变更取消并重新请求，忽略迟到响应；本地配置提交尚未核对完成时保留操作状态，避免重置提交进度或丢失成功回执。已加同 ID 配置变更、修订回切和提交期间并发轮询的确定性回归。

第五轮 Windows 原生修订：第四轮 [CI 51652474374](https://github.com/Xinghe-0203/FrpPilot/actions/runs/51652474374) 的真实安装、离线初始化、TCP 转发、繁忙拒绝、临时文件锁释放后的重装以及原生启动登记恢复均通过；最后的卸载回归发现相同字面内容的 REG_EXPAND_SZ 外部登记会被误删。根据 [Microsoft RegGetValueW](https://learn.microsoft.com/windows/win32/api/winreg/nf-winreg-reggetvaluew)，读取类型时增加 RRF_NOEXPAND，保留原本的 64 位视图、REG_SZ 类型限定和精确命令比较。保留现有真实 REG_EXPAND_SZ 卸载回归，不放松验收。Linux 回归和该提交六项依赖审计通过；新提交仍须重新运行完整验收。
