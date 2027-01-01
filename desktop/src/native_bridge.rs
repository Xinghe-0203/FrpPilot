//! Small allowlisted bridge to the exact authenticated loopback WebView.
//! No shell, filesystem path, executable or script can be supplied by the UI.
use super::*;
use serde_json::{json, Value};

pub fn script(origin: &url::Origin) -> String {
    include_str!("native_bridge.js")
        .replace(
            "__OWNED_ORIGIN__",
            &json!(origin.ascii_serialization()).to_string(),
        )
        .replace("__PLATFORM__", &json!(std::env::consts::OS).to_string())
        .replace(
            "__CUSTOM_TITLEBAR__",
            if cfg!(windows) { "true" } else { "false" },
        )
}

pub fn startup_status<R: tauri::Runtime>(app: &tauri::AppHandle<R>) -> Value {
    #[cfg(windows)]
    let login = match windows_startup::status(&app.package_info().name) {
        Ok(state) => json!({
            "supported":true,
            "registered":state.registered,
            "blockedByWindows":state.blocked_by_windows,
            "enabled":state.enabled(),
        }),
        Err(error) => json!({"supported":true,"enabled":false,"error":error}),
    };
    #[cfg(not(windows))]
    let login = match startup_enabled(app) {
        Ok(enabled) => json!({"supported":true,"enabled":enabled}),
        Err(error) => json!({"supported":true,"enabled":false,"error":error}),
    };
    #[cfg(windows)]
    let boot = (|| -> Result<Value, &'static str> {
        if !windows_boot_task::normal_task_exists()? {
            return Ok(json!({"supported":true,"enabled":false,"registered":false,"running":false,"state":"missing","requiresElevation":true}));
        }
        let root = app.path().app_local_data_dir().map_err(|_| "无法定位数据目录")?.join("service");
        let exe = executable().map_err(|_| "无法定位程序")?;
        let state = windows_boot_task::call(windows_boot_task::Operation::Status, &exe, &root, "", false)?;
        let history = if state.missing() { None } else { windows_background::last_startup(&root) };
        Ok(json!({"supported":true,"enabled":state.enabled,"registered":!state.missing(),"running":state.active(),"state":state.state,"lastResult":format!("0x{:08X}",state.result as u32),"requiresElevation":state.missing(),"history":history}))
    })().unwrap_or_else(|error|json!({"supported":true,"enabled":false,"registered":false,"running":false,"state":"unknown","error":error,"requiresElevation":false}));
    #[cfg(not(windows))]
    let boot = json!({"supported":false,"enabled":false,"registered":false,"running":false,"state":"unsupported","requiresElevation":false});
    let lifecycle = app.state::<ShutdownState>();
    let busy = lifecycle.boot_transition.load(Ordering::Acquire);
    // The bridge has authenticated the manager before dispatch. Use the
    // actual backend attached to this window, never infer it from a task or file.
    #[cfg(windows)]
    let manager = if busy
        || lifecycle.daemon_failed.load(Ordering::Acquire)
        || lifecycle.phase.load(Ordering::Acquire) != 0
    {
        None
    } else {
        app.state::<Mutex<Option<Backend>>>().lock().ok().and_then(|slot| {
            let backend = slot.as_ref()?;
            match (&backend.child, &backend.background) {
                (Some(_), None) => Some(json!({
                    "kind":"desktop",
                    "recoveryResult":backend.recovery_result.map(|code| format!("0x{:08X}",code as u32))
                })),
                (None, Some(_)) => Some(json!({"kind":"background"})),
                _ => None,
            }
        })
    };
    #[cfg(not(windows))]
    let manager = Value::Null;
    json!({"platform":std::env::consts::OS,"login":login,"boot":boot,"busy":busy,"manager":manager})
}

fn enabled(payload: Option<Value>) -> Result<bool, &'static str> {
    let payload = payload.ok_or("缺少启动设置")?;
    let object = payload.as_object().ok_or("启动设置无效")?;
    if object.len() != 1 {
        return Err("启动设置无效");
    }
    object
        .get("enabled")
        .and_then(Value::as_bool)
        .ok_or("启动设置无效")
}

