//! The login launcher may replace only its own confirmed crashed child.
//! An active or ambiguous scheduled task is never taken over by this path.
use super::*;

#[derive(Default)]
pub(super) struct Budget(VecDeque<Instant>);

impl Budget {
    pub(super) fn reserve(&mut self, now: Instant) -> bool {
        self.0
            .retain(|t| now.saturating_duration_since(*t) < Duration::from_secs(180));
        if self.0.len() >= 3 {
            return false;
        }
        self.0.push_back(now);
        true
    }
}

fn can_replace(
    launched_at_login: bool,
    success: Option<bool>,
    phase: u8,
    transitioning: bool,
) -> bool {
    launched_at_login && success == Some(false) && phase == 0 && !transitioning
}

#[cfg(windows)]
fn may_own_manager(
    exists: Result<bool, &'static str>,
    status: impl FnOnce() -> Result<windows_boot_task::Snapshot, &'static str>,
) -> bool {
    match exists {
        Ok(false) => true,
        // Switching to login startup leaves a disabled registration in place.
        // Disabling it does not end a previously started manager. Check both
        // the verified task state and the live instance count.
        Ok(true) => status().is_ok_and(|task| {
            task.state == "disabled" && !task.enabled && !task.active() && !task.created
        }),
        Err(_) => false,
    }
}

pub(super) fn restart<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    login: bool,
    mode: DashboardMode,
    rebuild: impl FnOnce(Url, Arc<()>, DashboardMode, bool) -> tauri::Result<tauri::WebviewWindow<R>>,
) -> Result<(), ()> {
    let lifecycle = app.state::<ShutdownState>();
    let state = app.state::<Mutex<Option<Backend>>>();
    if app.get_webview_window("main").is_some() {
        return Err(());
    }
    let root = app
        .path()
        .app_local_data_dir()
        .map_err(|_| ())?
        .join("service");
    let (url, identity) = replace_crashed(
        &lifecycle,
        &state,
        login,
        || {
            #[cfg(windows)]
            {
                use windows_boot_task::{
                    call, mutations_uncertain, normal_task_exists, startup_read, Operation,
                };
                !mutations_uncertain()
                    && may_own_manager(startup_read(normal_task_exists, thread::sleep), || {
                        let exe = executable().map_err(|_| "无法定位程序")?;
                        startup_read(
                            || call(Operation::Status, &exe, &root, "", false),
                            thread::sleep,
                        )
                    })
                    && !mutations_uncertain()
            }
            #[cfg(not(windows))]
            {
                true
            }
        },
        || launch(&root, false).map_err(|_| ()),
    )?;
    lifecycle.daemon_failed.store(false, Ordering::Release);
    match rebuild(url, identity, mode, false) {
        Ok(window) => {
            handle_window_close(&window);
            Ok(())
        }
        Err(_) => {
            lifecycle.daemon_failed.store(true, Ordering::Release);
            Err(())
        }
    }
}

