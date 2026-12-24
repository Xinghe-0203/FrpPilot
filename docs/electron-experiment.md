# Electron Windows x64 独立实验

> 此分支用于比较桌面运行环境，不是新的正式发行版。现有 Tauri Windows/Linux 正式版、Linux Web 与分支原有功能不被替换。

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