pub fn navigate<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    next: &Url,
    expected: &url::Origin,
    identity: &Arc<()>,
    _saving: &Arc<AtomicBool>,
) -> bool {
    let Some(path) = next.path().strip_prefix("/__native/bridge/") else {
        return false;
    };
    if next.origin() != *expected || next.fragment().is_some() {
        return true;
    }
    let mut parts = path.split('/');
    let (Some(id), Some(action), None) = (parts.next(), parts.next(), parts.next()) else {
        return true;
    };
    if id.is_empty() || id.len() > 16 || !id.bytes().all(|b| b.is_ascii_digit()) {
        return true;
    }
    let query: Vec<_> = next.query_pairs().collect();
    if query.len() > 1
        || query
            .first()
            .is_some_and(|(key, value)| key != "payload" || value.len() > 128)
    {
        return true;
    }
    let payload = match query.first() {
        Some((_, value)) => match serde_json::from_str(value) {
            Ok(value) => Some(value),
            Err(_) => return true,
        },
        None => None,
    };
    // Only presentation actions skip the daemon probe. In particular dragging
    // must begin before pointerup. Closing the window is a minimize action.
    if matches!(
        action,
        "start-drag" | "minimize" | "close" | "toggle-maximize"
    ) && payload.is_none()
    {
        let lifecycle = app.state::<ShutdownState>();
        if lifecycle.phase.load(Ordering::Acquire) == 0
            && !lifecycle.daemon_failed.load(Ordering::Acquire)
        {
            if let Some(w) = app.get_webview_window("main") {
                let result = match action {
                    "start-drag" => w.start_dragging(),
                    "minimize" | "close" => w.minimize(),
                    "toggle-maximize" => w.is_maximized().and_then(|maximized| {
                        if maximized {
                            w.unmaximize()
                        } else {
                            w.maximize()
                        }
                    }),
                    _ => unreachable!(),
                };
                let reply = if result.is_ok() {
                    json!({"ok":true,"value":null})
                } else {
                    json!({"ok":false,"error":"无法调整窗口"})
                };
                let _ = w.eval(&format!(
                    "window.__frpPilotNativeReply?.({},{});",
                    json!(id),
                    reply
                ));
            }
        }
        return true;
    }
    let app = app.clone();
    let id = id.to_owned();
    let action = action.to_owned();
    let expected = expected.clone();
    let identity = identity.clone();
    #[cfg(windows)]
    let saving = _saving.clone();
    thread::spawn(move || {
        #[cfg(windows)]
        let lifecycle = app.state::<ShutdownState>();
        #[cfg(windows)]
        let mut install_guards = None;
        if action == "set-boot-startup" {
            super::write_desktop_diagnostic(&app, "boot-registration-received", true);
        }
        let result = (|| -> Result<Value, &'static str> {
            if !owned_daemon_running(&app) || !current_dashboard(&app, &identity) {
                return Err("本机服务已停止，请重新连接");
            }
            let w = app.get_webview_window("main").ok_or("主窗口不可用")?;
            if w.url().map_err(|_| "无法验证本机页面")?.origin() != expected {
                return Err("页面地址已变化");
            }
            match action.as_str() {
                #[cfg(windows)]
                "install-update" => {
                    use native_download::install::Request;
                    let request = Request::parse(payload.ok_or("缺少更新票据")?)?;
                    // Keep both guards through the positive launch acknowledgement
                    // and the transition to shutdown. No concurrent task mutations
                    // or second download can race the installer handoff.
                    install_guards = Some((
                        OpeningGuard::try_acquire(&saving)
                            .ok_or("正在处理另一个附件，请稍后再试")?,
                        OpeningGuard::try_acquire(&lifecycle.boot_transition)
                            .ok_or("启动设置正在更新，请稍后再试")?,
                    ));
                    let root = app
                        .path()
                        .app_local_data_dir()
                        .map_err(|_| "无法定位更新目录")?
                        .join("service");
                    let cookies = w
                        .cookies_for_url(request.url(&expected)?)
                        .map_err(|_| "无法读取更新会话")?;
                    let cookie = native_download::session_header(
                        cookies.iter().map(|c| (c.name(), c.value())),
                    )
                    .ok_or("更新会话已失效，请重新连接")?;
                    drop(cookies);
                    let live = || {
                        owned_daemon_running(&app)
                            && current_dashboard(&app, &identity)
                            && w.url().is_ok_and(|url| url.origin() == expected)
                    };
                    if !live() {
                        return Err("本机服务已停止，请重新连接");
                    }
                    request.start(&expected, cookie, &root, live)?;
                    return Ok(json!({"started":true}));
                }
                "get-startup" => return Ok(startup_status(&app)),
                #[cfg(windows)]
                "test-boot-startup" if payload.is_none() => {
                    let lifecycle = app.state::<ShutdownState>();
                    let _guard = OpeningGuard::try_acquire(&lifecycle.boot_transition)
                        .ok_or("另一项启动设置正在进行")?;
                    return verify_boot_registration(&app);
                }
                #[cfg(windows)]
                "set-login-fallback" if payload.is_none() => {
                    let lifecycle = app.state::<ShutdownState>();
                    let guard = OpeningGuard::try_acquire(&lifecycle.boot_transition)
                        .ok_or("另一项启动设置正在进行")?;
                    let result = set_login_registration(&app, true, true);
                    refresh_startup_tray(&app);
                    result?;
                    drop(guard);
                    return Ok(startup_status(&app));
                }
                #[cfg(windows)]
                "open-startup-settings" if payload.is_none() => {
                    tauri_plugin_opener::open_url("ms-settings:startupapps", None::<&str>)
                        .map_err(|_| {
                            "无法打开 Windows 设置，请在任务管理器的「启动应用」中启用 FRP Pilot"
                        })?;
                }
                "set-login-startup" => {
                    let desired = enabled(payload)?;
                    let lifecycle = app.state::<ShutdownState>();
                    let _guard = OpeningGuard::try_acquire(&lifecycle.boot_transition)
                        .ok_or("另一项启动设置正在进行")?;
                    #[cfg(windows)]
                    {
                        let result = set_login_registration(&app, desired, false);
                        refresh_startup_tray(&app);
                        result?;
                    }
                    #[cfg(not(windows))]
                    if !set_autostart(&app, desired) {
                        return Err("登录自启登记失败，请检查当前桌面环境的启动应用设置和用户权限");
                    }
                    drop(_guard);
                    return Ok(startup_status(&app));
                }
                "set-boot-startup" => {
                    let desired = enabled(payload)?;
                    let lifecycle = app.state::<ShutdownState>();
                    let _guard = OpeningGuard::try_acquire(&lifecycle.boot_transition)
                        .ok_or("另一项启动设置正在进行")?;
                    #[cfg(windows)]
                    set_boot_registration(&app, desired)?;
                    #[cfg(not(windows))]
                    {
                        let _ = desired;
                        return Err("此桌面环境使用登录自启；服务器请安装 systemd 服务");
                    }
                    drop(_guard);
                    return Ok(startup_status(&app));
                }
                "remove-boot-startup" => {
                    let confirmed = payload
                        .as_ref()
                        .and_then(Value::as_object)
                        .is_some_and(|p| {
                            p.len() == 1
                                && p.get("confirmed").and_then(Value::as_bool) == Some(true)
                        });
                    if !confirmed {
                        return Err("请先确认停止后台并移除任务");
                    }
                    let lifecycle = app.state::<ShutdownState>();
                    let _guard = OpeningGuard::try_acquire(&lifecycle.boot_transition)
                        .ok_or("另一项启动设置正在进行")?;
                    #[cfg(windows)]
                    {
                        let _ = native_window_title(
                            &w,
                            "FRP Pilot - 正在安全停止后台并移除任务，界面将重新打开…",
                        );
                        let restart = match boot_operation(&app, "disable") {
                            Ok(restart) => restart,
                            Err(error) => {
                                if app.get_webview_window("main").is_none() {
                                    show_operation_recovery(&app, error);
                                }
                                return Err(error);
                            }
                        };
                        drop(_guard);
                        if restart {
                            app.restart();
                        }
                        return Ok(startup_status(&app));
                    }
                    #[cfg(not(windows))]
                    return Err("此平台没有 Windows 开机任务");
                }
                "open-data-dir" if payload.is_none() => open_data_dir(&app)?,
                "hide-to-tray" if payload.is_none() => w.hide().map_err(|_| "无法隐藏到托盘")?,
                "reconnect" if payload.is_none() => {
                    reconnect_window(&app, next_origin_url(&expected)?)?;
                }
                _ => return Err("不支持的本机操作"),
            }
            Ok(Value::Null)
        })();
        let success = result
            .as_ref()
            .is_ok_and(|value| value.get("ok") != Some(&Value::Bool(false)));
        let code = result.as_ref().ok().and_then(|v| v.get("code")?.as_i64());
        super::write_desktop_result(&app, &action, success, code);
        if let Some(w) = app
            .get_webview_window("main")
            .filter(|_| current_dashboard(&app, &identity))
        {
            let reply = match result {
                Ok(value) => json!({"ok":true,"value":value}),
                Err(error) => json!({"ok":false,"error":error}),
            };
            let _ = w.eval(&format!(
                "if(location.origin==={})window.__frpPilotNativeReply?.({},{});",
                json!(expected.ascii_serialization()),
                json!(id),
                reply
            ));
        }
        #[cfg(windows)]
        if success && install_guards.is_some() {
            // The installer has passed UAC and is waiting on our installed
            // files. Use the normal bounded shutdown, never a kill-by-name.
            request_shutdown_with_code(&app, 0);
        }
    });
    true
}

