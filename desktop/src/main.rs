//! Native launcher. The authenticated loopback web service is the only application API.
//! No frontend IPC, shell access or privileged commands are registered.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
use rand::{distributions::Alphanumeric, Rng};
use std::{
    collections::VecDeque,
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
            None,
        ))
        .plugin(tauri_plugin_single_instance::init(|app, args, _| {
            if args.iter().any(|v| v == "--quit") {
                request_shutdown(app);
                return;
            }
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
                    let toggled = if initial { m.disable() } else { m.enable() };
                    let verified = toggled.is_ok() && m.is_enabled().ok() == Some(!initial);
                    let restored = if initial { m.enable() } else { m.disable() };
                    verified && restored.is_ok() && m.is_enabled().ok() == Some(initial)
                } else {
                    m.disable().is_ok() && m.is_enabled().ok() == Some(false)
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
                    .build()?;
            let show = MenuItemBuilder::with_id("show", "打开 FRP Pilot").build(app)?;
            let quit = MenuItemBuilder::with_id("quit", "退出（停止连接）").build(app)?;
            let login = CheckMenuItemBuilder::with_id("autostart", "登录后自动启动（当前用户）")
                .checked(app.autolaunch().is_enabled().unwrap_or(false))
                .build(app)?;
            let menu = MenuBuilder::new(app)
                .items(&[&show, &login, &quit])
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
                        let result = manager.is_enabled().and_then(|current| {
                            if current {
                                manager.disable()
                            } else {
                                manager.enable()
                            }
                        });
                        let _ = login.set_checked(manager.is_enabled().unwrap_or(false));
                        if let Some(w) = app.get_webview_window("main") {
                            let _ = w.set_title(if result.is_ok() {
                                "FRP Pilot"
                            } else {
                                "FRP Pilot - 自动启动设置失败"
                            });
                        }
                    }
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
                let h = handle.clone();
                let navigation_app = handle.clone();
                // Tauri dispatches native window creation internally; build on this
                // worker rather than a synchronous UI event callback (WebView2 deadlock).
                {
                    let result = WebviewWindowBuilder::new(&h, "main", WebviewUrl::External(url))
                        .title("FRP Pilot")
                        .inner_size(1280.0, 820.0)
                        .min_inner_size(860.0, 560.0)
                        .on_navigation(move |next| {
                            if next.origin() != allow_origin { return false; }
                            if test {
                                let code = match next.path() {
                                    "/__desktop_smoke_ok" => Some(0),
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
                        .on_new_window(|_, _| tauri::webview::NewWindowResponse::Deny)
                        .on_page_load(move |w, event| {
                            if test
                                && event.event() == tauri::webview::PageLoadEvent::Finished
                                && event.url().origin() == expected_origin
                                && event.url().path() == "/"
                            {
                                // Verify real embedded JS renders the authenticated dashboard,
                                // and that the browser can call the live session/profile APIs.
                                // Redirect is test-only and intercepted by the native window.
                                let script = r#"(() => {
                                  const finish = ok => location.replace(ok ? '/__desktop_smoke_ok' : '/__desktop_smoke_fail');
                                  const deadline = Date.now() + 25000;
                                  (async () => {
                                    while (!document.querySelector('#root .shell') && Date.now() < deadline) {
                                      await new Promise(resolve => setTimeout(resolve, 200));
                                    }
                                    if (!document.querySelector('#root .shell')) return finish(false);
                                    const [session, profiles] = await Promise.all([
                                      fetch('/api/v1/session', {credentials:'same-origin'}),
                                      fetch('/api/v1/profiles', {credentials:'same-origin'})
                                    ]);
                                    if (!session.ok || !profiles.ok) return finish(false);
                                    const data = await session.json();
                                    finish(data.authenticated === true && typeof data.csrf_token === 'string');
                                  })().catch(() => finish(false));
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
