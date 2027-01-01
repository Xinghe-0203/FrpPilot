//! Native launcher. Application data uses the authenticated loopback API;
//! a fixed allowlist of native window/startup actions is scoped to its origin.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
use rand::{distributions::Alphanumeric, Rng};
use std::{
    collections::VecDeque,
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        atomic::{AtomicBool, AtomicU8, Ordering},
        mpsc, Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
};
use tauri::{
    menu::{CheckMenuItemBuilder, MenuBuilder, MenuItemBuilder},
    tray::{TrayIconBuilder, TrayIconEvent},
    Manager, RunEvent, WebviewUrl, WebviewWindowBuilder, WindowEvent,
};
#[cfg(not(windows))]
use tauri_plugin_autostart::ManagerExt;
use url::Url;
mod native_bridge;
mod native_download;
mod owned_recovery;
#[cfg(windows)]
mod windows_background;
#[cfg(windows)]
mod windows_boot_task;
#[cfg(windows)]
mod windows_privacy;
#[cfg(windows)]
mod windows_recovery;
#[cfg(windows)]
mod windows_startup;

struct Backend {
    child: Option<Child>,
    // Closing the private sender closes the actual inherited child stdin;
    // only the writer owns the potentially blocking operating-system handle.
    stdin: Option<mpsc::SyncSender<[u8; 32]>>,
    reconnect: Option<Arc<Mutex<mpsc::Receiver<(String, String)>>>>,
    reconnect_pending: Option<String>,
    origin: Option<url::Origin>,
    identity: Arc<()>,
    #[cfg(windows)]
    background: Option<windows_background::Endpoint>,
    // Keep the cause of this session's fallback even when a later identity
    // test overwrites Task Scheduler's LastTaskResult.
    #[cfg(windows)]
    recovery_result: Option<i64>,
}
// Keep the outer bound comfortably above the daemon's bounded HTTP drain and
// parallel child cleanup. A second quit request never shortens this interval.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(90);
const FORCE_REAP_GRACE: Duration = Duration::from_secs(5);
#[derive(Default)]
struct ShutdownState {
    phase: AtomicU8, // 0 accepting, 1 draining, 2 complete
    starting: AtomicBool,
    daemon_failed: AtomicBool,
    recovering: AtomicBool,
    boot_transition: AtomicBool,
    preferences_opening: AtomicBool,
    reconnecting: AtomicBool,
}

impl Backend {
    fn shutdown(&mut self) -> bool {
        drop(self.stdin.take());
        // A detached Scheduler-owned manager is never killed on GUI exit.
        let Some(child) = self.child.as_mut() else {
            return true;
        };
        let until = Instant::now() + SHUTDOWN_GRACE;
        loop {
            match child.try_wait() {
                Ok(Some(status)) => return status.success(),
                Ok(None) | Err(_) if Instant::now() < until => {
                    thread::sleep(Duration::from_millis(50))
                }
                _ => break,
            }
        }
        let _ = child.kill();
        let until = Instant::now() + FORCE_REAP_GRACE;
        while Instant::now() < until {
            match child.try_wait() {
                Ok(None) => thread::sleep(Duration::from_millis(50)),
                _ => break,
            }
        }
        false
    }
}
impl Drop for Backend {
    fn drop(&mut self) {
        // Normal explicit shutdown already consumed the private stdin.
        if self.stdin.is_some() {
            let _ = self.shutdown();
        }
    }
}

// Keep the native message loop responsive while the daemon drains and stops
// child connections. The process owns this state, never the external WebView.
fn request_shutdown<R: tauri::Runtime>(app: &tauri::AppHandle<R>) {
    if app
        .state::<ShutdownState>()
        .boot_transition
        .load(Ordering::Acquire)
    {
        if let Some(w) = app.get_webview_window("main") {
            let _ = native_window_title(&w, "FRP Pilot - 启动设置正在更新，请稍后再退出。");
        }
        if let Some(w) = app.get_webview_window("preferences") {
            let _ = w.eval("document.getElementById('boot-result').textContent='正在完成计划任务操作，请稍后退出。'");
        }
        return;
    }
    request_shutdown_with_code(app, 0);
}

// A normal close keeps the window on the taskbar and the manager alive.
// Only the explicit Quit command (or closing the error screen) stops it.
fn handle_window_close<R: tauri::Runtime>(window: &tauri::WebviewWindow<R>) {
    let app = window.app_handle().clone();
    let dashboard = window.label() == "main";
    window.on_window_event(move |event| {
        if let WindowEvent::CloseRequested { api, .. } = event {
            api.prevent_close();
            if dashboard {
                if let Some(main) = app.get_webview_window("main") {
                    let _ = main.minimize();
                }
            } else {
                request_shutdown(&app);
            }
        }
    });
}

// Linux WebKit must release its views while GTK is still dispatching events.
// Run only on the shutdown worker. A regular close request is intercepted by
// the dashboard and would minimize the window instead of releasing its view.
#[cfg(target_os = "linux")]
fn drain_linux_views<R: tauri::Runtime>(app: &tauri::AppHandle<R>) -> bool {
    let deadline = Instant::now() + Duration::from_secs(3);
    for view in app.webview_windows().into_values() {
        if view.destroy().is_err() && app.get_webview_window(view.label()).is_some() {
            return false;
        }
    }
    while !app.webview_windows().is_empty() {
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(Duration::from_millis(10));
    }
    // Tauri removes the managed window during the Destroyed callback. Wait
    // for that dispatch to unwind before letting the exit request overtake it.
    let (tx, rx) = mpsc::channel();
    app.run_on_main_thread(move || {
        let _ = tx.send(());
    })
    .is_ok()
        && rx
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .is_ok()
        && app.webview_windows().is_empty()
}

fn request_shutdown_with_code<R: tauri::Runtime>(app: &tauri::AppHandle<R>, code: i32) {
    let closing = app.state::<ShutdownState>();
    if closing
        .phase
        .compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }
    if let Some(w) = app.get_webview_window("main") {
        let attached = app
            .state::<Mutex<Option<Backend>>>()
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|b| b.child.is_none());
        let _ = native_window_title(
            &w,
            if attached {
                "FRP Pilot - 关闭界面，保留后台连接…"
            } else {
                "FRP Pilot - 正在安全停止连接…"
            },
        );
    }
    let app = app.clone();
    thread::spawn(move || {
        // Launch readiness may take 25s; error paths own a full 95s cleanup.
        let until = Instant::now() + Duration::from_secs(125);
        while app
            .state::<ShutdownState>()
            .starting
            .load(Ordering::Acquire)
            && Instant::now() < until
        {
            thread::sleep(Duration::from_millis(50));
        }
        #[cfg(target_os = "linux")]
        let drained = drain_linux_views(&app);
        #[cfg(not(target_os = "linux"))]
        let drained = true;
        if !drained {
            eprintln!("Linux WebView shutdown was not confirmed before the deadline");
        }
        let backend = app.state::<Mutex<Option<Backend>>>().lock().unwrap().take();
        let startup_finished = !app
            .state::<ShutdownState>()
            .starting
            .load(Ordering::Acquire);
        let clean = backend
            .map(|mut backend| backend.shutdown())
            .unwrap_or(startup_finished);
        app.state::<ShutdownState>()
            .phase
            .store(2, Ordering::Release);
        app.exit(if clean && drained { code } else { 5 });
    });
}

// Avoid sending a cached WebView session to an obviously stale/rebound
// localhost port after the owned daemon has exited or shutdown started.
fn owned_daemon_running<R: tauri::Runtime>(app: &tauri::AppHandle<R>) -> bool {
    let lifecycle = app.state::<ShutdownState>();
    if lifecycle.phase.load(Ordering::Acquire) != 0
        || lifecycle.daemon_failed.load(Ordering::Acquire)
    {
        return false;
    }
    let state = app.state::<Mutex<Option<Backend>>>();
    let Ok(mut guard) = state.lock() else {
        return false;
    };
    let Some(backend) = guard.as_mut() else {
        return false;
    };
    if let Some(child) = backend.child.as_mut() {
        return matches!(child.try_wait(), Ok(None))
            && lifecycle.phase.load(Ordering::Acquire) == 0;
    }
    #[cfg(windows)]
    {
        let endpoint = backend.background.clone();
        drop(guard);
        // Do not leak the browser session to a new listener: verify proof for
        // the exact attached origin and key before considering it owned.
        return endpoint.is_some_and(|endpoint| endpoint.probe())
            && lifecycle.phase.load(Ordering::Acquire) == 0;
    }
    #[cfg(not(windows))]
    false
}

fn reconnect_reply(line: &str) -> Option<(String, String)> {
    let mut parts = line
        .strip_prefix("FRP_PILOT_RECONNECT ")?
        .split_ascii_whitespace();
    let nonce = parts.next()?;
    let token = parts.next()?;
    if nonce.len() != 32
        || parts.next().is_some()
        || !nonce.bytes().all(|b| b.is_ascii_hexdigit())
        || (token != "ERROR"
            && (token.len() != 64 || !token.bytes().all(|b| b.is_ascii_hexdigit())))
    {
        return None;
    }
    Some((nonce.to_owned(), token.to_owned()))
}
fn reconnect_window<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    mut origin_url: Url,
) -> Result<(), &'static str> {
    let lifecycle = app.state::<ShutdownState>();
    let _flight =
        OpeningGuard::try_acquire(&lifecycle.reconnecting).ok_or("正在恢复本机会话，请稍候")?;
    // Serialize against every production path that replaces the Backend.
    let _transition = OpeningGuard::try_acquire(&lifecycle.boot_transition)
        .ok_or("启动设置正在更新，请稍后重试")?;
    if !owned_daemon_running(app) {
        return Err("本机服务已停止");
    }
    let expected = origin_url.origin();
    let state = app.state::<Mutex<Option<Backend>>>();
    let result: Result<(Url, Arc<()>), &'static str> = (|| {
        let mut guard = state.lock().map_err(|_| "本机服务繁忙")?;
        let backend = guard.as_mut().ok_or("本机服务不可用")?;
        let identity = backend.identity.clone();
        #[cfg(windows)]
        if let Some(endpoint) = backend.background.clone() {
            drop(guard);
            return endpoint.attach().map(|url| (url, identity));
        }
        if backend.origin.as_ref() != Some(&expected) {
            return Err("本机服务地址已变化");
        }
        let rx = backend.reconnect.clone().ok_or("无法恢复桌面会话")?;
        let rx = rx.lock().map_err(|_| "本机服务繁忙")?;
        // After an ambiguous timeout, never enqueue another frame until the
        // exact previous request has been drained. A late token is discarded.
        if let Some(old) = backend.reconnect_pending.as_ref() {
            let mut drained = false;
            while let Ok((reply, _)) = rx.try_recv() {
                if &reply == old {
                    drained = true;
                    break;
                }
            }
            if !drained {
                return Err("本机服务尚未回应上一次请求");
            }
            backend.reconnect_pending = None;
        }
        let nonce = format!("{:032x}", rand::random::<u128>());
        let frame: [u8; 32] = nonce
            .as_bytes()
            .try_into()
            .map_err(|_| "无法恢复桌面会话")?;
        // Never perform OS pipe I/O on the state mutex or GUI thread.
        backend
            .stdin
            .as_ref()
            .ok_or("本机服务不可用")?
            .try_send(frame)
            .map_err(|_| "本机服务恢复会话繁忙")?;
        backend.reconnect_pending = Some(nonce.clone());
        drop(guard);
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let (reply, token) = rx
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .map_err(|_| "本机服务恢复会话超时")?;
            if reply != nonce {
                continue;
            }
            // Avoid lock-order inversion: never acquire the backend mutex
            // while retaining the response lock.
            drop(rx);
            let mut guard = state.lock().map_err(|_| "本机服务繁忙")?;
            let current = guard.as_mut().ok_or("本机服务不可用")?;
            if !Arc::ptr_eq(&current.identity, &identity)
                || current.origin.as_ref() != Some(&expected)
                || current.reconnect_pending.as_deref() != Some(nonce.as_str())
            {
                return Err("本机服务身份已变化");
            }
            current.reconnect_pending = None;
            drop(guard);
            if token == "ERROR" {
                return Err("本机服务拒绝恢复会话，请稍后重试");
            }
            origin_url.set_path("/bootstrap");
            origin_url.set_query(None);
            origin_url.set_fragment(None);
            origin_url.query_pairs_mut().append_pair("token", &token);
            return Ok((origin_url, identity));
        }
    })();
    let (url, identity) = result?;
    let w = app.get_webview_window("main").ok_or("主窗口不可用")?;
    let current = || {
        state.lock().ok().is_some_and(|slot| {
            slot.as_ref()
                .is_some_and(|b| Arc::ptr_eq(&b.identity, &identity))
        })
    };
    if url.origin() != expected || !current() || !owned_daemon_running(app) || !current() {
        return Err("本机服务身份已变化，请重试");
    }
    w.navigate(url).map_err(|_| "会话恢复失败，请重试")?;
    let _ = native_window_title(&w, "FRP Pilot");
    Ok(())
}

