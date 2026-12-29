"""Desktop presentation and native-bridge contract regression using disposable data."""
import json
import os
import sys
import threading
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from playwright.sync_api import sync_playwright, expect
import browser_fixture as fixture
from browser_fixture import FixtureServer


BRIDGE = r"""
(() => {
  let state = {
    platform: 'windows',
    manager: {kind:'desktop'},
    login: {supported:true,enabled:false},
    boot: {supported:true,enabled:false,registered:false,running:false,state:'missing',requiresElevation:true},
    busy:false
  };
  window.__fixtureBoot = changes => Object.assign(state.boot, changes);
  window.__fixtureManager = manager => {state.manager=manager};
  window.__FRP_PILOT_DESKTOP__ = {
    platform:'windows', customTitlebar:true,
    request: async (action, payload) => {
      const calls=JSON.parse(sessionStorage.getItem('fixture-native-calls')||'[]');
      calls.push({action,payload});
      sessionStorage.setItem('fixture-native-calls',JSON.stringify(calls));
      if (action==='get-startup' && window.__fixtureDisabledLogin) {
        window.__fixtureDisabledLogin=false;
        state.login={supported:true,enabled:false,registered:false,blockedByWindows:true};
        state.boot={...state.boot,enabled:true,registered:true,state:'ready',requiresElevation:false,lastResult:'0x00041303'};
      }
      if (action==='get-startup' && window.__fixtureNextResult) {
        state.boot.lastResult=window.__fixtureNextResult;
        delete window.__fixtureNextResult;
      }
      if (action==='open-startup-settings') {
        state.login.blockedByWindows=false;
        state.login.enabled=state.login.registered;
      }
      if (action==='set-login-startup') {
        state.login.registered=payload.enabled;
        state.login.enabled=payload.enabled && !state.login.blockedByWindows;
        if(state.login.enabled)state.boot.enabled=false;
      }
      if(action==='set-login-fallback') {
        if(payload!==undefined || !state.boot.enabled || state.login.enabled || state.login.blockedByWindows)
          throw new Error('Invalid login fallback request');
        state.login.registered=state.login.enabled=true;
      }
      if(action==='test-boot-startup') {
        if(payload!==undefined || !state.boot.registered || !state.boot.enabled || state.boot.running || state.boot.state!=='ready')
          throw new Error('Invalid task verification request');
        if(window.__fixtureHoldCheck) await new Promise(resolve=>{window.__fixtureReleaseCheck=resolve});
        const result=window.__fixtureCheck;
        if(typeof result==='string') throw new Error(result);
        if(Number.isInteger(result.code))
          state.boot.lastResult='0x'+(result.code>>>0).toString(16).toUpperCase().padStart(8,'0');
        return structuredClone(result);
      }
      if(action==='get-startup' && window.__fixtureSlowRead) await new Promise(resolve=>setTimeout(resolve,400));
      if(action==='set-boot-startup') {
        if(window.__fixtureRejectBoot) throw new Error('Fixture registration denied');
        state.boot={...state.boot,enabled:payload.enabled,registered:true,state:payload.enabled?'ready':'disabled',requiresElevation:false,lastResult:'0x00000000'};
        if(payload.enabled)state.login.enabled=false;
      }
      if(action==='remove-boot-startup') {
        if(payload.confirmed!==true)throw new Error('Explicit confirmation required');
        state.boot={...state.boot,enabled:false,registered:false,running:false,state:'missing',requiresElevation:true};
      }
      if(action==='reconnect') {
        await window.__fixtureReconnect();
        location.reload();
        return {};
      }
      return structuredClone(state);
    }
  };
})();
"""


