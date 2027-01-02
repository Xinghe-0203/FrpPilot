# 依赖安全审计

GitHub Actions 的 [Dependency security audit](../.github/workflows/security-audit.yml) 会在拉取请求、main 分支更新、指定验收分支更新、`v*` 标签推送、每周定期和手动触发时检查依赖。它不会执行 npm 安装脚本、修改锁文件或自动升级依赖。

| 检查范围 | 方式 |
| --- | --- |
| 服务端 Rust 依赖 | 官方 RustSec `cargo-audit 0.23.0`，扫描根目录 `Cargo.lock` |
| 桌面端 Rust 依赖 | 同一工具，扫描 `desktop/Cargo.lock` |
| Web 与桌面构建 npm 依赖 | 分别扫描全部锁定依赖，并另行扫描不包含开发依赖的运行范围 |

RustSec 扫描器采用官方 Linux x64 预构建发行包，固定为 0.23.0，并在执行前校验官方发布资产 SHA-256（`b77993532b253fcbf550996d7716465ec3d734d4e74e7f87bfb65a19add0fb59`）。下载仅允许 HTTPS，校验通过后只复制唯一的普通二进制到固定文件名，不展开归档路径或权限；校验失败立即停止，不降级为未验证的扫描器。这样无需在每个作业中重新编译扫描工具。

RustSec 使用最新的官方公告数据库，npm 使用官方注册表提供的漏洞数据。Rust 漏洞或 npm 任何等级漏洞会令相应工作流失败。包含警告和具体发现的 JSON 报告由每个作业上传；工具安装失败、网络失败或报告缺失不等于通过。构建、安装与运行测试由独立的 Native qualification 工作流完成。

## 发布前判断

main 的 [Native qualification](../.github/workflows/build.yml) 在汇总候选包时，会等待同一提交由 `push` 触发的独立审计成功。[发布程序](../packaging/release_candidate.py) 还会在准备、上传和公开草稿前核对 main 及原生检查、审计运行的身份和结果。PR 上的成功结果不能替代合并后的检查。具体流程见[发行手册](../packaging/RELEASING.md)。

v1.0.7 将桌面锁文件中的 `zbus` 和 `zbus_macros` 更新到 5.19.3。[正式版对应的六项审计](https://github.com/Xinghe-0203/FrpPilot/actions/runs/53203688258)全部通过。扫描结果只覆盖本次 Rust 和 npm 锁文件及当时的公告数据库，不覆盖内置的上游 Go 二进制、系统组件或后续新增的公告。

若出现新公告，检查受影响的依赖路径、启用特性、数据来源和运行平台。修复后重新运行审计、安装与转发测试。网络异常或报告缺失时先排查并复跑，勿通过忽略告警、降级或强制更新来跳过评估。

官方资料：[RustSec 公告库](https://rustsec.org/)、[cargo-audit 0.23.0](https://github.com/rustsec/rustsec/releases/tag/cargo-audit%2Fv0.23.0)、[npm audit](https://docs.npmjs.com/cli/v11/commands/npm-audit/)。

## 2026-12-23 初次扫描记录（整改前）

使用官方 cargo-audit 0.23.0 Linux x64 发行包（核对 GitHub 发布资产的 SHA-256），数据库提交 `6c06395c4661f1b5e775137d274fe4a5b7bab578`，包含 1,689 条公告。

- 根锁文件 262 个依赖：6 项漏洞版本命中，均为 `zip 2.6.1`。
  - [0548](https://rustsec.org/advisories/RUSTSEC-2026-0548.html)：流式解压名称不一致。
  - [0545](https://rustsec.org/advisories/RUSTSEC-2026-0545.html)：AES 解密认证检查。
  - [0429](https://rustsec.org/advisories/RUSTSEC-2026-0429.html)、[0369](https://rustsec.org/advisories/RUSTSEC-2026-0369.html)、[0368](https://rustsec.org/advisories/RUSTSEC-2026-0368.html)、[0367](https://rustsec.org/advisories/RUSTSEC-2026-0367.html)：自动解压的符号链接、文件权限和异常大小问题。
  - 当时的下载实现只启用 deflate，不使用 AES 或库的自动文件解压 API；通过索引读取内容到受限内存、校验并由管理器写入固定文件名。上述路径未在当前调用中触达，但严格扫描仍报告失败，首选升级至兼容且修复上述公告的版本（至少 9.0.5），升级后重跑扫描、安装与实际转发测试。
- 桌面锁文件 433 个依赖：0 项漏洞，3 项停止维护警告（`zbus_names 4.3.5`、`zvariant 5.15.1`、`zvariant_derive 5.15.1`）。警告不是已知可触达漏洞；应随上游桌面依赖升级跟踪。
- npm 完整扫描：Web 73 个锁定依赖、桌面构建 12 个锁定依赖，两次均报告 0 项漏洞，退出码为 0。

这是特定日期和整改前锁文件的扫描结果，不是未来所有版本的安全保证。

### 同日修复与复测

将根依赖精确升级至官方稳定版 `zip = 9.0.5`，仍关闭默认功能、只启用 deflate。保持固定名称、内存读取和独立写入逻辑不变；未调用 ZIP 自动解压接口。锁文件改动仅涉及该依赖及其必要的传递依赖。

- 版本管理专项测试：12 项通过，无失败（另有 2 项按环境条件默认跳过）。
- 单独运行真实官方 v0.72.1 Linux x64 与 Windows ARM64 归档回归，通过 SHA-256、二进制架构及许可证检查，1 项通过。
- 同一 RustSec 公告库快照重新扫描：根锁文件 261 个依赖、0 项漏洞、退出码 0；桌面锁文件 433 个依赖、0 项漏洞、退出码 0、上述 3 项停止维护警告仍存在。
- 这只证明该锁文件与当次数据库扫描结果及本地归档回归，不能替代 Windows/Linux 本机安装与完整发行验证。
