//! Owned-process FRP supervisor. No PID files are read or signalled; every stop
//! uses the Child handle created by this manager. Output is bounded and redacted.
use crate::{
    config,
    store::{self, Profile},
};
use anyhow::{Context, Result, anyhow, bail};
use serde::Serialize;
use std::{
    collections::{BTreeMap, VecDeque},
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    process::{Child, Command},
    sync::{mpsc, oneshot},
    task::JoinHandle,
    time::timeout,
};

const MAX_LOG_LINES: usize = 1000;
const MAX_LOG_LINE_BYTES: usize = 4096;
const MAX_LOG_BYTES: usize = 256 * 1024;
const VERIFY_TIMEOUT: Duration = Duration::from_secs(15);
const STOP_TIMEOUT: Duration = Duration::from_secs(10);
const STOP_REQUEST_TIMEOUT: Duration = Duration::from_secs(13);
const STOP_ALL_TIMEOUT: Duration = Duration::from_secs(15);

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .try_into()
        .unwrap_or(u64::MAX)
}

#[derive(Clone, Debug, Serialize)]
pub struct RuntimeStatus {
    pub profile_id: String,
    pub state: String,
    pub pid: Option<u32>,
    pub started_at: Option<u64>,
    pub last_error: Option<String>,
    /// True only after a known frpc server-login log message, false after a
    /// recognized disconnect or process exit. Individual proxies may still fail.
    pub process_ready: bool,
}
impl RuntimeStatus {
    fn stopped(id: &str) -> Self {
        Self {
            profile_id: id.into(),
            state: "stopped".into(),
            pid: None,
            started_at: None,
            last_error: None,
            process_ready: false,
        }
    }
}
#[derive(Clone, Debug, Serialize)]
pub struct LogEntry {
    pub timestamp: u64,
    pub level: String,
    pub message: String,
}
struct Admin {
    port: u16,
    user: String,
    password: String,
    ready: bool,
}
struct Record {
    admin: Option<Admin>,
    status: RuntimeStatus,
    logs: VecDeque<LogEntry>,
    log_bytes: usize,
}
struct Entry {
    record: Mutex<Record>,
    control: tokio::sync::Mutex<Option<mpsc::Sender<Control>>>,
}
struct Control {
    response: oneshot::Sender<Result<()>>,
}
impl Entry {
    fn new(id: &str) -> Self {
        Self {
            record: Mutex::new(Record {
                admin: None,
                status: RuntimeStatus::stopped(id),
                logs: VecDeque::new(),
                log_bytes: 0,
            }),
            control: tokio::sync::Mutex::new(None),
        }
    }
    fn lock(&self) -> std::sync::MutexGuard<'_, Record> {
        self.record.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn status(&self) -> RuntimeStatus {
        self.lock().status.clone()
    }
    fn push(&self, level: &str, msg: String) {
        let mut r = self.lock();
        while r.logs.len() >= MAX_LOG_LINES || r.log_bytes.saturating_add(msg.len()) > MAX_LOG_BYTES
        {
            if let Some(old) = r.logs.pop_front() {
                r.log_bytes = r.log_bytes.saturating_sub(old.message.len());
            } else {
                return;
            }
        }
        r.log_bytes += msg.len();
        r.logs.push_back(LogEntry {
            timestamp: now(),
            level: level.into(),
            message: msg,
        });
    }
    fn fail(&self, msg: &str) {
        let mut r = self.lock();
        r.status.state = "error".into();
        r.status.last_error = Some(msg.into());
        r.status.process_ready = false;
    }
}

