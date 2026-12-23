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

## 传输与安全

- `transport.tls.enable = true` 加密 frpc/frps 间链路（官方较新版本默认启用）；默认不等于验证服务器身份。frpc 0.72.0+ 可设置 `transport.tls.useSystemCa = true`，要求服务端配置系统信任的证书，并核对域名。
- `transport.useEncryption` 写在 `[[proxies]]` 内，提供代理级加密；普通代理已有全局 TLS 时通常不必重复加密。XTCP 直连是特例。
- `transport.useCompression` 写在代理中，压缩可节省一些可压缩内容的带宽，但增加 CPU 开销。图片、视频、ZIP 等已压缩数据收益通常有限。
- `transport.bandwidthLimit = "1MB"` 及 `transport.bandwidthLimitMode` 可根据官方文档设定代理带宽限制，实际性能需测量。
- 全局连接协议可选择 tcp、kcp、quic、websocket、wss，但 frps 与网络须支持相应协议；改变传输前先确认兼容性。

[官方 TLS](https://gofrp.org/zh-cn/docs/features/common/network/network-tls/) · [通信安全与优化](https://gofrp.org/zh-cn/docs/features/common/network/network/)。

管理模式特意限制可能读取宿主文件、产生额外管理监听器或执行非受控流程的配置，例如 includes、环境模板、插件、外部凭据文件、外部证书文件和 frpc 自建管理 Web 服务。不要为了导入成功而关闭安全校验。若业务必须使用官方外部证书路径或插件，请使用独立受控 frpc，不要把高权限管理服务当任意 FRP 配置执行器。

## 安装与切换内核

版本页从 fatedier/frp 的官方 GitHub 正式发行版检索版本，根据操作系统和处理器选择官方包，校验 SHA-256 后安装。不使用未知镜像，不执行下载脚本，不把任意 URL 作为内核来源。下载失败检查 GitHub 连通性和错误日志，当前内核保留。

1. 首次运行可能尝试后台下载最新正式内核，但不会凭空创建或启动穿透配置。
2. 选择安装明确的版本，如 `0.72.1`。具体版本以 [官方 Releases](https://github.com/fatedier/frp/releases) 为准。
3. 推荐生产连接固定到已验证的明确版本；选择 latest 时首次启动会解析至当前已安装稳定版本，并将该配置固定为解析后的具体版本。不会替换已经运行的 frpc 进程。
4. 先停止业务、切换配置中的版本、校验并启动；若失败，重新使用原版本和原配置、启动后测试实际业务连通。
5. 清理旧版本之前，确保无配置引用和运行进程正在使用它。

不要把“frpc 最新”误认为“管理器已更新”。管理器的程序升级和 FRP 内核切换是不同操作。官方 [版本兼容说明](https://github.com/fatedier/frp/releases) 推荐混合版本部署先升级服务器。
