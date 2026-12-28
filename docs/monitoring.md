# 状态与流量监控

FRP Pilot 将本地客户端运行状态、FRPS 监控原始数据和经过归属校验的配置流量分开，避免把进程正常误认为业务可达，也避免将同名代理的历史流量错误归给当前配置。

## 本地监控

无需填写 Dashboard。总览中的「本机网卡」展示管理服务所在设备的网卡累计接收量、发送量和区间平均速率。Windows 使用 IP Helper，Linux 读取 `/proc/net/dev` 与网卡状态。默认从在线的非回环网卡中选择累计收发量最大的一张，也可在「设置 / 关于 → 监控」指定网卡。虚拟网卡和物理网卡可能承载同一份数据，因此不会把多张网卡直接相加。

进入页面时先采集基线和两个速率样本，再按所选间隔轮询。页面隐藏时暂停。速率按实际采样时间差计算，网卡切换、计数回退、采样中断时重新建立基线。网卡数据包含其他应用，不用于隧道计费。

「本地客户端监控」按受管 frpc 进程展示已建立的 TCP 连接数、驻留内存和 CPU 占用。CPU 按可用逻辑处理器数量折算，首次采样或进程重启后需要等待下一次读数。连接数包括控制链路与本地 TCP 连接，无法直接换算成用户数。系统无法提供的数值显示为「—」。该接口只读，不接入转发路径。

## 1. 运行与注册状态

- **进程**：由管理器实际拥有的 frpc 子进程提供。
- **连接**：根据 frpc 登录、断开、自动重连等事件判断。
- **代理注册**：管理器使用仅监听回环地址、随机凭据保护的 frpc Admin 接口读取上游 `/api/status`。用户不得自行在托管配置中开启另一个 frpc Admin WebServer。
- **业务可达**：需要实际访问映射服务判断。代理显示 running 并不证明公网、防火墙或应用业务可用。

Admin 接口尚未就绪、失联或认证失败时，状态为未知或不可用，而不是凭进程 PID 推测成功。注册状态及流量明细分别按 24 行分页，减少大型代理列表的界面重绘；统计仍使用完整的已观测数据范围，不把当前页视为全部。