fn next_origin_url(origin: &url::Origin) -> Result<Url, &'static str> {
    Url::parse(&format!("{}/", origin.ascii_serialization())).map_err(|_| "本机地址无效")
}

#[cfg(windows)]
fn show_operation_recovery<R: tauri::Runtime>(app: &tauri::AppHandle<R>, error: &'static str) {
    app.state::<ShutdownState>()
        .daemon_failed
        .store(true, Ordering::Release);
    if let Some(existing) = app.get_webview_window("recovery") {
        let _ = existing.show();
        let _ = existing.set_focus();
        return;
    }
    let error = error.to_owned();
    let result=WebviewWindowBuilder::new(app,"recovery",WebviewUrl::App("recovery.html".into()))
        .title("FRP Pilot · 后台操作未完成")
        .inner_size(640.0,400.0).resizable(false)
        .on_page_load(move|w,event|{
            if event.event()==tauri::webview::PageLoadEvent::Finished{
                let text=json!(error);
                let _=w.eval(&format!("document.querySelector('h1').textContent='后台操作未完成';document.querySelector('p').textContent={text};"));
            }
        }).build();
    if result.is_err() {
        request_shutdown_with_code(app, 9);
    }
}

#[cfg(windows)]
fn verify_boot_registration<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
) -> Result<Value, &'static str> {
    use windows_boot_task::{call, Operation};
    let root = app
        .path()
        .app_local_data_dir()
        .map_err(|_| "无法定位数据目录")?
        .join("service");
    let exe = executable().map_err(|_| "无法定位程序")?;
    if !owned_daemon_running(app)
        || !app
            .state::<Mutex<Option<Backend>>>()
            .lock()
            .is_ok_and(|state| {
                state
                    .as_ref()
                    .is_some_and(|backend| backend.child.is_some())
            })
    {
        return Err("仅在桌面管理器正常运行且独立后台未启动时可以验证");
    }
    let probe = windows_boot_task::IdentityProbe::new(&root)?;
    let state = call(Operation::Verify, &exe, &root, "", false)?;
    if state.state != "ready" || !state.enabled || state.active() {
        return Err("任务状态已变化或验证超时，请刷新核对");
    }
    if state.result != 0 {
        return Ok(
            json!({"ok":false,"code":state.result,"message":"系统任务未完成本次验证，请核对返回码。"}),
        );
    }
    if !probe.answered() || !owned_daemon_running(app) {
        return Err("未收到本次任务的有效响应，请检查安装版本和服务状态");
    }
    Ok(
        json!({"ok":true,"code":0,"message":"任务已通过当前账户、运行权限和数据目录检查。仍需重启电脑确认登录前连接。"}),
    )
}