#[derive(Clone)]
pub struct Supervisor {
    root: PathBuf,
    operations: Arc<tokio::sync::Mutex<()>>,
    entries: Arc<tokio::sync::Mutex<BTreeMap<String, Arc<Entry>>>>,
}
impl Supervisor {
    pub fn new(root: PathBuf) -> Self {
        Self {
            root,
            operations: Arc::new(tokio::sync::Mutex::new(())),
            entries: Arc::new(tokio::sync::Mutex::new(BTreeMap::new())),
        }
    }
    async fn entry(&self, id: &str) -> Arc<Entry> {
        self.entries
            .lock()
            .await
            .entry(id.into())
            .or_insert_with(|| Arc::new(Entry::new(id)))
            .clone()
    }
    pub async fn statuses(&self) -> Vec<RuntimeStatus> {
        self.entries
            .lock()
            .await
            .values()
            .map(|e| e.status())
            .collect()
    }
    /// Internal manager API only. Credentials are not part of RuntimeStatus or
    /// ordinary logs and are usable only on the loopback admin listener.
    pub async fn client_admin(&self, id: &str) -> Option<(String, String, String)> {
        let e = self.entries.lock().await.get(id).cloned()?;
        let r = e.lock();
        let admin = r.admin.as_ref()?;
        if !admin.ready || r.status.pid.is_none() {
            return None;
        }
        Some((
            format!("http://127.0.0.1:{}", admin.port),
            admin.user.clone(),
            admin.password.clone(),
        ))
    }
    pub async fn logs(&self, id: &str) -> Vec<LogEntry> {
        let e = self.entries.lock().await.get(id).cloned();
        e.map(|e| e.lock().logs.iter().cloned().collect())
            .unwrap_or_default()
    }
    pub async fn start(&self, profile: &Profile, executable: &Path) -> Result<RuntimeStatus> {
        let _guard = self.operations.lock().await;
        self.start_inner(profile, executable).await
    }
    async fn start_inner(&self, profile: &Profile, executable: &Path) -> Result<RuntimeStatus> {
        store::validate_id(&profile.id)?;
        if !profile.enabled {
            bail!("profile is disabled");
        }
        let e = self.entry(&profile.id).await;
        let mut control = e.control.lock().await;
        if control.as_ref().is_some_and(|sender| !sender.is_closed()) {
            bail!("profile already has a live or terminating process");
        }
        *control = None;
        {
            let mut r = e.lock();
            r.status = RuntimeStatus::stopped(&profile.id);
            r.admin = None;
            r.status.state = "starting".into();
        }
        let result = self.spawn(profile, executable, e.clone()).await;
        match result {
            Ok(sender) => {
                *control = Some(sender);
                Ok(e.status())
            }
            Err(err) => {
                // All lower-level errors are generated from safe, fixed messages.
                let msg = err.to_string();
                e.fail(&msg);
                e.push("error", msg);
                Err(err)
            }
        }
    }
    async fn spawn(
        &self,
        profile: &Profile,
        executable: &Path,
        e: Arc<Entry>,
    ) -> Result<mpsc::Sender<Control>> {
        let reservation = std::net::TcpListener::bind(("127.0.0.1", 0))
            .context("reserve private client admin port")?;
        let port = reservation.local_addr()?.port();
        let user = format!("pilot-{}", uuid::Uuid::new_v4().simple());
        let password = format!(
            "{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        );
        let runtime =
            config::runtime_config_with_admin(&profile.config_toml, port, &user, &password)?;
        store::check_regular(executable).context("managed FRP executable is unavailable")?;
        let exe = tokio::fs::canonicalize(executable)
            .await
            .context("resolve managed FRP executable")?;
        let dir = self.root.join("runtime").join(&profile.id);
        store::private_dir(&self.root).context("prepare manager data directory")?;
        store::private_dir(&self.root.join("runtime")).context("prepare runtime directory")?;
        store::private_dir(&dir).context("prepare profile runtime directory")?;
        let dir = tokio::fs::canonicalize(dir)
            .await
            .context("resolve profile runtime directory")?;
        let path = dir.join("frpc.toml");
        store::write_private_atomic(&path, runtime.as_bytes())
            .context("write private runtime configuration")?;
        let mut secret_values = config::secrets(&profile.config_toml);
        secret_values.push(password.clone());
        secret_values.push(user.clone());
        let secrets = Arc::new(secret_values);
        let mut verifier = match command(&exe, &dir)
            .arg("verify")
            .arg("-c")
            .arg(&path)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
        {
            Ok(child) => child,
            Err(_) => {
                let _ = tokio::fs::remove_file(&path).await;
                bail!("unable to execute frpc config verification");
            }
        };
        let verifier_guard = match attach_process_guard(&verifier) {
            Ok(guard) => Some(guard),
            Err(_) if verifier.try_wait().ok().flatten().is_some() => None,
            Err(_) => {
                let _ = verifier.kill().await;
                let _ = tokio::fs::remove_file(&path).await;
                bail!("unable to establish frpc verification process ownership");
            }
        };
        let mut verify_readers = Vec::new();
        if let Some(out) = verifier.stdout.take() {
            verify_readers.push(tokio::spawn(capture(
                out,
                e.clone(),
                secrets.clone(),
                "verify",
            )));
        }
        if let Some(err) = verifier.stderr.take() {
            verify_readers.push(tokio::spawn(capture(
                err,
                e.clone(),
                secrets.clone(),
                "verify",
            )));
        }
        let verify = timeout(VERIFY_TIMEOUT, verifier.wait()).await;
        if verify.is_err() {
            let _ = timeout(STOP_TIMEOUT, verifier.kill()).await;
        }
        drop(verifier_guard);
        drain_readers(verify_readers).await;
        match verify {
            Ok(Ok(s)) if s.success() => {}
            Ok(Ok(_)) => {
                let _ = tokio::fs::remove_file(&path).await;
                bail!("frpc config verification rejected this configuration");
            }
            Ok(Err(_)) => {
                let _ = tokio::fs::remove_file(&path).await;
                bail!("unable to execute frpc config verification");
            }
            Err(_) => {
                let _ = tokio::fs::remove_file(&path).await;
                bail!("frpc config verification timed out");
            }
        }
        // Keep the reservation throughout strict config verification. FRP binds
        // its own listener before logging readiness; a lost port race makes it
        // exit rather than returning credentials for an unverified endpoint.
        drop(reservation);
        let mut child = match command(&exe, &dir)
            .arg("-c")
            .arg(&path)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
        {
            Ok(c) => c,
            Err(_) => {
                let _ = tokio::fs::remove_file(&path).await;
                bail!("unable to start managed frpc process");
            }
        };
        let process_guard = match attach_process_guard(&child) {
            Ok(guard) => guard,
            Err(_) => {
                let _ = timeout(STOP_TIMEOUT, child.kill()).await;
                let _ = tokio::fs::remove_file(&path).await;
                bail!("unable to establish managed frpc process ownership");
            }
        };
        let (tx, rx) = mpsc::channel(2);
        {
            let mut r = e.lock();
            r.admin = Some(Admin {
                port,
                user,
                password,
                ready: false,
            });
            r.status.state = "running".into();
            r.status.started_at = Some(now());
            r.status.pid = child.id();
        }
        let mut readers = Vec::new();
        if let Some(out) = child.stdout.take() {
            readers.push(tokio::spawn(capture(
                out,
                e.clone(),
                secrets.clone(),
                "info",
            )));
        }
        if let Some(err) = child.stderr.take() {
            readers.push(tokio::spawn(capture(err, e.clone(), secrets, "stderr")));
        }
        e.push(
            "info",
            "managed frpc process launched; waiting for server login".into(),
        );
        tokio::spawn(monitor(child, rx, e, path, readers, process_guard));
        Ok(tx)
    }
    pub async fn stop(&self, id: &str) -> Result<RuntimeStatus> {
        let _guard = self.operations.lock().await;
        self.stop_inner(id).await
    }
    async fn stop_inner(&self, id: &str) -> Result<RuntimeStatus> {
        store::validate_id(id)?;
        let e = self.entry(id).await;
        let mut control = e.control.lock().await;
        if let Some(sender) = control.as_ref().filter(|s| !s.is_closed()) {
            // Both enqueue and acknowledgement share a single deadline. If the
            // caller disconnects after enqueue, the owned actor still stops the
            // child; a lost oneshot receiver never cancels the termination.
            let deadline = tokio::time::Instant::now() + STOP_REQUEST_TIMEOUT;
            let (tx, rx) = oneshot::channel();
            match tokio::time::timeout_at(deadline, sender.send(Control { response: tx })).await {
                Ok(Ok(())) => {
                    {
                        let mut r = e.lock();
                        if r.status.pid.is_some() {
                            r.status.state = "stopping".into();
                            r.status.process_ready = false;
                        }
                    }
                    match tokio::time::timeout_at(deadline, rx).await {
                        Ok(Ok(result)) => result?,
                        _ if e.status().pid.is_none() => {}
                        _ => bail!("process stop not confirmed; refusing to launch a replacement"),
                    }
                }
                _ if e.status().pid.is_none() => {}
                _ => bail!("owned process stop request could not be confirmed"),
            }
        } else if e.status().pid.is_some() {
            bail!("process owner is unavailable; stop not confirmed");
        }
        if e.status().pid.is_some() {
            bail!("managed child exit not confirmed; retaining ownership");
        }
        *control = None;
        {
            let mut r = e.lock();
            r.status.state = "stopped".into();
            r.status.process_ready = false;
            r.admin = None;
        }
        // A cancelled start may have written a private config but never spawned
        // a persistent child. Remove that stale copy after confirmed shutdown.
        let path = self.root.join("runtime").join(id).join("frpc.toml");
        match timeout(Duration::from_millis(500), tokio::fs::remove_file(path)).await {
            Ok(Ok(())) => {}
            Ok(Err(err)) if err.kind() == std::io::ErrorKind::NotFound => {}
            _ => e.push(
                "warn",
                "unable to remove private runtime configuration after stop".into(),
            ),
        }
        Ok(e.status())
    }
    pub async fn restart(&self, profile: &Profile, executable: &Path) -> Result<RuntimeStatus> {
        let _guard = self.operations.lock().await;
        self.stop_inner(&profile.id).await?;
        self.start_inner(profile, executable).await
    }
    /// Delete runtime diagnostics only after confirmed process shutdown.
    pub async fn forget(&self, id: &str) -> Result<()> {
        let _guard = self.operations.lock().await;
        store::validate_id(id)?;
        let mut entries = self.entries.lock().await;
        if let Some(e) = entries.get(id) {
            if e.status().pid.is_some()
                || e.control
                    .lock()
                    .await
                    .as_ref()
                    .is_some_and(|tx| !tx.is_closed())
            {
                bail!("cannot forget a live managed process");
            }
        }
        entries.remove(id);
        Ok(())
    }
    pub async fn stop_all(&self) -> Result<()> {
        let _guard = self.operations.lock().await;
        let ids: Vec<_> = self.entries.lock().await.keys().cloned().collect();
        let mut tasks = tokio::task::JoinSet::new();
        for id in ids {
            let supervisor = self.clone();
            tasks.spawn(async move { supervisor.stop_inner(&id).await });
        }
        // Distinct entries are stopped concurrently while retaining the outer
        // operations lock, preventing new starts throughout shutdown. Dropping
        // JoinSet on timeout aborts waiters, not the independent child actors.
        let result = timeout(STOP_ALL_TIMEOUT, async {
            let mut failed = false;
            while let Some(result) = tasks.join_next().await {
                if !matches!(result, Ok(Ok(_))) {
                    failed = true;
                }
            }
            failed
        })
        .await;
        if !matches!(result, Ok(false)) {
            bail!("one or more managed processes did not confirm stop within shutdown deadline");
        }
        Ok(())
    }
}
fn command(exe: &Path, dir: &Path) -> Command {
    let mut c = Command::new(exe);
    c.current_dir(dir).stdin(Stdio::null()).kill_on_drop(true);
    // The managed executable has an absolute path and accepts explicit FRP config.
    // Do not pass unrelated process environment (API tokens/proxy URLs) to it.
    c.env_clear();
    #[cfg(windows)]
    for key in ["SystemRoot", "WINDIR", "TEMP", "TMP"] {
        if let Some(value) = std::env::var_os(key) {
            c.env(key, value);
        }
    }
    #[cfg(windows)]
    {
        c.creation_flags(0x08000000);
    } // CREATE_NO_WINDOW
    // On Linux an unexpected manager death also terminates its direct official
    // frpc child. Check the parent again after installation for the fork race.
    #[cfg(target_os = "linux")]
    {
        let parent = unsafe { libc::getpid() };
        unsafe {
            c.pre_exec(move || {
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL, 0, 0, 0) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                if libc::getppid() != parent {
                    return Err(std::io::Error::from_raw_os_error(libc::ECHILD));
                }
                Ok(())
            });
        }
    }
    c
}
#[cfg(not(windows))]
struct ProcessGuard;
#[cfg(not(windows))]
fn attach_process_guard(_: &Child) -> Result<ProcessGuard> {
    Ok(ProcessGuard)
}