多配置和批量启停是进程生命周期操作，不能替代流量归属或代理注册验证。批量启动、停止、重启的每项结果相互独立；批量操作之后应刷新并查看每份配置的 PID、连接状态、代理注册以及失败错误，不应将成功提交的进程数直接作为实际在线隧道数。详见[多配置与批量管理](configuration.md#多配置与批量管理)。每个配置内的普通代理亦可独立选择；已禁用代理可能仍有 frps 历史累计值，不能据此认定当前转发在线。TCP 握手探测的含义和限制见[网络连接诊断](configuration.md#网络连接诊断)。

### 运行日志

选择「运行日志」及对应客户端；界面展示最近最多 300 条日志，并提供关键词搜索、日志级别过滤、跟随最新日志、立即刷新和暂停/继续轮询。日志使用级别标签和颜色区分错误、警告、信息、调试与跟踪，即使 FRP 将不同级别写入同一个输出流也会识别日志头。管理器每份配置的内存缓冲区同时受 1000 行与 256 KiB 总量限制，单条日志最长 4 KiB，因此实际可查询条数可能更少；这不是持久化审计档案。

「清空日志」必须确认，仅清除当前选定客户端的内存日志缓冲，不影响其他配置、进程、转发或新日志采集。即使暂停界面轮询，管理器仍继续采集，必要时可以立即刷新查看。复制或下载日志时自动遮盖已知凭据；下载使用当前登录会话的一次性 HTTP 附件，60 秒内领取，页面提示提交下载并非写盘成功。自由文本仍可能包含私有地址或其他信息，分享前请再检查。

## 2. 开启 FRPS 监控

全局概览优先读取 `/metrics`。若该路径返回 HTTP 404，或服务未报告代理指标，会尝试同一地址的 [Dashboard 汇总接口](https://github.com/fatedier/frp/blob/v0.72.1/server/api_router.go) `/api/serverinfo`。它仅提供服务器总收发量和活动连接数，不能归属到某个客户端。认证失败、重定向或超时不会触发此回退。

兼容的 V2 Dashboard 还能返回各代理的今日流量和当前连接数。程序单独展示这组数据，不与服务器总量相加。仅有旧版汇总接口时仍展示服务器汇总。需要连续采样的观测增量时，可在自己控制的服务器上开启 Prometheus。

```toml
webServer.addr = "127.0.0.1"
webServer.port = 7500
webServer.user = "monitor"
webServer.password = "替换为独立随机密码"
enablePrometheus = true
```

- Dashboard 凭据与 frpc 的 `auth.token` 无关，不应复用。
- 管理器与 FRPS 同设备时，可以使用 `http://127.0.0.1:7500` 或 `http://127.0.0.1:7500/metrics`。
- 本机、局域网及远程 Dashboard 均支持 HTTP 和 HTTPS，例如 `http://frps.example.net:7500`。请填写 Dashboard 实际使用的协议；程序保留指定的 HTTP/HTTPS，不会自动升级协议，也不需要修改现有 Dashboard。HTTP 会以明文传输监控数据与 Dashboard 凭据，适合可信网络或已保护的管理链路；HTTPS 仍校验证书。
- 监控请求由管理后台直接发出，因此 HTTPS 管理页面也能读取已配置的 HTTP Dashboard，不受浏览器混合内容限制。程序不跟随重定向，也不通过系统代理转发 Dashboard 凭据。
- URL 不允许包含账号密码、查询字符串或片段；管理凭据保存在本地私有配置中，不通过设置接口回传密码。不要公开暴露 Dashboard 到互联网。
- 单独的 Prometheus 端点如果没有 FRPS V2 Dashboard API，只能用于读取独立的原始指标，不能核实配置归属。按连接统计要求同一受控 Dashboard 提供 `/api/v2/proxies`。缺少 Prometheus 时使用该接口的今日计数。归属接口以 FRP v0.72.1 实际实现为基准；其他版本是否兼容需以实际结果为准。

## 3. 多服务器监控源与配置绑定

为每一台要监控的 FRPS 建立独立监控源，填写便于识别的名称、Dashboard 地址及可选的 Dashboard 用户名和密码；然后将相应 FRP 配置**显式绑定**到该监控源。未绑定的配置显示未配置，不会根据服务器地址或代理短名称自动猜测。

建议每份需要统计的客户端配置设置独立的 `clientID`。留空时，管理器会尝试用受管 frpc 本次成功登录的会话标识核对 [FRPS 登记的标识](https://github.com/fatedier/frp/blob/v0.72.0/server/control.go#L721-L725)。断线后即作废，无法核实时仍保留未知状态。以下配置使用固定标识。

```toml
serverAddr = "frps.example.net"
serverPort = 7000
user = "home"
clientID = "home-nas-01"

[[proxies]]
name = "web"
type = "tcp"
localIP = "127.0.0.1"
localPort = 8080
remotePort = 18080
```

- FRPC 的本地 Admin 接口报告原始名称 `web`，FRPS 注册名称为 `home.web`。管理器分别精确校验两侧名称和代理类型，不使用名称后缀匹配。
- FRPS Prometheus 指标仅以 `name`、`type` 标识代理序列，不包含客户端所有者。FRP Pilot 额外读取 FRPS V2 接口的 `user`、`clientID`、注册状态和注册时间，并核对托管 frpc 的真实注册状态。
- 同一监控源下，如果多份配置声明相同有效代理名，或复用同一个用户及客户端 ID，则视为归属冲突，不计算配置流量。不同独立监控源中的同名代理可分别统计。
- 无法核实 `clientID` 或登录会话、代理未运行、身份不匹配、FRPS V2 不可用、监控读取失败、来源冲突时，当前配置归属无法验证，不显示伪造的流量。
- 不要为同一台物理 FRPS 建立多个别名监控源。规范化后的重复 URL 会被拒绝，但不同域名或端口指向同一实际服务的情况无法自动识别，也不会据此给出所谓全网唯一流量总计。
- 修改监控源 URL 后，如此前存有密码，必须明确填写新凭据或清除认证，避免将旧服务器密码误发给新服务器。删除监控源之前须解绑所有配置；删除配置时会同时清除其绑定。

老的全局 `/metrics` 视图仍作为单一 FRPS 的原始代理序列监控，不等于多服务器配置归属统计。

### 无法获取数据时

- 连接失败：核对 URL 协议、主机和端口。仅提供 HTTP 的 Dashboard 应填写 `http://`；改成 `https://` 不会使服务器自动支持 TLS。
- HTTP 401/403：核对 Dashboard 用户名、密码和访问控制，不要填写 frpc 的 Token。
- 若 `/metrics` 返回 HTTP 404，请核对 Dashboard 地址。可用的 `/api/serverinfo` 和 `/api/v2/proxies` 分别提供总量和今日代理流量，无需开启 Prometheus。
- 归属接口不可用：全局原始指标与配置归属是不同能力。按配置统计还需要同一 origin 上兼容的 `/api/v2/proxies`；不兼容时显示不可用，不把未知流量当作零。

## 4. 流量数值分别代表什么

| 指标 | 含义 |
| --- | --- |
| Dashboard 今日流量 | 服务端按日维护的代理计数，可能包括同名代理先前的流量。跨日重置，不参与观测增量计算。 |
| 服务器代理序列累计流量 | FRPS 当前进程按完整代理名和类型维护的累计字节数；同名代理被其他客户端重新注册时，可能包含旧所有者的历史流量。 |
| 本配置观测流量增量 | 两次连续采样期间，在本地客户端、FRPS 当前所有者和注册代次均验证一致时，服务器计数的增加量。不是配置的历史总量。 |
| 当前连接数 | FRPS 在采样时上报的该代理连接数，不是主机全部 TCP 套接字或用户数。 |
| 未知 / 不完整 | 无监控源、不可验证身份、上游未报告指标、读取失败、直连绕过及其它无法完整观测的情况。未知不等于 0。 |

首次采样只建立基线，不生成增量。监控源或绑定发生变化、FRPS 重启、代理重新注册、客户端重连、配置编辑、计数下降、注册身份变更、采样失败或相邻采样间隔超过 30 秒时，旧基线不再用于计算。连续成功采样时也只有可观察到的新增计数能够归属；不把应用未运行期间、历史流量或不可测流量补算给配置。

只有一份配置内全部代理的增量都已确认且采样区间相同时，才显示该配置的完整区间汇总；否则显示覆盖情况而不是填零。不同来源、不同采样时间的值不可随意混加。

### 重要限制

- 流入和流出以 FRPS 指标的语义为准；数据统计通常处于 FRP 应用转发层，不是物理网卡字节数、运营商计费流量或压缩加密后的真实网络开销。
- TCP 和 HTTP 字节统计可能在连接关闭后才更新；UDP 可按数据包更新。区间增量不能当作准确的实时 WAN 网速。
- XTCP 的直接连接可能绕过 FRPS，FRPS 无法完整计量；因此不显示 XTCP 的假定总流量或连接数。
- V2 所有者信息用于核对当前所有权，不证明某个同名代理从未被其他客户端用过。统计不是计费级审计；请勿将本地观测值用于结算。

## 5. 接口和测试

多服务器监控 API 均处于管理器登录认证保护下：

| 操作 | API |
| --- | --- |
| 本机网卡和受管客户端状态 | `GET /api/v1/telemetry/local` |
| 查看监控源、绑定（不返回密码） | `GET /api/v1/telemetry/settings` |
| 新建监控源 | `POST /api/v1/telemetry/sources` |
| 修改 / 删除监控源 | `PUT /api/v1/telemetry/sources/{id}` / `DELETE /api/v1/telemetry/sources/{id}` |
| 绑定 / 解绑配置 | `PUT /api/v1/telemetry/bindings/{profile_id}`，JSON `{"source_id":"监控源 ID"}` / `{"source_id":null}` |
| 获取监控快照 | `GET /api/v1/telemetry` |

修改接口需要有效会话及 CSRF Token。修改监控源时可以不发送密码以保留同一地址的现有凭据；发送 `clear_password: true` 且不提供用户名和密码可清除认证。监控凭据不包含在便携配置备份中。

真实端到端测试使用固定校验值的官方 FRP v0.72.1、随机认证凭据和本机回环网络，不操作外部 FRPS 或用户真实配置：

```bash
python tests/loopback_e2e.py --pilot target/release/frp-pilot
```

该测试覆盖登录权限、代理实际转发、原始计数、监控源管理和绑定、已验证增量及凭据隐私。模块还提供需要真实已校验官方 frpc/frps 二进制的两个独立 FRPS 隔离与所有者切换专项测试（不随普通离线单元测试运行）：

```bash
FRP_TEST_FRPC=/path/to/verified/frpc FRP_TEST_FRPS=/path/to/verified/frps \
  cargo test telemetry::tests::two_frps_real_isolated_deltas -- --ignored --nocapture
```

普通 Rust 测试还使用本地 HTTP 替身验证非回环域名的 HTTP 配置、Basic 认证、协议保留、禁止重定向及响应体上限；不访问用户 Dashboard。

## 上游参考

- [FRP 官方监控文档](https://gofrp.org/en/docs/features/common/monitor/)
- [FRP v0.72.1 Prometheus 指标实现](https://github.com/fatedier/frp/blob/v0.72.1/pkg/metrics/prometheus/server.go)
- [FRP v0.72.1 内存统计与历史计数实现](https://github.com/fatedier/frp/blob/v0.72.1/pkg/metrics/mem/server.go)
- [FRP v0.72.1 FRPS V2 归属接口](https://github.com/fatedier/frp/blob/v0.72.1/server/http/controller_v2.go)
- [FRP v0.72.1 FRPC 注册状态接口](https://github.com/fatedier/frp/blob/v0.72.1/client/http/controller.go)
- [FRP XTCP](https://gofrp.org/en/docs/features/xtcp/)