#[cfg(windows)]
fn set_boot_registration<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    desired: bool,
) -> Result<(), &'static str> {
    use windows_boot_task::{call, Operation};
    let exe = executable().map_err(|_| "无法定位程序")?;
    let root = app
        .path()
        .app_local_data_dir()
        .map_err(|_| "无法定位数据目录")?
        .join("service");
    let exists = windows_boot_task::normal_task_exists();
    super::write_desktop_diagnostic(app, "boot-registration-lookup", exists.is_ok());
    let exists = exists?;
    if desired && !exists {
        windows_boot_task::enroll(&exe)?;
    }
    if !exists && !desired {
        return Ok(());
    }
    let prior = call(Operation::Status, &exe, &root, "", false);
    super::write_desktop_diagnostic(app, "boot-registration-status", prior.is_ok());
    let prior = prior?;
    if desired {
        let old_login = startup_enabled(app);
        super::write_desktop_diagnostic(app, "boot-registration-login-read", old_login.is_ok());
        let old_login = old_login?;
        let result = switch_to_boot(
            prior.enabled && !prior.missing(),
            old_login,
            |op| {
                let active =
                    call(op, &exe, &root, "", false).map(|state| state.enabled && !state.missing());
                let event = if op == Operation::Enable {
                    "boot-registration-enable"
                } else {
                    "boot-registration-status"
                };
                super::write_desktop_diagnostic(app, event, active == Ok(true));
                active
            },
            |enabled| {
                let result = windows_startup::set(&app.package_info().name, enabled);
                let event = if enabled {
                    "boot-registration-login-restored"
                } else {
                    "boot-registration-login-disabled"
                };
                super::write_desktop_diagnostic(app, event, result.is_ok());
                result
            },
        );
        refresh_startup_tray(app);
        return result;
    } else {
        // Preserve an already running manager and its connections. This only
        // changes the next boot; the user may stop connections in the main UI.
        let disabled = call(Operation::Disable, &exe, &root, "", false)?;
        if disabled.enabled || disabled.missing() {
            return Err("关闭开机任务未确认，请刷新核对系统登记");
        }
    }
    refresh_startup_tray(app);
    Ok(())
}