#[cfg(windows)]
struct ProcessGuard(usize);
#[cfg(windows)]
impl Drop for ProcessGuard {
    fn drop(&mut self) {
        use windows_sys::Win32::Foundation::CloseHandle;
        unsafe {
            CloseHandle(self.0 as _);
        }
    }
}
#[cfg(windows)]
fn attach_process_guard(child: &Child) -> Result<ProcessGuard> {
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject,
    };
    let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
    if job.is_null() {
        return Err(std::io::Error::last_os_error().into());
    }
    let guard = ProcessGuard(job as usize);
    let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
    info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    let rc = unsafe {
        SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            &info as *const _ as _,
            std::mem::size_of_val(&info) as u32,
        )
    };
    if rc == 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    let handle = child
        .raw_handle()
        .ok_or_else(|| anyhow!("managed child already exited"))?;
    if unsafe { AssignProcessToJobObject(job, handle as _) } == 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(guard)
}
async fn monitor(
    mut child: Child,
    mut rx: mpsc::Receiver<Control>,
    e: Arc<Entry>,
    path: PathBuf,
    readers: Vec<JoinHandle<()>>,
    _process_guard: ProcessGuard,
) {
    enum End {
        Exit(std::io::Result<std::process::ExitStatus>),
        Stop(Option<oneshot::Sender<Result<()>>>),
    }
    let end = loop {
        tokio::select! {
            result=child.wait()=>{
                match result {
                    Ok(status)=>break End::Exit(Ok(status)),
                    Err(_)=>{
                        e.fail("unable to confirm frpc process exit; maintaining ownership");
                        tokio::time::sleep(Duration::from_millis(200)).await;
                    }
                }
            },
            msg=rx.recv()=>{
                let response=msg.map(|c|c.response);
                match timeout(STOP_TIMEOUT,child.kill()).await{
                    Ok(Ok(()))=>break End::Stop(response),
                    _=>{
                        e.fail("owned frpc process did not confirm termination");
                        if let Some(response)=response{let _=response.send(Err(anyhow!("owned process termination not confirmed")));}
                        else { // Manager handle dropped; Child kill-on-drop remains the last resort.
                            return;
                        }
                    }
                }
            }
        }
    };
    // Capture the final failure diagnostic, with a finite drain deadline.
    drain_readers(readers).await;
    let _ = tokio::fs::remove_file(path).await;
    let response = match end {
        End::Exit(status) => {
            let msg = match status {
                Ok(s) => format!("frpc exited ({s})"),
                Err(_) => "frpc wait failed".into(),
            };
            e.push("error", msg.clone());
            let mut r = e.lock();
            r.status.state = "error".into();
            r.status.last_error = Some(msg);
            r.status.process_ready = false;
            r.status.pid = None;
            r.admin = None;
            None
        }
        End::Stop(response) => {
            let mut r = e.lock();
            r.status.state = "stopped".into();
            r.status.pid = None;
            r.status.process_ready = false;
            r.status.last_error = None;
            r.admin = None;
            response
        }
    };
    rx.close();
    if let Some(response) = response {
        let _ = response.send(Ok(()));
    }
}