fn ready_url(line: &str) -> Option<Url> {
    let value = line.trim().strip_prefix("FRP_PILOT_READY ")?;
    let url = Url::parse(value).ok()?;
    if url.scheme() == "http"
        && url.host_str() == Some("127.0.0.1")
        && url.port().is_some_and(|p| p != 0)
        && url.path() == "/"
        && url.query().is_none()
        && url.fragment().is_none()
        && url.username().is_empty()
        && url.password().is_none()
    {
        Some(url)
    } else {
        None
    }
}

// External navigation is always denied in the embedded dashboard. Only these
// exact official HTTPS references may be handed to the OS browser.
fn official_external_url(url: &Url) -> bool {
    if url.scheme() != "https"
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return false;
    }
    let path = url.path();
    match url.host_str() {
        Some("gofrp.org") => matches!(path, "/zh-cn/docs/" | "/zh-cn/docs"),
        Some("github.com") => {
            if matches!(
                path,
                "/fatedier/frp" | "/Xinghe-0203/FrpPilot" | "/Xinghe-0203/FrpPilot/releases"
            ) {
                return true;
            }
            let Some(path) = path.strip_prefix("/Xinghe-0203/FrpPilot/releases/") else {
                return false;
            };
            let parts: Vec<_> = path.split('/').collect();
            let stable_tag = |tag: &str| {
                tag.strip_prefix('v').is_some_and(|v| {
                    let numbers: Vec<_> = v.split('.').collect();
                    numbers.len() == 3
                        && numbers.iter().all(|n| {
                            !n.is_empty()
                                && n.len() <= 9
                                && n.bytes().all(|b| b.is_ascii_digit())
                                && (n.len() == 1 || !n.starts_with('0'))
                        })
                })
            };
            match parts.as_slice() {
                ["tag", tag] => stable_tag(tag),
                ["download", tag, name] if stable_tag(tag) => matches!(
                    *name,
                    "SHA256SUMS"
                        | "FRP-Pilot-windows-x64.exe"
                        | "FRP-Pilot-windows-arm64.exe"
                        | "FRP-Pilot-linux-x64.deb"
                        | "FRP-Pilot-linux-arm64.deb"
                        | "FRP-Pilot-web-linux-x64.tar.gz"
                        | "FRP-Pilot-web-linux-arm64.tar.gz"
                ),
                _ => false,
            }
        }
        _ => false,
    }
}

fn startup_enabled<R: tauri::Runtime>(app: &tauri::AppHandle<R>) -> Result<bool, &'static str> {
    #[cfg(windows)]
    {
        windows_startup::enabled(&app.package_info().name)
    }
    #[cfg(not(windows))]
    {
        app.autolaunch()
            .is_enabled()
            .map_err(|_| "无法读取系统启动登记")
    }
}

fn refresh_startup_tray<R: tauri::Runtime>(app: &tauri::AppHandle<R>) {
    if let Some(item) = app.try_state::<tauri::menu::CheckMenuItem<R>>() {
        let _ = item.set_checked(startup_enabled(app).unwrap_or(false));
    }
}

fn set_autostart<R: tauri::Runtime>(app: &tauri::AppHandle<R>, desired: bool) -> bool {
    #[cfg(windows)]
    {
        if desired {
            if windows_boot_task::mutations_uncertain() {
                refresh_startup_tray(app);
                return false;
            }
            let clear = match windows_boot_task::normal_task_exists() {
                Ok(false) => Ok(true),
                Ok(true) => (|| {
                    let root = app
                        .path()
                        .app_local_data_dir()
                        .map_err(|_| "无法读取本地数据目录")?
                        .join("service");
                    let exe = executable().map_err(|_| "无法定位程序")?;
                    let state = windows_boot_task::call(
                        windows_boot_task::Operation::Status,
                        &exe,
                        &root,
                        "",
                        false,
                    )?;
                    // A disabled task cannot start at the next boot. Its
                    // existing manager may finish normally; later GUI launches
                    // safely attach to it instead of spawning another manager.
                    Ok(!state.enabled)
                })(),
                Err(error) => Err(error),
            };
            match clear {
                Ok(true) => {}
                Ok(false) => {
                    eprintln!("Login autostart blocked: existing boot task is enabled or active");
                    refresh_startup_tray(app);
                    return false;
                }
                Err(error) => {
                    eprintln!("Login autostart blocked: {error}");
                    refresh_startup_tray(app);
                    return false;
                }
            }
        }
        let result = match windows_startup::set(&app.package_info().name, desired) {
            Ok(()) => true,
            Err(error) => {
                eprintln!("Login autostart registration failed: {error}");
                false
            }
        };
        refresh_startup_tray(app);
        return result;
    }
    #[cfg(not(windows))]
    {
        let manager = app.autolaunch();
        let Ok(original) = manager.is_enabled() else {
            return false;
        };
        if original == desired {
            refresh_startup_tray(app);
            return true;
        }
        let result = if desired {
            manager.enable()
        } else {
            manager.disable()
        };
        if result.is_ok() && manager.is_enabled().ok() == Some(desired) {
            refresh_startup_tray(app);
            return true;
        }
        // Best-effort restoration of the prior owned login registration; always
        // report failure rather than assuming the state matches the user's choice.
        let _ = if original {
            manager.enable()
        } else {
            manager.disable()
        };
        refresh_startup_tray(app);
        false
    }
}

fn show_dashboard_or_startup<R: tauri::Runtime>(app: &tauri::AppHandle<R>) {
    let failed = app
        .state::<ShutdownState>()
        .daemon_failed
        .load(Ordering::Acquire);
    for label in ["recovery", "reattaching", "main", "startup", "preferences"] {
        // A dead manager's localhost origin is permanently stale. Never show
        // its original WebView again, even during recovery-window creation.
        if label == "main" && failed {
            continue;
        }
        if let Some(w) = app.get_webview_window(label) {
            let _ = w.unminimize();
            let _ = w.show();
            let _ = w.set_focus();
            return;
        }
    }
}

#[derive(Clone, Copy)]
enum DashboardMode {
    Show,
    Tray,
    Minimized,
}

fn current_dashboard<R: tauri::Runtime>(app: &tauri::AppHandle<R>, identity: &Arc<()>) -> bool {
    let lifecycle = app.state::<ShutdownState>();
    lifecycle.phase.load(Ordering::Acquire) == 0
        && !lifecycle.daemon_failed.load(Ordering::Acquire)
        && app
            .state::<Mutex<Option<Backend>>>()
            .lock()
            .is_ok_and(|slot| {
                slot.as_ref()
                    .is_some_and(|b| Arc::ptr_eq(&b.identity, identity))
            })
}

fn monitor_daemon<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    test: bool,
    recovery_test: Option<(PathBuf, u16)>,
    attached_background: bool,
    launched_at_login: bool,
    _rebuild: impl Fn(Url, Arc<()>, DashboardMode, bool) -> tauri::Result<tauri::WebviewWindow<R>>
        + Send
        + 'static,
) {
    std::thread::spawn(move || {
        let mut retries = owned_recovery::Budget::default();
        loop {
            std::thread::sleep(Duration::from_millis(if attached_background {
                1000
            } else {
                500
            }));
            let lifecycle = app.state::<ShutdownState>();
            if lifecycle.phase.load(Ordering::Acquire) != 0 {
                return;
            }
            if owned_daemon_running(&app) {
                continue;
            }
            if lifecycle.phase.load(Ordering::Acquire) != 0 {
                return;
            }
            // A deliberate handoff discards the WebView before stopping the
            // old manager. While a credential prompt is open, a still-live
            // page must never keep polling a dead manager's port.
            if lifecycle.boot_transition.load(Ordering::Acquire)
                && app.get_webview_window("main").is_none()
            {
                continue;
            }
            if lifecycle.daemon_failed.load(Ordering::Acquire)
                && app.get_webview_window("main").is_none()
            {
                return;
            }
            if test {
                eprintln!("Owned manager exited unexpectedly during desktop smoke");
                request_shutdown_with_code(&app, 9);
                return;
            }
            // Prevent last-window auto-exit during the short recovery transition.
            // Destroy, not close/hide: otherwise polling JavaScript could send
            // a session cookie to a process rebinding the dead daemon's port.
            let restore = if (attached_background || launched_at_login)
                && recovery_test.is_none()
                && !lifecycle.daemon_failed.load(Ordering::Acquire)
                && retries.reserve(Instant::now())
            {
                app.get_webview_window("main").map(|main| {
                    if !main.is_visible().unwrap_or(false) {
                        DashboardMode::Tray
                    } else if main.is_minimized().unwrap_or(false) {
                        DashboardMode::Minimized
                    } else {
                        DashboardMode::Show
                    }
                })
            } else {
                None
            };
            lifecycle.daemon_failed.store(true, Ordering::Release);
            lifecycle.recovering.store(true, Ordering::Release);
            if let Some(main) = app.get_webview_window("main") {
                if main.destroy().is_err() {
                    lifecycle.recovering.store(false, Ordering::Release);
                    request_shutdown_with_code(&app, 9);
                    return;
                }
            }
            let deadline = Instant::now() + Duration::from_secs(3);
            while app.get_webview_window("main").is_some() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(25));
            }
            if app.get_webview_window("main").is_some() {
                lifecycle.recovering.store(false, Ordering::Release);
                request_shutdown_with_code(&app, 9);
                return;
            }
            if lifecycle.phase.load(Ordering::Acquire) != 0 {
                lifecycle.recovering.store(false, Ordering::Release);
                return;
            }
            write_desktop_diagnostic(&app, "manager-unreachable", false);
            // Defer any replacement until registration has settled. The
            // monitor does not own the in-flight scheduler operation.
            while lifecycle.boot_transition.load(Ordering::Acquire) {
                if lifecycle.phase.load(Ordering::Acquire) != 0 {
                    lifecycle.recovering.store(false, Ordering::Release);
                    return;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            if let Some(mode) = restore {
                let result = if attached_background {
                    #[cfg(windows)]
                    {
                        windows_recovery::reattach(&app, mode, &_rebuild)
                    }
                    #[cfg(not(windows))]
                    {
                        Err(())
                    }
                } else {
                    owned_recovery::restart(&app, launched_at_login, mode, &_rebuild)
                };
                let operation = if attached_background {
                    "background-reattach"
                } else {
                    "login-manager-restart"
                };
                write_desktop_diagnostic(&app, operation, result.is_ok());
                if result.is_ok() {
                    lifecycle.recovering.store(false, Ordering::Release);
                    continue;
                }
                if lifecycle.phase.load(Ordering::Acquire) != 0 {
                    lifecycle.recovering.store(false, Ordering::Release);
                    return;
                }
            }
            let fixture = recovery_test.clone();
            let fixture_started = AtomicBool::new(false);
            let recovery = WebviewWindowBuilder::new(
                &app,
                "recovery",
                WebviewUrl::App("recovery.html".into()),
            )
            .title("FRP Pilot · 服务意外退出")
            .inner_size(640.0, 400.0)
            .resizable(false)
            .on_page_load(move |w, event| {
                if event.event() == tauri::webview::PageLoadEvent::Finished && event.url().path() == "/recovery.html" {
                    if let Some((dir, port)) = fixture.clone() {
                        if fixture_started.swap(true, Ordering::AcqRel) { return; }
                        let app = w.app_handle().clone();
                        std::thread::spawn(move || {
                            // Rebind the old loopback port *after* the WebView is
                            // destroyed. A hidden old dashboard would continue
                            // its 3.5s polling and expose its session here.
                            let test_result = (|| -> Result<(), &'static str> {
                                if app.get_webview_window("main").is_some() {
                                    return Err("stale dashboard remains");
                                }
                                let deadline = Instant::now() + Duration::from_secs(5);
                                let listener = loop {
                                    match std::net::TcpListener::bind(("127.0.0.1", port)) {
                                        Ok(listener) => break listener,
                                        Err(_) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(100)),
                                        Err(_) => return Err("unable to rebind fixture port"),
                                    }
                                };
                                listener.set_nonblocking(true).map_err(|_| "fixture listener failure")?;
                                let deadline = Instant::now() + Duration::from_secs(5);
                                while Instant::now() < deadline {
                                    match listener.accept() {
                                        Ok(_) => return Err("unexpected connection to stale daemon origin"),
                                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(50)),
                                        Err(_) => return Err("fixture listener failure"),
                                    }
                                    if app.get_webview_window("main").is_some() {
                                        return Err("stale dashboard reappeared");
                                    }
                                }
                                Ok(())
                            })();
                            // Expected test kill is nonzero; only clear the
                            // isolated backend/data once the child is reaped.
                            let state = app.state::<Mutex<Option<Backend>>>();
                            let mut backend = state.lock().unwrap();
                            let exited = backend.as_mut().is_some_and(|b| b.child.as_mut().is_some_and(|c| matches!(c.try_wait(), Ok(Some(_)))));
                            if exited {
                                let mut child = backend.take().unwrap();
                                drop(child.stdin.take());
                                drop(child);
                            }
                            drop(backend);
                            let cleaned = exited && std::fs::remove_dir_all(&dir).is_ok();
                            if test_result.is_ok() && exited && cleaned {
                                eprintln!("Desktop recovery destroyed stale WebView; rebound old port received no connections");
                                request_shutdown(&app);
                            } else {
                                eprintln!("Desktop recovery fixture failed: {}", test_result.err().unwrap_or("owned process exit or fixture cleanup not confirmed"));
                                request_shutdown_with_code(&app, 9);
                            }
                        });
                    }
                }
            })
            .build();
            lifecycle.recovering.store(false, Ordering::Release);
            if let Ok(w) = recovery {
                handle_window_close(&w);
            } else {
                // Never restore the stale WebView on recovery creation failure.
                request_shutdown_with_code(&app, 9);
            }
            return;
        }
    });
}

