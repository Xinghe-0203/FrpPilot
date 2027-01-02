# FRP Pilot 文档

[返回项目](../README.md) · [下载正式版](https://github.com/Xinghe-0203/FrpPilot/releases/latest) · [更新日志](../CHANGELOG.md) · [v1.0.7 验收记录](verification.md#v107-正式版)

**第一次使用**　先[选择安装包](install.md#选择对应的平台包)，再[用本机网页验证一条隧道](configuration.md#本机跑通一条-tcp-隧道)。已有 frps 的用户可以直接填写服务器的控制地址、端口和认证信息。只想看本机网速时，无需填写 Dashboard。

## 按任务查找

| 我想做什么 | 操作指南 |
| --- | --- |
| 在电脑上运行 | [Windows 与 Linux 桌面](install.md#windows-与-linux-桌面) · [登录自启](install.md#登录后自动启动) · [Windows 登录前启动](install.md#windows-开机启动登录前) |
| 在 Linux 服务器上运行 | [安装 Web 服务](../packaging/linux/README.md#首次安装) · [获取首次密码与远程访问](../packaging/linux/README.md#登录与安全访问) · [无人登录时运行](../packaging/linux/README.md#自启与恢复) |
| 建立或修改连接 | [代理类型](configuration.md#代理类型) · [批量管理](configuration.md#多配置与批量管理) · [保存与重启](configuration.md#保存与重启) · [断网重连](configuration.md#断线恢复异常进程恢复与登录失败) |
| 查看流量与日志 | [本机网卡](monitoring.md#本地监控) · [FRPS Dashboard](monitoring.md#开启-frps-监控) · [关联监控源](monitoring.md#多服务器监控源与配置绑定) · [启动与诊断](monitoring.md#启动与诊断) |
| 迁移和升级 | [配置备份与导入](configuration.md#配置导入导出与备份) · [更新 FRP Pilot](install.md#检查和下载程序更新) · [切换 frpc 版本](configuration.md#安装与切换内核) · [Linux Web 原地升级](../packaging/linux/README.md#原地升级) |
| 核对安装来源 | [校验下载文件](install.md#校验下载文件) · [内置核心与许可证](bundled-frp.md) · [账户、凭据与管理权限](security.md) |

## 遇到问题

- [开机后没有连接，或显示任务已启用但未运行](troubleshooting.md#开机后没有连接)
- [客户端反复重试，或出现认证、核心及权限错误](troubleshooting.md#连接失败或反复重试)
- [已经登录 FRPS，外部仍无法访问](troubleshooting.md#已登录但业务不通)
- [本机网速正常，FRPS 或按连接统计没有数据](troubleshooting.md#监控没有数据)
- [Windows 残留任务阻止安装](install.md#windows-安装被残留开机任务阻止)
- [保存脱敏诊断并反馈问题](troubleshooting.md#保存诊断并反馈)

## 开发与验证

[本地开发](development.md) · [原生桌面与安装器](../desktop/README.md) · [浏览器测试](../web/tests/README.md) · [依赖审计](dependency-audit.md) · [构建与发布](../packaging/RELEASING.md)

[验收记录](verification.md)按版本列出测试证据和限制。Windows [冷启动验收方案](windows-cold-boot.md)供隔离测试环境使用。飞牛 [fnOS 开发包](../packaging/fnos/README.md)仍需签名和 NAS 真机验收，v1.0.7 未提供 FPK。
