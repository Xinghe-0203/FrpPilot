# 飞牛 fnOS 开发包

**v1.0.7 正式版不提供 FPK。** 本目录用于隔离环境的打包和验证。现有 [Linux 环境测试](../../docs/cloud-qualification-v1.0.5.md#飞牛验收边界)覆盖了部分生命周期脚本，fnOS 应用中心、统一网关、签名和 NAS 真机升级仍需验证。需要部署 Linux Web 服务时，请参阅[独立服务指南](../linux/README.md)。

## 运行与访问

- [应用清单](fpk/manifest)指定最低版本为 fnOS 1.2.0401。包使用非 root 应用账户，数据和核心保存在 `$TRIM_PKGVAR/pilot`。管理器通过 `$TRIM_APPDEST/app.sock` 提供服务，不开放管理用 TCP 端口。
- 网关前缀为 `/app/frppilot`，应用入口为 `/app/frppilot/`。保留入口末尾的斜杠，确保前端静态文件和 API 相对路径在应用前缀下解析。实际网关进程身份和连接权限尚待真机核验，套接字只允许属主访问。
- 使用 HTTPS 网关。应用保留自己的登录校验，安全 Cookie 的作用路径为 `/app/frppilot/`。首次登录时，由获授权的管理员在私密环境读取 `$TRIM_PKGVAR/pilot/initial-admin-password.txt` 并在登录后修改密码。不要通过日志或请求头传递密码。

## 隔离构建

在对应架构的 Linux 环境中，先[构建含官方归档的管理器](../../docs/bundled-frp.md)，确认实际版本与项目版本一致，并将已核验的官方 `fnpack` 放入 PATH。以下命令在仓库根目录运行，使用 Python 3.11 或更新版本读取版本号。

```sh
version="$(python3 -c 'import tomllib; print(tomllib.load(open("Cargo.toml","rb"))["package"]["version"])')"
packaging/fnos/build.sh target/release/frp-pilot x86 "$version" artifacts/fnos-test
```

x86_64 使用 `x86`，AArch64 使用 `arm`。目标目录中不能已存在同名包。脚本检查 ELF 架构，随包加入上游许可证，调用打包工具后核对归档结构、清单、程序摘要、账户权限、生命周期脚本及网关配置。输出文件名以 `-unsigned.fpk` 结尾，另附 SHA-256 清单。

[手动工作流](../../.github/workflows/fnos-test-package.yml)固定 fnpack 1.3.4。下表是此前通过官方 HTTPS 下载观察到的摘要。更新工具版本时需独立核对下载来源与摘要，不能用这些值代替厂商签名。

| 下载后缀 | SHA-256 |
| --- | --- |
| `linux-amd64` | `f1c8579c161b4dea79cbe193343a32a52b238a77312c73ade7672880408a0269` |
| `linux-arm`（ELF64 AArch64） | `443a8020576e415f753f1e9ef672ab168b00c9de8530f50d25fd8707797190ce` |

在公开仓库中工作流只记录测试结果和校验值。只有私有仓库会保留未签名测试附件。正式分发前需完成签名，并在隔离 NAS 上验证安装、登录、网关访问、权限、重启后转发、升级保留状态、失败回滚及卸载。

[飞牛开发者中心](https://developer.fnnas.com/) · [fnpack 文档](https://developer.fnnas.com/docs/cli/fnpack/) · [开发模板](https://github.com/FNOSP/fnos-developer-skill)