fn open_data_dir<R: tauri::Runtime>(app: &tauri::AppHandle<R>) -> Result<(), &'static str> {
    // No path argument from the WebView. The dedicated daemon directory is
    // created by the authenticated service and never used as an installer target.
    let root = app
        .path()
        .app_local_data_dir()
        .map_err(|_| "无法定位本地数据目录")?;
    open_service_dir(&root, |path| {
        tauri_plugin_opener::open_path(path, None::<&str>).map_err(|_| "无法启动系统文件管理器")
    })
}

fn open_service_dir(
    root: &Path,
    open: impl FnOnce(&Path) -> Result<(), &'static str>,
) -> Result<(), &'static str> {
    let path = root.join("service");
    let meta = std::fs::symlink_metadata(&path).map_err(|_| "无法访问本地数据目录")?;
    if !meta.is_dir() || meta.file_type().is_symlink() {
        return Err("本地数据目录类型异常，已拒绝打开");
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return Err("本地数据目录为重解析点，已拒绝打开");
        }
    }
    open(&path)
}

fn update_startup_window<R: tauri::Runtime>(
    window: &tauri::WebviewWindow<R>,
    outcome: Option<bool>,
) {
    let state = startup_enabled(window.app_handle()).ok();
    let status = match state {
        Some(true) => "已登记登录自启",
        Some(false) => "未登记登录自启（手动打开）",
        None => "无法读取系统登记状态",
    };
    let result = match outcome {
        Some(true) => "系统登记已更新并验证",
        Some(false) => "操作失败，已尝试还原原有登记，请核对当前状态",
        None => "",
    };
    // Only fixed literals are inserted into this trusted local settings page.
    let _ = window.eval(&format!(
        "document.getElementById('startup-state').textContent='{status}';document.getElementById('startup-result').textContent='{result}'"
    ));
}

#[cfg(windows)]
fn render_boot_status<R: tauri::Runtime>(app: &tauri::AppHandle<R>, result: Option<&str>) {
    use windows_boot_task::{call, Operation};
    let state = (|| {
        let dir = app
            .path()
            .app_local_data_dir()
            .map_err(|_| "无法读取本地数据目录")?
            .join("service");
        let exe = executable().map_err(|_| "无法定位程序")?;
        if !windows_boot_task::normal_task_exists()? {
            return Ok(windows_boot_task::Snapshot {
                state: "missing".into(),
                enabled: false,
                created: false,
                result: 0,
                instances: 0,
            });
        }
        call(Operation::Status, &exe, &dir, "", false)
    })();
    let Some(w) = app.get_webview_window("preferences") else {
        return;
    };
    let needs_enrollment = state.as_ref().is_ok_and(|s| s.missing());
    let (status, registration, runtime, last, can_enable, can_start, can_stop, can_disable) =
        match state {
            Ok(s) if s.missing() => (
                "尚需管理员登记".to_owned(),
                "无".to_owned(),
                "未运行".to_owned(),
                "无".to_owned(),
                false,
                false,
                false,
                false,
            ),
            Ok(s) => {
                let running = s.active();
                let runtime = if running {
                    "计划任务活动（不代表 FRP 登录）"
                } else {
                    "任务未运行"
                };
                (
                    if s.enabled {
                        "已登记开机任务"
                    } else {
                        "任务已禁用"
                    }
                    .to_owned(),
                    "当前用户所有".to_owned(),
                    runtime.to_owned(),
                    format!("0x{:08X}", s.result as u32),
                    !s.enabled,
                    !running && s.enabled,
                    running,
                    true,
                )
            }
            Err(_) => (
                "任务状态未知或登记冲突".to_owned(),
                "未核实".to_owned(),
                "未核实".to_owned(),
                "未核实".to_owned(),
                false,
                false,
                false,
                false,
            ),
        };
    let value = serde_json::json!({"status":status,"registration":registration,"runtime":runtime,"last":last,
        "result":result.unwrap_or(""),"enable":can_enable,"enrollment":needs_enrollment,"start":can_start,"stop":can_stop,"disable":can_disable});
    let script = format!(
        r#"(() => {{const v={value};
        document.getElementById('boot-panel').hidden=false;
        document.getElementById('boot-facts').hidden=false;
        document.getElementById('boot-enrollment-note').hidden=!v.enrollment;
        for (const [id,text] of Object.entries({{'boot-state':v.status,'boot-registration':v.registration,
            'boot-runtime':v.runtime,'boot-last-result':v.last,'boot-result':v.result}})) document.getElementById(id).textContent=text;
        for (const id of ['enable','start','stop','disable']) document.getElementById('boot-'+id).hidden=!v[id];
    }})();"#
    );
    let _ = w.eval(&script);
}

fn refresh_boot_ui<R: tauri::Runtime>(w: &tauri::WebviewWindow<R>) {
    #[cfg(windows)]
    {
        let app = w.app_handle().clone();
        std::thread::spawn(move || render_boot_status(&app, None));
    }
    #[cfg(not(windows))]
    {
        let _ = w.eval("document.getElementById('boot-unavailable').hidden=false");
    }
}

#[cfg(windows)]
fn discard_dashboard<R: tauri::Runtime>(app: &tauri::AppHandle<R>) -> Result<(), &'static str> {
    // Mark old origin permanently stale BEFORE any manager stop, never hide it.
    app.state::<ShutdownState>()
        .daemon_failed
        .store(true, Ordering::Release);
    if let Some(w) = app.get_webview_window("main") {
        w.destroy().map_err(|_| "无法安全关闭旧界面")?;
    }
    let deadline = Instant::now() + Duration::from_secs(3);
    while app.get_webview_window("main").is_some() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(25));
    }
    if app.get_webview_window("main").is_some() {
        return Err("旧界面尚未安全关闭");
    }
    Ok(())
}

#[cfg(windows)]
fn boot_operation<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    action: &'static str,
) -> Result<bool, &'static str> {
    use windows_boot_task::{call, Operation};
    let root = app
        .path()
        .app_local_data_dir()
        .map_err(|_| "无法读取本地数据目录")?
        .join("service");
    let exe = executable().map_err(|_| "无法定位程序")?;
    let status = || call(Operation::Status, &exe, &root, "", false);
    let prior = status()?;
    if action == "refresh" {
        return Ok(false);
    }
    if action == "enable" || action == "start" {
        if action == "start" && (prior.missing() || !prior.enabled) {
            return Err("请先启用开机任务");
        }
        if prior.active() {
            let endpoint = wait_background_endpoint(&root, Duration::from_secs(8))?;
            let has_manual = app
                .state::<Mutex<Option<Backend>>>()
                .lock()
                .unwrap()
                .as_ref()
                .is_some_and(|b| b.child.is_some());
            if has_manual {
                return Err("发现冲突管理器；请先核对当前连接");
            }
            if !prior.enabled {
                call(Operation::Enable, &exe, &root, "", true)?;
            }
            if startup_enabled(app)? && !set_autostart(app, false) {
                if !prior.enabled {
                    let _ = call(Operation::Disable, &exe, &root, "", true);
                }
                return Err("无法关闭登录自启");
            }
            if app.get_webview_window("main").is_none() {
                *app.state::<Mutex<Option<Backend>>>().lock().unwrap() =
                    Some(background_backend(endpoint));
                return Ok(true);
            }
            return Ok(false);
        }
        if prior.missing() {
            return Err(
                "请先由管理员运行系统安装目录中的计划任务登记工具，再登录独立标准用户启用任务",
            );
        }
        let old_login = startup_enabled(app)?;
        if old_login && !set_autostart(app, false) {
            return Err("无法关闭原登录自启登记");
        }
        let register = if prior.missing() {
            Some(Operation::Register)
        } else if !prior.enabled {
            Some(Operation::Enable)
        } else {
            None
        };
        if let Some(op) = register {
            if call(op, &exe, &root, "", true).is_err() {
                if old_login {
                    let unchanged = status().is_ok_and(|s| {
                        s.missing() == prior.missing() && s.enabled == prior.enabled && !s.active()
                    });
                    if !unchanged || windows_startup::set(&app.package_info().name, true).is_err() {
                        return Err("计划任务登记未确认且原登录自启恢复未确认，请手动核对");
                    }
                    refresh_startup_tray(app);
                }
                return Err("计划任务登记未确认成功，请检查当前状态");
            }
        }
        let attempted = (|| {
            // Transfer ownership only after successful registration. Stop the
            // interactive manager through its private stdin, not taskkill.
            discard_dashboard(app)?;
            let backend = app.state::<Mutex<Option<Backend>>>().lock().unwrap().take();
            if let Some(mut backend) = backend {
                if !backend.shutdown() {
                    return Err("原管理服务未能安全停止");
                }
            }
            call(Operation::Start, &exe, &root, "", false)?;
            let endpoint = wait_background_endpoint(&root, Duration::from_secs(35))?;
            *app.state::<Mutex<Option<Backend>>>().lock().unwrap() =
                Some(background_backend(endpoint));
            Ok(true)
        })();
        if attempted.is_ok() {
            return attempted;
        }
        // Fail closed: disable restart before attempting authenticated stop.
        // Never force-kill a Scheduler task or delete an active registration.
        let rollback = (|| {
            let current = status()?;
            if !current.missing() {
                call(Operation::Disable, &exe, &root, "", true)?;
                if current.active() {
                    let endpoint = wait_background_endpoint(&root, Duration::from_secs(8))?;
                    endpoint.stop()?;
                    wait_task_stopped(&exe, &root)?;
                }
                if prior.missing() {
                    call(Operation::Remove, &exe, &root, "", true)?;
                } else if prior.enabled {
                    call(Operation::Enable, &exe, &root, "", true)?;
                }
            }
            if old_login {
                windows_startup::set(&app.package_info().name, true)?;
                refresh_startup_tray(app);
            }
            Ok::<(), &'static str>(())
        })();
        if rollback.is_err() {
            return Err("后台启动失败且回滚未确认，请核对系统计划任务；不会重复启动");
        }
        return Err("后台启动失败，已尝试恢复原有登记；请重新打开程序");
    }
    if action == "stop" || action == "disable" {
        if prior.missing() {
            return Ok(false);
        }
        // Temporarily disable boot/restart policy before graceful stop.
        if prior.enabled {
            call(Operation::Disable, &exe, &root, "", true)?;
        }
        let attempted = (|| {
            let disabled = status()?;
            if disabled.enabled {
                return Err("未确认后台任务已禁用");
            }
            let was_active = disabled.active();
            if was_active {
                let endpoint = wait_background_endpoint(&root, Duration::from_secs(8))?;
                let has_manual = app
                    .state::<Mutex<Option<Backend>>>()
                    .lock()
                    .unwrap()
                    .as_ref()
                    .is_some_and(|b| b.child.is_some());
                if has_manual {
                    return Err("发现冲突管理器；不会停止其他进程");
                }
                discard_dashboard(app)?;
                let backend = app.state::<Mutex<Option<Backend>>>().lock().unwrap().take();
                drop(backend); // Attached only; never kill Scheduler process.
                endpoint.stop()?;
                wait_task_stopped(&exe, &root)?;
            } else if !matches!(std::fs::symlink_metadata(root.join("desktop-endpoint.json")), Err(e) if e.kind()==std::io::ErrorKind::NotFound)
            {
                return Err("后台身份文件仍存在，请核对任务状态");
            }
            if action == "disable" {
                call(Operation::Remove, &exe, &root, "", true)?;
            } else if prior.enabled {
                call(Operation::Enable, &exe, &root, "", true)?;
            }
            // Disable returns to manual ownership on next GUI launch.
            // Stop preserves the boot registration without restarting now.
            Ok(action == "disable" && was_active)
        })();
        if attempted.is_err() && prior.enabled {
            if call(Operation::Enable, &exe, &root, "", true).is_err() {
                return Err("后台停止失败且原登记恢复未确认，请手动核对");
            }
        }
        return attempted;
    }
    Err("无效的后台任务操作")
}

