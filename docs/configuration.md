# 配置与内核管理

## 服务器准备

在你控制的服务器下载安装 [官方 frps](https://github.com/fatedier/frp/releases)。服务端配置示例：

```toml
bindPort = 7000
auth.token = "替换为足够随机的令牌"
transport.tls.force = true
```

用 `frps verify -c frps.toml` 校验后，通过 `frps -c frps.toml` 启动。正式服务器使用可信证书与最小权限的服务账号。允许连接的代理端口、系统防火墙、VPS 安全组均需配置。不要用示例 Token。

## 创建一份客户端配置

配置是完整 TOML，存储独立的名字、启用状态、自动启动开关及 frpc 版本。启用并不等同于正在运行；自动启动表示管理器启动时尝试启动该配置，不等同于系统开机/登录启动管理器。首次启动前确认本地服务已启动、服务器可达、服务器版本兼容并检查 Token。保存后使用启动按钮；正在运行的配置须先停止后才能保存修改，再重新启动应用新设置。

`frpc verify -c` 执行严格校验；配置有效不代表业务端口连通。远程实际访问仍须验证。

## 代理类型

| 类型 | 用途与条件 |
|---|---|
| TCP | 通用 TCP 服务，frps 监听相应 remotePort |
| UDP | UDP 业务，防火墙需放行 UDP |
| HTTP | 域名路由，frps 必须设置 vhostHTTPPort |
| HTTPS | HTTPS 域名路由，frps 配置 vhostHTTPSPort；证书由应用正确处理 |
| STCP | 不直接暴露代理端口，需访问端 frpc visitor 和共享密钥 |
| SUDP | 类似 STCP，用于 UDP |
| XTCP | P2P 打洞，取决于 NAT；不保证可连 |
| TCPMUX | 服务端配置 TCPMUX HTTP CONNECT 监听端口 |

HTTP 配置示例（服务器启用 vhostHTTPPort，域名已解析到服务器）：

```toml
[[proxies]]
name = "website"
type = "http"
localIP = "127.0.0.1"
localPort = 8080
customDomains = ["web.example.com"]
```

详细参数：[客户端配置](https://gofrp.org/zh-cn/docs/reference/client-configures/)、[代理配置](https://gofrp.org/zh-cn/docs/reference/proxy/)、[访问者配置](https://gofrp.org/zh-cn/docs/reference/visitor/)。

### 已实际验证的协议

Linux x64 云端 debug 构建使用官方 SHA-256 固定的 frps/frpc 0.72.1，在仅回环网络完成实际 TCP 回显、UDP 二进制回显、HTTP vhost 精确 Host 与路径响应（错误 Host 不转发）、STCP 独立客户端访问者的双向 TCP 数据，以及停止并删除配置后转发不可用的清理验证。以上测试均使用真实官方内核，其中 UDP、HTTP、STCP 测试配置启用了 frpc/frps TLS 及代理/访问者压缩、加密选项；不代表已独立测量加密强度或压缩率。

协议回归命令（Linux 示例，官方归档可省略并由脚本下载，仍然验证固定 SHA-256）：

```sh
python3 tests/protocol_e2e.py --pilot target/debug/frp-pilot --archive /path/to/frp_0.72.1_linux_amd64.tar.gz
```

HTTPS vhost、SUDP、TCPMUX、XTCP/P2P 穿透及真实 NAT 网络环境尚未由这项测试验证；配置选项存在不等同于原生平台或复杂网络的生产验收。

## 传输与安全

- `transport.tls.enable = true` 加密 frpc/frps 间链路（官方较新版本默认启用）；默认不等于验证服务器身份。frpc 0.72.0+ 可设置 `transport.tls.useSystemCa = true`，要求服务端配置系统信任的证书，并核对域名。
- `transport.useEncryption` 写在 `[[proxies]]` 内，提供代理级加密；普通代理已有全局 TLS 时通常不必重复加密。XTCP 直连是特例。
- `transport.useCompression` 写在代理中，压缩可节省一些可压缩内容的带宽，但增加 CPU 开销。图片、视频、ZIP 等已压缩数据收益通常有限。
- `transport.bandwidthLimit = "1MB"` 及 `transport.bandwidthLimitMode` 可根据官方文档设定代理带宽限制，实际性能需测量。
- 全局连接协议可选择 tcp、kcp、quic、websocket、wss，但 frps 与网络须支持相应协议；改变传输前先确认兼容性。

[官方 TLS](https://gofrp.org/zh-cn/docs/features/common/network/network-tls/) · [通信安全与优化](https://gofrp.org/zh-cn/docs/features/common/network/network/)。

管理模式特意限制可能读取宿主文件、产生额外管理监听器或执行非受控流程的配置，例如 includes、环境模板、插件、外部凭据文件、外部证书文件和 frpc 自建管理 Web 服务。不要为了导入成功而关闭安全校验。若业务必须使用官方外部证书路径或插件，请使用独立受控 frpc，不要把高权限管理服务当任意 FRP 配置执行器。

## 断线恢复与登录失败

默认 `loginFailExit = true`：第一次连接服务器认证/登录失败时结束当前 frpc 进程。若希望服务器晚启动或短暂网络故障时继续尝试，可以在配置中显式设置 `loginFailExit = false`。FRP 自己负责带退避的首次登录重试；管理器限制初次登录重试次数（最多 30 次），检测明确的 Token/OIDC 认证拒绝时停止，而不是不停重启错误配置。已成功连接后的网络断线恢复仍由官方 frpc 实现，正常恢复不会创建另一个子进程。

界面区分进程状态、登录连接或重新连接状态，以及代理实际注册。连接中断时仍可检查本地 frpc Admin 状态和日志。收不到状态不是已连接，真实内网服务还应通过远端请求单独检查。参考 [官方客户端配置](https://gofrp.org/zh-cn/docs/reference/client-configures/)。

## 安装与切换内核

版本页从 fatedier/frp 的官方 GitHub 正式发行版检索版本，根据操作系统和处理器选择官方包，校验 SHA-256 后安装。不使用未知镜像，不执行下载脚本，不把任意 URL 作为内核来源。下载失败检查 GitHub 连通性和错误日志，当前内核保留。

1. 首次运行可能尝试后台下载最新正式内核，但不会凭空创建或启动穿透配置。
2. 选择安装明确的版本，如 `0.72.1`。具体版本以 [官方 Releases](https://github.com/fatedier/frp/releases) 为准。
3. 推荐生产连接固定到已验证的明确版本；选择 latest 时首次启动会解析至当前已安装稳定版本，并将该配置固定为解析后的具体版本。不会替换已经运行的 frpc 进程。
4. 先停止业务、切换配置中的版本、校验并启动；若失败，重新使用原版本和原配置、启动后测试实际业务连通。
5. 清理旧版本之前，确保无配置引用和运行进程正在使用它。

不要把“frpc 最新”误认为“管理器已更新”。管理器的程序升级和 FRP 内核切换是不同操作。官方 [版本兼容说明](https://github.com/fatedier/frp/releases) 推荐混合版本部署先升级服务器。

## 配置导入、导出与备份

在连接编辑器可导入、导出单份 TOML，导入会替换当前编辑内容；保存前先检查未知字段、令牌、域名、端口和内核版本。原始 TOML 可能含明文认证凭据，务必仅保存在可信设备。

设置中的配置备份使用版本化 JSON：

- **完整配置备份**保存所有 ProfileInput（配置名称、启用/自动启动状态、指定内核版本及 TOML）；其中可能有**明文 Token、密钥和代理密码**。请保存在私人加密目录，切勿直接分享或提交到 Git。
- **脱敏模板**只保留已知代理类型、端口及部分加密/压缩和协议选项，替换全部原始名称、服务器地址等自定义字符串，并移除原始认证和其他自定义信息。端口仍可体现你的拓扑。它不是完整备份，原始连接地址和密钥不可恢复。
- **导入预览**首先校验 JSON 格式、版本、配置及容量，不写入磁盘。重复名称可选择拒绝整个导入、为冲突项生成新名称或跳过冲突项。预览与实际导入之间如果配置发生变化，实际导入会重新校验。
- 真正导入使用单次原子事务，不顺序写入部分内容。所有恢复配置生成新 ID，默认禁用且关闭自动启动，不会覆盖现有配置或自动对外连通。恢复后需检查地址/凭据、安装匹配的官方 frpc 版本并手动启用和验证。
- 配置备份不包含程序安装包、下载的 frpc、管理员密码数据库、会话、临时管理监听器、frps 监控认证和运行状态。完整灾难恢复仍应关闭管理器并备份整个私有数据目录。
