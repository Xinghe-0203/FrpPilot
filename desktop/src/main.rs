//! Native launcher. The authenticated loopback web service is the only application API.
//! No frontend IPC, shell access or privileged commands are registered.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
use rand::{distributions::Alphanumeric, Rng};
use std::{
    collections::{HashMap, VecDeque},
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, Stdio},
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
use tauri_plugin_autostart::ManagerExt;
use url::Url;
#[cfg(windows)]
mod windows_privacy;

struct Backend {
    child: Child,
    stdin: Option<ChildStdin>,
}
// Keep the outer bound comfortably above the daemon's bounded HTTP drain and
// parallel child cleanup. A second quit request never shortens this interval.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(90);
const FORCE_REAP_GRACE: Duration = Duration::from_secs(5);
struct ShutdownState {
    phase: AtomicU8, // 0 accepting, 1 draining, 2 complete
    starting: AtomicBool,
}

impl Backend {
    fn shutdown(&mut self) -> bool {
        drop(self.stdin.take());
        let until = Instant::now() + SHUTDOWN_GRACE;
        loop {
            match self.child.try_wait() {
                Ok(Some(status)) => return status.success(),
                Ok(None) | Err(_) if Instant::now() < until => {
                    thread::sleep(Duration::from_millis(50))
                }
                _ => break,
            }
        }
        // Last resort: daemon exceeded its shutdown contract. Report failure,
        // and bound even the post-kill wait (kernel I/O can delay reaping).
        let _ = self.child.kill();
        let until = Instant::now() + FORCE_REAP_GRACE;
        while Instant::now() < until {
            match self.child.try_wait() {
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
    request_shutdown_with_code(app, 0);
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
        let _ = w.set_title("FRP Pilot - 正在安全停止连接…");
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
        app.exit(if clean { code } else { 5 });
    });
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

fn refresh_startup_tray<R: tauri::Runtime>(app: &tauri::AppHandle<R>) {
    if let Some(item) = app.try_state::<tauri::menu::CheckMenuItem<R>>() {
        let _ = item.set_checked(app.autolaunch().is_enabled().unwrap_or(false));
    }
}

fn set_autostart<R: tauri::Runtime>(app: &tauri::AppHandle<R>, desired: bool) -> bool {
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

fn open_data_dir<R: tauri::Runtime>(app: &tauri::AppHandle<R>) {
    // No path argument from the WebView. The dedicated daemon directory is
    // created by the authenticated service and never used as an installer target.
    if let Ok(root) = app.path().app_local_data_dir() {
        let path = root.join("service");
        if let Ok(meta) = std::fs::symlink_metadata(&path) {
            if !meta.is_dir() || meta.file_type().is_symlink() {
                return;
            }
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                if meta.file_attributes() & 0x400 != 0 {
                    return;
                } // FILE_ATTRIBUTE_REPARSE_POINT
            }
            let _ = tauri_plugin_opener::open_path(&path, None::<&str>);
        }
    }
}

fn update_startup_window<R: tauri::Runtime>(
    window: &tauri::WebviewWindow<R>,
    outcome: Option<bool>,
) {
    let state = window.app_handle().autolaunch().is_enabled().ok();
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

fn open_startup_window<R: tauri::Runtime>(app: &tauri::AppHandle<R>) {
    open_startup_window_internal(app, false);
}

fn open_startup_window_internal<R: tauri::Runtime>(app: &tauri::AppHandle<R>, test: bool) {
    let app = app.clone();
    thread::spawn(move || {
        if let Some(existing) = app.get_webview_window("preferences") {
            update_startup_window(&existing, None);
            let _ = existing.show();
            let _ = existing.set_focus();
            return;
        }
        let navigation_app = app.clone();
        let result = WebviewWindowBuilder::new(
            &app,
            "preferences",
            WebviewUrl::App("preferences.html".into()),
        )
        .title("FRP Pilot · 系统启动设置")
        .inner_size(580.0, 430.0)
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
            let desired = match url.path() {
                "/preferences-enable" => Some(true),
                "/preferences-disable" => Some(false),
                "/preferences.html" => return true,
                "/preferences-smoke-ok" if test => {
                    request_shutdown(&navigation_app);
                    return false;
                }
                "/preferences-smoke-fail" if test => {
                    request_shutdown_with_code(&navigation_app, 7);
                    return false;
                }
                _ => return false,
            };
            if let Some(desired) = desired {
                let result = set_autostart(&navigation_app, desired);
                if let Some(window) = navigation_app.get_webview_window("preferences") {
                    update_startup_window(&window, Some(result));
                }
            }
            false
        })
        .on_new_window(|_, _| tauri::webview::NewWindowResponse::Deny)
        .on_page_load(move |w, event| {
            if event.event() == tauri::webview::PageLoadEvent::Finished {
                update_startup_window(&w, None);
                if test {
                    let script = r#"setTimeout(() => {
                        const s = document.getElementById('startup-state');
                        const ok = s && !s.textContent.includes('正在读取')
                            && document.querySelector('a[href="./preferences-enable"]')
                            && document.querySelector('a[href="./preferences-disable"]');
                        location.replace(ok ? './preferences-smoke-ok' : './preferences-smoke-fail');
                    }, 250);"#;
                    if w.eval(script).is_err() { request_shutdown_with_code(w.app_handle(), 7); }
                }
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

fn download_destination(
    root: &Path,
    url: &Url,
    origin: &url::Origin,
    suggested: &Path,
) -> Option<PathBuf> {
    if &url.origin() != origin {
        return None;
    }
    let valid_ticket = |prefix: &str| {
        url.path().strip_prefix(prefix).is_some_and(|ticket| {
            url.scheme() == "http"
                && url.username().is_empty()
                && url.password().is_none()
                && url.query().is_none()
                && url.fragment().is_none()
                && ticket.len() == 43
                && ticket
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        })
    };
    let installer = valid_ticket("/api/v1/app-update/download/");
    let export = valid_ticket("/api/v1/exports/download/");
    let name = suggested.file_name()?.to_str()?;
    // Wry/GTK appends "(1)" before the *first* extension; WebView2
    // inserts before the last extension. Resolve only to an exact allowed name.
    let names: &[&str] = if installer {
        &[
            "FRP-Pilot-windows-x64.exe",
            "FRP-Pilot-windows-arm64.exe",
            "FRP-Pilot-linux-x64.deb",
            "FRP-Pilot-linux-arm64.deb",
        ]
    } else if export {
        &[
            "frpc.toml",
            "frpc.redacted.toml",
            "frp-pilot-diagnostics.txt",
            "frp-pilot-template.json",
            "frp-pilot-private-backup.json",
        ]
    } else {
        return None;
    };
    let canonical = names.iter().copied().find(|allowed| {
        if name == *allowed {
            return true;
        }
        [allowed.split_once('.'), allowed.rsplit_once('.')]
            .into_iter()
            .flatten()
            .any(|(stem, ext)| {
                name.strip_prefix(stem)
                    .and_then(|s| s.strip_prefix(" ("))
                    .and_then(|s| s.split_once(")."))
                    .is_some_and(|(n, suffix)| {
                        !n.is_empty()
                            && n.len() <= 10
                            && n.bytes().all(|b| b.is_ascii_digit())
                            && suffix == ext
                    })
            })
    })?;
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
    let token: String = rand::thread_rng()
        .sample_iter(&Alphanumeric)
        .take(48)
        .map(char::from)
        .collect();
    let mut cmd = Command::new(executable()?);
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
    let stdin = child.stdin.take();
    let stdout = child.stdout.take().ok_or("missing service stdout")?;
    let stderr = child.stderr.take().ok_or("missing service stderr")?;
    let backend = Backend { child, stdin };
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
    url.set_path("/bootstrap");
    url.query_pairs_mut().append_pair("token", &token);
    Ok((backend, url))
}

fn main() {
    let test = std::env::args().any(|v| v == "--smoke-test");
    let quit_only = std::env::args().any(|v| v == "--quit");
    let tray_only = !test && std::env::args().any(|v| v == "--tray-only");
    let startup_test = std::env::args().any(|v| v == "--autostart-test");
    let startup_disable = std::env::args().any(|v| v == "--autostart-disable");
    let backend: Mutex<Option<Backend>> = Mutex::new(None);
    let app = tauri::Builder::default()
        .manage(backend)
        .manage(ShutdownState {
            phase: AtomicU8::new(0),
            starting: AtomicBool::new(false),
        })
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            Some(vec!["--tray-only"]),
        ))
        .plugin(tauri_plugin_single_instance::init(|app, args, _| {
            if args.iter().any(|v| v == "--quit") {
                request_shutdown(app);
                return;
            }
            if args.iter().any(|v| v == "--tray-only") { return; }
            if let Some(w) = app.get_webview_window("main") {
                let _ = w.show();
                let _ = w.set_focus();
            }
        }))
        .setup(move |app| {
            let handle = app.handle().clone();
            if quit_only {
                app.handle().exit(0);
                return Ok(());
            }
            if startup_test || startup_disable {
                let m = app.autolaunch();
                let result = if startup_test {
                    let initial = m.is_enabled()?;
                    let verified = set_autostart(app.handle(), !initial);
                    let restored = set_autostart(app.handle(), initial);
                    verified && restored && m.is_enabled().ok() == Some(initial)
                } else {
                    set_autostart(app.handle(), false)
                };
                app.handle().exit(if result { 0 } else { 4 });
                return Ok(());
            }
            // Tauri/WebView may create its own app-local root with inherited
            // ACLs. The daemon owns a dedicated child created with private ACLs.
            let dir = app.path().app_local_data_dir()?.join("service");
            // The daemon creates/validates private persistent storage.
            let startup =
                WebviewWindowBuilder::new(app, "startup", WebviewUrl::App("index.html".into()))
                    .title("FRP Pilot")
                    .inner_size(640.0, 400.0)
                    .resizable(false)
                    .visible(!tray_only)
                    .build()?;
            let show = MenuItemBuilder::with_id("show", "打开 FRP Pilot").build(app)?;
            let quit = MenuItemBuilder::with_id("quit", "退出（停止连接）").build(app)?;
            let login = CheckMenuItemBuilder::with_id("autostart", "登录后自动启动（当前用户）")
                .checked(app.autolaunch().is_enabled().unwrap_or(false))
                .build(app)?;
            app.manage(login.clone());
            let prefs = MenuItemBuilder::with_id("startup-preferences", "系统启动设置…").build(app)?;
            let menu = MenuBuilder::new(app)
                .items(&[&show, &prefs, &login, &quit])
                .build()?;
            let mut tray = TrayIconBuilder::new()
                .tooltip("FRP Pilot")
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(move |app, event| match event.id().as_ref() {
                    "show" => {
                        if let Some(w) = app.get_webview_window("main") {
                            let _ = w.show();
                            let _ = w.set_focus();
                        }
                    }
                    "autostart" => {
                        let manager = app.autolaunch();
                        // Resolve the actual OS state, rather than assuming the checkbox is authoritative.
                        let result = manager.is_enabled().ok().is_some_and(|current| set_autostart(app, !current));
                        let _ = login.set_checked(manager.is_enabled().unwrap_or(false));
                        if let Some(w) = app.get_webview_window("main") {
                            let _ = w.set_title(if result {
                                "FRP Pilot"
                            } else {
                                "FRP Pilot - 自动启动设置失败"
                            });
                        }
                    }
                    "startup-preferences" => open_startup_window(app),
                    "quit" => request_shutdown(app),
                    _ => (),
                })
                .on_tray_icon_event(|tray, event| {
                    if matches!(event, TrayIconEvent::Click { .. }) {
                        if let Some(w) = tray.app_handle().get_webview_window("main") {
                            let _ = w.show();
                            let _ = w.set_focus();
                        }
                    }
                });
            if let Some(icon) = app.default_window_icon() {
                tray = tray.icon(icon.clone());
            }
            tray.build(app)?;
            app.state::<ShutdownState>()
                .starting
                .store(true, Ordering::Release);
            thread::spawn(move || {
                let (backend, url) = match launch(&dir, test) {
                    Ok(value) => value,
                    Err(error) => {
                        handle
                            .state::<ShutdownState>()
                            .starting
                            .store(false, Ordering::Release);
                        // Startup page explains retry; there is no leaked path or secret.
                        let message: String = error.to_string().chars().take(180).collect();
                        let _ = startup.set_title(&format!("FRP Pilot - 启动失败：{message}"));
                        let _ = startup.show();
                        if test {
                            eprintln!("Installed desktop launch failure: {message}");
                            handle.exit(2);
                        }
                        return;
                    }
                };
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
                let expected_origin = url.origin();
                let allow_origin = expected_origin.clone();
                let download_origin = expected_origin.clone();
                let download_root = dir.clone();
                let h = handle.clone();
                let navigation_app = handle.clone();
                let download_app = handle.clone();
                // Track only actual native destination reservations. A Finished
                // callback alone does not prove bytes reached our private directory.
                let downloads: Arc<Mutex<HashMap<Url, PathBuf>>> = Arc::new(Mutex::new(HashMap::new()));
                // Tauri dispatches native window creation internally; build on this
                // worker rather than a synchronous UI event callback (WebView2 deadlock).
                {
                    let result = WebviewWindowBuilder::new(&h, "main", WebviewUrl::External(url))
                        .title("FRP Pilot")
                        .inner_size(1280.0, 820.0)
                        .min_inner_size(860.0, 560.0)
                        .visible(!tray_only)
                        .on_navigation(move |next| {
                            if next.origin() != allow_origin { return false; }
                            if next.path() == "/__native/startup" && next.query().is_none() && next.fragment().is_none() {
                                open_startup_window(&navigation_app);
                                return false;
                            }
                            if next.path() == "/__native/data-dir" && next.query().is_none() && next.fragment().is_none() {
                                open_data_dir(&navigation_app);
                                return false;
                            }
                            if test {
                                let code = match next.path() {
                                    "/__desktop_smoke_fail" => Some(6),
                                    _ => None,
                                };
                                if let Some(code) = code {
                                    request_shutdown_with_code(&navigation_app, code);
                                    return false;
                                }
                            }
                            true
                        })
                        .on_new_window(move |url, _| {
                            if official_external_url(&url) {
                                let _ = tauri_plugin_opener::open_url(url.as_str(), None::<&str>);
                            }
                            tauri::webview::NewWindowResponse::Deny
                        })
                        .on_download(move |webview, event| {
                            match event {
                                tauri::webview::DownloadEvent::Requested { url, destination } => {
                                    if test {
                                        eprintln!("Native smoke download requested: scheme={}, origin_match={}, suggested={:?}",
                                            url.scheme(), url.origin() == download_origin,
                                            destination.file_name().and_then(|n| n.to_str()).filter(|s| s.len() <= 80 && s.bytes().all(|c| c.is_ascii_alphanumeric() || b" .-_()".contains(&c))));
                                    }
                                    let mut active = downloads.lock().unwrap();
                                    if active.len() >= 32 || active.contains_key(&url) {
                                        return false;
                                    }
                                    if let Some(path) = download_destination(&download_root, &url, &download_origin, destination) {
                                        if test {
                                            eprintln!("Native smoke download destination reserved");
                                        }
                                        active.insert(url, path.clone());
                                        *destination = path;
                                        true
                                    } else {
                                        if test {
                                            eprintln!("Native smoke download refused by origin/name/private-directory policy");
                                        }
                                        let _ = webview.window().set_title("FRP Pilot - 下载被拒绝或目录不可用");
                                        false
                                    }
                                }
                                tauri::webview::DownloadEvent::Finished { url, success, .. } => {
                                    let path = downloads.lock().unwrap().remove(&url);
                                    let saved = path.as_ref().is_some_and(|p| {
                                        std::fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_file())
                                    });
                                    let title = if success && saved {"FRP Pilot - 已保存至本地数据目录/downloads"} else {"FRP Pilot - 下载未完成"};
                                    let _ = webview.window().set_title(title);
                                    if test {
                                        eprintln!("Native smoke download finished: success={success}, reserved={}, saved_file={saved}, scheme={}, origin_match={}",
                                            path.is_some(), url.scheme(), url.origin() == download_origin);
                                        let verified = success && saved && path.as_ref().is_some_and(|p| {
                                            p.file_name().and_then(|n| n.to_str()) == Some("frp-pilot-diagnostics.txt")
                                                && p.parent().and_then(|parent| parent.parent()) == Some(download_root.join("downloads").as_path())
                                                && std::fs::read(p).ok().as_deref() == Some(b"FRP Pilot native save fixture")
                                        });
                                        if verified {
                                            if let Some(p) = path {
                                                let _ = std::fs::remove_file(&p);
                                                if let Some(parent) = p.parent() { let _ = std::fs::remove_dir(parent); }
                                            }
                                            open_startup_window_internal(&download_app, true);
                                        } else {
                                            eprintln!("Native smoke download did not verify exact saved fixture bytes");
                                            request_shutdown_with_code(&download_app, 8);
                                        }
                                    }
                                    // Never execute an installer or open a downloaded file.
                                    true
                                }
                                _ => true
                            }
                        })
                        .on_page_load(move |w, event| {
                            if test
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
                                  const fail = () => location.replace('/__desktop_smoke_fail');
                                  const deadline = Date.now() + 25000;
                                  (async () => {
                                    while (!document.querySelector('#root .shell') && Date.now() < deadline) {
                                      await new Promise(resolve => setTimeout(resolve, 200));
                                    }
                                    if (!document.querySelector('#root .shell')) return fail();
                                    const [session, profiles] = await Promise.all([
                                      fetch('/api/v1/session', {credentials:'same-origin'}),
                                      fetch('/api/v1/profiles', {credentials:'same-origin'})
                                    ]);
                                    if (!session.ok || !profiles.ok) return fail();
                                    const data = await session.json();
                                    if (data.authenticated !== true || typeof data.csrf_token !== 'string') return fail();
                                    const prepared = await fetch('/api/v1/exports/prepare', {
                                      method:'POST', credentials:'same-origin',
                                      headers:{'Content-Type':'application/json','X-CSRF-Token':data.csrf_token},
                                      body:JSON.stringify({name:'frp-pilot-diagnostics.txt',text:'FRP Pilot native save fixture'})
                                    });
                                    if (!prepared.ok) return fail();
                                    const body = await prepared.json();
                                    if (!/^[a-zA-Z0-9_-]{43}$/.test(body.ticket) || body.name !== 'frp-pilot-diagnostics.txt') return fail();
                                    // Content-Disposition forces a real HTTP attachment and can
                                    // invoke the native private-directory destination policy.
                                    const a=document.createElement('a');
                                    a.href='/api/v1/exports/download/' + body.ticket;
                                    document.body.append(a);a.click();a.remove();
                                  })().catch(fail);
                                })();"#;
                                if w.eval(script).is_err() {
                                    request_shutdown_with_code(w.app_handle(), 6);
                                }
                            }
                        })
                        .build();
                    match result {
                        Ok(w) => {
                            let copy = w.clone();
                            w.on_window_event(move |evt| {
                                if let WindowEvent::CloseRequested { api, .. } = evt {
                                    api.prevent_close();
                                    let _ = copy.hide();
                                }
                            });
                            let _ = startup.close();
                        }
                        Err(_) => {
                            let state = h.state::<Mutex<Option<Backend>>>();
                            let backend = state.lock().unwrap().take();
                            drop(backend);
                            let _ = startup.set_title("FRP Pilot - 界面启动失败");
                            let _ = startup.show();
                            if test {
                                h.exit(3);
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
        RunEvent::ExitRequested { api, .. } => {
            let closing = app.state::<ShutdownState>();
            let phase = closing.phase.load(Ordering::Acquire);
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
        let root =
            std::env::temp_dir().join(format!("frp-pilot-download-test-{}", rand::random::<u64>()));
        create_private_download_child(&root).unwrap();
        let base = Url::parse("http://127.0.0.1:12345/").unwrap();
        let origin = base.origin();
        let ticket = base
            .join(&format!("api/v1/app-update/download/{}", "A".repeat(43)))
            .unwrap();
        let suggested = Path::new("FRP-Pilot-windows-x64.exe");
        let first = download_destination(&root, &ticket, &origin, suggested).unwrap();
        assert_eq!(first.file_name().unwrap(), suggested.file_name().unwrap());
        assert_eq!(
            first.parent().unwrap().parent().unwrap(),
            root.join("downloads")
        );
        std::fs::write(&first, b"keep").unwrap();
        let next = download_destination(&root, &ticket, &origin, suggested).unwrap();
        assert_ne!(first, next);
        assert_eq!(std::fs::read(&first).unwrap(), b"keep");
        let blob =
            Url::parse("blob:http://127.0.0.1:12345/77b25318-b17a-4c8b-a481-0b89122be58f").unwrap();
        let export = base
            .join(&format!("api/v1/exports/download/{}", "B".repeat(43)))
            .unwrap();
        for name in [
            "frp-pilot-private-backup.json",
            "frpc.redacted.toml",
            "frpc.toml",
            "frp-pilot-template.json",
            "frp-pilot-diagnostics.txt",
        ] {
            assert!(download_destination(&root, &export, &origin, Path::new(name)).is_some());
            assert!(download_destination(&root, &blob, &origin, Path::new(name)).is_none());
        }
        for duplicate in ["frpc (1).redacted.toml", "frpc.redacted (1).toml"] {
            let path = download_destination(&root, &export, &origin, Path::new(duplicate)).unwrap();
            assert_eq!(path.file_name().unwrap(), "frpc.redacted.toml");
        }
        assert!(
            download_destination(&root, &export, &origin, Path::new("frpc (x).redacted.toml"))
                .is_none()
        );
        assert!(
            download_destination(&root, &export, &origin, Path::new("unapproved.toml")).is_none()
        );
        assert!(download_destination(&root, &export, &origin, suggested).is_none());
        assert!(download_destination(&root, &ticket, &origin, Path::new("frpc.toml")).is_none());
        let mut invalid_export = export.clone();
        invalid_export.set_query(Some("extra=1"));
        assert!(
            download_destination(&root, &invalid_export, &origin, Path::new("frpc.toml")).is_none()
        );
        let wrong_export = base.join("api/v1/exports/download/short").unwrap();
        assert!(
            download_destination(&root, &wrong_export, &origin, Path::new("frpc.toml")).is_none()
        );
        assert!(
            download_destination(&root, &ticket, &origin, Path::new("unexpected.bat")).is_none()
        );
        assert!(download_destination(
            &root,
            &base.join("api/v1/app-update/download/short").unwrap(),
            &origin,
            suggested
        )
        .is_none());
        let wrong = Url::parse("http://127.0.0.1:12346/api/v1/app-update/download/AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA").unwrap();
        assert!(download_destination(&root, &wrong, &origin, suggested).is_none());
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