// Keep the existing approved login entry until Task Scheduler has actually
// confirmed the new registration. A timeout may leave the task indeterminate.
#[cfg(windows)]
fn switch_to_boot(
    old_boot: bool,
    old_login: bool,
    mut task: impl FnMut(windows_boot_task::Operation) -> Result<bool, &'static str>,
    mut set_login: impl FnMut(bool) -> Result<(), &'static str>,
) -> Result<(), &'static str> {
    use windows_boot_task::Operation;
    // A repeated enable must not remove an intentional dual startup choice.
    if old_boot {
        return Ok(());
    }
    if !task(Operation::Enable)? {
        return Err("启用开机任务未确认，请刷新核对系统登记");
    }
    if !old_login {
        return Ok(());
    }
    set_login(false).map_err(|_| "开机任务已启用，关闭登录自启未确认，请核对两项系统登记")?;
    // If the task was disabled or disappeared concurrently, restore only our
    // owned Run entry, respecting Windows Startup Apps approval as usual.
    if task(Operation::Status) != Ok(true) {
        set_login(true)
            .map_err(|_| "开机任务状态已变化，登录自启恢复未确认，请核对两项系统登记")?;
        return Err("开机任务状态已变化，已恢复登录自启，请刷新后重试");
    }
    Ok(())
}

#[cfg(windows)]
fn set_login_registration<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    desired: bool,
    keep_boot: bool,
) -> Result<(), &'static str> {
    use windows_boot_task::{call, Operation};
    let name = &app.package_info().name;
    if !desired {
        return windows_startup::set(name, false);
    }
    if windows_boot_task::mutations_uncertain() {
        return Err("上一次任务操作状态不确定，请先重新打开程序并核对");
    }
    // Validate task ownership before changing Run. Keep an enabled boot task
    // intact until the replacement is both registered and approved by Windows.
    let boot = if windows_boot_task::normal_task_exists()? {
        let exe = executable().map_err(|_| "无法定位程序")?;
        let root = app
            .path()
            .app_local_data_dir()
            .map_err(|_| "无法定位数据目录")?
            .join("service");
        let state = call(Operation::Status, &exe, &root, "", false)?;
        state.enabled.then_some((exe, root))
    } else {
        None
    };
    if keep_boot && boot.is_none() {
        return Err("开机任务已关闭，请刷新启动状态");
    }
    let login = windows_startup::register(name, true);
    super::write_desktop_diagnostic(app, "login-registration-write", login.is_ok());
    let login = login?;
    super::write_desktop_diagnostic(app, "login-registration-approved", login.enabled());
    if keep_boot {
        return Ok(());
    }
    let Some((exe, root)) = boot else {
        return Ok(());
    };
    switch_from_boot(
        login,
        |enabled| {
            let op = if enabled {
                Operation::Enable
            } else {
                Operation::Disable
            };
            let state = call(op, &exe, &root, "", false);
            let verified = state
                .as_ref()
                .is_ok_and(|s| !s.missing() && s.enabled == enabled);
            let event = if enabled {
                "login-boot-restore"
            } else {
                "login-boot-disable"
            };
            super::write_desktop_diagnostic(app, event, verified);
            state?;
            verified
                .then_some(())
                .ok_or("切换启动方式未确认，请刷新核对两项系统登记")
        },
        || windows_startup::enabled(name),
    )
}

