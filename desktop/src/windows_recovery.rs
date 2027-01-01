//! Recover the GUI connection to an existing Task Scheduler manager. This
//! path never launches a process or sends a task mutation or a stop request.
use super::*;
use windows_background::{read_endpoint, Endpoint};
use windows_boot_task::{call, Operation, Snapshot};

// The enrolled task waits 60 s before a restart. Cover the first restart,
// but surface persistent failure instead of opening windows in a loop.
const WAIT: Duration = Duration::from_secs(75);

fn may_wait(task: &Snapshot) -> bool {
    task.enabled && !task.missing() && (task.active() || recover_interactively(task, ""))
}

// The endpoint can rotate between a successful probe and completion of a
// scheduler query. Never carry a session or use a descriptor across managers.
fn authenticate<T: PartialEq>(
    candidate: T,
    task: &Snapshot,
    mut read: impl FnMut() -> Option<T>,
    mut cancelled: impl FnMut() -> bool,
    attach: impl FnOnce(&T) -> Option<Url>,
) -> Option<(T, Url)> {
    if !task.enabled
        || task.state != "running"
        || task.instances == 0
        || cancelled()
        || read().as_ref() != Some(&candidate)
    {
        return None;
    }
    let url = attach(&candidate)?;
    if cancelled() || read().as_ref() != Some(&candidate) {
        return None;
    }
    Some((candidate, url))
}

fn wait_for_manager(
    root: &Path,
    exe: &Path,
    cancelled: impl Fn() -> bool,
) -> Result<(Endpoint, Url), ()> {
    let started = Instant::now();
    let done = || cancelled() || started.elapsed() >= WAIT;
    let status = || call(Operation::Status, exe, root, "", false).map_err(|_| ());
    if done() || !may_wait(&status()?) {
        return Err(());
    }
    let mut failed_attempts = 0;
    loop {
        if done() {
            return Err(());
        }
        if let Ok(candidate) = read_endpoint(root) {
            if candidate.probe() && !done() {
                let latest = status()?;
                if !may_wait(&latest) {
                    return Err(());
                }
                if let Some(result) = authenticate(
                    candidate,
                    &latest,
                    || read_endpoint(root).ok(),
                    done,
                    |verified| verified.attach().ok(),
                ) {
                    return Ok(result);
                }
                failed_attempts += 1;
                if failed_attempts >= 3 {
                    return Err(());
                }
            }
        }
        thread::sleep(Duration::from_secs(1));
    }
}

pub(super) fn reattach<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    mode: DashboardMode,
    rebuild: impl FnOnce(Url, Arc<()>, DashboardMode, bool) -> tauri::Result<tauri::WebviewWindow<R>>,
) -> Result<(), ()> {
    let lifecycle = app.state::<ShutdownState>();
    let state = app.state::<Mutex<Option<Backend>>>();
    let original = state
        .lock()
        .map_err(|_| ())?
        .as_ref()
        .filter(|b| b.child.is_none() && b.background.is_some())
        .map(|b| b.identity.clone())
        .ok_or(())?;
    let cancelled = || {
        lifecycle.phase.load(Ordering::Acquire) != 0
            || lifecycle.boot_transition.load(Ordering::Acquire)
            || windows_boot_task::mutations_uncertain()
    };
    if cancelled() || app.get_webview_window("main").is_some() {
        return Err(());
    }
    let root = app
        .path()
        .app_local_data_dir()
        .map_err(|_| ())?
        .join("service");
    let exe = executable().map_err(|_| ())?;
    let progress =
        WebviewWindowBuilder::new(app, "reattaching", WebviewUrl::App("index.html".into()))
            .title("FRP Pilot · 重新连接后台")
            .visible(matches!(mode, DashboardMode::Show))
            .inner_size(520.0, 280.0)
            .resizable(false)
            .on_page_load(|w, event| {
                if event.event() == tauri::webview::PageLoadEvent::Finished {
                    let _ = w.eval(
                        r#"
                  document.querySelector('h1').textContent='正在重新连接后台';
                  const lines=document.querySelectorAll('p');
                  lines[0].textContent='正在等待并验证 Windows 开机任务的后台服务。';
                  lines[1].textContent='关闭此窗口可退出桌面程序，已运行的独立后台不会被停止。';
                "#,
                    );
                }
            })
            .build()
            .map_err(|_| ())?;
    handle_window_close(&progress);
    let result = wait_for_manager(&root, &exe, cancelled);
    let _ = progress.destroy();
    let (endpoint, url) = result?;
    let backend = background_backend(endpoint);
    let identity = backend.identity.clone();
    {
        let mut slot = state.lock().map_err(|_| ())?;
        if cancelled()
            || !slot
                .as_ref()
                .is_some_and(|b| Arc::ptr_eq(&b.identity, &original))
        {
            return Err(());
        }
        *slot = Some(backend);
    }
    if cancelled() {
        return Err(());
    }
    lifecycle.daemon_failed.store(false, Ordering::Release);
    match rebuild(url, identity, mode, false) {
        Ok(w) => {
            handle_window_close(&w);
            Ok(())
        }
        Err(_) => {
            lifecycle.daemon_failed.store(true, Ordering::Release);
            Err(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn task(state: &str) -> Snapshot {
        Snapshot {
            state: state.into(),
            enabled: true,
            created: false,
            result: 0,
            instances: u32::from(state == "running"),
        }
    }
    fn url() -> Option<Url> {
        Url::parse("http://127.0.0.1:7777/bootstrap").ok()
    }
    #[test]
    fn scheduler_restart_needs_enabled_task() {
        assert!(may_wait(&task("running")));
        assert!(may_wait(&task("queued")));
        assert!(!may_wait(&task("ready")));
        assert!(!may_wait(&task("missing")));
        let mut failed = task("ready");
        failed.result = 42;
        assert!(may_wait(&failed));
        failed.enabled = false;
        assert!(!may_wait(&failed));
    }
    #[test]
    fn no_grant_for_inactive_changed_or_cancelled_session() {
        let mut disabled = task("running");
        disabled.enabled = false;
        let mut empty = task("running");
        empty.instances = 0;
        for snapshot in [
            task("missing"),
            task("ready"),
            task("queued"),
            disabled,
            empty,
        ] {
            assert!(authenticate(
                3,
                &snapshot,
                || Some(3),
                || false,
                |_| panic!("not running")
            )
            .is_none());
        }
        let active = task("running");
        assert!(authenticate(3, &active, || Some(4), || false, |_| panic!("rotated")).is_none());
        assert!(authenticate(3, &active, || Some(3), || true, |_| panic!("closed")).is_none());
        let mut descriptors = [3, 4].into_iter();
        assert!(authenticate(3, &active, || descriptors.next(), || false, |_| url()).is_none());
        let mut quit = [false, true].into_iter();
        assert!(authenticate(3, &active, || Some(3), || quit.next().unwrap(), |_| url()).is_none());
        assert!(authenticate(3, &active, || Some(3), || false, |_| None).is_none());
        assert!(authenticate(3, &active, || Some(3), || false, |_| url()).is_some());
    }
}
