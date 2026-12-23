# 安装与部署

## Windows 与 Linux 桌面

下载与你的系统/处理器匹配的正式安装包及 SHA-256 校验清单。Windows 使用系统 WebView2，Linux 桌面需要对应版本的 WebKitGTK。正式发行附件只在成功构建和测试后提供；源码构建产物或候选版不等同于生产发行。

打开客户端后先完成初次登录/初始化，等待官方内核下载或在版本页指定版本，再新建连接。关闭桌面程序及退出后检查连接是否符合所选运行方式；不要将单纯的配置自动启动解释成系统开机运行。在真正的 Windows、Linux 环境测试登录自启、重启及卸载后进程清理。

Windows 校验文件用 PowerShell：

```powershell
Get-FileHash .\下载文件名 -Algorithm SHA256
```

Linux：

```sh
sha256sum 下载文件名
```

将值与同一正式版本的发布校验清单逐字符比较。安装包签名/证书状态和发布测试证明应在 Release 中如实标注。

## Linux Web

在受控 Linux 主机通过普通专用账号运行编译好的 `frp-pilot`，显式指定该账号拥有的私有数据目录：

```sh
./frp-pilot --bind 127.0.0.1:8787 --data-dir /absolute/private/frp-pilot
```

浏览器访问本机 `http://127.0.0.1:8787`。未设置初始密码时，首次创建的随机管理员密码保存在数据目录的 `initial-admin-password.txt`，登录后应通过设置修改密码，成功后该临时明文文件被移除。自动化首次部署也可用私密的 `FRP_PILOT_PASSWORD` 环境变量初始化密码（至少 12 字节；已有密码不会被此变量覆盖），避免把密码写入公开脚本。若通过 HTTPS 反代访问，启用 `--secure-cookie` 并保留浏览器请求的 Host，不要自行添加任意跨域授权。远程管理优先通过 SSH 隧道访问本机端口，或者配置受保护的 HTTPS 反向代理。绑定非回环地址必须显式授权（`--allow-remote`），不建议直接公网开放明文管理端口。发行包提供 Linux 用户级 systemd 服务。解压后以普通账号执行 `./install-web.sh`，再执行 `systemctl --user enable --now frp-pilot.service`；随包服务默认端口为 8765。通过 `systemctl --user status frp-pilot.service` 检查状态，使用 `journalctl --user -u frp-pilot.service` 查看日志。用户服务通常随用户登录启动，退出后可能停止；需要开机即运行的场景由管理员明确配置 lingering，而非默认提升权限。详细见[服务打包说明](../packaging/linux/README.md)。

## fnOS

飞牛安装使用独立 FPK 发行包，由包管理器负责启动/停止与 NAS 应用入口。安装前核对系统架构和真实 fnOS 验收记录。包模板要求 fnOS 1.2.0401+；通过统一网关 `/app/frppilot/` 访问，由非 root 应用账号和私有 Unix socket 提供服务，并保留自身认证；不能仅凭 NAS 网关请求的某个 Header 直接免认证。FPK 打包成功不证明实际 NAS 网关、重启、权限、网络和卸载均已通过。尚未完成实机验收时应明确标记，不建议用于正式 NAS。详细见[FPK 打包和验收](../packaging/fnos/README.md)及[飞牛开发者门户](https://developer.fnnas.com/)。

## 备份与升级

停止托管连接和管理器后，将整个私有数据目录备份到受控位置，包括配置及版本缓存；管理员凭据也可能包含在数据中，因此必须保持目录/备份访问权限。升级管理器前记录版本、保存备份并核对发布说明。验证新版本实际连接正常，再删除旧内核和备份。回退时停止新的管理器，使用已知兼容的旧程序及启动前备份；不得让两个管理器同时操作同一目录。

卸载前先停止连接、退出管理器和相关系统服务；明确是否保留本地配置。删除整个私有数据目录会丢失本地配置、缓存及凭据，请先备份。