#[cfg(windows)]
fn wait_task_stopped(exe: &Path, root: &Path) -> Result<(), &'static str> {
    use windows_boot_task::{call, Operation};
    let deadline = Instant::now() + Duration::from_secs(95);
    while Instant::now() < deadline {
        let state = call(Operation::Status, exe, root, "", false)?;
        if !state.active()
            && matches!(std::fs::symlink_metadata(root.join("desktop-endpoint.json")), Err(e) if e.kind()==std::io::ErrorKind::NotFound)
        {
            return Ok(());
        }
        thread::sleep(Duration::from_secs(1));
    }
    Err("后台服务未在安全时限内停止，保留任务记录")
}

#[cfg(windows)]
fn handle_boot_action<R: tauri::Runtime>(app: &tauri::AppHandle<R>, action: &'static str) {
    let lifecycle = app.state::<ShutdownState>();
    let initial_window_busy = app.get_webview_window("startup").is_some()
        && app.get_webview_window("main").is_none()
        && app
            .state::<Mutex<Option<Backend>>>()
            .try_lock()
            .map(|b| b.is_some())
            .unwrap_or(true);
    if action != "refresh"
        && (lifecycle.starting.load(Ordering::Acquire)
            || lifecycle.recovering.load(Ordering::Acquire)
            || initial_window_busy)
    {
        if let Some(w) = app.get_webview_window("preferences") {
            let _ = w.eval("document.getElementById('boot-result').textContent='管理器正在启动或恢复，请等待界面就绪后刷新并操作。'");
        }
        return;
    }
    if lifecycle.phase.load(Ordering::Acquire) != 0
        || lifecycle
            .boot_transition
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
    {
        return;
    }
    let app = app.clone();
    if let Some(w) = app.get_webview_window("preferences") {
        let _ = w.eval("document.getElementById('boot-result').textContent='正在核实并操作系统计划任务，请稍候…'");
    }
    thread::spawn(move || {
        let result = boot_operation(&app, action);
        let restart = result.as_ref().is_ok_and(|v| *v);
        render_boot_status(
            &app,
            Some(match result {
                Ok(_) if restart => "任务状态已验证。管理界面将重新打开。",
                Ok(_) => "任务状态已验证。",
                Err(error) => error,
            }),
        );
        app.state::<ShutdownState>()
            .boot_transition
            .store(false, Ordering::Release);
        if restart {
            thread::sleep(Duration::from_millis(500));
            app.restart();
        }
    });
}

// Single-flight window creation: multiple rapid tray/navigation clicks must not
// race to construct the same native WebView2 controller. Always release the
// flag on every worker exit (including panic).
struct OpeningGuard<'a>(&'a AtomicBool);
impl<'a> OpeningGuard<'a> {
    fn try_acquire(flag: &'a AtomicBool) -> Option<Self> {
        flag.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .ok()
            .map(|_| Self(flag))
    }
}
impl Drop for OpeningGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

fn open_startup_window<R: tauri::Runtime>(app: &tauri::AppHandle<R>) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
        let _ = w.eval("window.__FRP_PILOT_PENDING_STARTUP__=true;window.dispatchEvent(new CustomEvent('frp-pilot:open-startup'))");
    }
}

fn run_integrated_ui_smoke<R: tauri::Runtime>(app: &tauri::AppHandle<R>) {
    let Some(w) = app.get_webview_window("main") else {
        request_shutdown_with_code(app, 7);
        return;
    };
    let script = r#"(async()=>{
      const fail=()=>location.replace('/__desktop_smoke_fail');
      const bridge=window.__FRP_PILOT_DESKTOP__;
      if(!bridge||typeof bridge.request!=='function')return fail();
      const state=await bridge.request('get-startup');
      if(state.platform!==bridge.platform||typeof state.login.enabled!=='boolean'||typeof state.boot.registered!=='boolean')return fail();
      window.__FRP_PILOT_PENDING_STARTUP__=true;
      window.dispatchEvent(new CustomEvent('frp-pilot:open-startup'));
      const deadline=Date.now()+12000;
      while(Date.now()<deadline){
        const panel=document.querySelector('#desktop-startup-settings');
        if(panel&&panel.getClientRects().length&&panel.textContent.includes('登录后启动')&&!panel.textContent.includes('正在读取系统启动状态'))break;
        await new Promise(resolve=>setTimeout(resolve,50));
      }
      const panel=document.querySelector('#desktop-startup-settings');
      if(!panel||!panel.getClientRects().length||!panel.textContent.includes('登录后启动'))return fail();
      if(bridge.customTitlebar){
        const bar=document.querySelector('.desktop-titlebar');
        const minimize=bar?.querySelector('button[aria-label="最小化"]');
        if(!bar?.getClientRects().length||!minimize)return fail();
        minimize.click();
        await new Promise(resolve=>setTimeout(resolve,300));
        location.replace('/__desktop_integrated_minimized');
      }else location.replace('/__desktop_integrated_ok');
    })().catch(()=>location.replace('/__desktop_smoke_fail'));"#;
    if w.eval(script).is_err() {
        request_shutdown_with_code(app, 7);
    }
}

// Check the actual close button before requesting explicit shutdown. Headless
// Xvfb has no window manager to implement minimize.
fn run_close_smoke<R: tauri::Runtime>(app: &tauri::AppHandle<R>) {
    let app = app.clone();
    thread::spawn(move || {
        let Some(w) = app.get_webview_window("main") else {
            request_shutdown_with_code(&app, 7);
            return;
        };
        let result = if cfg!(windows) {
            w.eval("document.querySelector('.desktop-window-close')?.click()")
        } else {
            w.close()
        };
        let until = Instant::now() + Duration::from_secs(12);
        while result.is_ok() && Instant::now() < until {
            if app.state::<ShutdownState>().phase.load(Ordering::Acquire) != 0 {
                eprintln!("Main window close unexpectedly stopped the service");
                app.exit(7);
                return;
            }
            if (!cfg!(windows) || w.is_minimized().unwrap_or(false))
                && w.is_visible().unwrap_or(false)
                && owned_daemon_running(&app)
            {
                eprintln!("Main window close preserved managed connections");
                request_shutdown(&app);
                return;
            }
            thread::sleep(Duration::from_millis(50));
        }
        eprintln!("Main window close failed to preserve a taskbar window");
        request_shutdown_with_code(&app, 7);
    });
}

fn native_window_title<R: tauri::Runtime>(
    w: &tauri::WebviewWindow<R>,
    title: &str,
) -> Result<(), tauri::Error> {
    w.set_title(title)?;
    if w.label() == "main" && title != "FRP Pilot" {
        let message = title.strip_prefix("FRP Pilot - ").unwrap_or(title);
        let kind = if message.contains("失败") || message.contains("拒绝") {
            "error"
        } else {
            "info"
        };
        let detail = serde_json::json!({"message":message,"kind":kind});
        let _ = w.eval(&format!(
            "window.dispatchEvent(new CustomEvent('frp-pilot:notification',{{detail:{detail}}}))"
        ));
    }
    Ok(())
}

// Fixed-shape local diagnostics never contain tokens, credentials, paths,
// profile names or raw daemon output. Bound the file so tray operation is cheap.
fn write_desktop_diagnostic<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    event: &str,
    success: bool,
) {
    write_desktop_result(app, event, success, None)
}

fn write_desktop_result<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    event: &str,
    success: bool,
    task_result: Option<i64>,
) {
    if !matches!(
        event,
        "launch"
            | "manager-unreachable"
            | "background-reattach"
            | "login-manager-restart"
            | "get-startup"
            | "set-login-startup"
            | "set-login-fallback"
            | "test-boot-startup"
            | "boot-interactive-recovery"
            | "login-registration-write"
            | "login-registration-approved"
            | "login-boot-disable"
            | "login-boot-restore"
            | "open-startup-settings"
            | "set-boot-startup"
            | "boot-registration-received"
            | "boot-registration-lookup"
            | "boot-registration-status"
            | "boot-registration-login-read"
            | "boot-registration-login-disabled"
            | "boot-registration-login-restored"
            | "boot-registration-enable"
            | "remove-boot-startup"
            | "open-data-dir"
            | "save-attachment"
            | "install-update"
            | "minimize"
            | "toggle-maximize"
            | "hide-to-tray"
            | "close"
            | "start-drag"
            | "reconnect"
    ) {
        return;
    }
    let Ok(root) = app.path().app_local_data_dir() else {
        return;
    };
    let path = root.join("desktop-diagnostics.jsonl");
    if let Ok(meta) = std::fs::symlink_metadata(&path) {
        if !meta.is_file() || meta.file_type().is_symlink() {
            return;
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if meta.file_attributes() & 0x400 != 0 {
                return;
            }
        }
    }
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        if file.metadata().is_ok_and(|m| m.len() > 256 * 1024) {
            let _ = file.set_len(0);
        }
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        let mut record = serde_json::json!({"time":now,"event":event,"success":success});
        // Only the native scheduler's numeric result, never raw errors, paths
        // or command lines. Preserve the Windows bit pattern for signed HRESULTs.
        if matches!(event, "test-boot-startup" | "boot-interactive-recovery") {
            if let Some(code) = task_result {
                record["task_result"] = serde_json::json!(format!("0x{:08X}", code as u32));
            }
        }
        let _ = writeln!(file, "{record}");
    }
}

fn open_startup_window_internal<R: tauri::Runtime>(app: &tauri::AppHandle<R>, test: bool) {
    if app
        .state::<ShutdownState>()
        .preferences_opening
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }
    let app = app.clone();
    thread::spawn(move || {
        let state = app.state::<ShutdownState>();
        let _opening = OpeningGuard(&state.preferences_opening);
        if state.phase.load(Ordering::Acquire) != 0 {
            return;
        }
        if let Some(existing) = app.get_webview_window("preferences") {
            let _ = existing.show();
            let _ = existing.set_focus();
            update_startup_window(&existing, None);
            refresh_boot_ui(&existing);
            return;
        }
        let navigation_app = app.clone();
        let result = WebviewWindowBuilder::new(
            &app,
            "preferences",
            WebviewUrl::App("preferences.html".into()),
        )
        .title("FRP Pilot · 系统启动设置")
        .inner_size(580.0, 650.0)
        .resizable(false)
        .on_navigation(move |url| {
            // Local bundled app protocol only; dashboard has no capability
            // to execute these operations or navigate this settings WebView.
            let local = matches!(
                (url.scheme(), url.host_str()),
                ("tauri", Some("localhost"))
                    | ("http", Some("tauri.localhost"))
                    | ("https", Some("tauri.localhost"))
            );
            if !local || url.query().is_some() || url.fragment().is_some() {
                return false;
            }
            #[cfg(windows)]
            {
                let action = match url.path() {
                    "/preferences-boot-enable" => Some("enable"),
                    "/preferences-boot-start" => Some("start"),
                    "/preferences-boot-stop" => Some("stop"),
                    "/preferences-boot-disable" => Some("disable"),
                    "/preferences-boot-refresh" => Some("refresh"),
                    _ => None,
                };
                if let Some(action) = action {
                    if !test { handle_boot_action(&navigation_app, action); }
                    return false;
                }
            }
            let desired = match url.path() {
                "/preferences-enable" => Some(true),
                "/preferences-disable" => Some(false),
                "/preferences.html" => return true,
                "/preferences-smoke-ok" if test => {
                    run_close_smoke(&navigation_app);
                    return false;
                }
                "/preferences-smoke-fail" if test => {
                    request_shutdown_with_code(&navigation_app, 7);
                    return false;
                }
                _ => return false,
            };
            if let Some(desired) = desired {
                let app = navigation_app.clone();
                thread::spawn(move || {
                    let lifecycle = app.state::<ShutdownState>();
                    if lifecycle.boot_transition.compare_exchange(false,true,Ordering::AcqRel,Ordering::Acquire).is_err() { return; }
                    let result = set_autostart(&app, desired);
                    lifecycle.boot_transition.store(false, Ordering::Release);
                    if let Some(window) = app.get_webview_window("preferences") {
                        update_startup_window(&window, Some(result));
                    }
                });
            }
            false
        })
        .on_new_window(|_, _| tauri::webview::NewWindowResponse::Deny)
        .on_page_load(move |w, event| {
            if event.event() == tauri::webview::PageLoadEvent::Finished {
                // Registry access and the platform autostart implementation
                // can perform blocking I/O. Page-load callbacks belong to the
                // native UI thread. Read and update from a worker instead.
                let w = w.clone();
                thread::spawn(move || {
                    update_startup_window(&w, None);
                    refresh_boot_ui(&w);
                    if test {
                        let script = r#"setTimeout(() => {
                        const s = document.getElementById('startup-state');
                        const ok = s && !s.textContent.includes('正在读取')
                            && document.querySelector('a[href="./preferences-enable"]')
                            && document.querySelector('a[href="./preferences-disable"]');
                        location.replace(ok ? './preferences-smoke-ok' : './preferences-smoke-fail');
                    }, 250);"#;
                        if w.eval(script).is_err() {
                            request_shutdown_with_code(w.app_handle(), 7);
                        }
                    }
                });
            }
        })
        .build();
        if test && result.is_err() {
            request_shutdown_with_code(&app, 7);
        }
    });
}

