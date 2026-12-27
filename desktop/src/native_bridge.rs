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
        Ok(json!({"supported":true,"enabled":state.enabled,"registered":!state.missing(),"running":state.active(),"state":state.state,"lastResult":format!("0x{:08X}",state.result as u32),"requiresElevation":state.missing()}))
    })().unwrap_or_else(|error|json!({"supported":true,"enabled":false,"registered":false,"running":false,"state":"unknown","error":error,"requiresElevation":false}));
    #[cfg(not(windows))]
    let boot = json!({"supported":false,"enabled":false,"registered":false,"running":false,"state":"unsupported","requiresElevation":false});
    json!({"platform":std::env::consts::OS,"login":login,"boot":boot,"busy":app.state::<ShutdownState>().boot_transition.load(Ordering::Acquire)})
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
    // Window controls do not touch storage, credentials or the daemon. In
    // particular dragging must begin before pointerup, without an HTTP probe.
    if matches!(
        action,
        "start-drag" | "minimize" | "toggle-maximize" | "close"
    ) && payload.is_none()
    {
        let lifecycle = app.state::<ShutdownState>();
        if lifecycle.phase.load(Ordering::Acquire) == 0
            && !lifecycle.daemon_failed.load(Ordering::Acquire)
        {
            if let Some(w) = app.get_webview_window("main") {
                let result = match action {
                    "start-drag" => w.start_dragging(),
                    "minimize" => w.minimize(),
                    "close" => w.hide(),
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
    thread::spawn(move || {
        if action == "set-boot-startup" {
            super::write_desktop_diagnostic(&app, "boot-registration-received", true);
        }
        let result = (|| -> Result<Value, &'static str> {
            if !owned_daemon_running(&app) {
                return Err("本机服务已停止，请重新连接");
            }
            let w = app.get_webview_window("main").ok_or("主窗口不可用")?;
            if w.url().map_err(|_| "无法验证本机页面")?.origin() != expected {
                return Err("页面地址已变化");
            }
            match action.as_str() {
                "get-startup" => return Ok(startup_status(&app)),
                "set-login-startup" => {
                    let desired = enabled(payload)?;
                    let lifecycle = app.state::<ShutdownState>();
                    let _guard = OpeningGuard::try_acquire(&lifecycle.boot_transition)
                        .ok_or("另一项启动设置正在进行")?;
                    #[cfg(windows)]
                    let previous_boot_enabled = if desired {
                        disable_boot_policy(&app)?
                    } else {
                        false
                    };
                    if !set_autostart(&app, desired) {
                        #[cfg(windows)]
                        if previous_boot_enabled {
                            let _ = set_boot_registration(&app, true);
                        }
                        return Err("登录自启登记失败，请检查 Windows 启动应用状态或系统权限");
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
                "open-data-dir" => open_data_dir(&app),
                "minimize" => w.minimize().map_err(|_| "无法最小化窗口")?,
                "toggle-maximize" => {
                    if w.is_maximized().map_err(|_| "无法读取窗口状态")? {
                        w.unmaximize()
                    } else {
                        w.maximize()
                    }
                    .map_err(|_| "无法切换窗口大小")?;
                }
                "close" => w.hide().map_err(|_| "无法隐藏窗口")?,
                "start-drag" => w.start_dragging().map_err(|_| "无法拖动窗口")?,
                "reconnect" => {
                    reconnect_window(&app, next_origin_url(&expected)?);
                }
                _ => return Err("不支持的本机操作"),
            }
            Ok(Value::Null)
        })();
        super::write_desktop_diagnostic(&app, &action, result.is_ok());
        if let Some(w) = app.get_webview_window("main") {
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
    prior?;
    if desired {
        let old_login = startup_enabled(app);
        super::write_desktop_diagnostic(app, "boot-registration-login-read", old_login.is_ok());
        let old_login = old_login?;
        let login_disabled = set_autostart(app, false);
        super::write_desktop_diagnostic(app, "boot-registration-login-disabled", login_disabled);
        if !login_disabled {
            return Err("无法关闭登录自启，未启用开机任务");
        }
        let enabled = call(Operation::Enable, &exe, &root, "", false);
        super::write_desktop_diagnostic(
            app,
            "boot-registration-enable",
            enabled.as_ref().is_ok_and(|state| state.enabled && !state.missing()),
        );
        match enabled {
            Ok(state) if state.enabled && !state.missing() => {}
            Ok(_) => {
                if old_login {
                    let _ = set_autostart(app, true);
                }
                return Err("启用开机任务未确认，请刷新核对系统登记");
            }
            Err(error) => {
                if old_login {
                    let _ = set_autostart(app, true);
                }
                return Err(error);
            }
        }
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

#[cfg(windows)]
fn disable_boot_policy<R: tauri::Runtime>(app: &tauri::AppHandle<R>) -> Result<bool, &'static str> {
    use windows_boot_task::{call, Operation};
    if !windows_boot_task::normal_task_exists()? {
        return Ok(false);
    }
    let exe = executable().map_err(|_| "无法定位程序")?;
    let root = app
        .path()
        .app_local_data_dir()
        .map_err(|_| "无法定位数据目录")?
        .join("service");
    let prior = call(Operation::Status, &exe, &root, "", false)?;
    if prior.enabled {
        call(Operation::Disable, &exe, &root, "", false)?;
    }
    Ok(prior.enabled)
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
}
