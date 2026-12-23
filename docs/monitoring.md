# 状态与流量

## 数据来源与边界

进程与日志由 FRP Pilot 本地采集。进程存活、服务器登录连接/重连和每个代理实际注册分别显示。进程 running 表示托管子进程仍在运行，不自动证明 frps 登录成功、所有代理成功或远端业务正常。FRP Pilot 自行生成并管理仅回环监听、随机凭据保护的 frpc Admin 接口，读取上游 `/api/status` 获取代理实际注册状态；此接口仅供管理器访问，用户配置中仍不允许自行开启 frpc Admin WebServer。如果 Admin 状态未就绪或读取失败则明确显示不可用。结合日志和真实业务请求检查；即便代理状态为 running，也不代表端到端业务访问已经验收。

可在自己控制的 frps 上打开监控接口后填入监控设置。使用独立高强度密码，并使管理 API 只在受控网络可达。例如官方 Dashboard 的 Prometheus 模式：

```toml
webServer.addr = "127.0.0.1"
webServer.port = 7500
webServer.user = "monitor"
webServer.password = "替换为随机密码"
enablePrometheus = true
```

通过受保护 HTTPS 反向代理或专用管理链路访问端点，不建议直接公开 Dashboard。服务器与管理器位于同一设备时可访问本地 HTTP 端点。若实际版本支持独立 `metricsServer`，应按[通用配置](https://gofrp.org/en/docs/reference/common/) 配置独立监控权限。监控凭据与客户端 Token 是不同认证信息。

服务器统计一般按代理名称区分；不同客户端可能具有相同映射名或用户前缀，必须避免误将其他客户端数据归给当前配置。流入/流出方向以服务端指标语义为准，与网卡流量或运营商计费无法直接等价。TCP 字节统计通常在复制结束后更新，所以长期连接可能直到关闭才增加；不能把间隔差直接标成瞬时 WAN 吞吐。重启/重置 frps 后历史累计值可能变小。XTCP 直接连接数据不经过 frps，因此服务器侧未必观察得到。

- 无监控设置：未知，不是 0。
- 访问失败或认证失败：显示读取失败，修复后重试。
- 流量数值：以服务器反馈的统计为准，不补造数值。
- 现有连接数：服务器在采样时的状态，不是系统全局 TCP 数。

参考 [官方监控](https://gofrp.org/en/docs/features/common/monitor/) · [XTCP](https://gofrp.org/en/docs/features/xtcp/)。