fn create_private_download_child(path: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        windows_privacy::create_directory(path).map_err(|err| {
            if let Some(io) = err.downcast_ref::<std::io::Error>() {
                if io.kind() == std::io::ErrorKind::AlreadyExists {
                    return std::io::Error::from(std::io::ErrorKind::AlreadyExists);
                }
            }
            std::io::Error::other("unable to create and verify private Windows download directory")
        })
    }
    #[cfg(not(windows))]
    {
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(path)
    }
}

fn trusted_download_dir(root: &Path) -> std::io::Result<PathBuf> {
    let validate = |path: &Path| -> std::io::Result<()> {
        let m = std::fs::symlink_metadata(path)?;
        if !m.is_dir() || m.file_type().is_symlink() {
            return Err(std::io::Error::other("not a regular download directory"));
        }
        #[cfg(windows)]
        {
            windows_privacy::check_directory(path).map_err(|_| {
                std::io::Error::other("Windows download directory ACL is not private")
            })?;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if m.mode() & 0o077 != 0 {
                return Err(std::io::Error::other("download directory is not private"));
            }
        }
        Ok(())
    };
    validate(root)?;
    let dir = root.join("downloads");
    match std::fs::symlink_metadata(&dir) {
        Ok(_) => (),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            match create_private_download_child(&dir) {
                Ok(()) => (),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => (),
                Err(e) => return Err(e),
            }
        }
        Err(e) => return Err(e),
    }
    // A pre-existing insecure directory is rejected; never rewrite its ACL.
    validate(&dir)?;
    Ok(dir)
}

fn reserve_download_destination(
    root: &Path,
    kind: native_download::Kind,
    name: &Path,
) -> Option<PathBuf> {
    // Only a canonical, exact server-validated filename, never a path or
    // WebView suggestion, may become part of our private save destination.
    let canonical = name.to_str()?;
    if !kind.names().contains(&canonical) {
        return None;
    }
    let dir = trusted_download_dir(root).ok()?;
    // Reserve an independent private transfer directory atomically, retaining
    // the canonical installer/export filename. No two downloads share a path.
    for _ in 0..32 {
        let id: String = rand::thread_rng()
            .sample_iter(&Alphanumeric)
            .take(20)
            .map(char::from)
            .collect();
        let transfer = dir.join(id);
        match create_private_download_child(&transfer) {
            Ok(()) => return Some(transfer.join(canonical)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => (),
            Err(_) => return None,
        }
    }
    None
}

fn executable() -> std::io::Result<PathBuf> {
    // Tauri installs externalBin adjacent to the launcher, without the build target suffix.
    let path = std::env::current_exe()?;
    let filename = if cfg!(windows) {
        "frp-pilot.exe"
    } else {
        "frp-pilot"
    };
    let dir = path
        .parent()
        .ok_or_else(|| std::io::Error::other("missing executable directory"))?;
    Ok(dir.join(filename))
}

fn launch(data_dir: &Path, smoke_test: bool) -> Result<(Backend, Url), Box<dyn std::error::Error>> {
    launch_from(&executable()?, data_dir, smoke_test)
}

fn launch_from(
    exe: &Path,
    data_dir: &Path,
    smoke_test: bool,
) -> Result<(Backend, Url), Box<dyn std::error::Error>> {
    let token: String = rand::thread_rng()
        .sample_iter(&Alphanumeric)
        .take(48)
        .map(char::from)
        .collect();
    let mut cmd = Command::new(exe);
    cmd.args(["--desktop", "--bind", "127.0.0.1:0"])
        .arg("--data-dir")
        .arg(data_dir)
        // Ignore service-specific inherited settings; the GUI uses its own local profile.
        .env_remove("FRP_PILOT_UNIX_SOCKET")
        .env_remove("FRP_PILOT_SECURE_COOKIE")
        .env_remove("FRP_PILOT_COOKIE_PATH")
        .env_remove("FRP_PILOT_PASSWORD")
        .env("FRP_PILOT_DESKTOP_TOKEN", &token)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW, no shell
    }
    if smoke_test {
        cmd.arg("--no-auto-download");
    }
    let mut child = cmd.spawn()?;
    let mut private_stdin = child.stdin.take().ok_or("missing service stdin")?;
    let (stdin_tx, stdin_rx) = mpsc::sync_channel::<[u8; 32]>(1);
    thread::spawn(move || {
        let mut usable = true;
        while let Ok(frame) = stdin_rx.recv() {
            // Preserve the child's lifetime on a reconnect write error; only
            // destruction of the sender requests normal EOF shutdown.
            if usable && private_stdin.write_all(&frame).is_err() {
                usable = false;
            }
        }
    });
    let stdout = child.stdout.take().ok_or("missing service stdout")?;
    let stderr = child.stderr.take().ok_or("missing service stderr")?;
    let (reconnect_tx, reconnect_rx) = mpsc::sync_channel(8);
    let mut backend = Backend {
        child: Some(child),
        stdin: Some(stdin_tx),
        reconnect: Some(Arc::new(Mutex::new(reconnect_rx))),
        reconnect_pending: None,
        origin: None,
        identity: Arc::new(()),
        #[cfg(windows)]
        background: None,
        #[cfg(windows)]
        recovery_result: None,
    };
    let diagnostics = Arc::new(Mutex::new(VecDeque::<String>::new()));
    let stderr_buffer = diagnostics.clone();
    let redact = token.clone();
    thread::spawn(move || {
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            let sanitized: String = line
                .replace(&redact, "<redacted>")
                .chars()
                .filter(|c| !c.is_control())
                .take(300)
                .collect();
            let mut records = stderr_buffer.lock().unwrap();
            if records.len() == 6 {
                records.pop_front();
            }
            records.push_back(sanitized);
        }
    });
    let (tx, rx) = mpsc::sync_channel(1);
    thread::spawn(move || {
        let mut announced = false;
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if !announced {
                if let Some(url) = ready_url(&line) {
                    announced = true;
                    let _ = tx.send(url);
                }
            }
            if let Some(reply) = reconnect_reply(&line) {
                let _ = reconnect_tx.try_send(reply);
            }
            // Continue draining stdout; never log the token or arbitrary service records.
        }
    });
    let mut url = match rx.recv_timeout(Duration::from_secs(25)) {
        Ok(url) => url,
        Err(error) => {
            drop(backend);
            let recent = diagnostics
                .lock()
                .unwrap()
                .iter()
                .rev()
                .find(|s| !s.trim().is_empty())
                .cloned()
                .unwrap_or_else(|| error.to_string());
            return Err(std::io::Error::other(format!("本机服务未就绪：{recent}")).into());
        }
    };
    backend.origin = Some(url.origin());
    url.set_path("/bootstrap");
    url.query_pairs_mut().append_pair("token", &token);
    Ok((backend, url))
}

#[cfg(windows)]
fn background_backend(endpoint: windows_background::Endpoint) -> Backend {
    Backend {
        child: None,
        stdin: None,
        reconnect: None,
        reconnect_pending: None,
        origin: None,
        identity: Arc::new(()),
        background: Some(endpoint),
        recovery_result: None,
    }
}

#[cfg(windows)]
fn wait_background_endpoint(
    root: &Path,
    timeout: Duration,
) -> Result<windows_background::Endpoint, &'static str> {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if let Ok(endpoint) = windows_background::read_endpoint(root) {
            if endpoint.probe() {
                return Ok(endpoint);
            }
        }
        thread::sleep(
            deadline
                .saturating_duration_since(Instant::now())
                .min(Duration::from_millis(250)),
        );
    }
    Err("后台任务服务未通过身份与就绪验证")
}
#[cfg(windows)]
enum BootOutcome<T> {
    Attached(T),
    Recover(i64),
}

// A task can still be queued at the first check and then fail while we wait
// for its authenticated endpoint. Only a new, verified, idle snapshot permits
// fallback. Keep expensive Scheduler queries off the normal attach path.
#[cfg(windows)]
fn await_boot<T>(
    start: Result<(), &'static str>,
    test_id: &str,
    mut attach: impl FnMut(Duration) -> Result<T, &'static str>,
    mut status: impl FnMut() -> Result<windows_boot_task::Snapshot, &'static str>,
) -> Result<BootOutcome<T>, &'static str> {
    if let Err(error) = start {
        // Task.Run can succeed even if the helper failed to return its final
        // snapshot. Never issue a second Run or assume that an idle task with
        // a stale failure code authorizes interactive recovery in this case.
        // A fresh, verified active snapshot permits authenticated attach only.
        if !test_id.is_empty() {
            return Err(error);
        }
        let current = status()?;
        if !current.enabled || current.missing() || !current.active() {
            return Err(error);
        }
        return attach(Duration::from_secs(35)).map(BootOutcome::Attached);
    }
    let started = Instant::now();
    let mut last_error = "后台任务服务未通过身份与就绪验证";
    for seconds in [3, 10, 35] {
        let until = Duration::from_secs(seconds);
        match attach(until.saturating_sub(started.elapsed())) {
            Ok(value) => return Ok(BootOutcome::Attached(value)),
            Err(error) => last_error = error,
        }
        if test_id.is_empty() {
            let latest = status()?;
            if recover_interactively(&latest, test_id) {
                return Ok(BootOutcome::Recover(latest.result));
            }
        }
        if started.elapsed() >= Duration::from_secs(35) {
            break;
        }
    }
    Err(last_error)
}

#[cfg(windows)]
fn recover_interactively(status: &windows_boot_task::Snapshot, boot_test_id: &str) -> bool {
    // Never compete with a queued/running or unverified task. "Not yet run"
    // and the successful result of a probe are reasons to try a normal start.
    boot_test_id.is_empty()
        && status.enabled
        && status.state == "ready"
        && !status.active()
        && !matches!(status.result as u32, 0 | 0x41300..=0x41303)
}

#[cfg(windows)]
fn launch_or_attach(
    root: &Path,
    test: bool,
    recovery_test: bool,
    boot_test_id: &str,
    recovery_notice: impl FnOnce(i64, bool),
) -> Result<(Backend, Url), Box<dyn std::error::Error>> {
    use windows_boot_task::{call, startup_read, Operation};
    if recovery_test {
        return launch(root, true);
    }
    if boot_test_id.is_empty()
        && !startup_read(windows_boot_task::normal_task_exists, thread::sleep)
            .map_err(std::io::Error::other)?
    {
        // Installed smoke uses the same normal-task absence decision, with
        // only automatic upstream download suppressed for the fixture.
        return launch(root, test);
    }
    if test {
        return Err(std::io::Error::other("Installed smoke requires no normal boot task").into());
    }
    let exe = executable()?;
    let status = startup_read(
        || call(Operation::Status, &exe, root, boot_test_id, false),
        thread::sleep,
    )
    .map_err(std::io::Error::other)?;
    if status.active() || (!status.missing() && status.enabled) || !boot_test_id.is_empty() {
        if status.missing() || !status.enabled && !status.active() {
            return Err(std::io::Error::other("已登记后台任务未启用或不存在").into());
        }
        let recover = |code| {
            // launch() goes through the same exclusive service lock. It cannot
            // duplicate an instance that won a race after the last snapshot.
            let mut result = launch(root, false);
            if let Ok((backend, _)) = &mut result {
                backend.recovery_result = Some(code);
            }
            recovery_notice(code, result.is_ok());
            result
        };
        if recover_interactively(&status, boot_test_id) {
            return recover(status.result);
        }
        let start = if !status.active() {
            call(Operation::Start, &exe, root, boot_test_id, false).map(|_| ())
        } else {
            Ok(())
        };
        let outcome = await_boot(
            start,
            boot_test_id,
            |timeout| {
                let endpoint = wait_background_endpoint(root, timeout)?;
                let url = endpoint.attach()?;
                Ok((endpoint, url))
            },
            || call(Operation::Status, &exe, root, "", false),
        )
        .map_err(std::io::Error::other)?;
        return match outcome {
            BootOutcome::Attached((endpoint, url)) => Ok((background_backend(endpoint), url)),
            BootOutcome::Recover(code) => recover(code),
        };
    }
    launch(root, false)
}

