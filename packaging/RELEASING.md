# 发行与升级验收

v1.0.7 的 [PR #8](https://github.com/Xinghe-0203/FrpPilot/pull/8) 合并后，GitHub Actions 从 [`88364b4`](https://github.com/Xinghe-0203/FrpPilot/commit/88364b4f2d31521ea317226cb605452ed08ae250) 生成完整包。下表列出可复核的实际运行。

| 环节 | v1.0.7 记录 |
| --- | --- |
| 原生资格检查 | [Windows、Linux 各两架构和候选包](https://github.com/Xinghe-0203/FrpPilot/actions/runs/53203688716) |
| 依赖审计 | [两个 Rust 锁文件与四组 npm 检查](https://github.com/Xinghe-0203/FrpPilot/actions/runs/53203688258) |
| 预发行 | [校验来源和上传附件](https://github.com/Xinghe-0203/FrpPilot/actions/runs/53205860736) |
| 转为正式版 | [v1.0.7 正式发行页](https://github.com/Xinghe-0203/FrpPilot/releases/tag/v1.0.7)，维护者确认后将同一组附件标记为正式版和 Latest |
| 发布后升级 | [v1.0.6 → v1.0.7 四平台验证](https://github.com/Xinghe-0203/FrpPilot/actions/runs/53206384039) |

## 1. 准备新版本

- 核对根目录和 `desktop/` 的 Cargo 清单与锁文件、`web/` 和 `desktop/` 的 npm 清单与锁文件、`desktop/tauri.conf.json`、`packaging/fnos/fpk/manifest`。版本一致性由 [prepare.py](prepare.py) 检查。该脚本还会复制已编译的管理器到桌面二进制目录。
- 核查[官方 FRP 归档](../docs/bundled-frp.md)、许可证、[更新日志](../CHANGELOG.md)、发行工作流版本默认值和 [release_candidate.py](release_candidate.py) 中的发行说明。更新支持范围与旧版迁移提示，保留尚未完成的实机验收说明。
- 复核 [Windows 升级测试](../tests/windows_upgrade.ps1) 和[公开版升级工作流](../.github/workflows/verify-upgrade.yml) 的旧版基线。v1.0.7 使用固定的 v1.0.6 包名与摘要。若要验证新的升级起点，需要同步更新引用、校验值、测试断言和显示名称。

## 2. 合并并生成候选包

提交 PR，通过检查后合并。记下当前 main 的完整提交 SHA。等待该提交由 `push` 触发的 [Native qualification](../.github/workflows/build.yml) 与 [Dependency security audit](../.github/workflows/security-audit.yml) 同时成功。PR、手动构建、其他分支、标签或 fork 的产物无法满足发行工作流的来源要求。

原生检查按宿主平台生成四组 `qualified-{platform}-{arch}`。main 的 `qualified-candidate` 作业还会确认同提交的独立审计结果，汇总原始文件并计算 SHA-256。只接受以下七个应用附件，具体名单以 [qualification_manifest.py](qualification_manifest.py) 为准。

| 平台 | 文件 |
| --- | --- |
| Windows x64 | `FRP-Pilot-windows-x64.exe`、`FRP-Pilot-Repair.exe` |
| Windows ARM64 | `FRP-Pilot-windows-arm64.exe` |
| Linux x64 | `FRP-Pilot-linux-x64.deb`、`FRP-Pilot-web-linux-x64.tar.gz` |
| Linux ARM64 | `FRP-Pilot-linux-arm64.deb`、`FRP-Pilot-web-linux-arm64.tar.gz` |

六个产品包均内置对应平台的官方 FRP 核心。修复工具单独提供。保留旧客户端识别的文件名和 `SHA256SUMS` 格式。飞牛 FPK 单独构建，仍需签名、真机网关及权限验收，不能将未签名包加入正式附件。

## 3. 上传并复核预发行

在 `Xinghe-0203/FrpPilot` 的 Actions 中，选择 [Publish qualified prerelease](../.github/workflows/release.yml)，在 main 填入 `expected_sha`（当前 main 的 40 位小写 SHA）与 `version`（不带 v 的新版本号）。此工作流只能发布预发行。旧的标签触发路径和 `publish_release: true` 入口仍被明确拦截，请勿手动预建标签。

1. 只读作业下载四组原生构建和 `qualified-candidate-{run_id}-{attempt}`，核验归档摘要、文件名单、提交、运行编号、重试序号、校验清单与原始字节。
2. 发布作业持有写入权限，重新检查 main、先决工作流和交接文件的摘要。它创建新标签和预发行草稿，上传七个应用附件及 `SHA256SUMS`、`candidate-manifest.json`、`release-provenance.json`，再下载复核。成功后设为 `prerelease: true`、`make_latest: false`。
3. 如果已有标签、草稿、发行记录，或 main 在执行期间发生变化，检查工作流停在哪一步。失败后可能已有标签或草稿，脚本不会自动恢复、覆盖或删除。调查原因后再决定下一步，已公开的错误包应以新版本修复。
4. 在独立目录下载同一标签下的全部十个附件。逐项核对 GitHub 附件摘要和大小、七个应用文件的清单摘要、标签指向的提交、候选清单的运行编号与来源记录。保留 `SHA256SUMS` **文件本身**的 SHA-256，供发布后验证使用。

## 4. 正式标记和发布后验证

维护者单独决定是否将已复核的预发行转为正式版并设为 Latest。只调整发布状态、标题和说明，不替换文件或移动标签。保留升级步骤、转发中断提示及实机验收限制。来源文件中的 `prerelease: true` 记录最初上传阶段。当前状态以 GitHub 的发行元数据为准。

发布后确认 [Latest 接口](https://api.github.com/repos/Xinghe-0203/FrpPilot/releases/latest) 返回目标标签、`draft: false` 和 `prerelease: false`。核对附件 ID、大小和摘要与转正式前一致。以下命令只读取发布状态。

```sh
gh api repos/Xinghe-0203/FrpPilot/releases/latest --jq '{tag_name, draft, prerelease, assets: [.assets[] | {id, name, size, digest}]}'
```

在 main 的 [Verify published upgrade from v1.0.6](../.github/workflows/verify-upgrade.yml) 中提交 `manifest_sha256`。输入上一步记录的清单文件摘要，使用 64 位十六进制字符串，无 `sha256:` 前缀。目标版本读取自当前 main 的 `desktop/tauri.conf.json`，触发前核对它与 Latest 一致。

四台 GitHub 托管测试机运行旧版的更新检查和真实下载，按平台对照正式包。Windows 检查覆盖安装、启动器和用户数据标记，Linux 检查桌面 DEB、Web 包、systemd 服务与状态保留。v1.0.6 先保存再运行安装包。v1.0.7 新增的安装交接需要在后续升级时另行验证系统授权和重启体验。

## 验收边界

Windows x64 和 ARM64 已能在隔离测试中按需运行计划任务，验证非交互 Session 0、实际转发及桌面接管。**两架构独立断电后、无人登录前的实际转发仍未完成验收。** 在引入自动正式发行路径前，按[冷启动验收流程](../docs/windows-cold-boot.md)对每个精确提交及安装包摘要收集独立控制的断电、外部转发、登录后认证接管与清理证据，私下保存并核验签名。不得用任务登记、截图或模拟测试代替。

[功能验收矩阵](../docs/verification.md) · [安装与升级](../docs/install.md) · [依赖审计](../docs/dependency-audit.md) · [GitHub 构建产物](https://docs.github.com/en/rest/actions/artifacts) · [GitHub 发行记录](https://docs.github.com/en/rest/releases/releases)
