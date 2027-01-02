# 内置官方 FRP 核心

[v1.0.7 正式发行版](https://github.com/Xinghe-0203/FrpPilot/releases/tag/v1.0.7) 的 Windows 桌面、Linux 桌面和 Linux Web 包均提供 x64 与 ARM64 版本，内置对应平台的官方 FRP **v0.72.1**。安装客户端无需另下这份归档。FRP Pilot 只安装 **frpc** 和许可证，**frps** 服务端需要单独部署。[在本机验证一条隧道](configuration.md#本机跑通一条-tcp-隧道)

## 选择合适的版本

- **第一次启动**　没有可用核心时，管理器可从内置归档离线安装。WebView2 和 Linux 图形库仍由操作系统提供。若启动参数包含 `--no-auto-download`，首次自动安装也会关闭。
- **升级 FRP Pilot**　已有的有效核心和配置会保留。若旧连接指定其他 frpc 版本，在「FRP 版本」检查该版本能否使用。安装新版管理器不会自动把连接切换到随包版本。
- **更新 frpc**　在「FRP 版本」从上游在线查询。内置版本固定，线上最新版本可能不同。GitHub 暂时限流时，已安装的有效核心与本地归档仍可使用。详见[切换内核](configuration.md#安装与切换内核)和[损坏恢复](configuration.md#损坏内核恢复)。

## 上游来源与校验

下表是编译时[固定的上游归档摘要](../src/bundled_pin.rs)。校验下载到的 **FRP Pilot 安装包**时，请使用[同一发行版的 SHA256SUMS](https://github.com/Xinghe-0203/FrpPilot/releases/download/v1.0.7/SHA256SUMS) 并按[校验步骤](install.md#校验下载文件)操作。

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

在仓库根目录先按[开发指南](development.md)生成 `web/dist`。以下脚本会下载本机架构对应的官方归档，校验整个归档、许可证和 frps、frpc 版本。请指定尚不存在的独立目录。再次执行时换用新目录或复用已校验的归档。

**Linux**

```sh
python3 tests/prepare_ci_fixture.py "$PWD/.verified-frp-fixture"
export FRP_PILOT_BUNDLED_ARCHIVE="$(find "$PWD/.verified-frp-fixture" -maxdepth 1 -type f -name "*.tar.gz")"
cargo test --locked --all-targets --features bundled-frp
cargo build --locked --release --features bundled-frp
python3 tests/first_launch_e2e.py --pilot target/release/frp-pilot --archive "$FRP_PILOT_BUNDLED_ARCHIVE"
```

**Windows PowerShell**

```powershell
python tests/prepare_ci_fixture.py "$PWD/.verified-frp-fixture"
$env:FRP_PILOT_BUNDLED_ARCHIVE = (Get-ChildItem -LiteralPath "$PWD/.verified-frp-fixture" -Filter '*.zip').FullName
cargo test --locked --all-targets --features bundled-frp
cargo build --locked --release --features bundled-frp
python tests/first_launch_e2e.py --pilot target/release/frp-pilot.exe --archive $env:FRP_PILOT_BUNDLED_ARCHIVE
```

[在线核心验收](../tests/online_core_e2e.py)在受信任的 main 构建中单独执行。它查询官方版本列表，下载未内置的 v0.71.1 并验证已安装文件，再安装当时的最新稳定版，检查版本共存和移除。

本地开发默认不嵌入归档，完整构建需启用 `bundled-frp`。更换内置版本时同步更新四组固定摘要和测试，重跑离线启动、回环转发及打包验证。[依赖审计](dependency-audit.md)检查 Rust 和 npm 锁文件，不覆盖上游 Go 客户端的全部依赖。

</details>