async fn drain_readers(readers: Vec<JoinHandle<()>>) {
    for mut task in readers {
        if timeout(Duration::from_millis(250), &mut task)
            .await
            .is_err()
        {
            task.abort();
        }
    }
}

async fn capture<R: AsyncRead + Unpin>(
    mut reader: R,
    e: Arc<Entry>,
    secrets: Arc<Vec<String>>,
    level: &str,
) {
    let mut buf = [0u8; 4096];
    let mut line = Vec::with_capacity(512);
    let mut oversize = false;
    loop {
        let n = match reader.read(&mut buf).await {
            Ok(n) => n,
            Err(_) => return,
        };
        if n == 0 {
            if oversize || !line.is_empty() {
                record_line(&e, &secrets, level, &line, oversize);
            }
            return;
        }
        for &b in &buf[..n] {
            if b == b'\n' {
                record_line(&e, &secrets, level, &line, oversize);
                line.clear();
                oversize = false;
            } else if !oversize {
                if line.len() == MAX_LOG_LINE_BYTES {
                    line.clear();
                    oversize = true;
                } else {
                    line.push(b);
                }
            }
        }
    }
}
fn record_line(e: &Entry, secrets: &[String], level: &str, line: &[u8], oversize: bool) {
    if oversize {
        e.push("warn", "oversized FRP log line omitted".into());
        return;
    }
    let text = String::from_utf8_lossy(line);
    let raw = text.trim_end_matches('\r');
    {
        let mut r = e.lock();
        if level != "verify" {
            if let Some(admin) = r.admin.as_mut() {
                let expected = format!("admin server listen on 127.0.0.1:{}", admin.port);
                if raw.contains("client/") && raw.ends_with(&expected) {
                    admin.ready = true;
                }
                if raw.contains("admin server exit with error") {
                    admin.ready = false;
                }
            }
        }
        if level != "verify" && raw.contains("login to server success") && raw.contains("client/") {
            r.status.process_ready = true;
        }
        if raw.contains("try to connect to server")
            || raw.contains("login to server failed")
            || raw.contains("connection closed")
        {
            r.status.process_ready = false;
        }
    }
    // Remove untrusted terminal controls; render text (not markup) in clients.
    let text = config::redact(raw, secrets)
        .chars()
        .filter(|c| !c.is_control() || *c == '\t')
        .collect::<String>();
    if text.len() > MAX_LOG_LINE_BYTES {
        e.push("warn", "oversized redacted FRP log line omitted".into());
    } else if !text.is_empty() {
        e.push(level, text);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;
    #[tokio::test]
    async fn bounded_redacted_output() {
        let e = Arc::new(Entry::new(&Uuid::new_v4().to_string()));
        let mut input = "hello mytoken\n".repeat(MAX_LOG_LINES + 100);
        input.push_str(&"a".repeat(MAX_LOG_LINE_BYTES + 5));
        input.push('\n');
        capture(
            input.as_bytes(),
            e.clone(),
            Arc::new(vec!["mytoken".into()]),
            "info",
        )
        .await;
        let r = e.lock();
        assert_eq!(r.logs.len(), MAX_LOG_LINES);
        assert!(r.logs.iter().all(|l| !l.message.contains("mytoken")));
        assert_eq!(
            r.logs.back().unwrap().message,
            "oversized FRP log line omitted"
        );
    }
    #[tokio::test]
    async fn parallel_stop_all_does_not_wait_for_entries_sequentially() {
        let d = tempfile::tempdir().unwrap();
        let s = Supervisor::new(d.path().join("data"));
        let barrier = Arc::new(tokio::sync::Barrier::new(3));
        for i in 0..3 {
            let id = Uuid::new_v4().to_string();
            let e = s.entry(&id).await;
            e.lock().status.pid = Some(1000 + i);
            let (tx, mut rx) = mpsc::channel::<Control>(2);
            *e.control.lock().await = Some(tx);
            let barrier = barrier.clone();
            tokio::spawn(async move {
                let msg = rx.recv().await.unwrap();
                // A sequential stop-all times out because each actor waits
                // until all three distinct owned stop requests are delivered.
                barrier.wait().await;
                e.lock().status.pid = None;
                rx.close();
                let _ = msg.response.send(Ok(()));
            });
        }
        timeout(Duration::from_secs(3), s.stop_all())
            .await
            .unwrap()
            .unwrap();
        assert!(
            s.statuses()
                .await
                .iter()
                .all(|status| status.pid.is_none() && status.state == "stopped")
        );
    }

    #[tokio::test]
    async fn cancelled_stop_waiter_does_not_cancel_owned_actor() {
        let d = tempfile::tempdir().unwrap();
        let s = Supervisor::new(d.path().join("data"));
        let id = Uuid::new_v4().to_string();
        let e = s.entry(&id).await;
        e.lock().status.pid = Some(1000);
        let (tx, mut rx) = mpsc::channel::<Control>(2);
        *e.control.lock().await = Some(tx);
        let (notify, seen) = oneshot::channel();
        let (release, finish) = oneshot::channel();
        let actor = tokio::spawn(async move {
            let msg = rx.recv().await.unwrap();
            let _ = notify.send(());
            finish.await.unwrap();
            e.lock().status.pid = None;
            rx.close();
            let _ = msg.response.send(Ok(()));
        });
        let s2 = s.clone();
        let id2 = id.clone();
        let waiter = tokio::spawn(async move { s2.stop(&id2).await });
        seen.await.unwrap();
        waiter.abort();
        let _ = waiter.await;
        release.send(()).unwrap();
        actor.await.unwrap();
        assert!(s.stop(&id).await.unwrap().pid.is_none());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn early_exit_retains_redacted_diagnostic() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let exe = d.path().join("fixture-frpc");
        std::fs::write(&exe,"#!/bin/sh\nif [ \"$1\" = verify ]; then exit 0; fi\nprintf 'failure with mytoken\\n' >&2\nexit 7\n").unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o700)).unwrap();
        let s = Supervisor::new(d.path().join("data"));
        let p = Profile {
            id: Uuid::new_v4().to_string(),
            name: "fixture".into(),
            enabled: true,
            auto_start: false,
            version: "latest".into(),
            config_toml: "serverAddr='localhost'\nauth.token='mytoken'\n".into(),
        };
        s.start(&p, &exe).await.unwrap();
        for _ in 0..50 {
            if s.statuses().await[0].state == "error" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let status = s.statuses().await.remove(0);
        assert_eq!(status.state, "error");
        assert!(status.pid.is_none());
        let logs = s.logs(&p.id).await;
        assert!(
            logs.iter()
                .any(|l| l.message.contains("failure with [REDACTED]"))
        );
        assert!(logs.iter().all(|l| !l.message.contains("mytoken")));
        s.stop(&p.id).await.unwrap();
        s.forget(&p.id).await.unwrap();
        assert!(s.statuses().await.is_empty());
    }
    /// Run with FRP_TEST_CLIENT and FRP_TEST_SERVER set to verified official binaries.
    /// Both the FRP server and application fixture bind loopback only.
    #[tokio::test]
    #[ignore = "requires locally verified official FRP client and server binaries"]
    async fn real_official_tcp_lifecycle() -> Result<()> {
        use tokio::{
            io::{AsyncReadExt, AsyncWriteExt},
            net::{TcpListener, TcpStream},
        };
        let frpc = PathBuf::from(std::env::var("FRP_TEST_CLIENT")?);
        let frps = PathBuf::from(std::env::var("FRP_TEST_SERVER")?);
        let d = tempfile::tempdir()?;
        let server_reserve = TcpListener::bind(("127.0.0.1", 0)).await?;
        let server_port = server_reserve.local_addr()?.port();
        let remote_reserve = TcpListener::bind(("127.0.0.1", 0)).await?;
        let remote_port = remote_reserve.local_addr()?.port();
        let local = TcpListener::bind(("127.0.0.1", 0)).await?;
        let local_port = local.local_addr()?.port();
        let token = Uuid::new_v4().to_string();
        let config = d.path().join("server.toml");
        std::fs::write(
            &config,
            format!(
                "bindAddr='127.0.0.1'\nbindPort={server_port}\nproxyBindAddr='127.0.0.1'\nauth.token='{token}'\n"
            ),
        )?;
        drop(server_reserve);
        drop(remote_reserve);
        let mut server = command(&frps, d.path())
            .arg("-c")
            .arg(config)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        let _guard = attach_process_guard(&server)?;
        let local_task = tokio::spawn(async move {
            let (mut conn, _) = local.accept().await?;
            let mut data = [0; 4];
            conn.read_exact(&mut data).await?;
            assert_eq!(&data, b"ping");
            conn.write_all(b"pong").await?;
            Ok::<(), std::io::Error>(())
        });
        let s = Supervisor::new(d.path().join("managed"));
        let p = Profile {
            id: Uuid::new_v4().to_string(),
            name: "loopback".into(),
            enabled: true,
            auto_start: false,
            version: "latest".into(),
            config_toml: format!(
                "serverAddr='127.0.0.1'\nserverPort={server_port}\nauth.token='{token}'\ntransport.tls.enable=true\n[[proxies]]\nname='loopback'\ntype='tcp'\nlocalIP='127.0.0.1'\nlocalPort={local_port}\nremotePort={remote_port}\ntransport.useEncryption=true\ntransport.useCompression=true\n"
            ),
        };
        tokio::time::sleep(Duration::from_millis(500)).await;
        s.start(&p, &frpc).await?;
        let mut conn = timeout(Duration::from_secs(15), async {
            loop {
                if let Ok(conn) = TcpStream::connect(("127.0.0.1", remote_port)).await {
                    return conn;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .context("remote proxy did not listen")?;
        conn.write_all(b"ping").await?;
        let mut reply = [0; 4];
        timeout(Duration::from_secs(5), conn.read_exact(&mut reply)).await??;
        assert_eq!(&reply, b"pong");
        local_task.await??;
        assert!(s.statuses().await[0].process_ready);
        let (url, user, password) = s
            .client_admin(&p.id)
            .await
            .context("private admin not ready")?;
        assert!(url.starts_with("http://127.0.0.1:"));
        let addr = url.strip_prefix("http://").unwrap();
        let mut unauth = TcpStream::connect(addr).await?;
        unauth
            .write_all(b"GET /api/status HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
            .await?;
        let mut response = String::new();
        timeout(Duration::from_secs(5), unauth.read_to_string(&mut response)).await??;
        assert!(response.starts_with("HTTP/1.1 401"));
        assert!(
            s.logs(&p.id)
                .await
                .iter()
                .all(|l| !l.message.contains(&token)
                    && !l.message.contains(&user)
                    && !l.message.contains(&password))
        );
        assert!(s.stop(&p.id).await?.pid.is_none());
        assert!(s.client_admin(&p.id).await.is_none());
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(
            TcpStream::connect(("127.0.0.1", remote_port))
                .await
                .is_err()
        );
        server.kill().await?;
        Ok(())
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn lifecycle_uses_owned_child() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let exe = d.path().join("fixture-frpc");
        std::fs::write(&exe,"#!/bin/sh\nif [ \"$1\" = verify ]; then exit 0; fi\nprintf '[client/service.go:123] login to server success mytoken\\n'\nexec sleep 60\n").unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o700)).unwrap();
        let s = Supervisor::new(d.path().join("data"));
        let p = Profile {
            id: Uuid::new_v4().to_string(),
            name: "fixture".into(),
            enabled: true,
            auto_start: false,
            version: "latest".into(),
            config_toml: "serverAddr='localhost'\nauth.token='mytoken'\n".into(),
        };
        let status = s.start(&p, &exe).await.unwrap();
        assert_eq!(status.state, "running");
        assert!(status.pid.is_some());
        assert!(s.start(&p, &exe).await.is_err());
        for _ in 0..50 {
            if s.statuses().await[0].process_ready {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(s.statuses().await[0].process_ready);
        assert!(
            s.logs(&p.id)
                .await
                .iter()
                .all(|l| !l.message.contains("mytoken"))
        );
        let stop = s.stop(&p.id).await.unwrap();
        assert_eq!(stop.state, "stopped");
        assert!(stop.pid.is_none());
        assert!(!stop.process_ready);
        s.start(&p, &exe).await.unwrap();
        s.stop_all().await.unwrap();
    }
}