def exercise_boot_check(native, startup, verify):
    """Use only the in-page task fixture, including signed Windows HRESULTs."""
    refresh = startup.get_by_role("button", name="刷新状态")
    result = startup.locator(".startup-check")
    facts = startup.locator(".startup-facts")
    expect(verify).to_be_enabled()
    expect(startup.get_by_text("不会重启 FRP 或断开连接", exact=False)).to_be_visible()
    for code, hint in [
        (40, "启动参数无效"), (41, "不支持此运行账户"), (42, "拒绝了管理员权限"),
        (43, "运行身份不符合要求"), (44, "无法查询运行身份"), (45, "数据目录不可用"),
        (46, "数据目录归属"), (47, "锁定数据目录"), (48, "降低运行权限"),
        (49, "启动或监管受限后台"), (50, "无法创建独立后台桌面"),
        (51, "受限子进程初始化失败"),
        (0xc0000142 - 2**32, "后台进程初始化失败"), (0x8007052E, "账户或密码错误"),
        (0x80070569 - 2**32, "批处理登录权限"), (0x80070002, "找不到文件"),
    ]:
        native.evaluate("value=>{window.__fixtureCheck=value}", {"ok":False,"code":code,"message":"验证失败"})
        verify.click()
        raw = f"0x{code & 0xffffffff:08X}"
        expect(facts).to_contain_text(raw)
        expect(facts).to_contain_text(hint)
        expect(result).to_contain_text(raw)
        expect(result).to_contain_text(hint)
        expect(startup.get_by_text("已启用 · 任务未运行", exact=True)).to_be_visible()
        if code == 51 or (code & 0xffffffff) == 0xc0000142:
            expect(result).to_contain_text("DLL")
            expect(result).not_to_contain_text("请更新程序")
            expect(result).not_to_contain_text("任务身份验证未通过")
    for reply, hint in [
        ("不支持的本机操作", "请更新桌面程序"),
        ({"ok":False,"message":"验证超时，请刷新"}, "验证超时"),
        ({"ok":True}, "无法识别验证结果"),
        ({"ok":True,"message":"缺少本次结果码"}, "无法识别验证结果"),
        ({"ok":False,"code":0,"message":"错误的成功码"}, "无法识别验证结果"),
        ({"ok":True,"code":42,"message":"矛盾的回复"}, "无法识别验证结果"),
    ]:
        native.evaluate("value=>{window.__fixtureCheck=value}", reply)
        verify.click()
        expect(result).to_contain_text(hint)
        expect(result).to_have_attribute("role", "alert")
    native.evaluate("window.__fixtureCheck={ok:true,code:0,message:'仍需重启电脑确认登录前连接。'}")
    verify.click()
    expect(result).to_contain_text("任务身份验证通过")
    expect(result).to_contain_text("仍需重启")
    expect(facts).to_contain_text("正常结束")
    # A past independent manager record and the task's latest result cannot
    # override current ownership. Identity verification can overwrite the
    # task result without changing the reason the desktop took over.
    native.evaluate("""() => {
        window.__fixtureManager({kind:'desktop',recoveryResult:'0xC0000142'});
        window.__fixtureBoot({history:{updatedAt:1700000000000,phase:'发布本机服务',
          result:'身份文件写入失败',failed:true,osCode:5}});
    }""")
    refresh.click()
    owner = startup.get_by_role("region", name="当前管理方式")
    expect(owner).to_contain_text("桌面程序已接管连接")
    expect(owner).to_contain_text("0xC0000142")
    history = startup.locator(".startup-history")
    history.locator("summary").click()
    expect(history).to_contain_text("系统错误码 5")
    expect(history).to_contain_text("发布本机服务")
    verify.click()
    expect(result).to_contain_text("任务身份验证通过")
    expect(owner).to_contain_text("0xC0000142")
    expect(facts).to_contain_text("0x00000000")
    native.set_viewport_size({"width": 320, "height": 760})
    assert native.evaluate("document.documentElement.scrollWidth <= innerWidth"), "Windows settings overflow at 320px"
    native.set_viewport_size({"width": 1280, "height": 820})
    native.evaluate("""window.__fixtureManager({kind:'background'});
        window.__fixtureBoot({history:null})""")
    refresh.click()
    expect(owner).to_contain_text("独立后台正在管理连接")
    expect(history).to_have_count(0)
    expect(verify).to_have_count(0)
    native.evaluate("window.__fixtureManager({kind:'desktop'})")
    refresh.click()
    expect(owner).to_contain_text("桌面程序正在管理连接")
    expect(result).to_have_count(0)

    # A newer failed run can leave the registration idle again. Do not show
    # the previous success next to the new error just because it is idle.
    native.evaluate("window.__fixtureNextResult='0x00000033'")
    verify.click()
    expect(startup.get_by_text("本次验证结果已过期", exact=False)).to_be_visible()
    expect(facts).to_contain_text("0x00000033")
    expect(result).to_have_count(0)

    # Leaving and returning during the operation must discard a late success.
    native.evaluate("window.__fixtureHoldCheck=true")
    verify.click()
    expect(refresh).to_be_disabled()
    expect(startup.get_by_role("button", name="移除开机任务")).to_be_disabled()
    expect(startup.get_by_role("button", name="同时启用登录自启")).to_be_disabled()
    native.get_by_role("tab", name="监控", exact=True).click()
    native.get_by_role("tab", name="常规", exact=True).click()
    native.evaluate("window.__fixtureHoldCheck=false; window.__fixtureReleaseCheck()")
    expect(verify).to_be_enabled()
    expect(result).to_have_count(0)

    # An external state change during verification also invalidates the reply.
    native.evaluate("window.__fixtureHoldCheck=true")
    verify.click()
    expect(refresh).to_be_disabled()
    native.evaluate("""window.__fixtureBoot({state:'running',running:true});
        window.__fixtureHoldCheck=false; window.__fixtureReleaseCheck()""")
    expect(startup.get_by_text("本次验证结果已过期", exact=False)).to_be_visible()
    expect(startup.get_by_text("任务运行中", exact=True)).to_be_visible()
    expect(result).to_have_count(0)
    expect(verify).to_have_count(0)
    for state in ("queued", "unknown", "ready"):
        native.evaluate("state=>window.__fixtureBoot({state,running:state==='running'})", state)
        refresh.click()
        if state == "ready":
            expect(verify).to_be_enabled()
        else:
            expect(verify).to_have_count(0)
    assert not any(path.endswith('/restart') for _,path in fixture.calls)


