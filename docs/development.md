# 开发、构建与测试

FRP Pilot 是独立实现的客户端管理器。Rust 负责持久化、认证、版本校验、官方 frpc 进程生命周期及监控；React/TypeScript/Vite 提供共享 Web UI；Tauri 启动本地管理器并呈现桌面界面。官方 frpc 负责实际数据面，管理服务不代理业务流量。

## 数据流与控制面

桌面 WebView、浏览器或 NAS 网关 → Rust Axum 管理 API → 私有配置、官方内核版本缓存、frpc 托管进程。

业务访问端 → frps 映射端口 ↔ frpc ↔ 授权本地服务。FRP Pilot 仅从 frps 监控接口读取指标，不参与转发业务数据。

## 开发顺序

安装 Rust 稳定版（cargo）、Node.js LTS/npm、相应系统的 Tauri 构建依赖。参阅 [Tauri prerequisites](https://v2.tauri.app/start/prerequisites/)。以当前仓库的锁文件与 CI 配置为依赖版本依据。

```sh
cd web
npm ci
npm run build
cd ..
cargo test
cargo build --release
```

上述裸 Cargo 命令是无内置归档的开发构建。正式候选包必须使用 `bundled-frp` feature 和经校验的官方平台归档，具体命令见[内置核心说明](bundled-frp.md)。进入 `desktop/` 使用该目录的构建配置生成桌面安装包；Linux Web 与 FPK 的构建及服务管理由 `packaging/` 中的脚本和 GitHub Actions 完成。发行平台、处理器架构、产物名称以同一 commit 的 CI 结果为准。 Linux 候选包使用 `packaging/linux/debian12-qualification.sh` 在固定摘要的官方 Node/Debian 12 容器中原生构建、运行测试并检查 GLIBC 版本需求；Native qualification 使用原始 Web/DEB 字节继续 Ubuntu 24.04 原生系统测试和最终校验，避免新系统重新链接旧基线产物。容器不代表独立 Debian 12 整机。

## 真实集成测试

```sh
python3 tests/loopback_e2e.py --pilot target/release/frp-pilot
```

脚本在独立临时目录运行正式版本 `v0.72.1` 官方 frps（校验固定 SHA-256），通过 Pilot API 安装对应 frpc，在仅回环网络进行测试，不访问公网业务、不更改宿主网络配置。使用随机测试凭据和 TCP echo 验证实际转发，覆盖身份认证/CSRF、配置列表隐私、加密与压缩设置、启动/重启/停止、实际 frpc Admin 代理注册状态、实际 frps Prometheus 字节统计及日志脱敏，另覆盖配置备份、预览和安全恢复。下载需要访问 GitHub，也可提供已下载的官方归档 `--archive`；脚本仍验证哈希。测试结束清理服务进程和临时数据。

本地阶段验收：Linux x64 云端 debug 构建已实际执行 `python3 tests/loopback_e2e.py --pilot target/debug/frp-pilot --archive /tmp/frp-pilot-qa/frp_0.72.1_linux_amd64.tar.gz`（其中归档为官方 v0.72.1 下载文件），官方 v0.72.1 frps 固定归档校验、管理器真实下载官方 frpc、64 KiB TCP 二进制回显、TLS/压缩/代理加密设置、实际 frpc Admin 代理注册运行状态、真实 Prometheus 流入与流出统计、会话与 CSRF、复制/启停/重启/退出、完整和脱敏备份 API、导入预览及创建新 ID 的禁用恢复均通过。额外的独立 Rust 测试实际通过 frps 故障和同 PID 重连、错误认证停止（使用同一官方 0.72.1 版本）。备份相关 5 项单元测试包含原子事务失败、重复名称、容量、脱敏和恢复。此结果并非 Windows、Linux ARM64、fnOS 或正式安装包验收证明。

### 内置核心首次离线安装与随管理器重启自动连接

先按[内置核心说明](bundled-frp.md)构建带内置核心的后台；裸开发构建不满足此测试。

```sh
python3 tests/first_launch_e2e.py --pilot target/release/frp-pilot
# 可选：--archive /path/to/frp_0.72.1_linux_amd64.tar.gz
```

该测试使用全新数据目录且不传入 `--no-auto-download`，不调用手动安装 API，验证随包固定的官方核心离线校验、安装回执、可执行文件 SHA-256 和 `frpc --version`；随后保存启用自动启动的回环 TCP 代理并重启管理器，验证真实压缩/加密转发及退出后的端口释放。`--archive` 指向哈希固定的官方 frps 测试夹具；准备归档需要联网，已构建的内置核心首次启动不需要访问 GitHub。此测试不涉及公网业务流量，也不验证操作系统开机登录项或 fnOS 真机。

历史联网安装验收：Linux x64 云端曾运行 debug 管理器，官方稳定版为 v0.72.1；首次自动下载、回执/二进制核对及真实转发通过。内置核心新候选版须在同一提交重新验收。

各平台额外验收：Windows 原生安装与 WebView2、登录与后台退出行为；Linux 桌面实际 WebKitGTK、包安装/卸载；Linux Web 权限、反代和中断恢复；fnOS 真机应用入口、服务管理、账号权限与备份恢复。运行单元测试不等于生产部署验收。

## 其他验收和性能测试

[功能验收矩阵](verification.md) 列出每项功能的真实数据测试、模拟测试、尚未覆盖的故障场景和原生发行门。完整浏览器测试说明见 [web/tests](../web/tests/README.md)。

## 发行要求

1. 对同一提交运行后端、前端测试和真实回环网络 E2E。
2. 原生目标平台分别构建并验收安装包、启停及退出，核对 SHA-256 与下载链接；不把交叉编译等同于原生运行。
3. 发行版本号及 Git tag 对应实际源码。发布后不得覆盖同版本资产；修复通过新版本发布。
4. 配置备份测试覆盖原子导入、重复策略、凭据模板脱敏、预览、恢复后禁用及重启持久化；仍须测试实际浏览器导入/下载体验。
5. README 截图应来自实际运行界面，脱敏；未配置的真实监控显示为不可用，不填假数据。

## 技术文档

[Rust](https://doc.rust-lang.org/book/) · [Tokio](https://tokio.rs/) · [Axum](https://docs.rs/axum/) · [React](https://react.dev/) · [TypeScript](https://www.typescriptlang.org/docs/) · [Vite](https://vite.dev/guide/) · [Tauri](https://v2.tauri.app/) · [GitHub Actions](https://docs.github.com/actions) · [GitHub Releases](https://docs.github.com/repositories/releasing-projects-on-github/about-releases) · [官方 FRP](https://github.com/fatedier/frp)。

### 初轮性能基线（Linux x64）

优化后的首轮 Rust 后台单文件约 6.8 MiB；在隔离目录、无任何 frpc 子进程、无联网自动下载的空闲状态，启动 2 秒后测得 RSS 约 5.7 MiB（5880 KiB）。不含桌面 WebView、并发代理、操作系统或流量负载；不能代表其他平台和满负载内存。v1.0.0 的遥测索引、日志脱敏算法的本地微基准及局限性见[性能与稳定性](verification.md#性能与稳定性)。

### 发布验收边界

桌面登录项的注册、移除和恢复测试，不等同于操作系统实际注销后再登录；首次启动和管理器重启自动转发是另一条真实测试。没有实际登录或冷启动证据前，不宣称系统开机自启已通过。正式发行操作参见 [RELEASING](../packaging/RELEASING.md)。