#[cfg(windows)]
fn switch_from_boot(
    login: windows_startup::LoginStatus,
    mut set_boot: impl FnMut(bool) -> Result<(), &'static str>,
    verify_login: impl FnOnce() -> Result<bool, &'static str>,
) -> Result<(), &'static str> {
    if !login.enabled() {
        // The user must enable the restored item in Windows Startup Apps.
        return Ok(());
    }
    set_boot(false)?;
    // Registry state may have changed while Task Scheduler was busy.
    if verify_login() != Ok(true) {
        set_boot(true).map_err(|_| "登录自启状态已变化，恢复开机任务未确认，请核对两项系统登记")?;
        return Err("登录自启状态已变化，已恢复开机任务，请刷新后重试");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn startup_changes_reject_ambiguous_or_extended_payloads() {
        assert_eq!(enabled(Some(json!({"enabled":true}))).unwrap(), true);
        assert_eq!(enabled(Some(json!({"enabled":false}))).unwrap(), false);
        for payload in [
            None,
            Some(Value::Null),
            Some(json!(true)),
            Some(json!({})),
            Some(json!({"enabled":"true"})),
            Some(json!({"enabled":true,"path":"C:/other.exe"})),
        ] {
            assert!(enabled(payload).is_err());
        }
    }

    #[cfg(windows)]
    #[test]
    fn boot_switch_preserves_login_on_timeout_or_unconfirmed_enable() {
        for response in [Err("timeout"), Ok(false)] {
            let result = switch_to_boot(false, true, |_| response, |_| panic!("login removed"));
            assert!(result.is_err());
        }
        // A disabled entry or a concurrent new login choice is left alone.
        switch_to_boot(false, false, |_| Ok(true), |_| panic!("login changed")).unwrap();
        switch_to_boot(
            true,
            true,
            |_| panic!("already enabled"),
            |_| panic!("fallback removed"),
        )
        .unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn boot_switch_restores_login_if_new_task_is_lost() {
        for status in [Err("timeout"), Ok(false), Ok(true)] {
            let calls = std::cell::RefCell::new(Vec::new());
            let result = switch_to_boot(
                false,
                true,
                |op| {
                    let enable = op == windows_boot_task::Operation::Enable;
                    calls
                        .borrow_mut()
                        .push(if enable { "enable" } else { "verify" });
                    if enable {
                        Ok(true)
                    } else {
                        status
                    }
                },
                |login| {
                    calls
                        .borrow_mut()
                        .push(if login { "restore" } else { "disable" });
                    Ok(())
                },
            );
            let mut expected = vec!["enable", "disable", "verify"];
            if status != Ok(true) {
                expected.push("restore");
            }
            assert_eq!(calls.into_inner(), expected);
            assert_eq!(result.is_ok(), status == Ok(true));
        }
        let result = switch_to_boot(
            false,
            true,
            |op| Ok(op == windows_boot_task::Operation::Enable),
            |login| if login { Err("blocked") } else { Ok(()) },
        );
        assert!(result.unwrap_err().contains("恢复未确认"));
    }

    #[cfg(windows)]
    #[test]
    fn blocked_login_keeps_boot_untouched_until_approved() {
        let mut login = windows_startup::LoginStatus {
            registered: true,
            blocked_by_windows: true,
        };
        switch_from_boot(login, |_| panic!("boot task changed"), || unreachable!()).unwrap();
        login.blocked_by_windows = false;
        for approved in [true, false] {
            let mut operations = Vec::new();
            let result = switch_from_boot(
                login,
                |value| {
                    operations.push(value);
                    Ok(())
                },
                || Ok(approved),
            );
            assert_eq!(result.is_ok(), approved);
            if approved {
                assert_eq!(operations, [false]);
            } else {
                assert_eq!(operations, [false, true]);
            }
        }
    }
}