fn main() {
    #[cfg(windows)]
    let boot_test_id = std::env::args()
        .skip_while(|v| v != "--boot-attach-test")
        .nth(1)
        .unwrap_or_default();
    #[cfg(not(windows))]
    let boot_test_id = String::new();
    let boot_attach_test = !boot_test_id.is_empty();
    let normal_boot_attach_test = boot_test_id == "normal";
    if boot_attach_test
        && !normal_boot_attach_test
        && (boot_test_id.len() != 32
            || !boot_test_id
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
    {
        std::process::exit(12);
    }
    let test = std::env::args().any(|v| v == "--smoke-test");
    let recovery_test = !test && std::env::args().any(|v| v == "--recovery-test");
    let quit_only = std::env::args().any(|v| v == "--quit");
    let tray_only = !test
        && !recovery_test
        && !boot_attach_test
        && std::env::args().any(|v| v == "--tray-only");
    let open_settings = std::env::args().any(|v| v == "--startup-settings");
    let startup_test = std::env::args().any(|v| v == "--autostart-test");
    let startup_disable = std::env::args().any(|v| v == "--autostart-disable");
    let backend: Mutex<Option<Backend>> = Mutex::new(None);
    let builder = tauri::Builder::default();
    #[cfg(not(windows))]
    let builder = builder.plugin(tauri_plugin_autostart::init(
        tauri_plugin_autostart::MacosLauncher::LaunchAgent,
        Some(vec!["--tray-only"]),
    ));
    let app = builder.manage(backend)
        .manage(ShutdownState::default())
        .plugin(tauri_plugin_single_instance::init(|app, args, _| {
            if args.iter().any(|v| v == "--quit") {
                request_shutdown(app);
                return;
            }
            if args.iter().any(|v| v == "--tray-only") { return; }
            if args.iter().any(|v| v == "--autostart-disable") {
                let app = app.clone();
                thread::spawn(move || {
                    let lifecycle = app.state::<ShutdownState>();
                    if lifecycle.phase.load(Ordering::Acquire) != 0 {
                        return;
                    }
                    let Some(_transition) = OpeningGuard::try_acquire(&lifecycle.boot_transition) else {
                        return;
                    };
                    let result = set_autostart(&app, false);
                    if let Some(w) = app.get_webview_window("main") {
                        let _ = native_window_title(&w, if result { "FRP Pilot" } else { "FRP Pilot - 自动启动设置失败" });
                    }
                });
                return;
            }
            if args.iter().any(|v| v == "--startup-settings") {
                open_startup_window(app);
                return;
            }
            show_dashboard_or_startup(app);
        }))
        .setup(move |app| {
            let handle = app.handle().clone();
            if quit_only {
                app.handle().exit(0);
                return Ok(());
            }
            if startup_test || startup_disable {
                let result = if startup_test {
                    let initial = match startup_enabled(app.handle()) {
                        Ok(initial) => initial,
                        Err(reason) => {
                            eprintln!("Autostart test initial query failed: {reason}");
                            app.handle().exit(4);
                            return Ok(());
                        }
                    };
                    let verified = set_autostart(app.handle(), !initial);
                    let restored = set_autostart(app.handle(), initial);
                    let final_matches = startup_enabled(app.handle()).ok() == Some(initial);
                    eprintln!("Autostart test: update_verified={verified}, restore_verified={restored}, original_state_matches={final_matches}");
                    verified && restored && final_matches
                } else {
                    set_autostart(app.handle(), false)
                };
                app.handle().exit(if result { 0 } else { 4 });
                return Ok(());
            }
            // Tauri/WebView may create its own app-local root with inherited
            // ACLs. The daemon owns a dedicated child created with private ACLs.
            let dir = if boot_attach_test && !normal_boot_attach_test {
                app.path().app_local_data_dir()?.join(format!("boot-test-{boot_test_id}")).join("service")
            } else {
                app.path().app_local_data_dir()?.join(if recovery_test {
                    format!("recovery-test-{}", rand::random::<u128>())
                } else { "service".into() })
            };
            if recovery_test && !matches!(std::fs::symlink_metadata(&dir), Err(e) if e.kind() == std::io::ErrorKind::NotFound) {
                return Err(std::io::Error::other("Recovery test requires new private state").into());
            }
            // The daemon creates/validates private persistent storage.
            let startup =
                WebviewWindowBuilder::new(app, "startup", WebviewUrl::App("index.html".into()))
                    .title("FRP Pilot")
                    .inner_size(640.0, 400.0)
                    .resizable(false)
                    .visible(false)
                    .build()?;
            let show = MenuItemBuilder::with_id("show", "打开 FRP Pilot").build(app)?;
            let hide = MenuItemBuilder::with_id("hide-to-tray", "隐藏到托盘").build(app)?;
            let quit = MenuItemBuilder::with_id("quit", "退出桌面程序").build(app)?;
            let login = CheckMenuItemBuilder::with_id("autostart", "登录后自动启动（当前用户）")
                .checked(startup_enabled(app.handle()).unwrap_or(false))
                .build(app)?;
            app.manage(login.clone());
            let prefs = MenuItemBuilder::with_id("startup-preferences", "系统启动设置…").build(app)?;
            let menu = MenuBuilder::new(app)
                .items(&[&show, &hide, &prefs, &login, &quit])
                .build()?;
            let mut tray = TrayIconBuilder::new()
                .tooltip("FRP Pilot")
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(move |app, event| match event.id().as_ref() {
                    "show" => show_dashboard_or_startup(app),
                    "hide-to-tray" => {
                        if let Some(w) = app.get_webview_window("main") {
                            let _ = w.hide();
                        }
                    }
                    "autostart" => {
                        let app = app.clone();
                        let login = login.clone();
                        thread::spawn(move || {
                            let lifecycle = app.state::<ShutdownState>();
                            if lifecycle.boot_transition.compare_exchange(false,true,Ordering::AcqRel,Ordering::Acquire).is_err() { return; }
                            let result = startup_enabled(&app).ok().is_some_and(|current| set_autostart(&app, !current));
                            lifecycle.boot_transition.store(false, Ordering::Release);
                            let _ = login.set_checked(startup_enabled(&app).unwrap_or(false));
                            // An OS-blocked item or a competing boot task needs
                            // explicit action in the integrated startup panel.
                            if !result {
                                open_startup_window(&app);
                            }
                            if let Some(w) = app.get_webview_window("main") {
                                let _ = native_window_title(&w, if result {"FRP Pilot"} else {"FRP Pilot - 请在启动设置中核对系统登记并完成切换"});
                            }
                        });
                    }
                    "startup-preferences" => open_startup_window(app),
                    "quit" => request_shutdown(app),
                    _ => (),
                })
                .on_tray_icon_event(|tray, event| {
                    if matches!(event, TrayIconEvent::Click { button: tauri::tray::MouseButton::Left, button_state: tauri::tray::MouseButtonState::Up, .. }) {
                        show_dashboard_or_startup(tray.app_handle());
                    }
                });
            if let Some(icon) = app.default_window_icon() {
                tray = tray.icon(icon.clone());
            }
            tray.build(app)?;
            app.state::<ShutdownState>()
                .starting
                .store(true, Ordering::Release);
            let boot_id = if normal_boot_attach_test { String::new() } else { boot_test_id.clone() };
            thread::spawn(move || {
                #[cfg(windows)]
                let launched = launch_or_attach(&dir, test, recovery_test, &boot_id, |code, ok| {
                    write_desktop_result(&handle, "boot-interactive-recovery", ok, Some(code));
                });
                #[cfg(not(windows))]
                let launched = launch(&dir, test || recovery_test);
                let (backend, url) = match launched {
                    Ok(value) => value,
                    Err(error) => {
                        write_desktop_diagnostic(&handle,"launch",false);
                        handle
                            .state::<ShutdownState>()
                            .starting
                            .store(false, Ordering::Release);
                        // Startup page explains retry; there is no leaked path or secret.
                        let message: String = error.to_string().chars().take(180).collect();
                        let _ = native_window_title(&startup, &format!("FRP Pilot - 启动失败：{message}"));
                        let _ = startup.show();
                        if test || recovery_test || boot_attach_test {
                            eprintln!("Installed desktop launch failure: {message}");
                            handle.exit(2);
                        }
                        return;
                    }
                };
                write_desktop_diagnostic(&handle,"launch",true);
                let attached_background = backend.child.is_none();
                let identity = backend.identity.clone();
                if boot_attach_test && !attached_background {
                    handle.state::<ShutdownState>().starting.store(false, Ordering::Release);
                    handle.exit(12);
                    return;
                }
                if attached_background {
                    let _ = quit.set_text("退出界面（保留后台连接）");
                }
                {
                    let state = handle.state::<Mutex<Option<Backend>>>();
                    let mut guard = state.lock().unwrap();
                    if handle
                        .state::<ShutdownState>()
                        .phase
                        .load(Ordering::Acquire)
                        == 2
                    {
                        drop(guard);
                        drop(backend);
                        return;
                    }
                    *guard = Some(backend);
                }
                handle
                    .state::<ShutdownState>()
                    .starting
                    .store(false, Ordering::Release);
                if handle
                    .state::<ShutdownState>()
                    .phase
                    .load(Ordering::Acquire)
                    != 0
                {
                    return;
                }
                let recovery_fixture = if recovery_test { Some((dir.clone(), url.port().unwrap())) } else { None };
                let dashboard_app = handle.clone();
                // The same origin-scoped builder is used for a NEW WebView after
                // an independently restarted background service authenticates.
                let build_dashboard = move |url: Url, identity: Arc<()>, mode: DashboardMode, open_settings: bool| {
                let expected_origin = url.origin();
                let bridge_script = native_bridge::script(&expected_origin);
                let allow_origin = expected_origin.clone();
                let download_root = dir.clone();
                let h = dashboard_app.clone();
                let navigation_app = dashboard_app.clone();
                let navigation_identity = identity.clone();
                // WebView2 can report another Finished for the current URL
                // when an intercepted native action cancels navigation. Neither
                // those callbacks nor later reloads should undo a tray hide.
                let first_dashboard = AtomicBool::new(true);
                let saving = Arc::new(AtomicBool::new(false));
                // Tauri dispatches native window creation internally; build on this
                // worker rather than a synchronous UI event callback (WebView2 deadlock).
                    WebviewWindowBuilder::new(&h, "main", WebviewUrl::External(url))
                        .title("FRP Pilot")
                        .inner_size(1280.0, 820.0)
                        .min_inner_size(860.0, 560.0)
                        .decorations(!cfg!(windows))
                        .initialization_script(&bridge_script)
                        .visible(false)
                        .on_navigation(move |next| {
                            if next.origin() != allow_origin || !current_dashboard(&navigation_app, &navigation_identity) { return false; }
                            if native_bridge::navigate(&navigation_app,next,&allow_origin,&navigation_identity,&saving){return false;}
                            if native_download::download_navigation(next) {
                                let Some((url, kind)) = native_download::request_url(next, &allow_origin) else { return false; };
                                if saving.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire).is_err() {
                                    if let Some(w) = navigation_app.get_webview_window("main") {
                                        let _ = native_window_title(&w, "FRP Pilot - 上一个附件仍在保存，本次未保存，请稍后重新准备");
                                    }
                                    return false;
                                }
                                let app = navigation_app.clone();
                                let source = navigation_identity.clone();
                                let root = download_root.clone();
                                let origin = allow_origin.clone();
                                let active = saving.clone();
                                // WebView2 and GTK marshal cookie access onto their GUI thread.
                                // Never call this synchronously from the navigation callback.
                                let worker = thread::Builder::new().spawn(move || {
                                    // Release the reservation on every exit, including unwinding.
                                    let _save = OpeningGuard(&active);
                                    let result = (|| {
                                        if !owned_daemon_running(&app) || !current_dashboard(&app, &source) { return Err("本地服务已停止"); }
                                        let w = app.get_webview_window("main").ok_or("下载窗口已关闭")?;
                                        let _ = native_window_title(&w, "FRP Pilot - 正在安全保存附件…");
                                        let cookies = w.cookies_for_url(url.clone()).map_err(|_| "无法读取本地会话")?;
                                        let cookie = native_download::session_header(cookies.iter().map(|c| (c.name(), c.value())))
                                            .ok_or("本地会话已失效，请重新登录")?;
                                        // No other WebView cookies survive into the request.
                                        drop(cookies);
                                        if !owned_daemon_running(&app) || !current_dashboard(&app, &source) { return Err("本地服务已停止"); }
                                        native_download::save(&url, &origin, kind, cookie, &root)
                                    })();
                                    write_desktop_diagnostic(&app, "save-attachment", result.is_ok());
                                    if !current_dashboard(&app, &source) { return; }
                                    if let Some(w) = app.get_webview_window("main") {
                                        let title = match &result {
                                            Ok(_) => "FRP Pilot - 已保存至本地数据目录/downloads".to_owned(),
                                            Err(reason) => format!("FRP Pilot - 保存失败，{reason}"),
                                        };
                                        let _ = native_window_title(&w, &title);
                                    }
                                    if test {
                                        let verified = result.as_ref().is_ok_and(|p| {
                                            p.file_name().and_then(|n| n.to_str()) == Some("frp-pilot-diagnostics.txt")
                                                && p.parent().and_then(|parent| parent.parent()) == Some(root.join("downloads").as_path())
                                                && std::fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_file())
                                                && std::fs::read(p).ok().as_deref() == Some(b"FRP Pilot native save fixture")
                                        });
                                        if verified {
                                            eprintln!("Native direct attachment saved and exact bytes verified");
                                            if let Ok(p) = result {
                                                let _ = std::fs::remove_file(&p);
                                                if let Some(parent) = p.parent() { let _ = std::fs::remove_dir(parent); }
                                            }
                                            run_integrated_ui_smoke(&app);
                                        } else {
                                            if let Err(reason) = result {
                                                eprintln!("Native direct attachment failed: {reason}");
                                            } else {
                                                eprintln!("Native direct attachment did not verify exact saved fixture bytes");
                                            }
                                            request_shutdown_with_code(&app, 8);
                                        }
                                    }
                                });
                                if worker.is_err() {
                                    saving.store(false, Ordering::Release);
                                    if let Some(w) = navigation_app.get_webview_window("main") {
                                        let _ = native_window_title(&w, "FRP Pilot - 启动保存任务失败，请稍后重试");
                                    }
                                }
                                return false;
                            }
                            if next.path() == "/__native/reconnect" && next.query().is_none() && next.fragment().is_none() {
                                let app = navigation_app.clone();
                                let source = navigation_identity.clone();
                                let url = next.clone();
                                thread::spawn(move || {
                                    if !current_dashboard(&app, &source) { return; }
                                    if reconnect_window(&app, url).is_err() {
                                        if let Some(w) = app.get_webview_window("main") {
                                            let _ = native_window_title(&w, "FRP Pilot - 会话恢复失败，请重试");
                                        }
                                    }
                                });
                                return false;
                            }
                            if next.path() == "/__native/startup" && next.query().is_none() && next.fragment().is_none() {
                                open_startup_window(&navigation_app);
                                return false;
                            }
                            if next.path() == "/__native/data-dir" && next.query().is_none() && next.fragment().is_none() {
                                let app = navigation_app.clone();
                                thread::spawn(move || {
                                    if let Err(reason) = open_data_dir(&app) {
                                        if let Some(w) = app.get_webview_window("main") {
                                            let _ = native_window_title(&w, &format!("FRP Pilot - 打开失败，{reason}"));
                                        }
                                    }
                                });
                                return false;
                            }
                            if test && matches!(next.path(),"/__desktop_integrated_minimized"|"/__desktop_integrated_ok") && next.query().is_none() && next.fragment().is_none(){
                                let minimized=next.path()=="/__desktop_integrated_minimized";
                                let app=navigation_app.clone();
                                thread::spawn(move||{
                                    let Some(w)=app.get_webview_window("main") else{request_shutdown_with_code(&app,7);return;};
                                    if app.get_webview_window("preferences").is_some() || (minimized&&!w.is_minimized().unwrap_or(false)) {
                                        request_shutdown_with_code(&app,7);return;
                                    }
                                    let _=w.unminimize();let _=w.show();let _=w.set_focus();
                                    if minimized {
                                        if w.eval(r#"document.querySelector('button[aria-label="隐藏到托盘"]')?.click()"#).is_err() {
                                            request_shutdown_with_code(&app,7);return;
                                        }
                                        let deadline=Instant::now()+Duration::from_secs(5);
                                        while w.is_visible().unwrap_or(true) && Instant::now()<deadline {
                                            thread::sleep(Duration::from_millis(50));
                                        }
                                        thread::sleep(Duration::from_millis(300));
                                        if w.is_visible().unwrap_or(true) || !owned_daemon_running(&app) {
                                            eprintln!("Hiding to tray must keep only the owned manager active");
                                            request_shutdown_with_code(&app,7);return;
                                        }
                                        show_dashboard_or_startup(&app);
                                    }
                                    eprintln!("Integrated native bridge, startup panel and platform window controls verified");
                                    open_startup_window_internal(&app,true);
                                });
                                return false;
                            }
                            if boot_attach_test && next.path() == "/__desktop_boot_attach_ok" && next.query().is_none() && next.fragment().is_none() {
                                run_close_smoke(&navigation_app);
                                return false;
                            }
                            if recovery_test && next.path() == "/__desktop_recovery_test" && next.query().is_none() && next.fragment().is_none() {
                                let app = navigation_app.clone();
                                thread::spawn(move || {
                                    // Test-only manager launched into fresh random private state.
                                    let state = app.state::<Mutex<Option<Backend>>>();
                                    let mut backend = state.lock().unwrap();
                                    if !backend.as_mut().is_some_and(|b| b.child.as_mut().is_some_and(|c| c.kill().is_ok())) {
                                        drop(backend);
                                        request_shutdown_with_code(&app, 9);
                                    }
                                });
                                return false;
                            }
                            if test || recovery_test || boot_attach_test {
                                match next.path() {
                                    "/__desktop_smoke_fail/dashboard" => eprintln!("Native smoke: dashboard did not render"),
                                    "/__desktop_smoke_fail/session" => eprintln!("Native smoke: dashboard session request failed"),
                                    "/__desktop_smoke_fail" => eprintln!("Native smoke: authenticated dashboard interaction failed"),
                                    _ => return true,
                                }
                                request_shutdown_with_code(&navigation_app, 6);
                                return false;
                            }
                            true
                        })
                        .on_new_window(move |url, _| {
                            if official_external_url(&url) {
                                // Opening a shell URL can wait on a system
                                // broker; never do this in WebView2's callback.
                                let url = url.clone();
                                thread::spawn(move || {
                                    let _ = tauri_plugin_opener::open_url(url.as_str(), None::<&str>);
                                });
                            }
                            tauri::webview::NewWindowResponse::Deny
                        })
                        // No browser-managed downloads: native Rust owns the
                        // destination and session-bound transfer on both platforms.
                        .on_download(|_, event| {
                            match event {
                                tauri::webview::DownloadEvent::Requested { .. } => false,
                                _ => true,
                            }
                        })
                        .on_page_load(move |w, event| {
                            if !current_dashboard(w.app_handle(), &identity) {return;}
                            if event.event() == tauri::webview::PageLoadEvent::Finished
                                && event.url().origin() == expected_origin && event.url().path() == "/"
                                && first_dashboard.swap(false, Ordering::AcqRel) {
                                match mode {
                                    DashboardMode::Show => {let _=w.show();let _=w.set_focus();}
                                    DashboardMode::Tray => {}
                                    DashboardMode::Minimized => {let _=w.show();let _=w.minimize();}
                                }
                                if open_settings {let _=w.eval("window.__FRP_PILOT_PENDING_STARTUP__=true;window.dispatchEvent(new CustomEvent('frp-pilot:open-startup'))");}
                            }
                            if (test || recovery_test || boot_attach_test)
                                && event.event() == tauri::webview::PageLoadEvent::Finished
                                && event.url().origin() == expected_origin
                                && event.url().path() == "/"
                            {
                                // Verify real embedded JS renders the authenticated dashboard,
                                // and that the browser can call the live session/profile APIs.
                                // Exercise the real session-bound HTTP attachment path shared
                                // by every UI export, not a platform-dependent Blob URL.
                                // WebKit Blob downloads may never invoke decide-destination.
                                let script = r#"(() => {
                                  if (window.__pilotSmokeStarted) return;
                                  window.__pilotSmokeStarted = true;
                                  let failurePath = '/__desktop_smoke_fail/dashboard';
                                  const fail = () => location.replace(failurePath);
                                  const deadline = Date.now() + 25000;
                                  (async () => {
                                    // The native bridge automatically restores only the
                                    // management session, never the running manager.
                                    let reconnectStage = sessionStorage.getItem('frp-smoke-reconnect');
                                    if (reconnectStage === 'locked') {
                                      sessionStorage.setItem('frp-smoke-reconnect','recovered');
                                      reconnectStage = 'recovered';
                                    }
                                    while (!document.querySelector('#root .shell') && Date.now() < deadline) {
                                      await new Promise(resolve => setTimeout(resolve, 200));
                                    }
                                    if (!document.querySelector('#root .shell')) return fail();
                                    failurePath = '/__desktop_smoke_fail/session';
                                    const [session, profiles] = await Promise.all([
                                      fetch('/api/v1/session', {credentials:'same-origin'}),
                                      fetch('/api/v1/profiles', {credentials:'same-origin'})
                                    ]);
                                    if (!session.ok || !profiles.ok) return fail();
                                    const data = await session.json();
                                    if (data.authenticated !== true || typeof data.csrf_token !== 'string') return fail();
                                    failurePath = '/__desktop_smoke_fail';
                                    if (__BOOT_ATTACH_TEST__) {
                                      if (!Array.isArray(await profiles.json())) return fail();
                                      location.replace('/__desktop_boot_attach_ok');
                                      return;
                                    }
                                    if (__RECOVERY_TEST__) {
                                      location.replace('/__desktop_recovery_test');
                                      return;
                                    }
                                    if (reconnectStage !== 'recovered') {
                                      const loggedOut = await fetch('/api/v1/logout', {
                                        method:'POST', credentials:'same-origin',
                                        headers:{'X-CSRF-Token':data.csrf_token}
                                      });
                                      if (!loggedOut.ok) return fail();
                                      const denied = await fetch('/api/v1/session', {credentials:'same-origin'});
                                      if ((await denied.json()).authenticated !== false) return fail();
                                      sessionStorage.setItem('frp-smoke-reconnect','locked');
                                      location.reload();
                                      return;
                                    }
                                    sessionStorage.removeItem('frp-smoke-reconnect');
                                    // Real embedded React editor regression. Use DOM events
                                    // (not privileged OS input injection) and never save the
                                    // synthetic profile. The editor must be interactive even
                                    // across background polling and React rerenders.
                                    const delay = ms => new Promise(resolve => setTimeout(resolve, ms));
                                    const until = async (check, timeout = 6000) => {
                                      const end = Date.now() + timeout;
                                      do {
                                        if (check()) return true;
                                        await delay(50);
                                      } while (Date.now() < end);
                                      return false;
                                    };
                                    const create = document.querySelector('[data-action="create-profile"]');
                                    if (!create || create.disabled || !create.getClientRects().length) return fail();
                                    create.focus();
                                    create.click();
                                    if (!await until(() => document.querySelector('[role="dialog"] form input[maxlength="128"]'))) return fail();
                                    const modal = document.querySelector('[role="dialog"]');
                                    const name = modal.querySelector('form input[maxlength="128"]');
                                    const option = modal.querySelector('form input[type="checkbox"]');
                                    const setInput = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set;
                                    if (!name || !option || name.disabled || name.readOnly || option.disabled || !setInput) return fail();
                                    name.focus();
                                    if (document.activeElement !== name) return fail();
                                    const draft = 'Native WebView QA draft';
                                    setInput.call(name, draft);
                                    name.dispatchEvent(new Event('input', {bubbles:true}));
                                    // Change another controlled field (React should
                                    // rerender and preserve the draft, not just a
                                    // temporarily modified raw DOM value).
                                    const originallyChecked = option.checked;
                                    option.click();
                                    name.focus();
                                    if (!await until(() => name.value === draft && option.checked !== originallyChecked, 2000)) return fail();
                                    // More than two normal 3.5-second refresh intervals.
                                    await delay(8000);
                                    if (!name.isConnected || document.activeElement !== name || name.value !== draft || option.checked === originallyChecked) return fail();
                                    const secondDraft = draft + ' after refresh';
                                    setInput.call(name, secondDraft);
                                    name.dispatchEvent(new Event('input', {bubbles:true}));
                                    option.click();
                                    name.focus();
                                    if (!await until(() => name.value === secondDraft && option.checked === originallyChecked, 2000)) return fail();
                                    const close = modal.querySelector('.modal-header button');
                                    if (!close || close.disabled) return fail();
                                    close.click();
                                    if (!await until(() => !document.querySelector('[role="dialog"]'))) return fail();
                                    // The real React input test must not create
                                    // persistent configuration, then continue
                                    // the original native attachment exercise.
                                    const after = await fetch('/api/v1/profiles', {credentials:'same-origin'});
                                    if (!after.ok || JSON.stringify(await after.json()) !== JSON.stringify(await profiles.json())) return fail();
                                    const prepared = await fetch('/api/v1/exports/prepare', {
                                      method:'POST', credentials:'same-origin',
                                      headers:{'Content-Type':'application/json','X-CSRF-Token':data.csrf_token},
                                      body:JSON.stringify({name:'frp-pilot-diagnostics.txt',text:'FRP Pilot native save fixture'})
                                    });
                                    if (!prepared.ok) return fail();
                                    const body = await prepared.json();
                                    if (!/^[a-zA-Z0-9_-]{43}$/.test(body.ticket) || body.name !== 'frp-pilot-diagnostics.txt') return fail();
                                    // Exercise the same explicit native navigation as the UI.
                                    // The native worker retrieves the authenticated HTTP attachment.
                                    const a=document.createElement('a');
                                    a.href='/__native/download/exports/' + body.ticket;
                                    document.body.append(a);a.click();a.remove();
                                  })().catch(fail);
                                })();"#;
                                let script = script.replace("__RECOVERY_TEST__", if recovery_test { "true" } else { "false" })
                                    .replace("__BOOT_ATTACH_TEST__", if boot_attach_test { "true" } else { "false" });
                                if w.eval(&script).is_err() {
                                    request_shutdown_with_code(w.app_handle(), 6);
                                }
                            }
                        })
                        .build()
                };
                let mode = if tray_only {DashboardMode::Tray} else {DashboardMode::Show};
                {
                    let result = build_dashboard(url, identity, mode, open_settings);
                    match result {
                        Ok(w) => {
                            handle_window_close(&w);
                            let _ = startup.close();
                            // The dashboard replaced an already-focused
                            // startup window; explicitly restore keyboard
                            // focus after that window is closed.
                            if !tray_only {
                                let _ = w.set_focus();
                            }
                            monitor_daemon(handle.clone(), test || boot_attach_test, recovery_fixture, attached_background, tray_only, build_dashboard);
                        }
                        Err(_) => {
                            let state = handle.state::<Mutex<Option<Backend>>>();
                            let backend = state.lock().unwrap().take();
                            drop(backend);
                            let _ = native_window_title(&startup, "FRP Pilot - 界面启动失败");
                            let _ = startup.show();
                            if test || recovery_test || boot_attach_test {
                                handle.exit(3);
                            }
                        }
                    }
                }
            });
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("unable to start desktop runtime");
    app.run(|app, event| match event {
        RunEvent::ExitRequested { api, code, .. } => {
            let closing = app.state::<ShutdownState>();
            let phase = closing.phase.load(Ordering::Acquire);
            // Destroying the final GTK window also requests an implicit exit.
            // Only the worker's explicit exit may report the cleanup result.
            if cfg!(target_os = "linux") && phase != 0 && code.is_none() {
                api.prevent_exit();
                return;
            }
            if phase == 0
                && (closing.recovering.load(Ordering::Acquire)
                    || closing.boot_transition.load(Ordering::Acquire))
            {
                api.prevent_exit();
                return;
            }
            let was_closing = phase == 1;
            let starting = closing.starting.load(Ordering::Acquire);
            let has_backend = app
                .state::<Mutex<Option<Backend>>>()
                .lock()
                .unwrap()
                .is_some();
            if phase != 2 && (has_backend || was_closing || starting) {
                api.prevent_exit();
                request_shutdown(app);
            }
        }
        RunEvent::Exit => {
            let state = app.state::<Mutex<Option<Backend>>>();
            let backend = state.lock().unwrap().take();
            drop(backend);
        }
        _ => {}
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(windows)]
    fn task_snapshot(state: &str, result: i64) -> windows_boot_task::Snapshot {
        windows_boot_task::Snapshot {
            state: state.into(),
            enabled: true,
            result,
            instances: u32::from(state == "running"),
            created: false,
        }
    }

    #[cfg(windows)]
    #[test]
    fn late_boot_failure_requires_fresh_idle_result_at_each_checkpoint() {
        let mut states = [
            task_snapshot("queued", 0x41303),
            task_snapshot("running", 51),
            task_snapshot("ready", 51),
        ]
        .into_iter();
        let result = await_boot(
            Ok(()),
            "",
            |_| Err::<(), _>("not ready"),
            || Ok(states.next().expect("extra status query")),
        );
        assert!(matches!(result, Ok(BootOutcome::Recover(51))));
        assert_eq!(states.len(), 0);

        for state in ["queued", "running", "disabled", "missing"] {
            let result = await_boot(
                Ok(()),
                "",
                |_| Err::<(), _>("timeout"),
                || Ok(task_snapshot(state, 51)),
            );
            assert!(matches!(result, Err("timeout")));
        }
    }

    #[cfg(windows)]
    #[test]
    fn slow_healthy_boot_attaches_without_recovery_or_extra_queries() {
        let mut attempts = 0;
        let mut reads = 0;
        let result = await_boot(
            Ok(()),
            "",
            |_| {
                attempts += 1;
                if attempts == 2 {
                    Ok(7)
                } else {
                    Err("waiting")
                }
            },
            || {
                reads += 1;
                Ok(task_snapshot("running", 0))
            },
        );
        assert!(matches!(result, Ok(BootOutcome::Attached(7))));
        assert_eq!((attempts, reads), (2, 1));
        let immediate = await_boot(Ok(()), "", |_| Ok(7), || panic!("unnecessary query"));
        assert!(matches!(immediate, Ok(BootOutcome::Attached(7))));
    }

    #[cfg(windows)]
    #[test]
    fn uncertain_or_isolated_boot_never_launches_another_manager() {
        let result = await_boot(
            Err("start failed"),
            "",
            |_| panic!("no successful start"),
            || Err("ownership unknown"),
        );
        assert!(matches!(
            result,
            Err::<BootOutcome<()>, _>("ownership unknown")
        ));
        let result = await_boot(
            Ok(()),
            "fixture",
            |_| Err::<(), _>("timeout"),
            || panic!("must not inspect the normal registration in a fixture"),
        );
        assert!(matches!(result, Err("timeout")));
    }

    #[cfg(windows)]
    #[test]
    fn uncertain_start_only_attaches_to_a_verified_active_normal_task() {
        let result = await_boot(
            Err("ambiguous"),
            "",
            |wait| {
                assert_eq!(wait, Duration::from_secs(35));
                Ok(21)
            },
            || Ok(task_snapshot("running", 51)),
        );
        assert!(matches!(result, Ok(BootOutcome::Attached(21))));
        for state in ["missing", "ready", "disabled"] {
            let result = await_boot::<()>(
                Err("ambiguous"),
                "",
                |_| panic!("no active ownership"),
                || Ok(task_snapshot(state, 51)),
            );
            assert!(matches!(result, Err("ambiguous")));
        }
        let result = await_boot::<()>(
            Err("ambiguous"),
            "fixture",
            |_| panic!("fixture cannot attach"),
            || panic!("fixture cannot query production"),
        );
        assert!(matches!(result, Err("ambiguous")));
        let result = await_boot(
            Err("ambiguous"),
            "",
            |_| Err::<(), _>("proof unavailable"),
            || Ok(task_snapshot("queued", 0)),
        );
        assert!(matches!(result, Err("proof unavailable")));
    }
    #[cfg(windows)]
    #[test]
    fn recovery_requires_an_idle_failed_normal_task() {
        let mut state = task_snapshot("ready", 42);
        assert!(recover_interactively(&state, ""));
        assert!(!recover_interactively(&state, "normal"));
        for result in [0, 0x41300, 0x41301, 0x41302, 0x41303] {
            state.result = result;
            assert!(!recover_interactively(&state, ""));
        }
        state.result = 0x8007052e;
        assert!(recover_interactively(&state, ""));
        state.instances = 1;
        assert!(!recover_interactively(&state, ""));
        state.instances = 0;
        for label in ["running", "queued", "disabled", "missing"] {
            state.state = label.into();
            assert!(!recover_interactively(&state, ""));
        }
        state.state = "ready".into();
        state.enabled = false;
        assert!(!recover_interactively(&state, ""));
    }
    #[test]
    fn native_operation_guard_prevents_duplicate_workers_and_releases_after_panic() {
        let flag = AtomicBool::new(false);
        {
            let _first = OpeningGuard::try_acquire(&flag).unwrap();
            assert!(OpeningGuard::try_acquire(&flag).is_none());
        }
        assert!(!flag.load(Ordering::Acquire));
        let result = std::panic::catch_unwind(|| {
            let _worker = OpeningGuard::try_acquire(&flag).unwrap();
            panic!("simulated native worker failure");
        });
        assert!(result.is_err());
        assert!(OpeningGuard::try_acquire(&flag).is_some());
    }

    #[test]
    fn opening_data_directory_reports_missing_invalid_and_shell_failures() {
        let root = std::env::temp_dir().join(format!("pilot-dir-{}", rand::random::<u64>()));
        std::fs::create_dir(&root).unwrap();
        let service = root.join("service");
        assert!(open_service_dir(&root, |_| panic!("opened missing directory")).is_err());
        std::fs::write(&service, b"fixture").unwrap();
        assert!(open_service_dir(&root, |_| panic!("opened regular file")).is_err());
        std::fs::remove_file(&service).unwrap();
        std::fs::create_dir(&service).unwrap();
        assert_eq!(
            open_service_dir(&root, |path| {
                assert_eq!(path, service);
                Err("shell unavailable")
            }),
            Err("shell unavailable")
        );
        assert!(open_service_dir(&root, |_| Ok(())).is_ok());
        std::fs::remove_dir(&service).unwrap();
        std::fs::remove_dir(root).unwrap();
    }

    #[test]
    fn reconnect_reply_accepts_only_exact_private_protocol_frame() {
        let nonce = "a".repeat(32);
        let token = "b".repeat(64);
        assert_eq!(
            reconnect_reply(&format!("FRP_PILOT_RECONNECT {nonce} {token}")),
            Some((nonce.clone(), token.clone()))
        );
        assert!(reconnect_reply(&format!("FRP_PILOT_RECONNECT {nonce} {token} extra")).is_none());
        assert!(reconnect_reply(&format!("FRP_PILOT_RECONNECT {nonce} x")).is_none());
        assert_eq!(
            reconnect_reply(&format!("FRP_PILOT_RECONNECT {nonce} ERROR")),
            Some((nonce.clone(), "ERROR".into()))
        );
        assert!(reconnect_reply(&format!("FRP_PILOT_READY {nonce} {token}")).is_none());
    }

    #[test]
    fn official_external_links_are_strictly_scoped() {
        for good in [
            "https://github.com/fatedier/frp",
            "https://gofrp.org/zh-cn/docs/",
            "https://github.com/Xinghe-0203/FrpPilot/releases/tag/v0.1.0",
            "https://github.com/Xinghe-0203/FrpPilot/releases/download/v0.1.0/FRP-Pilot-windows-x64.exe",
            "https://github.com/Xinghe-0203/FrpPilot/releases/download/v0.1.0/SHA256SUMS",
        ] { assert!(official_external_url(&Url::parse(good).unwrap()), "{good}"); }
        for bad in [
            "http://github.com/fatedier/frp", "https://github.com.evil.test/fatedier/frp",
            "https://user@github.com/fatedier/frp", "https://github.com/fatedier/frp?redirect=x",
            "https://github.com/Xinghe-0203/FrpPilot/releases/download/v0.1.0/unknown.exe",
            "https://github.com/Xinghe-0203/FrpPilot/releases/download/v0.1.0-rc/FRP-Pilot-windows-x64.exe",
            "file:///tmp/download", "https://github.com/Xinghe-0203/FrpPilot/releases/download/v0.1.0/%2E%2E",
        ] { assert!(!official_external_url(&Url::parse(bad).unwrap()), "{bad}"); }
    }
    #[test]
    fn native_downloads_only_accept_owned_origin_and_known_names() {
        use native_download::Kind;
        let root =
            std::env::temp_dir().join(format!("frp-pilot-download-test-{}", rand::random::<u64>()));
        create_private_download_child(&root).unwrap();
        let suggested = Path::new("FRP-Pilot-windows-x64.exe");
        let first = reserve_download_destination(&root, Kind::Installer, suggested).unwrap();
        assert_eq!(first.file_name().unwrap(), suggested.file_name().unwrap());
        assert_eq!(
            first.parent().unwrap().parent().unwrap(),
            root.join("downloads")
        );
        std::fs::write(&first, b"keep").unwrap();
        let next = reserve_download_destination(&root, Kind::Installer, suggested).unwrap();
        assert_ne!(first, next);
        assert_eq!(std::fs::read(&first).unwrap(), b"keep");
        for name in Kind::Export.names() {
            assert!(reserve_download_destination(&root, Kind::Export, Path::new(name)).is_some());
            assert!(
                reserve_download_destination(&root, Kind::Installer, Path::new(name)).is_none()
            );
        }
        for invalid in [
            "unapproved.toml",
            "../frpc.toml",
            "frpc (1).toml",
            "frpc.redacted.toml.exe",
        ] {
            assert!(
                reserve_download_destination(&root, Kind::Export, Path::new(invalid)).is_none()
            );
        }
        assert!(reserve_download_destination(&root, Kind::Export, suggested).is_none());
        std::fs::remove_dir_all(&root).unwrap();
    }
    #[test]
    fn validates_child_ready_origin() {
        assert!(ready_url("FRP_PILOT_READY http://127.0.0.1:12345/").is_some());
        for bad in [
            "https://127.0.0.1:1/",
            "http://evil.test:12345/",
            "http://localhost:12345/",
            "http://127.0.0.1:0/",
            "http://a@127.0.0.1:12345/",
            "http://127.0.0.1:12345/x",
            "http://127.0.0.1:12345/?token=x",
        ] {
            assert!(
                ready_url(&format!("FRP_PILOT_READY {bad}")).is_none(),
                "{bad}"
            );
        }
    }
}
