# 开发、构建与测试

从仓库根目录运行下列命令。只改前端可以先跑第一组检查。要验证离线安装、重连和真实转发，再构建带官方核心的管理器。

## 代码入口

| 要调整的行为 | 从这里开始 |
| --- | --- |
| 页面、网卡采样、连接编辑、桌面交互 | [web/src](../web/src) 与 [浏览器测试](../web/tests/README.md) |
| 登录、会话、更新 API 与静态资源 | [src/main.rs](../src/main.rs)、[src/app_updates.rs](../src/app_updates.rs)、[src/web.rs](../src/web.rs) |
| frpc 启停、重连与持久化诊断 | [src/supervisor.rs](../src/supervisor.rs)、[重连策略](../src/supervisor/reconnect.rs)、[src/diagnostics.rs](../src/diagnostics.rs) |
| 桌面窗口、托盘、开机登记和安装器 | [桌面开发说明](../desktop/README.md) |
| 原生打包、审计和发布 | [发行手册](../packaging/RELEASING.md) 与 [依赖审计](dependency-audit.md) |

桌面 WebView 和浏览器共用 React 界面与 Rust 管理 API。管理器负责认证、配置、进程和监控。实际业务流量由 frps 和 frpc 转发。监控测试要分别看本机网卡、进程和服务端的读数，口径见[监控说明](monitoring.md)。

## 快速检查

v1.0.7 的原生构建使用 Node.js 24、npm、Rust 1.100.1 和 Python 3.11 或更高版本。Windows 使用 MSVC 工具链和 Windows SDK。编译桌面端还要满足 [Tauri 平台依赖](https://v2.tauri.app/start/prerequisites/)。以下示例中 `python` 指 Python 3.11+，部分 Linux 环境需改用 `python3`。

```sh
npm --prefix web ci
npm --prefix web test
npm --prefix web run build
node --test desktop/tests/native_bridge.test.mjs
python -m unittest discover -s tests -p "test_*.py"
cargo test --locked --all-targets
cargo build --locked --release
```

先生成 `web/dist` 再编译 Rust。管理器发布构建会嵌入前端文件，改完界面后应重新运行前端和管理器构建。上面的命令生成无内置核心的开发版本，适合检查 API 和页面。测试输出中标记为 `ignored` 或 `SKIP` 的场景要单独验证。

在 Linux 的临时目录启动本地 Web 管理器，避免复用现有配置。运行前确认当前终端没有为正式服务设置的 `FRP_PILOT_*` 环境变量。

```sh
state=$(mktemp -d) || exit 1
printf '临时数据目录 %s\n' "$state"
target/release/frp-pilot --bind 127.0.0.1:0 --data-dir "$state" --no-auto-download
```

打开终端中 `FRP_PILOT_READY` 给出的回环地址，从该临时目录的 `initial-admin-password.txt` 读取首次密码。测试结束后按 Ctrl+C 停服，妥善清理临时目录。启动参数 `--no-auto-download` 同时关闭首次自动安装内置核心。不要把临时密码、日志和导出文件提交到仓库。

## 使用官方 FRP 做集成测试

按[内置核心说明](bundled-frp.md)准备本架构的官方归档，并执行带 `--features bundled-frp` 的构建。保留同一个终端中的 `FRP_PILOT_BUNDLED_ARCHIVE` 绝对路径。下面以 Linux 为例。

```sh
pilot=target/release/frp-pilot
archive="${FRP_PILOT_BUNDLED_ARCHIVE:?请先按内置核心说明准备归档并构建}"
python3 tests/loopback_e2e.py --pilot "$pilot" --archive "$archive"
python3 tests/protocol_e2e.py --pilot "$pilot" --archive "$archive"
python3 tests/first_launch_e2e.py --pilot "$pilot" --archive "$archive"
python3 tests/desktop_reconnect_e2e.py --pilot "$pilot"
python3 tests/background_session_e2e.py --pilot "$pilot"
python3 tests/reliability_e2e.py --pilot "$pilot"
python3 tests/recovery_chain.py --pilot "$pilot" --archive "$archive" --peers 3 --cycles 3 --blackhole
```

- **协议与流量**　回环测试使用临时凭据、官方 frps/frpc 和回显服务，检查代理注册、真实数据收发、身份验证、备份预览与恢复。提供本地归档能复用测试服务端。其他在线功能仍可能访问 GitHub。
- **首次启动**　`first_launch_e2e.py` 使用全新数据目录，核对内置核心安装回执、二进制和版本，再验证保存的连接随管理器重启恢复。
- **会话与恢复**　验证私密会话、重复授权拒绝、单实例、诊断落盘及损坏文件处理。最后一个脚本模拟延迟联网、重复断线、客户端和管理器崩溃、手动停止和回环链路静默丢包。管理器崩溃后由测试程序再次启动，桌面启动器自身的恢复另见[桌面测试](../desktop/README.md)。
- **性能**　给 `tests/reliability_e2e.py` 增加 `--baseline` 和一份可信旧版管理器的绝对路径，可比较 128 条静态配置的条件请求命中次数、响应正文大小和延时。该测试衡量静态轮询，持续转发吞吐量需要单独测量。

## 原生包与验收范围

[本机构建脚本](../packaging/build.py)提供 `windows-desktop`、`linux-desktop`、`linux-server` 和 `fnos` 四种目标，先在对应系统执行 `python packaging/build.py 目标名 --check`。Linux 服务器包示例为 `python3 packaging/build.py linux-server --frp-archive "$FRP_PILOT_BUNDLED_ARCHIVE"`。本机输出默认在 `artifacts/packages/目标名-架构/`。飞牛构建只供隔离测试，参阅 [fnOS 限制](../packaging/fnos/README.md)。

GitHub Actions 的 Linux 桌面和 Web 发行包在固定摘要的 Debian 12 容器内原生构建并检查 GLIBC 需求，随后使用同一组文件在 Debian 13 容器检查 WebKit 退出，并在 Ubuntu 24.04 宿主验证安装、服务和转发。容器测试无法证明独立整机冷启动。Windows 同样要区分计划任务按需执行、注销后登录、无人登录冷启动。详细证据见[功能验收矩阵](verification.md)和[冷启动验收流程](windows-cold-boot.md)。

历史基线供排查旧版本时参考。早期 Linux x64 空闲后台单文件约 6.8 MiB，启动 2 秒后 RSS 约 5.7 MiB。当时未加载桌面 WebView、未启动 frpc，也没有业务负载。当前包已加入内置核心，不能直接沿用这组体积和内存数据。