def main():
    server = FixtureServer(("127.0.0.1", 0), fixture.Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    url = f"http://127.0.0.1:{server.server_port}/"
    try:
        with sync_playwright() as p:
            browser = p.chromium.launch(executable_path=os.getenv("CHROMIUM", "/usr/bin/chromium"), args=["--no-sandbox"])
            web = browser.new_page(viewport={"width": 1280, "height": 820})
            web.goto(url)
            expect(web.get_by_role("heading", name="连接总览")).to_be_visible()
            web.get_by_role("button", name="设置 / 关于").click()
            expect(web.get_by_role("tab", name="安全", exact=True)).to_be_visible()
            expect(web.get_by_role("button", name="退出登录", exact=True)).to_be_visible()
            expect(web.get_by_role("button", name="启动设置", exact=True)).to_have_count(0)
            expect(web.get_by_role("button", name="验证开机任务")).to_have_count(0)

            # Even a desktop /health response cannot grant a browser desktop access.
            fixture.desktop_mode = True
            web.reload()
            web.get_by_role("button", name="设置 / 关于").click()
            web.get_by_role("tab", name="安全", exact=True).click()
            expect(web.get_by_role("heading", name="管理员密码", exact=True)).to_be_visible()
            expect(web.get_by_role("button", name="退出登录", exact=True)).to_be_visible()
            expect(web.locator(".desktop-titlebar")).to_have_count(0)

            profile = dict(id="local-test",name="自动恢复测试",enabled=True,auto_start=False,version="0.72.1")
            fixture.bump(profile)
            fixture.profiles.append(profile)
            native = browser.new_page(viewport={"width": 1280, "height": 820})
            errors = []
            native.on("pageerror", lambda error: errors.append(str(error)))
            initial_session_delayed = False

            def session(route):
                nonlocal initial_session_delayed
                if not initial_session_delayed:
                    # Force the public mode read to finish first, while the
                    # existing authenticated session is still unknown to React.
                    native.wait_for_function("window.__fixtureHealthObserved===true", timeout=5000)
                    native.wait_for_timeout(500)
                    initial_session_delayed = True
                route.fulfill(status=200, content_type="application/json", body=json.dumps({
                    "authenticated": fixture.authenticated,
                    "csrf_token": "fixture-token" if fixture.authenticated else None,
                    "setup_required": False,
                    "desktop_session": fixture.authenticated,
                }))

            def reconnect():
                fixture.authenticated = True

            native.route("**/api/v1/session", session)
            native.expose_function("__fixtureReconnect", reconnect)
            native.add_init_script(BRIDGE)
            native.add_init_script("""(() => {
              const request=window.fetch.bind(window);
              window.fetch=async(...args)=>{
                const response=await request(...args);
                if(new URL(args[0],location.href).pathname==='/api/v1/health'){
                  await response.clone().json();
                  window.__fixtureHealthObserved=true;
                }
                return response;
              };
            })();""")
            native.add_init_script("""if(!sessionStorage.getItem('fixture-pending-consumed')) {window.__FRP_PILOT_PENDING_STARTUP__=true;sessionStorage.setItem('fixture-pending-consumed','1');}""")
            native.goto(url)
            # Native Finished may precede React's effect listener. The pending
            # marker must open settings after mount without timing retries.
            expect(native.get_by_role("heading", name="启动与后台运行", exact=True)).to_be_visible()
            assert initial_session_delayed
            assert not native.evaluate("JSON.parse(sessionStorage.getItem('fixture-native-calls')||'[]').some(c=>c.action==='reconnect')"), "A pending healthy session must not trigger native reauthentication"
            assert native.evaluate("window.__FRP_PILOT_PENDING_STARTUP__===undefined")
            native.get_by_role("button", name="总览", exact=True).click()
            expect(native.get_by_role("heading", name="连接总览")).to_be_visible()
            expect(native.locator(".desktop-titlebar")).to_be_visible()
            expect(native.get_by_role("button", name="退出登录", exact=True)).to_have_count(0)
            expect(native.get_by_role("button", name="锁定界面", exact=True)).to_have_count(0)
            count = len(browser.contexts[-1].pages)
            for name in ("设置 / 关于", "总览", "代理管理", "运行日志", "配置文件", "连接与隧道", "总览", "设置 / 关于"):
                native.get_by_role("button", name=name, exact=True).click()
                expect(native.locator(".sidebar-shortcuts, #quick-profile")).to_have_count(0)
                expect(native.get_by_role("button", name="快速新建配置", exact=True)).to_have_count(0)
            expect(native.get_by_role("heading", name="启动与后台运行", exact=True)).to_be_visible()
            expect(native.get_by_role("tab", name="安全", exact=True)).to_have_count(0)
            expect(native.get_by_label("当前密码", exact=True)).to_have_count(0)
            expect(native.locator('.sidebar-shortcuts, #quick-profile')).to_have_count(0)
            expect(native.get_by_text("还没有选择连接。", exact=False)).to_be_visible()
            startup = native.locator("#desktop-startup-settings")
            verify = startup.get_by_role("button", name="验证开机任务", exact=True)
            fallback = startup.get_by_role("button", name="同时启用登录自启", exact=True)
            expect(verify).to_have_count(0)
            expect(fallback).to_have_count(0)
            automatic = native.get_by_role("checkbox", name="自动恢复测试")
            automatic.click()
            expect(automatic).to_be_checked()
            assert profile['auto_start'] and ('PUT', '/profiles/local-test/auto-start') in fixture.calls
            assert not any(path.endswith('/restart') for _,path in fixture.calls)
            native_calls = "JSON.parse(sessionStorage.getItem('fixture-native-calls')).filter(c=>c.action==='get-startup').length"
            reads = native.evaluate(native_calls)
            native.get_by_role("button", name="启用登录自启", exact=True).click()
            expect(native.get_by_role("button", name="关闭登录自启", exact=True)).to_be_visible()
            assert native.evaluate(native_calls) == reads, "Successful mutation already returned the system snapshot"
            # A native focus event may immediately precede the accessibility
            # click. A status read must not disable/consume the user's action.
            native.evaluate("window.__fixtureSlowRead=true; window.__fixtureRejectBoot=true")
            native.get_by_role("button", name="授权并启用开机自启", exact=True).evaluate("button => { window.dispatchEvent(new Event('focus')); button.click(); }")
            expect(native.get_by_text("Fixture registration denied", exact=False)).to_be_visible()
            native.wait_for_timeout(650)
            expect(native.get_by_text("Fixture registration denied", exact=False)).to_be_visible()
            expect(native.get_by_role("button", name="授权并启用开机自启", exact=True)).to_be_enabled()
            native.evaluate("window.__fixtureRejectBoot=false;window.__fixtureSlowRead=false")
            native.get_by_role("button", name="授权并启用开机自启", exact=True).click()
            expect(native.get_by_role("button", name="关闭开机自启", exact=True)).to_be_visible()
            expect(native.get_by_role("button", name="启用登录自启", exact=True)).to_be_visible()
            exercise_boot_check(native, startup, verify)
            fallback.click()
            expect(startup.get_by_text("避免重复运行", exact=False)).to_be_visible()
            expect(startup.get_by_role("button", name="关闭开机自启")).to_be_visible()
            expect(fallback).to_have_count(0)
            startup.get_by_role("button", name="关闭登录自启").click()
            expect(fallback).to_be_enabled()
            native.get_by_role("button", name="关闭开机自启", exact=True).click()
            expect(native.get_by_text("已登记，未启用", exact=True)).to_be_visible()
            expect(verify).to_have_count(0)
            expect(fallback).to_have_count(0)
            expect(native.get_by_role("button", name="移除开机任务", exact=True)).to_be_visible()
            native.get_by_role("button", name="启用开机自启", exact=True).click()
            expect(native.get_by_role("button", name="关闭开机自启", exact=True)).to_be_visible()
            native.get_by_role("button", name="移除开机任务", exact=True).click()
            expect(native.get_by_role("dialog", name="移除开机任务？", exact=True)).to_be_visible()
            expect(native.get_by_text("连接可能短暂重连", exact=False)).to_be_visible()
            native.get_by_role("button", name="取消", exact=True).click()
            assert not native.evaluate("JSON.parse(sessionStorage.getItem('fixture-native-calls')).some(c=>c.action==='remove-boot-startup')")
            native.get_by_role("button", name="移除开机任务", exact=True).click()
            native.get_by_role("button", name="确认停止并移除", exact=True).click()
            expect(native.get_by_role("dialog", name="移除开机任务？", exact=True)).to_have_count(0)
            expect(native.get_by_role("button", name="移除开机任务", exact=True)).to_have_count(0)
            assert len(browser.contexts[-1].pages) == count, "Startup settings must stay in the dashboard"

            native.evaluate("window.__fixtureDisabledLogin=true")
            startup.get_by_role("button", name="刷新状态").click()
            expect(startup.get_by_text("尚未运行", exact=True)).to_be_visible()
            expect(startup.get_by_text("0x00041303", exact=True)).to_be_visible()
            expect(fallback).to_have_count(0)
            startup.get_by_role("button", name="恢复登录启动项").click()
            expect(startup.get_by_text("Windows 已禁用", exact=True)).to_be_visible()
            expect(startup.get_by_role("button", name="关闭开机自启")).to_be_visible()
            expect(startup.get_by_text("已更新系统启动登记。", exact=False)).to_have_count(0)
            startup.get_by_role("button", name="打开 Windows 启动设置").click()
            startup.get_by_role("button", name="刷新状态").click()
            startup.get_by_role("button", name="切换至登录自启").click()
            expect(startup.get_by_role("button", name="关闭登录自启")).to_be_visible()
            expect(startup.get_by_role("button", name="启用开机自启")).to_be_visible()

            native.get_by_role("button", name="最小化", exact=True).click()
            native.get_by_role("button", name="最大化或还原", exact=True).click()
            native.get_by_role("button", name="隐藏到托盘", exact=True).click()
            native.get_by_role("button", name="关闭窗口，保留任务栏", exact=True).click()
            actions = native.evaluate("JSON.parse(sessionStorage.getItem('fixture-native-calls')).map(c=>c.action)")
            controls = ["minimize", "toggle-maximize", "hide-to-tray", "close"]
            assert [action for action in actions if action in controls] == controls, actions
            for action in ("get-startup", "set-login-startup", "set-boot-startup", "remove-boot-startup", "test-boot-startup", "set-login-fallback"):
                assert action in actions, (action, actions)
            native.evaluate("window.dispatchEvent(new CustomEvent('frp-pilot:notification',{detail:{message:'已保存下载到本地目录',kind:'info'}}))")
            expect(native.get_by_text("已保存下载到本地目录", exact=True)).to_be_visible()
            native.get_by_role("button", name="关闭系统通知", exact=True).click()

            native.get_by_role("tab", name="监控", exact=True).click()
            expect(native.get_by_text("支持 HTTP 和 HTTPS。只填写主机名和端口时，默认使用 http://。", exact=True)).to_be_visible()
            native.get_by_label("Dashboard URL", exact=True).fill("dashboard.example.invalid:7500")
            expect(native.get_by_text("未填协议，将使用 http://。", exact=False)).to_be_visible()
            with native.expect_request(lambda r: r.method == "PUT" and r.url.endswith("/metrics/settings")) as saved:
                native.get_by_role("button", name="保存配置", exact=True).click()
            assert saved.value.post_data_json["server_url"] == "http://dashboard.example.invalid:7500"
            # Dashboard server totals and individual daily counters have different scopes.
            native.route("**/api/v1/metrics", lambda route: route.fulfill(json={
                "source": "frps_dashboard", "sampled_at": 1700000000000,
                "totals": {"traffic_in_bytes": 65536, "traffic_out_bytes": 131072, "current_connections": 7},
                "proxies": [{"name": "daily-tcp", "status": "online", "traffic_in_bytes": 2048,
                             "traffic_out_bytes": 4096, "current_connections": 3}],
            }))
            native.get_by_role("button", name="检测已保存的监控", exact=True).click()
            expect(native.get_by_text("Dashboard 全局统计可用 · 入站 64.0 KiB · 出站 128.0 KiB")).to_be_visible()
            native.get_by_role("button", name="总览", exact=True).click()
            expect(native.locator(".usage-metrics strong")).to_have_text(["64.0 KiB", "128.0 KiB"])
            expect(native.get_by_role("columnheader", name="今日入站")).to_be_visible()
            proxy = native.get_by_role("row").filter(has_text="daily-tcp")
            expect(proxy.get_by_text("2.0 KiB", exact=True)).to_be_visible()
            expect(proxy.get_by_text("4.0 KiB", exact=True)).to_be_visible()
            expect(native.locator(".sidebar-shortcuts, #quick-profile")).to_have_count(0)
            fixture.authenticated = False
            native.wait_for_function("JSON.parse(sessionStorage.getItem('fixture-native-calls')||'[]').some(c=>c.action==='reconnect')", timeout=12000)
            expect(native.get_by_role("heading", name="连接总览")).to_be_visible()
            expect(native.get_by_label("管理员密码", exact=True)).to_have_count(0)
            assert not errors, errors
            browser.close()
            print("PASS desktop private-session UI, web authentication, startup switches and fallback, task verification and diagnostics, confirmed task removal, window controls, native notices, HTTP guidance, automatic desktop reconnect")
    finally:
        server.shutdown()


if __name__ == "__main__":
    main()
