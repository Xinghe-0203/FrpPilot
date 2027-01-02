# Linux Web 服务部署与维护

此包适用于没有图形桌面的 Linux 服务器。浏览器提供管理界面，`frp-pilot` 在服务器上启动并管理 frpc。服务以安装它的普通用户身份运行。桌面 DEB 和 Web 包各自存储数据，不能共用同一数据目录，也不要让两套实例同时启动相同代理。

## 下载和检查

从 [正式发行页](https://github.com/Xinghe-0203/FrpPilot/releases/latest) 下载匹配架构的 Web 归档和同版本 `SHA256SUMS`。运行 `uname -m`，`x86_64` 选 `x64`，`aarch64` 选 `arm64`。v1.0.7 内置官方 frpc v0.72.1，首次启动可离线校验并安装核心。随包提供 `FRP-LICENSE.txt`，安装的核心目录保留上游许可。

将两个文件放进一个空目录。以下命令以 x64 为例，ARM64 请将包名中的 `x64` 换为 `arm64`。已解压的用户可直接从下一节开始。

```sh
package=FRP-Pilot-web-linux-x64.tar.gz
awk -v name="$package" '$2 == name' SHA256SUMS | sha256sum --check - &&
  mkdir -m 700 frp-pilot-web &&
  tar -xzf "$package" -C frp-pilot-web &&
  cd frp-pilot-web
```

只有看到对应文件校验成功、解压完成后才继续。请保留当前目录中的 `uninstall-web.sh`。如果已经安装过，按下方的「原地升级」操作。

## 首次安装

1. 以将来运行服务的普通用户登录主机。随包脚本要求 systemd 用户管理器可用，并需要 `flock`（util-linux）。不要用 `sudo` 运行安装或卸载脚本。
2. 在包含安装脚本的目录执行以下检查、安装并启用服务。若只希望本次启动，用 `systemctl --user start frp-pilot.service` 代替最后一行。

```sh
command -v flock &&
  systemctl --user show-environment >/dev/null &&
  ./install-web.sh &&
  systemctl --user enable --now frp-pilot.service
```

3. 等待服务就绪后检查状态。默认管理端口是本机回环地址的 8765。

```sh
systemctl --user status frp-pilot.service --no-pager
curl -fsS http://127.0.0.1:8765/api/v1/health
```

健康接口只反映管理服务。登录后请在「连接与隧道」核对客户端登录、代理注册，再从实际使用端访问映射服务。希望重启后恢复的连接需同时打开「启用配置」和「服务启动时自动运行」。

## 登录与安全访问

在服务器本机访问 [http://127.0.0.1:8765](http://127.0.0.1:8765)。远程使用时，在**自己的电脑**上打开 SSH 隧道，将 `user@host` 换成服务器登录名和地址。SSH 端口非默认时增加 `-p 端口号`。

```sh
ssh -N -o ExitOnForwardFailure=yes -L 127.0.0.1:18765:127.0.0.1:8765 user@host
```

保持 SSH 窗口打开，在自己电脑上访问 [http://127.0.0.1:18765](http://127.0.0.1:18765)。关闭隧道不会停止服务器上的 systemd 服务。不要将管理端口直接暴露到公网。

**首次密码**由服务在首次初始化状态目录时生成。请在服务器的私密终端用运行服务的账户读取，不要粘贴到工单或聊天中。

```sh
cat "${XDG_STATE_HOME:-$HOME/.local/state}/frp-pilot/initial-admin-password.txt"
```

登录后在「设置 / 关于 → 安全」修改管理员密码，旧会话会失效，程序会尝试清理初始密码文件。已修改密码、已有状态目录或首次设置了 `FRP_PILOT_PASSWORD` 时可能没有该文件。先检查实际服务账户及状态目录，不要删除已有数据来重新生成密码。

## 自启与恢复

`enable --now` 会启动当前服务，并在该账户的 systemd 用户管理器启动时自动运行。若要求开机后无人登录也能工作，由管理员为该账户启用 lingering。下面的 `pilotuser` 需替换为实际服务账户。

```sh
sudo loginctl enable-linger pilotuser
loginctl show-user pilotuser -p Linger
```

确认输出为 `Linger=yes`，再以服务账户执行 `systemctl --user is-enabled frp-pilot.service` 确认已启用。lingering 影响该账户的全部用户服务。需要验证无人值守转发时，在可中断的维护时段进行冷启动，在服务账户登录前从另一台设备实测。

服务单元配置为异常退出 5 秒后尝试重启，仍受 systemd 启动频率限制。手动停服或管理器正常退出时不自动重启。进程重启会中断当前会话，之后只恢复允许自动启动的连接。

## 日常命令与路径

| 目的 | 以安装用户运行 |
| --- | --- |
| 查看最近 100 条服务日志 | `journalctl --user -u frp-pilot.service -n 100 --no-pager` |
| 查看服务状态和退出结果 | `systemctl --user show frp-pilot.service -p ActiveState -p SubState -p Result -p ExecMainStatus` |
| 停止服务，保留自启登记 | `systemctl --user stop frp-pilot.service` |
| 启动已安装服务 | `systemctl --user start frp-pilot.service` |
| 取消自启，当前服务继续运行 | `systemctl --user disable frp-pilot.service` |

| 内容 | 位置 |
| --- | --- |
| 可执行文件 | `~/.local/bin/frp-pilot` |
| systemd 用户单元 | `~/.config/systemd/user/frp-pilot.service` |
| 服务状态与配置 | `%S/frp-pilot`，通常为 `~/.local/state/frp-pilot`。自定义 XDG 环境时以用户管理器的状态目录为准 |

不要直接改写受脚本管理的单元文件。自定义参数可通过 `systemctl --user edit frp-pilot.service` 创建覆盖配置。调整端口、路径或安全选项后，请同步修改访问方式和检查命令。

## 原地升级

升级会中断该实例管理的所有转发。先在「设置 / 关于 → 备份与更新」导出完整私有备份，另行记下核心版本与监控设置。需要保存全部本地状态时，在服务停止后再私密备份完整状态目录。配置备份可能包含明文凭据。

使用原安装账户，在**校验并解压后的新版目录**操作。保留旧版安装包直到升级后验证完毕。

```sh
systemctl --user stop frp-pilot.service
```

确认服务已停止，并完成所需的离线备份后继续。

```sh
./install-web.sh &&
  systemctl --user start frp-pilot.service &&
  systemctl --user status frp-pilot.service --no-pager
```

重新登录，检查「关于」中的版本、连接与代理状态，并验证实际转发。原来未启用自启时，`start` 只启动本次服务。若希望继续保持停止状态，仅运行安装脚本即可。升级保留原状态目录，正常情况下无需再次导入备份。

## 卸载和失败处理

在归档的解压目录中以原安装用户执行 `./uninstall-web.sh`。脚本先禁用服务并等待停服，再移除程序和单元，**保留状态目录**。自定义的单元覆盖配置和账户 lingering 请另行核对。不要为卸载本应用而随意关闭其他用户服务依赖的 lingering。

| 提示或现象 | 处理方法 |
| --- | --- |
| `No active systemd user manager` | 确认使用原服务账户直接登录，检查 `systemctl --user status`。缺少用户管理器的系统可使用下方独立运行方式。 |
| `Stop existing service` | 确认服务已停止并等待关停完成。运行中的服务会阻止替换。 |
| `not recognized` 或 `refusing replacement` | 核对受管文件路径、是否为符号链接及原始单元的启动命令。不要直接删除或覆盖同名文件。 |
| `Rollback not fully confirmed` | 保留报错中列出的暂存目录，核查程序、服务单元、启用状态和日志后再恢复。 |
| 服务运行但没有代理 | 检查启用状态、自动运行选择、核心版本与登录结果，查看「运行日志 → 启动与诊断」。 |

安装时若文件替换或服务单元重载失败，脚本会尝试恢复此前的程序和单元。卸载失败时也会尝试恢复原文件及登记。回滚不会自动重启服务，确认文件和状态后再决定是否启动。

## 无 systemd 环境

可以使用解压出的程序前台运行。示例在单独的私有目录中保存状态，使用默认端口 8877。不要在已由 systemd 管理的目录上启动第二个实例。

```sh
./frp-pilot --bind 127.0.0.1:8877 --data-dir "$HOME/.local/state/frp-pilot-standalone"
```

若使用其他服务管理器，请配置相同的程序路径、数据目录、运行账户与关闭流程。独立运行时初始密码文件也位于指定的数据目录。远程隧道需将目标端口改为 8877。

[安装与备份指南](https://github.com/Xinghe-0203/FrpPilot/blob/main/docs/install.md) · [systemd.exec](https://www.freedesktop.org/software/systemd/man/latest/systemd.exec.html) · [systemd.service](https://www.freedesktop.org/software/systemd/man/latest/systemd.service.html)