fn replace_crashed(
    lifecycle: &ShutdownState,
    state: &Mutex<Option<Backend>>,
    login: bool,
    may_own: impl FnOnce() -> bool,
    relaunch: impl FnOnce() -> Result<(Backend, Url), ()>,
) -> Result<(Url, Arc<()>), ()> {
    let (original, exit) = {
        let mut slot = state.lock().map_err(|_| ())?;
        let current = slot.as_mut().ok_or(())?;
        let exit = current
            .child
            .as_mut()
            .and_then(|child| child.try_wait().ok().flatten())
            .map(|s| s.success());
        (current.identity.clone(), exit)
    };
    let allowed = || {
        can_replace(
            login,
            exit,
            lifecycle.phase.load(Ordering::Acquire),
            lifecycle.boot_transition.load(Ordering::Acquire),
        )
    };
    if !allowed() {
        return Err(());
    }
    // Keep shutdown waiting for a pending replacement, including cleanup on
    // cancellation. Never lock Backend across a launch, join or WebView call.
    if lifecycle.starting.swap(true, Ordering::AcqRel) {
        return Err(());
    }
    struct Reset<'a>(&'a AtomicBool);
    impl Drop for Reset<'_> {
        fn drop(&mut self) {
            self.0.store(false, Ordering::Release);
        }
    }
    let pending = Reset(&lifecycle.starting);
    // Let the OS release the old process tree and private data lock.
    for _ in 0..10 {
        if !allowed() {
            return Err(());
        }
        thread::sleep(Duration::from_millis(100));
    }
    if !allowed() || !may_own() || !allowed() {
        return Err(());
    }
    let (replacement, url) = relaunch()?;
    let identity = replacement.identity.clone();
    let previous = {
        let mut slot = state.lock().map_err(|_| ())?;
        if !allowed()
            || !slot
                .as_ref()
                .is_some_and(|b| Arc::ptr_eq(&b.identity, &original))
        {
            return Err(());
        }
        slot.replace(replacement)
    };
    drop(previous);
    drop(pending);
    if !allowed() {
        return Err(());
    }
    Ok((url, identity))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(windows)]
    #[test]
    fn login_recovery_accepts_only_absent_or_verified_disabled_idle_task() {
        use windows_boot_task::Snapshot;
        assert!(may_own_manager(Ok(false), || panic!("no task to inspect")));
        assert!(!may_own_manager(Err("lookup"), || panic!("unknown task")));
        assert!(!may_own_manager(Ok(true), || Err("ownership")));
        let disabled = Snapshot {
            state: "disabled".into(),
            enabled: false,
            instances: 0,
            created: false,
            result: 0,
        };
        assert!(may_own_manager(Ok(true), || Ok(disabled.clone())));
        for state in ["running", "queued", "ready", "missing", "unknown"] {
            assert!(!may_own_manager(Ok(true), || Ok(Snapshot {
                state: state.into(),
                ..disabled.clone()
            })));
        }
        for task in [
            Snapshot {
                enabled: true,
                ..disabled.clone()
            },
            Snapshot {
                instances: 1,
                ..disabled.clone()
            },
            Snapshot {
                created: true,
                ..disabled
            },
        ] {
            assert!(!may_own_manager(Ok(true), || Ok(task)));
        }
    }

    #[test]
    fn requires_confirmed_abnormal_exit_in_login_mode() {
        assert!(can_replace(true, Some(false), 0, false));
        for exit in [None, Some(true)] {
            assert!(!can_replace(true, exit, 0, false));
        }
        assert!(!can_replace(false, Some(false), 0, false));
        assert!(!can_replace(true, Some(false), 1, false));
        assert!(!can_replace(true, Some(false), 0, true));
    }
    #[test]
    #[ignore = "requires FRP_TEST_MANAGER pointing to the built standalone manager"]
    fn actual_owned_child_crash_new_session_and_orderly_exit() {
        let root = tempfile::tempdir().unwrap();
        let service = root.path().join("state");
        let exe = PathBuf::from(std::env::var_os("FRP_TEST_MANAGER").unwrap());
        let (mut first, first_url) = launch_from(&exe, &service, true).unwrap();
        let old = first.identity.clone();
        let child = first.child.as_mut().unwrap();
        assert!(child.try_wait().unwrap().is_none());
        child.kill().unwrap();
        let exit = child.wait().unwrap();
        assert!(can_replace(true, Some(exit.success()), 0, false));
        let state = Mutex::new(Some(first));
        let lifecycle = ShutdownState::default();
        assert!(replace_crashed(
            &lifecycle,
            &state,
            true,
            || false,
            || panic!("task state uncertain")
        )
        .is_err());
        assert!(!lifecycle.starting.load(Ordering::Acquire));
        let (url, identity) = replace_crashed(
            &lifecycle,
            &state,
            true,
            || true,
            || launch_from(&exe, &service, true).map_err(|_| ()),
        )
        .unwrap();
        assert!(!Arc::ptr_eq(&old, &identity));
        assert!(url.query().is_some() && url.query() != first_url.query());
        assert_eq!(url.path(), "/bootstrap");
        let mut next = state.lock().unwrap().take().unwrap();
        assert!(Arc::ptr_eq(&identity, &next.identity));
        assert!(next.child.as_mut().unwrap().try_wait().unwrap().is_none());
        assert!(next.shutdown());
        let status = next.child.as_mut().unwrap().try_wait().unwrap().unwrap();
        assert!(!can_replace(true, Some(status.success()), 0, false));
        *state.lock().unwrap() = Some(next);
        assert!(replace_crashed(
            &lifecycle,
            &state,
            true,
            || true,
            || panic!("clean shutdown")
        )
        .is_err());
    }
    #[test]
    fn repeated_recovery_is_bounded() {
        let mut budget = Budget::default();
        let start = Instant::now();
        for _ in 0..3 {
            assert!(budget.reserve(start));
        }
        assert!(!budget.reserve(start + Duration::from_secs(179)));
        assert!(budget.reserve(start + Duration::from_secs(180)));
    }
}
