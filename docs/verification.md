# 功能验收矩阵

本文区分源码功能、真实测试、模拟或回归测试和生产发布门槛。既往 Linux 云端结果是该功能的历史真实验收，不是当前提交的所有平台合格证明。v0.1 基线在 [四架构原生工作流](https://github.com/Xinghe-0203/FrpPilot/actions/runs/51379195764) 和 [独立安全审计](https://github.com/Xinghe-0203/FrpPilot/actions/runs/51379195712) 均已通过；这些是基线记录而不是 v1.0.0 的验收结果。正式发行必须核对同一提交的 [Native qualification](https://github.com/Xinghe-0203/FrpPilot/actions/workflows/build.yml) 和依赖安全审计、实际附件及 SHA-256。

| 功能 | 可复现测试 | 已验证范围及剩余边界 |
|---|---|---|
| 首次启动、自动下载安装内核、配置自启 | `tests/first_launch_e2e.py` | 官方 GitHub 最新正式版、回执和二进制哈希、重启自动实际转发；不等于系统冷启动 |
| 配置、认证、真实 TCP 转发、管理和内核生命周期 | `tests/loopback_e2e.py`；`web/tests/browser_forwarding.py` | Linux x64 实际官方内核及回环数据，CSRF、备份、进程退出、管理注册及真实字节；没有公网实测 |
| UDP、HTTP vhost、STCP 访问者 | `tests/protocol_e2e.py` | Linux x64 实际字节、正确/错误 Host、停止后不转发；未验证实际公网 NAT、XTCP、HTTPS、TCPMUX、SUDP |
| 高级 TOML 及压缩、加密、传输配置 | `web/tests/browser_advanced_editor.py`；协议 E2E | 官方 frpc 验证配置，真实回环 TLS 和压缩/加密设置；未独立测量密码强度、压缩比或所有传输协议 |
| 多配置选择、批量操作、代理增删改、应用配置及修订保护 | `web/tests/browser_fixture.py`；`web/tests/browser_forwarding.py`；`web/tests/browser_telemetry.py`；Rust 回归 | 模拟交互和真实多客户端转发；已测试部分失败、不相互干扰、过期编辑保护；已补真实 32 个客户端并发短时压力测试（见下表），并非长时间公网验收 |
| 连接状态、失联重试、异常恢复 | `src/supervisor.rs` 的 `real_retry_reconnect_and_auth_fail_closed` 等 Rust 测试 | 真实 frps 故障、同 PID 恢复、错误认证停止；异常退出恢复和手动停止取消已验证；不能保证任何公网故障自动恢复 |
| 实际 Prometheus 流量、连接归属、隔离监控源 | `web/tests/browser_telemetry.py`；`src/telemetry.rs` 的实际/缓存/增量测试 | 两台真实回环 frps、同名代理、归属后的区间统计；未配置、计数器重置、离线等不可冒充零流量 |
| 安全备份恢复、配置预览和日志 | `src/backup.rs`、`src/store.rs` 等单元测试；实际 API 与浏览器 E2E | 原子恢复、脱敏、防止盲目覆盖和启动、授权完整编辑；日志清空当前客户端；仍需使用实际备份做目标机器迁移验收 |
| 管理器自身更新和附件下载 | `src/app_updates.rs`、桌面 `native_download.rs` 单元测试、桌面 `--smoke-test`；发布后 `tests/public_update_e2e.py` | 测试校验、会话票据、下载拒绝及本地真实写盘；公开 v0.1.0 已发布；v1.0.0 正式发布后再使用真实公共安装包验证版本检测与下载保存，不自动执行升级 |
| 桌面安装、卸载、托盘及登录项 | Native qualification 四架构安装、运行、再安装、卸载和 `--autostart-test` | 需同一提交各原生 runner 实际通过；登录项注册不等于真实注销/再登录、冷启动 |
| Linux Web 服务、fnOS | Linux 安装后的 systemd-user 验收；`packaging/fnos/test-lifecycle.sh` | Linux 用户服务、安装回滚故障注入、NAS 包装层各有独立测试；必须分别确认当前提交；fnOS 真机网关、非 root 权限、签名包安装/卸载仍须实际 NAS 验收 |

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

## 原生发行门

- Windows x64/ARM64、Linux x64/ARM64：同一 commit 四架构原生测试、打包、安装、再安装、卸载。
- Linux Web：同架构独立用户级 systemd 服务安装、重装和卸载，保留私有状态。
- fnOS：独立真机验收和签名；普通 Linux 的包装层测试不能替代实际飞牛网关。
- Release：完整预定资产、校验清单、同一 commit 的安全审计；创建准确版本 tag、逐字节核对草稿附件，禁止覆盖已发布资产。

更多流程见[发行操作手册](../packaging/RELEASING.md)。

公开发行后可在隔离目录运行 `python tests/public_update_e2e.py --from-tag v0.1.0 --to-tag v1.0.0`（仅 Linux Web 架构），实际运行旧版、检查新版、下载并复核 SHA-256；不会安装或运行新版。
