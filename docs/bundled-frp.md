# 内置官方 FRP 核心

候选 Windows x64/ARM64、Linux x64/ARM64 桌面、Linux Web 及未正式验收的 fnOS 构建内置随版本锁定的官方稳定 FRP v0.72.1（构建时确认的最新稳定版），而不是每次启动访问 GitHub API。官方归档经 SHA-256 验证后嵌入管理后台，通过原有内核安装事务仅安装原生 frpc 和许可证。内置归档含上游 frps，但本应用不会安装/启动该服务端。首次安装仅在不存在有效已装核心的情形处理，不自动替换现有版本或配置。遇到损坏缓存时按原版本管理流程排查，不自动覆盖未知内容。

在线检查仍使用官方发行 API，不能由内置版本断言当前线上最新；HTTP 403/429 限流不影响已安装或本地内置核心的使用。后续新稳定版经维护者审查更新全部架构固定摘要和原生测试后随新候选发行，用户也可在线选择其他官方版本。WebView2、Linux 图形依赖及业务连接仍需要各自的系统条件。

## 上游来源与校验

- [官方 v0.72.1 发行](https://github.com/fatedier/frp/releases/tag/v0.72.1) / [官方资产及 SHA-256](https://github.com/fatedier/frp/releases/expanded_assets/v0.72.1)
- [官方源码](https://github.com/fatedier/frp/tree/v0.72.1) / [Apache-2.0 许可证](https://github.com/fatedier/frp/blob/v0.72.1/LICENSE)，副本 [FRP-LICENSE.txt](../licenses/FRP-LICENSE.txt) 随包分发；FRP Pilot 源码为 MIT。

| 上游归档 | SHA-256 |
|---|---|
| `frp_0.72.1_windows_amd64.zip` | `a84999c49c57a6a984b294b569b4432529a526d3772e213da21eb8a2802f4e25` |
| `frp_0.72.1_windows_arm64.zip` | `3f32faa3c893a044372fd028f4fd52458d5b048337692d92bad812525e41a758` |
| `frp_0.72.1_linux_amd64.tar.gz` | `2cd1ea94ad059d457d52a74a5346fa7807ed196187405e834f5547df20ee4394` |
| `frp_0.72.1_linux_arm64.tar.gz` | `3e871c34999cc25a20078fe3ccd3e58c6bdd339abe7a07320c5431cb08f0ce2d` |

<details>
<summary>开发与验证</summary>

先准备本机架构官方归档（路径必须是尚不存在的独立目录），脚本校验原始 archive digest 及实际 frps/frpc 版本。Linux 示例，在仓库根目录：

```sh
python3 tests/prepare_ci_fixture.py "$PWD/.verified-frp-fixture"
export FRP_PILOT_BUNDLED_ARCHIVE="$(find "$PWD/.verified-frp-fixture" -maxdepth 1 -type f -name "*.tar.gz")"
cargo test --locked --all-targets --features bundled-frp
cargo build --locked --release --features bundled-frp
python3 tests/first_launch_e2e.py --pilot target/release/frp-pilot --archive "$FRP_PILOT_BUNDLED_ARCHIVE"
```

Windows 原生 PowerShell 示例：

```powershell
python tests/prepare_ci_fixture.py "$PWD/.verified-frp-fixture"
$env:FRP_PILOT_BUNDLED_ARCHIVE = (Get-ChildItem -LiteralPath "$PWD/.verified-frp-fixture" -Filter '*.zip').FullName
cargo test --locked --all-targets --features bundled-frp
cargo build --locked --release --features bundled-frp
python tests/first_launch_e2e.py --pilot target/release/frp-pilot.exe --archive $env:FRP_PILOT_BUNDLED_ARCHIVE
```

在线功能另设受信任 main 构建的独立 `tests/online_core_e2e.py` 验收：明确联网获取官方版本列表，真实下载未内置的稳定版 v0.71.1、解析署名上游校验来源并验证已安装二进制，再安装官方实际 latest、确认版本共存和删除。该步骤不替代离线测试。

本地无 feature 开发构建不等于有内置核心的候选发行包。四架构原生资格 CI、离线启动/实际回环转发、官方归档校验和产品安装包一致性必须重新通过。依赖安全工作流检查 Rust/npm 锁文件；不等于对上游 Go frpc 进行完整安全审计。

</details>
