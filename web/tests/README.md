# 前端与浏览器测试

所有命令从**仓库根目录**运行。以下 Bash 示例对应 [Linux x64 原生工作流](../../.github/workflows/build.yml)。测试脚本使用临时数据，也会创建配置和启动进程，请在隔离开发环境运行，勿传入生产密码或真实业务地址。

## 准备编译产物与浏览器

```sh
npm --prefix web ci
npm --prefix web test
npm --prefix web run build
node --test desktop/tests/native_bridge.test.mjs
```

浏览器脚本使用编译后的 `web/dist`。修改 TypeScript 或样式后重新构建，无需启动 Vite。以下命令在临时虚拟环境中准备和 v1.0.7 CI 相同的 Playwright，并为本次运行单独保存截图。

```sh
qa=$(mktemp -d) || exit 1
python3 -m venv "$qa/venv"
. "$qa/venv/bin/activate"
python -m pip install playwright==1.62.0
python -m playwright install chromium
export CHROMIUM="$(python -c 'from playwright.sync_api import sync_playwright; p=sync_playwright().start(); print(p.chromium.executable_path); p.stop()')"
export SCREENSHOT_DIR="$qa/screenshots"
printf '测试输出目录 %s\n' "$qa"
```

如果已有兼容的 Chromium，可跳过下载并将 `CHROMIUM` 设为其可执行文件绝对路径。新建的 Linux 测试机还需浏览器系统依赖，CI 通过 `python -m playwright install --with-deps chromium` 安装。部分脚本面向隔离的 CI 浏览器，请勿在同一浏览器会话访问外部网站。

## 本地页面和模拟接口

```sh
python web/tests/browser_fixture.py
python web/tests/browser_input_resilience.py
python web/tests/browser_desktop_session.py
python web/tests/browser_startup_preferences.py
python web/tests/browser_update.py
python web/tests/browser_advanced_editor.py
```

| 入口 | 覆盖范围 |
| --- | --- |
| [browser_fixture.py](browser_fixture.py) | 子路径部署、网卡切换、采样、监控源绑定、日志、备份、主题和窄屏布局 |
| [browser_input_resilience.py](browser_input_resilience.py) | 输入与页面状态在请求失败或重试时的表现 |
| [browser_desktop_session.py](browser_desktop_session.py)、[browser_startup_preferences.py](browser_startup_preferences.py) | 桌面会话与浏览器认证的区别、窗口控件、启动设置、会话恢复。不会写入真实系统启动项 |
| [browser_update.py](browser_update.py) | 模拟 Windows 原生桥，验证取消下载、摘要变化、授权取消、重试和仅保存。不会启动安装器 |
| [browser_advanced_editor.py](browser_advanced_editor.py) | 高级表单与 TOML 往返。设置 `FRPC_VERIFY` 后还会让官方 frpc 验证生成的 TOML。输出 `SKIP` 时未执行该校验 |

## 真实转发和监控

先按[内置核心说明](../../docs/bundled-frp.md)生成 Linux 发布构建，并在同一终端保留 `FRP_PILOT_BUNDLED_ARCHIVE` 和 `CHROMIUM`。下面复用官方归档，解出与目标架构匹配的测试客户端。每次重新准备时使用未创建过的 `fixture` 目录。

```sh
export FRP_ARCHIVE="${FRP_PILOT_BUNDLED_ARCHIVE:?请先构建带内置核心的管理器}"
export PILOT_BINARY="$PWD/target/release/frp-pilot"
python tests/prepare_ci_fixture.py "$qa/fixture" "$FRP_ARCHIVE"
export FRPC_VERIFY="$qa/fixture/frpc"
python web/tests/browser_advanced_editor.py
python tests/reliability_e2e.py --browser --pilot "$PILOT_BINARY"
python web/tests/browser_forwarding.py
python web/tests/browser_telemetry.py
```

- [browser_forwarding.py](browser_forwarding.py) 启动临时管理器、官方 frps 和回显服务，验证登录、安装 frpc、TCP 回显、监控计数、备份导入和清理。如果不设置 `SCREENSHOT_DIR`，该脚本可能写入仓库的 `docs/screenshots`。发布截图前核对是否含凭据或私有信息。
- [browser_telemetry.py](browser_telemetry.py) 使用两个独立的 FRPS 监控源。对同名代理发送不同大小的真实回环流量，检查计数归属、增量和解绑。
- [browser_live.py](browser_live.py) 可单独连接已经启动的**临时测试实例**。需要设置以斜杠结尾的 `PILOT_URL` 和测试实例的 `PILOT_PASSWORD`。它会新建并删除配置，验证编辑回读和界面截图，不启动代理。此脚本不属于上面自动创建服务的测试组。

## 性能回归

```sh
python web/tests/perf_state_bench.py
python web/tests/browser_editor_performance.py
python web/tests/browser_performance.py --cpu 4
```

使用模拟数据检查遥测完整性、日志更新与脱敏、编辑器输入和大表格操作。比较前后结果时固定浏览器版本、CPU 限速倍数与页面构建方式。Chromium 主线程限速无法代表 Windows WebView2、Linux WebKitGTK 或真实网络吞吐量。更多场景见[验收记录](../../docs/verification.md)。
