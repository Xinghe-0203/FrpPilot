//! Owned-process FRP supervisor. No PID files are read or signalled; every stop
//! uses the Child handle created by this manager. Output is bounded and redacted.
use crate::{
    config,
    diagnostics::{Code, Journal},
    store::{self, Profile},
};
use anyhow::{Context, Result, anyhow, bail};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::io::Read;
use std::{
    collections::{BTreeMap, VecDeque},
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tempfile::TempPath;
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    process::{Child, Command},
    sync::{mpsc, oneshot},
    task::JoinHandle,
    time::timeout,
};

mod reconnect;
#[cfg(test)]
mod reconnect_tests;
use reconnect::RetryReason;

const MAX_LOG_LINES: usize = 1000;
const MAX_LOG_LINE_BYTES: usize = 4096;
const MAX_LOG_BYTES: usize = 256 * 1024;
const VERIFY_TIMEOUT: Duration = Duration::from_secs(15);
const STOP_TIMEOUT: Duration = Duration::from_secs(10);
const STOP_REQUEST_TIMEOUT: Duration = Duration::from_secs(13);
const STOP_ALL_TIMEOUT: Duration = Duration::from_secs(15);
const CLEANUP_WAIT_TIMEOUT: Duration = Duration::from_secs(2);
/// Limit optional first-login retries unless this is a service auto-start
/// that failed with a recognized, transient transport error.
const MAX_INITIAL_ATTEMPTS: u64 = 30;

const MAX_RECOVERY_BINARY_BYTES: u64 = 64 * 1024 * 1024;
const MAX_RECOVERY_CONFIG_BYTES: u64 = 512 * 1024;
#[derive(Clone, Copy)]
struct LaunchIntegrity {
    binary: [u8; 32],
    config: [u8; 32],
}
fn file_digest(path: &Path, max: u64, private: bool) -> Result<[u8; 32]> {
    if private {
        store::check_private_file(path)?;
    } else {
        store::check_regular(path)?;
    }
    let file = std::fs::File::open(path)?;
    if file.metadata()?.len() > max {
        bail!("managed launch file exceeds integrity size limit");
    }
    // Bound the read as well in case the file grows after the metadata check.
    let mut file = file.take(max + 1);
    let mut hash = Sha256::new();
    let mut bytes = 0u64;
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        bytes += n as u64;
        if bytes > max {
            bail!("managed launch file exceeds integrity size limit");
        }
        hash.update(&buf[..n]);
    }
    Ok(hash.finalize().into())
}
fn verify_launch_integrity(
    exe: &Path,
    path: &Path,
    expected: LaunchIntegrity,
    private_binary: bool,
) -> Result<()> {
    if private_binary {
        for file in [exe, path] {
            let parent = file
                .parent()
                .ok_or_else(|| anyhow!("managed launch file lacks parent"))?;
            // Never recreate a missing recovery directory; check the existing
            // directory ownership/ACL and refuse a replacement symlink.
            if !std::fs::symlink_metadata(parent)?.is_dir() {
                bail!("invalid managed launch directory");
            }
            store::private_dir(parent)?;
        }
    }
    if file_digest(exe, MAX_RECOVERY_BINARY_BYTES, private_binary)? != expected.binary
        || file_digest(path, MAX_RECOVERY_CONFIG_BYTES, true)? != expected.config
    {
        bail!("managed launch files no longer match verified bytes");
    }
    Ok(())
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .try_into()
        .unwrap_or(u64::MAX)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RuntimeStatus {
    /// FRPS falls back to the live control session ID when clientID is unset.
    /// Never publish that internal identifier in API responses.
    #[serde(skip)]
    pub(crate) run_id: Option<String>,
    pub profile_id: String,
    pub state: String,
    pub pid: Option<u32>,
    pub started_at: Option<u64>,
    pub last_error: Option<String>,
    /// True only after a known frpc server-login log message, false after a
    /// recognized disconnect or process exit. Individual proxies may still fail.
    pub process_ready: bool,
    pub connection_state: String,
    pub last_connected_at: Option<u64>,
    pub last_disconnected_at: Option<u64>,
    pub last_connection_error: Option<String>,
    pub connect_attempts: u64,
    pub login_fail_exit: bool,
    pub admin_ready: bool,
    pub crash_restarts: u64,
    pub last_crash_at: Option<u64>,
    pub next_retry_at: Option<u64>,
    pub retry_reason: Option<RetryReason>,
    pub network_retry_enabled: bool,
    pub network_retries: u64,
}
impl RuntimeStatus {
    pub fn stopped(id: &str) -> Self {
        Self {
            run_id: None,
            profile_id: id.into(),
            state: "stopped".into(),
            pid: None,
            started_at: None,
            last_error: None,
            process_ready: false,
            connection_state: "idle".into(),
            last_connected_at: None,
            last_disconnected_at: None,
            last_connection_error: None,
            connect_attempts: 0,
            login_fail_exit: true,
            admin_ready: false,
            crash_restarts: 0,
            last_crash_at: None,
            next_retry_at: None,
            retry_reason: None,
            network_retry_enabled: false,
            network_retries: 0,
        }
    }
    fn disconnected(&mut self, state: &str) {
        if self.process_ready {
            self.last_disconnected_at = Some(now());
        }
        self.process_ready = false;
        self.run_id = None;
        self.connection_state = state.into();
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
/// Facts about the current child, independent of lifetime connection counters
/// and wall-clock timestamps exposed by RuntimeStatus.
#[derive(Default)]
struct RunHistory {
    logged_in: bool,
    login_failed: bool,
    transient_login_failure: bool,
    connected_since: Option<Instant>,
    stable: bool,
}
impl RunHistory {
    fn end_session(&mut self) {
        // A network interruption before process exit must preserve a completed
        // stable session. Time spent disconnected never counts toward stability.
        self.stable |= self
            .connected_since
            .take()
            .is_some_and(|since| since.elapsed() >= Duration::from_secs(60));
    }
}
struct Record {
    admin: Option<Admin>,
    fatal_connection_error: Option<String>,
    capture_epoch: u64,
    run: RunHistory,
    status: RuntimeStatus,
    logs: VecDeque<LogEntry>,
    log_bytes: usize,
    log_revision: u128,
}
impl Record {
    fn network_retry_on_exit(&self, code: Option<i32>) -> bool {
        // Only the normal frpc login failure exit can trigger a network retry.
        // A crash, signal, clean exit or unrelated error cannot borrow its budget.
        self.status.network_retry_enabled
            && self.status.login_fail_exit
            && self.status.state == "running"
            && self.fatal_connection_error.is_none()
            && !self.run.logged_in
            && self.run.transient_login_failure
            && code == Some(1)
    }

    fn can_recover(&self, unsuccessful_exit: bool) -> bool {
        // A recovery child can crash while dialing. Only an actual login
        // failure should end that retry sequence before the first login.
        self.status.state == "running"
            && self.fatal_connection_error.is_none()
            && (self.run.logged_in
                || (unsuccessful_exit && self.status.crash_restarts > 0 && !self.run.login_failed))
    }
}
type ControlSlot = Option<mpsc::Sender<Control>>;
struct Entry {
    profile_id: String,
    journal: Journal,
    record: Mutex<Record>,
    operation: tokio::sync::Mutex<()>,
    control: Arc<tokio::sync::Mutex<ControlSlot>>,
    fatal_connection: tokio::sync::Notify,
}
struct Control {
    response: oneshot::Sender<Result<()>>,
}
/// A cancelled start can leave the verifier without an owner. The command uses
/// kill_on_drop, and this guard repairs the state while the profile is locked.
struct PendingStart<'a>(&'a Entry);
impl Drop for PendingStart<'_> {
    fn drop(&mut self) {
        let mut r = self.0.lock();
        if r.status.state == "starting" && r.status.pid.is_none() {
            r.capture_epoch = r.capture_epoch.wrapping_add(1);
            r.status.state = "stopped".into();
            r.status.disconnected("idle");
            drop(r);
            self.0.push("info", "managed frpc start cancelled".into());
        }
    }
}
impl Entry {
    fn new(id: &str) -> Self {
        Self {
            profile_id: id.to_owned(),
            journal: Journal::default(),
            record: Mutex::new(Record {
                admin: None,
                fatal_connection_error: None,
                capture_epoch: 0,
                run: RunHistory::default(),
                status: RuntimeStatus::stopped(id),
                logs: VecDeque::new(),
                log_bytes: 0,
                log_revision: uuid::Uuid::new_v4().as_u128(),
            }),
            operation: tokio::sync::Mutex::new(()),
            control: Arc::new(tokio::sync::Mutex::new(None)),
            fatal_connection: tokio::sync::Notify::new(),
        }
    }
    fn lock(&self) -> std::sync::MutexGuard<'_, Record> {
        self.record.lock().unwrap_or_else(|e| e.into_inner())
    }
    // Lifecycle calls are already serialized. Only a delayed file removal
    // can still hold this slot after a previous stop released its caller.
    async fn claim_control(&self) -> Result<tokio::sync::OwnedMutexGuard<ControlSlot>> {
        timeout(CLEANUP_WAIT_TIMEOUT, self.control.clone().lock_owned())
            .await
            .context("previous runtime cleanup still pending; retry this profile")
    }
    fn status(&self) -> RuntimeStatus {
        self.lock().status.clone()
    }
    fn event(&self, code: Code) {
        self.journal.record(code, Some(&self.profile_id));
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
        r.log_revision = r.log_revision.wrapping_add(1);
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
        r.status.disconnected("failed");
        r.status.admin_ready = false;
    }
}

#[derive(Default)]
struct RuntimeView {
    profiles: uuid::Uuid,
    statuses: Vec<RuntimeStatus>,
    revision: uuid::Uuid,
}

#[derive(Clone)]
struct RecoveryGate {
    shutdown: tokio::sync::watch::Sender<bool>,
    slots: Arc<tokio::sync::Semaphore>,
}

#[derive(Clone)]
pub struct Supervisor {
    root: PathBuf,
    recovery: RecoveryGate,
    pub(crate) journal: Journal,
    runtime_view: Arc<Mutex<RuntimeView>>,
    operations: Arc<tokio::sync::RwLock<()>>,
    entries: Arc<tokio::sync::Mutex<BTreeMap<String, Arc<Entry>>>>,
}
impl Supervisor {
    pub fn new(root: PathBuf) -> Self {
        Self {
            root,
            recovery: RecoveryGate {
                shutdown: tokio::sync::watch::channel(false).0,
                slots: Arc::new(tokio::sync::Semaphore::new(8)),
            },
            journal: Journal::default(),
            runtime_view: Default::default(),
            operations: Arc::new(tokio::sync::RwLock::new(())),
            entries: Arc::new(tokio::sync::Mutex::new(BTreeMap::new())),
        }
    }
    pub fn with_journal(mut self, journal: Journal) -> Self {
        self.journal = journal;
        self
    }
    pub fn with_shutdown(mut self, shutdown: tokio::sync::watch::Sender<bool>) -> Self {
        self.recovery.shutdown = shutdown;
        self
    }
    async fn entry(&self, id: &str) -> Arc<Entry> {
        self.entries
            .lock()
            .await
            .entry(id.into())
            .or_insert_with(|| {
                Arc::new(Entry {
                    journal: self.journal.clone(),
                    ..Entry::new(id)
                })
            })
            .clone()
    }
    /// Called under the startup profile lock, before a child exists. Surface
    /// preflight failures in runtime status as well as in the durable journal.
    pub async fn startup_failure(&self, id: &str, code: Code) {
        let e = self.entry(id).await;
        let message = code.detail().1;
        e.fail(message);
        e.push("error", message.into());
        e.event(code);
    }
    pub async fn contains(&self, id: &str) -> bool {
        self.entries.lock().await.contains_key(id)
    }
    pub async fn statuses(&self) -> Vec<RuntimeStatus> {
        self.entries
            .lock()
            .await
            .values()
            .map(|e| e.status())
            .collect()
    }
    // Compare only active records. Do not clone TOML or expand stopped rows
    // during every unchanged dashboard poll. Random validators never contain
    // session IDs and are invalidated on process restart.
    pub async fn runtime_view(
        &self,
        profiles: &store::Snapshot,
        previous: Option<uuid::Uuid>,
    ) -> (uuid::Uuid, Option<Vec<RuntimeStatus>>) {
        let mut statuses = self.statuses().await;
        let revision = {
            let mut memo = self.runtime_view.lock().unwrap_or_else(|e| e.into_inner());
            if memo.profiles != profiles.revision || memo.statuses != statuses {
                memo.profiles = profiles.revision;
                memo.statuses.clone_from(&statuses);
                memo.revision = uuid::Uuid::new_v4();
            }
            memo.revision
        };
        if Some(revision) == previous {
            return (revision, None);
        }
        let active = statuses.len();
        for status in &mut statuses {
            if status.state == "stopped" {
                status.network_retry_enabled = false;
                if let Some(profile) = profiles.summaries.get(&status.profile_id) {
                    status.login_fail_exit = profile.login_fail_exit;
                }
            }
        }
        // entries and summaries are both ordered by profile ID.
        for p in profiles.summaries.values() {
            if statuses[..active]
                .binary_search_by(|s| s.profile_id.cmp(&p.id))
                .is_err()
            {
                let mut status = RuntimeStatus::stopped(&p.id);
                status.login_fail_exit = p.login_fail_exit;
                statuses.push(status);
            }
        }
        (revision, Some(statuses))
    }
    /// Internal manager API only. Credentials are not part of RuntimeStatus or
    /// ordinary logs and are usable only on the loopback admin listener.
    pub async fn client_admin(&self, id: &str) -> Option<(String, String, String)> {
        let e = self.entries.lock().await.get(id).cloned()?;
        let r = e.lock();
        let admin = r.admin.as_ref()?;
        if !admin.ready || r.status.pid.is_none() || r.status.state != "running" {
            return None;
        }
        Some((
            format!("http://127.0.0.1:{}", admin.port),
            admin.user.clone(),
            admin.password.clone(),
        ))
    }
    /// Clear only this runtime's bounded log ring. The same record mutex
    /// serializes appending concurrent child output; lifecycle state untouched.
    pub async fn clear_logs(&self, id: &str) -> usize {
        let entry = self.entries.lock().await.get(id).cloned();
        let Some(entry) = entry else { return 0 };
        let mut r = entry.lock();
        let count = r.logs.len();
        r.logs.clear();
        r.log_bytes = 0;
        r.log_revision = r.log_revision.wrapping_add(1);
        count
    }
    pub async fn log_view(
        &self,
        id: &str,
        previous: Option<uuid::Uuid>,
    ) -> (uuid::Uuid, Option<Vec<LogEntry>>) {
        let entry = self.entries.lock().await.get(id).cloned();
        let Some(entry) = entry else {
            let rev = uuid::Uuid::nil();
            return (rev, (previous != Some(rev)).then(Vec::new));
        };
        let r = entry.lock();
        let rev = uuid::Uuid::from_u128(r.log_revision);
        (
            rev,
            (previous != Some(rev)).then(|| r.logs.iter().cloned().collect()),
        )
    }
    #[cfg(test)]
    pub async fn logs(&self, id: &str) -> Vec<LogEntry> {
        let e = self.entries.lock().await.get(id).cloned();
        e.map(|e| e.lock().logs.iter().cloned().collect())
            .unwrap_or_default()
    }
    /// Strict official config verification without starting a persistent process
    /// or changing the active profile. Uses the same managed config policy.
    pub async fn verify_config(&self, raw: &str, executable: &Path) -> Result<()> {
        let normalized = config::runtime_config(raw)?;
        store::check_regular(executable)?;
        let exe = tokio::fs::canonicalize(executable).await?;
        store::private_dir(&self.root)?;
        let dir = self.root.join("config-checks");
        store::private_dir(&dir)?;
        let dir = tokio::fs::canonicalize(dir).await?;
        let path = dir.join(format!("{}.toml", uuid::Uuid::new_v4()));
        store::write_private_atomic(&path, normalized.as_bytes())?;
        // Take ownership only after the atomic write. Dropping a cancelled
        // verification future must also remove its private copy.
        let path = TempPath::try_from_path(path)?;
        let entry = Arc::new(Entry::new("configuration-check"));
        let secrets = Arc::new(config::Redactor::new(&config::secrets(raw)));
        let result = async {
            let mut child = command(&exe, &dir)
                .arg("verify")
                .arg("-c")
                .arg(&path)
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()?;
            let guard = match attach_process_guard(&child) {
                Ok(g) => Some(g),
                Err(_) if child.try_wait().ok().flatten().is_some() => None,
                Err(_) => {
                    let _ = timeout(STOP_TIMEOUT, child.kill()).await;
                    bail!("Unable to own configuration verification process");
                }
            };
            let mut readers = Vec::new();
            if let Some(out) = child.stdout.take() {
                readers.push(tokio::spawn(capture(
                    out,
                    entry.clone(),
                    secrets.clone(),
                    "verify",
                )));
            }
            if let Some(err) = child.stderr.take() {
                readers.push(tokio::spawn(capture(err, entry.clone(), secrets, "verify")));
            }
            let status = timeout(VERIFY_TIMEOUT, child.wait()).await;
            if status.is_err() {
                let _ = timeout(STOP_TIMEOUT, child.kill()).await;
            }
            drop(guard);
            drain_readers(readers).await;
            if !matches!(status,Ok(Ok(s)) if s.success()) {
                let detail = entry
                    .lock()
                    .logs
                    .back()
                    .map(|x| x.message.clone())
                    .unwrap_or_else(|| "verification rejected or timed out".into());
                bail!("Official frpc config verification failed: {detail}");
            }
            Ok(())
        }
        .await;
        let cleanup = path.close();
        result?;
        cleanup.context("unable to remove private verification configuration")
    }
    pub async fn start(&self, profile: &Profile, executable: &Path) -> Result<RuntimeStatus> {
        self.start_with_policy(profile, executable, false).await
    }
    pub async fn start_automatic(
        &self,
        profile: &Profile,
        executable: &Path,
    ) -> Result<RuntimeStatus> {
        if !profile.auto_start {
            bail!("profile is not configured for automatic startup");
        }
        self.start_with_policy(profile, executable, true).await
    }
    async fn start_with_policy(
        &self,
        profile: &Profile,
        executable: &Path,
        automatic: bool,
    ) -> Result<RuntimeStatus> {
        store::validate_id(&profile.id)?;
        let _guard = self.operations.read().await;
        let entry = self.entry(&profile.id).await;
        let _profile = entry.operation.lock().await;
        self.start_inner(profile, executable, automatic).await
    }
    async fn start_inner(
        &self,
        profile: &Profile,
        executable: &Path,
        automatic: bool,
    ) -> Result<RuntimeStatus> {
        store::validate_id(&profile.id)?;
        if !profile.enabled {
            bail!("profile is disabled");
        }
        let e = self.entry(&profile.id).await;
        let mut control = e.claim_control().await?;
        if e.status().pid.is_some() || control.as_ref().is_some_and(|sender| !sender.is_closed()) {
            bail!("profile already has a live or terminating process");
        }
        *control = None;
        {
            let mut r = e.lock();
            r.status = RuntimeStatus::stopped(&profile.id);
            r.admin = None;
            r.fatal_connection_error = None;
            r.capture_epoch = r.capture_epoch.wrapping_add(1);
            r.run = RunHistory::default();
            // An omitted loginFailExit uses the official frpc default (true),
            // but permits a managed retry at boot. Explicit true always wins.
            let policy = config::login_fail_exit(&profile.config_toml).unwrap_or(Some(true));
            r.status.login_fail_exit = policy.unwrap_or(true);
            r.status.network_retry_enabled = automatic && policy != Some(true);
            r.status.state = "starting".into();
            r.status.connection_state = "connecting".into();
        }
        let _pending = PendingStart(&e);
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
                e.event(Code::StartFailed);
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
        // Keep a single owner from the first fallible digest through config
        // verification and every recovery attempt. All early exits clean up.
        let path = TempPath::try_from_path(path)?;
        // Production executable was already receipt/hash-validated by
        // VersionManager. Pin those exact bytes plus generated private TOML
        // for the entire owned-child lifecycle, including crash recovery.
        let hash_exe = exe.clone();
        let binary = tokio::task::spawn_blocking(move || {
            file_digest(&hash_exe, MAX_RECOVERY_BINARY_BYTES, false)
        })
        .await??;
        let integrity = LaunchIntegrity {
            binary,
            config: Sha256::digest(runtime.as_bytes()).into(),
        };
        let mut secret_values = config::secrets(&profile.config_toml);
        secret_values.push(password.clone());
        secret_values.push(user.clone());
        let secrets = Arc::new(config::Redactor::new(&secret_values));
        let mut verifier = command(&exe, &dir)
            .arg("verify")
            .arg("-c")
            .arg(&path)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .context("unable to execute frpc config verification")?;
        let verifier_guard = match attach_process_guard(&verifier) {
            Ok(guard) => Some(guard),
            Err(_) if verifier.try_wait().ok().flatten().is_some() => None,
            Err(_) => {
                let _ = timeout(STOP_TIMEOUT, verifier.kill()).await;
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
                bail!("frpc config verification rejected this configuration");
            }
            Ok(Err(_)) => {
                bail!("unable to execute frpc config verification");
            }
            Err(_) => {
                bail!("frpc config verification timed out");
            }
        }
        let check_exe = exe.clone();
        let check_path = path.to_path_buf();
        let check = tokio::task::spawn_blocking(move || {
            verify_launch_integrity(&check_exe, &check_path, integrity, false)
        })
        .await;
        if !matches!(check, Ok(Ok(()))) {
            bail!("managed launch files changed during verification");
        }
        // Keep the reservation throughout strict config verification. FRP binds
        // its own listener before logging readiness; a lost port race makes it
        // exit rather than returning credentials for an unverified endpoint.
        drop(reservation);
        if *self.recovery.shutdown.borrow() {
            bail!("Service is shutting down");
        }
        let mut child = command(&exe, &dir)
            .arg("-c")
            .arg(&path)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .context("unable to start managed frpc process")?;
        let process_guard = match attach_process_guard(&child) {
            Ok(guard) => guard,
            Err(_) => {
                let _ = timeout(STOP_TIMEOUT, child.kill()).await;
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
            r.status.connection_state = "connecting".into();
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
            readers.push(tokio::spawn(capture(
                err,
                e.clone(),
                secrets.clone(),
                "stderr",
            )));
        }
        e.event(Code::Launched);
        e.push(
            "info",
            "managed frpc process launched; waiting for server login".into(),
        );
        tokio::spawn(monitor(
            child,
            rx,
            e,
            path,
            readers,
            process_guard,
            exe,
            dir,
            secrets,
            integrity,
            self.recovery.clone(),
        ));
        Ok(tx)
    }
    pub async fn stop(&self, id: &str) -> Result<RuntimeStatus> {
        store::validate_id(id)?;
        let _guard = self.operations.read().await;
        let entry = self.entry(id).await;
        let _profile = entry.operation.lock().await;
        self.stop_inner(id).await
    }
    async fn stop_inner(&self, id: &str) -> Result<RuntimeStatus> {
        store::validate_id(id)?;
        let e = self.entry(id).await;
        let mut control = e.claim_control().await?;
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
                            r.status.disconnected("idle");
                            r.status.admin_ready = false;
                        }
                    }
                    match tokio::time::timeout_at(deadline, rx).await {
                        Ok(Ok(result)) => result?,
                        _ if e.status().pid.is_none() && sender.is_closed() => {}
                        _ => bail!("process stop not confirmed; refusing to launch a replacement"),
                    }
                }
                _ if e.status().pid.is_none() && sender.is_closed() => {}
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
            r.status.disconnected("idle");
            r.status.admin_ready = false;
            r.admin = None;
        }
        // Retry stale copies from a previous failed cleanup. A blocking unlink
        // can outlive the timeout or a cancelled request. Retain this profile's
        // launch lock until it finishes so it cannot delete the next run's TOML.
        let path = self.root.join("runtime").join(id).join("frpc.toml");
        let cleanup = tokio::task::spawn_blocking(move || {
            let _guard = control;
            std::fs::remove_file(path)
        });
        match timeout(Duration::from_millis(500), cleanup).await {
            Ok(Ok(Ok(()))) => {}
            Ok(Ok(Err(err))) if err.kind() == std::io::ErrorKind::NotFound => {}
            failure => {
                // The process is stopped but deletion, restart and service
                // shutdown must not report success before cleanup is confirmed.
                let message = if failure.is_err() {
                    "客户端已停止，运行配置仍在清理中，请稍后重试。"
                } else {
                    "客户端已停止，无法删除运行配置，请检查文件占用和目录权限后重试。"
                };
                e.event(Code::CleanupFailed);
                e.push("warn", message.into());
                bail!("{message}");
            }
        }
        Ok(e.status())
    }
    pub async fn restart(&self, profile: &Profile, executable: &Path) -> Result<RuntimeStatus> {
        store::validate_id(&profile.id)?;
        let _guard = self.operations.read().await;
        let entry = self.entry(&profile.id).await;
        let _profile = entry.operation.lock().await;
        self.stop_inner(&profile.id).await?;
        self.start_inner(profile, executable, false).await
    }
    /// Delete runtime diagnostics only after confirmed process shutdown.
    pub async fn forget(&self, id: &str) -> Result<()> {
        let _guard = self.operations.write().await;
        store::validate_id(id)?;
        let mut entries = self.entries.lock().await;
        if let Some(e) = entries.get(id) {
            if e.status().pid.is_some()
                || e.control
                    .try_lock()
                    .map_err(|_| anyhow!("cannot forget a profile during runtime cleanup"))?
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
        let _guard = self.operations.write().await;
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
            bail!(
                "one or more managed processes did not confirm stop or runtime cleanup within shutdown deadline"
            );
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
    path: TempPath,
    mut readers: Vec<JoinHandle<()>>,
    process_guard: ProcessGuard,
    exe: PathBuf,
    dir: PathBuf,
    secrets: Arc<config::Redactor>,
    integrity: LaunchIntegrity,
    recovery: RecoveryGate,
) {
    enum End {
        Exit(std::io::Result<std::process::ExitStatus>),
        Stop(Option<oneshot::Sender<Result<()>>>),
        Fatal(String),
    }
    let mut guard = Some(process_guard);
    let mut consecutive = 0u32;
    let mut network_streak = 0u32;
    let end = 'supervise: loop {
        let exited = loop {
            tokio::select! {biased;
                // Intentional stop wins when simultaneously ready with process exit.
                msg=rx.recv()=>{
                    let response=msg.map(|c|c.response);
                    match timeout(STOP_TIMEOUT,child.kill()).await{
                        Ok(Ok(()))=>break End::Stop(response),
                        _=>{
                            if child.try_wait().ok().flatten().is_some(){break End::Stop(response);}
                            e.fail("owned frpc process did not confirm termination");
                            if let Some(response)=response{let _=response.send(Err(anyhow!("owned process termination not confirmed")));}
                            else{return;}
                        }
                    }
                },

                result=child.wait()=>{
                    match result {
                        Ok(status)=>break End::Exit(Ok(status)),
                        Err(_)=>{
                            e.fail("unable to confirm frpc process exit; maintaining ownership");
                            tokio::time::sleep(Duration::from_millis(200)).await;
                        }
                    }
                },
                _=e.fatal_connection.notified()=>{
                    let reason=e.lock().fatal_connection_error.clone();
                    if let Some(reason)=reason{
                        match timeout(STOP_TIMEOUT,child.kill()).await{
                            Ok(Ok(()))=>break End::Fatal(reason),
                            _=>e.fail("unable to stop frpc after login rejection; manual stop required"),
                        }
                    }
                },
            }
        };
        // Drain final exit/auth diagnostics before deciding whether recovery is safe.
        drain_readers(std::mem::take(&mut readers)).await;
        drop(guard.take());
        // Even if an aborted reader has not yet been scheduled to finish, its
        // old actor epoch can no longer change connection state.
        let (eligible, network_retry, stable, logged_in) = {
            let mut r = e.lock();
            r.capture_epoch = r.capture_epoch.wrapping_add(1);
            r.run.end_session();
            let eligible =
                matches!(&exited, End::Exit(Ok(status)) if r.can_recover(!status.success()));
            let network_retry =
                matches!(&exited, End::Exit(Ok(status)) if r.network_retry_on_exit(status.code()));
            (eligible, network_retry, r.run.stable, r.run.logged_in)
        };
        if let End::Exit(Ok(exit_status)) = &exited {
            if *recovery.shutdown.borrow() {
                break 'supervise End::Stop(None);
            }
            if stable {
                consecutive = 0;
            }
            if logged_in {
                network_streak = 0;
            }
            if network_retry || (eligible && consecutive < 7) {
                // Both paths use the same cancellable actor, process-ownership
                // guard and pinned executables. Network outages do not count as
                // crashes and can never replenish a depleted crash budget.
                let (reason, delay, message) = if network_retry {
                    let delay = reconnect::network_delay(network_streak);
                    network_streak = network_streak.saturating_add(1);
                    (
                        RetryReason::Network,
                        delay,
                        format!(
                            "自动启动时暂时无法连接 FRPS，{} 秒后进行第 {network_streak} 次网络重试。",
                            delay.as_secs()
                        ),
                    )
                } else {
                    let delay = Duration::from_secs((1u64 << consecutive).min(60));
                    consecutive += 1;
                    (
                        RetryReason::Crash,
                        delay,
                        format!(
                            "Unexpected frpc exit ({exit_status}); owned recovery attempt {consecutive} in {}s",
                            delay.as_secs()
                        ),
                    )
                };
                {
                    let mut r = e.lock();
                    r.status.pid = None;
                    r.status.state = "restarting".into();
                    r.status.disconnected("reconnecting");
                    r.status.admin_ready = false;
                    if network_retry {
                        r.status.network_retries = r.status.network_retries.saturating_add(1);
                    } else {
                        r.status.last_crash_at = Some(now());
                    }
                    r.status.retry_reason = Some(reason);
                    r.status.next_retry_at = Some(now().saturating_add(delay.as_millis() as u64));
                    r.status.last_error = Some(message.clone());
                    if let Some(admin) = r.admin.as_mut() {
                        admin.ready = false;
                    }
                }
                e.push("warn", message);
                e.event(match reason {
                    RetryReason::Network => crate::diagnostics::Code::NetworkRetry,
                    RetryReason::Crash => crate::diagnostics::Code::CrashRetry,
                });
                tokio::select! {biased;
                    msg=rx.recv()=>break 'supervise End::Stop(msg.map(|c|c.response)),
                    _=crate::cancelled(&recovery.shutdown)=>break 'supervise End::Stop(None),
                    _=tokio::time::sleep(delay)=>{}
                }
                // A common outage may release many timers at once. Do not charge
                // queueing time against the individual integrity-check timeout.
                let permit = tokio::select! {biased;
                    msg=rx.recv()=>break 'supervise End::Stop(msg.map(|c|c.response)),
                    _=crate::cancelled(&recovery.shutdown)=>break 'supervise End::Stop(None),
                    slot=recovery.slots.clone().acquire_owned()=>match slot {
                        Ok(permit)=>permit,
                        Err(_)=>break 'supervise End::Stop(None),
                    }
                };
                // Recovery re-checks both exact bytes and private regular-file
                // requirements. A failed check deliberately ends recovery;
                // never execute a substituted binary or modified runtime TOML.
                let check_exe = exe.clone();
                let check_path = path.to_path_buf();
                let check = tokio::task::spawn_blocking(move || {
                    verify_launch_integrity(&check_exe, &check_path, integrity, true)
                        .map(|_| permit)
                });
                let result = tokio::select! {biased;
                    msg=rx.recv()=>break 'supervise End::Stop(msg.map(|c|c.response)),
                    _=crate::cancelled(&recovery.shutdown)=>break 'supervise End::Stop(None),
                    v=timeout(Duration::from_secs(5),check)=>v
                };
                let Ok(Ok(Ok(_permit))) = result else {
                    break 'supervise End::Fatal("FRP recovery refused because verified executable or private runtime configuration integrity could not be confirmed; review installation and start manually".into());
                };
                // A stop may have arrived just after the integrity read.
                match rx.try_recv() {
                    Ok(msg) => break 'supervise End::Stop(Some(msg.response)),
                    Err(mpsc::error::TryRecvError::Disconnected) => {
                        break 'supervise End::Stop(None);
                    }
                    Err(mpsc::error::TryRecvError::Empty) => {}
                }
                if *recovery.shutdown.borrow() {
                    break 'supervise End::Stop(None);
                }
                let next = match command(&exe, &dir)
                    .arg("-c")
                    .arg(&path)
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()
                {
                    Ok(next) => next,
                    Err(_) => {
                        break 'supervise End::Fatal(
                            "Unable to relaunch verified frpc after unexpected exit".into(),
                        );
                    }
                };
                child = next;
                guard = match attach_process_guard(&child) {
                    Ok(g) => Some(g),
                    Err(_) => {
                        if timeout(STOP_TIMEOUT, child.kill())
                            .await
                            .is_ok_and(|r| r.is_ok())
                        {
                            break 'supervise End::Fatal(
                                "Unable to establish ownership of recovered frpc".into(),
                            );
                        }
                        // Do not pretend termination was confirmed.
                        e.fail("Recovered process ownership could not be established; stop not confirmed");
                        {
                            let mut r = e.lock();
                            r.status.pid = child.id();
                            r.status.next_retry_at = None;
                            r.status.retry_reason = None;
                        }
                        continue 'supervise;
                    }
                };
                {
                    let mut r = e.lock();
                    r.run = RunHistory::default();
                    r.status.pid = child.id();
                    r.status.started_at = Some(now());
                    r.status.state = "running".into();
                    r.status.connection_state = "connecting".into();
                    r.status.next_retry_at = None;
                    r.status.retry_reason = None;
                    if !network_retry {
                        r.status.crash_restarts = r.status.crash_restarts.saturating_add(1);
                    }
                    r.status.last_error = None;
                }
                if let Some(out) = child.stdout.take() {
                    readers.push(tokio::spawn(capture(
                        out,
                        e.clone(),
                        secrets.clone(),
                        "info",
                    )));
                }
                if let Some(err) = child.stderr.take() {
                    readers.push(tokio::spawn(capture(
                        err,
                        e.clone(),
                        secrets.clone(),
                        "stderr",
                    )));
                }
                continue 'supervise;
            }
            if eligible && consecutive >= 7 {
                break 'supervise End::Fatal(
                    "FRP crash recovery limit reached; review logs and start manually".into(),
                );
            }
        }
        break 'supervise exited;
    };
    match tokio::task::spawn_blocking(move || path.close()).await {
        Ok(Ok(())) => {}
        Ok(Err(err)) if err.kind() == std::io::ErrorKind::NotFound => {}
        _ => {
            e.event(Code::CleanupFailed);
            e.push(
                "warn",
                "unable to remove private runtime configuration after exit".into(),
            );
        }
    }
    e.event(match &end {
        End::Stop(_) => Code::Stopped,
        End::Fatal(reason) => Code::failure(reason).unwrap_or(Code::ProcessFailed),
        End::Exit(_) => e
            .lock()
            .fatal_connection_error
            .as_deref()
            .and_then(Code::failure)
            .unwrap_or(Code::ProcessFailed),
    });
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
            r.status.disconnected("failed");
            r.status.admin_ready = false;
            r.status.next_retry_at = None;
            r.status.retry_reason = None;
            r.status.pid = None;
            if let Some(reason) = r.fatal_connection_error.clone() {
                r.status.last_error = Some(reason);
            }
            r.admin = None;
            None
        }
        End::Fatal(reason) => {
            e.push("error", reason.clone());
            let mut r = e.lock();
            r.status.state = "error".into();
            r.status.pid = None;
            r.status.disconnected("failed");
            r.status.admin_ready = false;
            r.status.last_error = Some(reason);
            r.status.next_retry_at = None;
            r.status.retry_reason = None;
            r.admin = None;
            None
        }
        End::Stop(response) => {
            let mut r = e.lock();
            r.status.state = "stopped".into();
            r.status.pid = None;
            r.status.disconnected("idle");
            r.status.admin_ready = false;
            r.status.last_error = None;
            r.status.next_retry_at = None;
            r.status.retry_reason = None;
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
            // Cancellation is normally immediate at the next await. Keep a
            // hard upper bound and rely on actor epochs if a task is delayed.
            let _ = timeout(Duration::from_millis(250), &mut task).await;
        }
    }
}

async fn capture<R: AsyncRead + Unpin>(
    mut reader: R,
    e: Arc<Entry>,
    secrets: Arc<config::Redactor>,
    level: &str,
) {
    let epoch = e.lock().capture_epoch;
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
                record_line(&e, epoch, &secrets, level, &line, oversize);
            }
            return;
        }
        for &b in &buf[..n] {
            if b == b'\n' {
                record_line(&e, epoch, &secrets, level, &line, oversize);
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
/// Parse known FRP logger source and message. Proxy names or arbitrary work
/// connection log lines must not masquerade as a control-session event.
fn source_message<'a>(raw: &'a str, source: &str) -> Option<&'a str> {
    let marker = format!("[{source}:");
    let (prefix, rest) = raw.split_once(&marker)?;
    // Accept the source only in the logger header, not a proxy name or
    // arbitrary diagnostic that happens to embed a similar bracketed string.
    let prefix = prefix.trim_end();
    if !prefix.is_empty() {
        let (_, tag) = prefix.split_once('[')?;
        if !["I]", "W]", "E]", "D]", "T]"].contains(&tag) {
            return None;
        }
    }
    let (line, msg) = rest.split_once("] ")?;
    if line.is_empty() || !line.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    // The official logger optionally adds one run-ID prefix after the source.
    let msg = msg.trim_start();
    if let Some((prefix, tail)) = msg.strip_prefix('[').and_then(|x| x.split_once("] ")) {
        if !prefix.is_empty()
            && prefix.len() <= 128
            && prefix.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
        {
            return Some(tail);
        }
    }
    Some(msg)
}
fn known_auth_rejection(message: &str) -> bool {
    let m = message.to_ascii_lowercase();
    m.contains("token in login doesn't match token from configuration")
        || m.contains("token in heartbeat doesn't match token from configuration")
        || m.contains("invalid_client")
        || m.contains("invalid_grant")
        || m.contains("invalid oidc token in login")
        || m.contains("invalid oidc token in ping")
        || m.contains("received different oidc subject")
        || (m.contains("oauth2") && (m.contains("401 unauthorized") || m.contains("403 forbidden")))
}
fn frp_level<'a>(raw: &str, fallback: &'a str) -> &'a str {
    let Some((timestamp, tag)) = raw.split_once('[') else {
        return fallback;
    };
    if timestamp.len() > 40
        || !timestamp
            .bytes()
            .all(|b| b.is_ascii_digit() || b" /-:.".contains(&b))
    {
        return fallback;
    }
    match tag.as_bytes() {
        [b'E' | b'F', b']', b' ', ..] => "error",
        [b'W', b']', b' ', ..] => "warn",
        [b'I', b']', b' ', ..] => "info",
        [b'D', b']', b' ', ..] => "debug",
        [b'T', b']', b' ', ..] => "trace",
        _ => fallback,
    }
}

fn login_run_id(message: &str) -> Option<String> {
    let value = message
        .strip_prefix("login to server success, get run id [")?
        .strip_suffix(']')?;
    (!value.is_empty()
        && value.len() <= 128
        && value.bytes().all(|c| c.is_ascii_hexdigit() || c == b'-'))
    .then(|| value.to_owned())
}

fn record_line(
    e: &Entry,
    epoch: u64,
    secrets: &config::Redactor,
    level: &str,
    line: &[u8],
    oversize: bool,
) {
    if e.lock().capture_epoch != epoch {
        return;
    }
    if oversize {
        e.push("warn", "oversized FRP log line omitted".into());
        return;
    }
    let raw = String::from_utf8_lossy(line);
    let raw = raw.trim_end_matches('\r');
    let safe = secrets
        .redact_bounded(raw, MAX_LOG_LINE_BYTES)
        .map(|s| {
            s.chars()
                .filter(|c| !c.is_control() || *c == '\t')
                .collect::<String>()
        })
        .unwrap_or_else(|| "FRP diagnostic omitted (redaction limit)".into());
    if level != "verify" {
        let mut network_retry = false;
        let service = source_message(raw, "client/service.go");
        let control = source_message(raw, "client/control.go");
        let mut r = e.lock();
        // A stop waiter may still coexist with final diagnostics. Do not let
        // a delayed login log repaint a stopping/failed process as connected.
        if r.capture_epoch != epoch {
            return;
        }
        if r.status.state == "running" && r.fatal_connection_error.is_none() {
            if let Some(admin) = r.admin.as_mut() {
                let expected = format!("admin server listen on 127.0.0.1:{}", admin.port);
                if service == Some(expected.as_str()) {
                    admin.ready = true;
                }
                if service.is_some_and(|m| m.starts_with("admin server exit with error")) {
                    admin.ready = false;
                }
                r.status.admin_ready = admin.ready;
            }
            if let Some(message) = service {
                if message.starts_with("try to connect to server...") {
                    if r.status.process_ready {
                        e.event(Code::Disconnected);
                    }
                    r.run.end_session();
                    r.run.transient_login_failure = false;
                    r.status.connect_attempts = r.status.connect_attempts.saturating_add(1);
                    let state =
                        if r.status.last_connected_at.is_some() || r.status.connect_attempts > 1 {
                            "reconnecting"
                        } else {
                            "connecting"
                        };
                    r.status.disconnected(state);
                } else if message.starts_with("login to server success,")
                    || message == "login to server success"
                {
                    if r.fatal_connection_error.is_none() {
                        r.run.end_session();
                        r.run.logged_in = true;
                        e.event(
                            if r.status.last_connected_at.is_some()
                                || r.status.connect_attempts > 1
                                || r.status.network_retries > 0
                            {
                                Code::Reconnected
                            } else {
                                Code::Connected
                            },
                        );
                        r.run.transient_login_failure = false;
                        r.run.connected_since = Some(Instant::now());
                        r.status.process_ready = true;
                        r.status.run_id = login_run_id(message);
                        r.status.last_connection_error = None;
                        r.status.connection_state = "connected".into();
                        r.status.last_connected_at = Some(now());
                    }
                } else if message.starts_with("connect to server error:")
                    || message.starts_with("new control error:")
                {
                    r.run.end_session();
                    r.run.login_failed = true;
                    r.status.last_connection_error = Some(if safe.len() <= MAX_LOG_LINE_BYTES {
                        safe.clone()
                    } else {
                        "FRP connection error (oversized diagnostic omitted)".into()
                    });
                    let automatic = r.status.network_retry_enabled;
                    let transient = automatic && reconnect::temporary_network_failure(message);
                    let rejection = if known_auth_rejection(message) {
                        Some("FRP authentication rejected; correct credentials and start manually")
                    } else if automatic {
                        reconnect::rejected(message)
                    } else {
                        None
                    };
                    let exhausted = !transient
                        && r.status.last_connected_at.is_none()
                        && !r.status.login_fail_exit
                        && r.status.connect_attempts >= MAX_INITIAL_ATTEMPTS;
                    let fatal = rejection.or(exhausted.then_some(
                        "Initial FRP connection retry limit reached; review settings and start manually",
                    ));
                    r.run.transient_login_failure = transient && fatal.is_none();
                    if let Some(reason) = fatal {
                        r.status.disconnected("failed");
                        r.fatal_connection_error = Some(reason.into());
                        e.fatal_connection.notify_one();
                    } else {
                        if !transient {
                            e.event(Code::LoginFailed);
                        }
                        // With loginFailExit=false (or after login), frpc owns
                        // reconnection. Never start a competing child or timer.
                        if transient && (r.run.logged_in || !r.status.login_fail_exit) {
                            r.status.network_retries = r.status.network_retries.saturating_add(1);
                            network_retry = true;
                        }
                        let state = if !transient
                            && r.status.last_connected_at.is_none()
                            && r.status.login_fail_exit
                        {
                            "failed"
                        } else {
                            "reconnecting"
                        };
                        r.status.disconnected(state);
                    }
                }
            } else if control.is_some_and(|m| {
                m.starts_with("heartbeat timeout") || m.starts_with("pong message contains error:")
            }) {
                r.run.end_session();
                r.status.last_connection_error = Some(if safe.len() <= MAX_LOG_LINE_BYTES {
                    safe.clone()
                } else {
                    "FRP control error (oversized diagnostic omitted)".into()
                });
                r.status.disconnected("reconnecting");
                if control.is_some_and(known_auth_rejection) {
                    r.status.disconnected("failed");
                    r.fatal_connection_error = Some(
                        "FRP authentication rejected; correct credentials and start manually"
                            .into(),
                    );
                    e.fatal_connection.notify_one();
                } else {
                    e.event(Code::Disconnected);
                }
            }
        }
        drop(r);
        if network_retry {
            e.event(crate::diagnostics::Code::NetworkRetry);
        }
    }
    if safe.len() > MAX_LOG_LINE_BYTES {
        e.push("warn", "oversized redacted FRP log line omitted".into());
    } else if !safe.is_empty() {
        e.push(frp_level(raw, level), safe);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;
    #[test]
    fn log_levels_use_the_frp_header_only() {
        for (tag, expected) in [
            ("I", "info"),
            ("E", "error"),
            ("F", "error"),
            ("W", "warn"),
            ("D", "debug"),
            ("T", "trace"),
        ] {
            assert_eq!(
                frp_level(
                    &format!("2026-12-28 12:10:42.240 [{tag}] [client/service.go:38] test"),
                    "stderr"
                ),
                expected
            );
        }
        assert_eq!(frp_level("user [E] fake", "info"), "info");
        assert_eq!(frp_level("[I] [E] fake", "stderr"), "info");
        assert_eq!(frp_level("unknown", "stderr"), "stderr");
    }
    #[test]
    fn connection_parser_tracks_only_real_control_events_and_redacts_errors() {
        let e = Entry::new("fixture");
        e.lock().status.state = "running".into();
        e.lock().status.login_fail_exit = false;
        let secret = config::Redactor::new(&["my-private-token".into()]);
        let emit = |line: &str| record_line(&e, 0, &secret, "info", line.as_bytes(), false);
        emit("2026/12/23 [I] [client/service.go:369] try to connect to server...");
        assert_eq!(e.status().connect_attempts, 1);
        emit(
            "2026/12/23 [I] [client/service.go:389] [abc123] login to server success, get run id [abc123]",
        );
        assert!(e.status().process_ready);
        assert_eq!(e.status().run_id.as_deref(), Some("abc123"));
        assert!(
            serde_json::to_value(e.status())
                .unwrap()
                .get("run_id")
                .is_none()
        );
        let connected = e.status().last_connected_at;
        emit(
            "2026/12/23 [W] [client/proxy_manager.go:42] [client/service.go:380] connect to server error: forged",
        );
        emit(
            "2026/12/23 [W] [client/control.go:128] start new connection to server error: local work conn failure",
        );
        assert!(e.status().process_ready);
        assert_eq!(e.status().last_connected_at, connected);
        emit("2026/12/23 [W] [client/control.go:272] [abc123] heartbeat timeout");
        assert!(e.status().run_id.is_none());
        assert_eq!(e.status().connection_state, "reconnecting");
        assert!(!e.status().process_ready);
        assert!(e.status().last_disconnected_at.is_some());
        emit(
            "2026/12/23 [W] [client/service.go:380] connect to server error: rejected my-private-token",
        );
        assert!(
            e.status()
                .last_connection_error
                .unwrap()
                .contains("[REDACTED]")
        );
        emit(
            "2026/12/23 [W] [client/service.go:380] connect to server error: token in login doesn't match token from configuration",
        );
        assert_eq!(e.status().connection_state, "failed");
        assert!(e.lock().fatal_connection_error.is_some());
    }

    #[test]
    fn delayed_reader_cannot_set_new_child_connected_even_with_wall_clock_jump() {
        let e = Entry::new("fixture");
        {
            let mut r = e.lock();
            r.status.state = "running".into();
            r.status.started_at = Some(u64::MAX);
            r.capture_epoch = 7;
        }
        let login = b"[client/service.go:389] login to server success, get run id [abc123]";
        record_line(&e, 6, &config::Redactor::Empty, "info", login, false);
        assert!(!e.status().process_ready);
        assert!(!e.lock().run.logged_in);
        record_line(&e, 7, &config::Redactor::Empty, "info", login, false);
        let r = e.lock();
        // Wall clock is earlier than the reported start (clock correction),
        // but the current child has undeniably logged in.
        assert!(r.status.last_connected_at.unwrap() < r.status.started_at.unwrap());
        assert!(r.run.logged_in && r.status.process_ready);
        assert!(r.run.connected_since.unwrap().elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn recovery_distinguishes_a_crash_while_dialing_from_a_login_failure() {
        let e = Entry::new("fixture");
        e.lock().status.state = "running".into();
        let emit = |line: &str| {
            record_line(
                &e,
                0,
                &config::Redactor::Empty,
                "info",
                line.as_bytes(),
                false,
            )
        };
        let dialing = "[client/service.go:369] try to connect to server...";
        emit(dialing);
        assert!(!e.lock().can_recover(true), "no recovery on initial start");

        {
            let mut r = e.lock();
            r.status.last_connected_at = Some(now());
            r.status.crash_restarts = 1;
            r.run = RunHistory::default();
        }
        emit(dialing);
        assert_eq!(e.status().connect_attempts, 2);
        assert!(e.lock().can_recover(true));
        assert!(!e.lock().can_recover(false), "clean exit before login");
        emit("[client/service.go:380] connect to server error: connection refused");
        assert!(!e.lock().can_recover(true), "honor loginFailExit");

        emit("[client/service.go:389] login to server success");
        assert!(e.lock().can_recover(true));
        e.lock().status.state = "stopping".into();
        assert!(!e.lock().can_recover(true));
        e.lock().status.state = "running".into();
        emit(
            "[client/control.go:272] pong message contains error: token in heartbeat doesn't match token from configuration",
        );
        assert!(!e.lock().can_recover(true), "authentication rejection wins");
    }

    #[test]
    fn stable_session_resets_crash_budget_even_after_network_loss() {
        let e = Entry::new("fixture");
        e.lock().status.state = "running".into();
        let emit = |line: &str| {
            record_line(
                &e,
                0,
                &config::Redactor::Empty,
                "info",
                line.as_bytes(),
                false,
            )
        };
        let login = "[client/service.go:389] login to server success";
        let timeout = "[client/control.go:272] heartbeat timeout";
        emit(login);
        emit(timeout);
        assert!(!e.lock().run.stable);
        assert!(e.lock().run.connected_since.is_none());

        emit(login);
        e.lock().run.connected_since = Some(Instant::now() - Duration::from_secs(61));
        emit(timeout);
        emit("[client/service.go:369] try to connect to server...");
        emit("[client/service.go:380] connect to server error: connection refused");
        let mut r = e.lock();
        r.run.end_session();
        assert!(!r.status.process_ready);
        assert!(r.can_recover(true));
        assert!(r.run.stable);
    }

    #[test]
    fn initial_retry_limit_is_bounded_but_recovery_remains_frp_owned() {
        let e = Entry::new("fixture");
        {
            let mut r = e.lock();
            r.status.state = "running".into();
            r.status.login_fail_exit = false;
            r.status.connect_attempts = MAX_INITIAL_ATTEMPTS - 1;
        }
        record_line(
            &e,
            0,
            &config::Redactor::Empty,
            "info",
            b"[client/service.go:369] try to connect to server...",
            false,
        );
        record_line(
            &e,
            0,
            &config::Redactor::Empty,
            "info",
            b"[client/service.go:380] connect to server error: connection refused",
            false,
        );
        assert_eq!(e.status().connect_attempts, MAX_INITIAL_ATTEMPTS);
        assert!(e.lock().fatal_connection_error.is_some());
        {
            let mut r = e.lock();
            r.fatal_connection_error = None;
            r.status.last_connected_at = Some(now());
        }
        record_line(
            &e,
            0,
            &config::Redactor::Empty,
            "info",
            b"[client/service.go:369] try to connect to server...",
            false,
        );
        record_line(
            &e,
            0,
            &config::Redactor::Empty,
            "info",
            b"[client/service.go:380] connect to server error: connection refused",
            false,
        );
        assert_eq!(e.status().connection_state, "reconnecting");
        assert!(e.lock().fatal_connection_error.is_none());
    }

    #[tokio::test]
    async fn clearing_one_log_ring_preserves_other_profiles_and_future_capture() {
        use tokio::io::AsyncWriteExt;
        let d = tempfile::tempdir().unwrap();
        let s = Supervisor::new(d.path().join("runtime"));
        let id = Uuid::new_v4().to_string();
        let other = Uuid::new_v4().to_string();
        let entry = s.entry(&id).await;
        s.entry(&other).await.push("info", "unrelated".into());
        let (mut writer, reader) = tokio::io::duplex(256);
        let capture_task = tokio::spawn(capture(
            reader,
            entry.clone(),
            Arc::new(config::Redactor::new(&["secret-marker".into()])),
            "info",
        ));
        writer.write_all(b"before secret-marker\n").await.unwrap();
        timeout(Duration::from_secs(2), async {
            while s.logs(&id).await.is_empty() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(s.clear_logs(&id).await, 1);
        assert!(s.logs(&id).await.is_empty());
        assert_eq!(entry.lock().log_bytes, 0);
        assert_eq!(s.logs(&other).await[0].message, "unrelated");
        writer.write_all(b"after secret-marker\n").await.unwrap();
        writer.shutdown().await.unwrap();
        capture_task.await.unwrap();
        assert_eq!(s.logs(&id).await[0].message, "after [REDACTED]");
        assert!(entry.lock().log_bytes > 0);
    }
    #[tokio::test]
    async fn bounded_redacted_output() {
        let e = Arc::new(Entry::new(&Uuid::new_v4().to_string()));
        let mut input = "hello mytoken\n".repeat(MAX_LOG_LINES + 100);
        input.push_str(&"a".repeat(MAX_LOG_LINE_BYTES + 5));
        input.push('\n');
        capture(
            input.as_bytes(),
            e.clone(),
            Arc::new(config::Redactor::new(&["mytoken".into()])),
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
    async fn independent_profile_commands_share_gate_but_same_profile_is_serialized() {
        let d = tempfile::tempdir().unwrap();
        let s = Supervisor::new(d.path().join("data"));
        let barrier = Arc::new(tokio::sync::Barrier::new(2));
        let mut ids = Vec::new();
        for i in 0..2 {
            let id = Uuid::new_v4().to_string();
            let e = s.entry(&id).await;
            e.lock().status.pid = Some(2000 + i);
            let (tx, mut rx) = mpsc::channel::<Control>(2);
            *e.control.lock().await = Some(tx);
            let barrier = barrier.clone();
            tokio::spawn(async move {
                let msg = rx.recv().await.unwrap();
                barrier.wait().await;
                e.lock().status.pid = None;
                rx.close();
                let _ = msg.response.send(Ok(()));
            });
            ids.push(id);
        }
        // Duplicate stop for one UUID must wait on that profile only, not
        // block the second UUID. The synthetic barrier deadlocks under global
        // exclusive serialization or overlapping same-profile ownership.
        let s1 = s.clone();
        let id1 = ids[0].clone();
        let s2 = s.clone();
        let id2 = ids[1].clone();
        let s3 = s.clone();
        let id3 = ids[0].clone();
        let (a, b, c) = timeout(Duration::from_secs(3), async {
            tokio::join!(s1.stop(&id1), s2.stop(&id2), s3.stop(&id3))
        })
        .await
        .unwrap();
        assert!(a.unwrap().pid.is_none() && b.unwrap().pid.is_none() && c.unwrap().pid.is_none());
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

    fn fixture_profile() -> Profile {
        Profile {
            id: Uuid::new_v4().to_string(),
            name: "fixture".into(),
            enabled: true,
            auto_start: false,
            version: "latest".into(),
            config_toml: "serverAddr='localhost'\nauth.token='fixture-secret'\n".into(),
        }
    }

    #[tokio::test]
    async fn failed_launch_digest_removes_private_runtime_copy() {
        let d = tempfile::tempdir().unwrap();
        let exe = d.path().join("oversized-fixture");
        std::fs::File::create(&exe)
            .unwrap()
            .set_len(MAX_RECOVERY_BINARY_BYTES + 1)
            .unwrap();
        let s = Supervisor::new(d.path().join("data"));
        let p = fixture_profile();
        let path = s.root.join("runtime").join(&p.id).join("frpc.toml");
        let error = s.start(&p, &exe).await.unwrap_err();
        assert!(error.to_string().contains("integrity size limit"));
        assert!(!path.try_exists().unwrap());
        let status = s.statuses().await.remove(0);
        assert_eq!(status.state, "error");
        assert!(status.pid.is_none());
        assert!(!status.last_error.unwrap().contains("fixture-secret"));
    }

    #[test]
    fn failed_cleanup_is_reported_before_a_profile_can_be_deleted() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let d = tempfile::tempdir().unwrap();
            let s = Supervisor::new(d.path().join("data"));
            let p = fixture_profile();
            let path = s.root.join("runtime").join(&p.id).join("frpc.toml");
            // A directory where a file was expected fails even as root.
            std::fs::create_dir_all(&path).unwrap();
            assert!(s.stop(&p.id).await.is_err());
            assert_eq!(s.statuses().await[0].state, "stopped");
            assert!(s.stop_all().await.is_err());
            std::fs::remove_dir(path).unwrap();
            s.stop_all().await.unwrap();
        });
    }

    #[test]
    fn cancelled_start_and_late_stop_cleanup_preserve_launch_ownership() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .max_blocking_threads(1)
            .build()
            .unwrap();
        runtime.block_on(async {
            let d = tempfile::tempdir().unwrap();
            let s = Supervisor::new(d.path().join("data"));
            let p = fixture_profile();
            let e = s.entry(&p.id).await;
            let exe = d.path().join("fixture");
            std::fs::write(&exe, b"never executed").unwrap();

            // Hold the only blocking worker. Both canonicalization and unlink
            // now remain pending until explicitly released, without sleeps.
            let (release, blocked) = oneshot::channel::<()>();
            let worker = tokio::task::spawn_blocking(move || blocked.blocking_recv());
            tokio::select! {biased;
                _ = s.start(&p, &exe) => panic!("start unexpectedly completed"),
                _ = async { assert_eq!(e.status().state, "starting") } => {}
            }
            let status = e.status();
            assert_eq!(status.state, "stopped");
            assert_eq!(status.connection_state, "idle");
            assert!(status.pid.is_none());

            let path = s.root.join("runtime").join(&p.id).join("frpc.toml");
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, b"stale").unwrap();
            tokio::select! {biased;
                _ = s.stop(&p.id) => panic!("cleanup unexpectedly completed"),
                _ = std::future::ready(()) => {}
            }
            assert!(path.try_exists().unwrap());
            assert!(e.control.try_lock().is_err());
            assert!(s.forget(&p.id).await.is_err());
            release.send(()).unwrap();
            worker.await.unwrap().unwrap();
            let _control = e.claim_control().await.unwrap();
            assert!(!path.try_exists().unwrap());
        });
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cancelling_a_running_verifier_cleans_both_config_paths() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let exe = d.path().join("fixture-frpc");
        std::fs::write(&exe, "#!/bin/sh\n: > verifier-ready\nexec sleep 60\n").unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o700)).unwrap();
        let s = Supervisor::new(d.path().join("data"));
        let p = fixture_profile();
        for verification in [true, false] {
            let dir = if verification {
                s.root.join("config-checks")
            } else {
                s.root.join("runtime").join(&p.id)
            };
            let operation = async {
                if verification {
                    s.verify_config(&p.config_toml, &exe).await.unwrap();
                } else {
                    s.start(&p, &exe).await.unwrap();
                }
            };
            tokio::select! {
                _ = operation => panic!("verifier unexpectedly exited"),
                ready = timeout(Duration::from_secs(5), async {
                    while !dir.join("verifier-ready").is_file() {
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                }) => ready.unwrap()
            }
            std::fs::remove_file(dir.join("verifier-ready")).unwrap();
            assert_eq!(std::fs::read_dir(dir).unwrap().count(), 0);
        }
        assert_eq!(s.statuses().await[0].state, "stopped");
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
    #[tokio::test]
    #[ignore = "requires locally verified official FRP client and server binaries"]
    async fn real_retry_reconnect_and_auth_fail_closed() -> Result<()> {
        use tokio::{
            io::{AsyncReadExt, AsyncWriteExt},
            net::{TcpListener, TcpStream},
        };
        async fn check_admin_auth(s: &Supervisor, id: &str) -> Result<()> {
            use base64::Engine;
            let (url, user, password) = s
                .client_admin(id)
                .await
                .context("private admin is not available")?;
            let address = url
                .strip_prefix("http://")
                .context("unexpected admin scheme")?;
            let credentials =
                base64::engine::general_purpose::STANDARD.encode(format!("{user}:{password}"));
            let mut conn = TcpStream::connect(address).await?;
            let request = format!(
                "GET /api/status HTTP/1.1\r\nHost: localhost\r\nAuthorization: Basic {credentials}\r\nConnection: close\r\n\r\n"
            );
            conn.write_all(request.as_bytes()).await?;
            let mut response = String::new();
            timeout(Duration::from_secs(5), conn.read_to_string(&mut response)).await??;
            if !response.starts_with("HTTP/1.1 200") {
                bail!("authenticated FRP admin did not return status while reconnecting");
            }
            Ok(())
        }
        async fn wait_for(
            s: &Supervisor,
            id: &str,
            condition: impl Fn(&RuntimeStatus) -> bool,
        ) -> Result<RuntimeStatus> {
            timeout(Duration::from_secs(25), async {
                loop {
                    if let Some(r) = s.statuses().await.into_iter().find(|r| r.profile_id == id) {
                        if condition(&r) {
                            return r;
                        }
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            })
            .await
            .context("FRP connection transition timed out")
        }
        async fn start_server(
            frps: &Path,
            dir: &Path,
            config: &Path,
        ) -> Result<(Child, ProcessGuard)> {
            let child = command(frps, dir)
                .arg("-c")
                .arg(config)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()?;
            let guard = attach_process_guard(&child)?;
            tokio::time::sleep(Duration::from_millis(300)).await;
            Ok((child, guard))
        }
        let frpc = PathBuf::from(std::env::var("FRP_TEST_CLIENT")?);
        let frps = PathBuf::from(std::env::var("FRP_TEST_SERVER")?);
        let d = tempfile::tempdir()?;
        let reserve = TcpListener::bind(("127.0.0.1", 0)).await?;
        let port = reserve.local_addr()?.port();
        let token = Uuid::new_v4().to_string();
        let config = d.path().join("server.toml");
        std::fs::write(
            &config,
            format!(
                "bindAddr='127.0.0.1'\nbindPort={port}\nproxyBindAddr='127.0.0.1'\ndetailedErrorsToClient=true\nauth.token='{token}'\n"
            ),
        )?;
        drop(reserve);
        let s = Supervisor::new(d.path().join("manager"));
        let mut p = Profile {
            id: Uuid::new_v4().to_string(),
            name: "recovery".into(),
            enabled: true,
            auto_start: false,
            version: "latest".into(),
            config_toml: format!(
                "serverAddr='127.0.0.1'\nserverPort={port}\nauth.token='{token}'\nloginFailExit=false\n"
            ),
        };
        let pid = s.start(&p, &frpc).await?.pid;
        let waiting = wait_for(&s, &p.id, |r| {
            r.connection_state == "reconnecting" && r.admin_ready
        })
        .await?;
        assert_eq!(waiting.pid, pid);
        assert!(waiting.last_connection_error.is_some());
        check_admin_auth(&s, &p.id).await?;
        let (mut server, guard) = start_server(&frps, d.path(), &config).await?;
        let first = wait_for(&s, &p.id, |r| r.process_ready).await?;
        assert_eq!(first.pid, pid);
        assert!(first.connect_attempts >= 2);
        server.kill().await?;
        drop(guard);
        let disconnected = wait_for(&s, &p.id, |r| {
            !r.process_ready && r.last_disconnected_at.is_some()
        })
        .await?;
        assert_eq!(disconnected.pid, pid);
        check_admin_auth(&s, &p.id).await?;
        let (mut server, _guard) = start_server(&frps, d.path(), &config).await?;
        let second = wait_for(&s, &p.id, |r| {
            r.process_ready && r.last_connected_at > first.last_connected_at
        })
        .await?;
        assert_eq!(second.pid, pid);
        assert!(second.connect_attempts > first.connect_attempts);
        assert!(second.last_disconnected_at.is_some());
        s.stop(&p.id).await?;
        p.config_toml = p.config_toml.replace(&token, "incorrect-token");
        s.start(&p, &frpc).await?;
        let failed = wait_for(&s, &p.id, |r| r.state == "error" && r.pid.is_none()).await?;
        assert_eq!(failed.connection_state, "failed");
        assert!(
            failed
                .last_error
                .as_deref()
                .unwrap_or("")
                .contains("authentication rejected")
        );
        assert!(failed.connect_attempts <= 2);
        assert!(
            s.logs(&p.id)
                .await
                .iter()
                .all(|l| !l.message.contains(&token) && !l.message.contains("incorrect-token"))
        );
        server.kill().await?;
        // Default first-login failure must exit instead of hidden manager retries.
        p.config_toml = p
            .config_toml
            .replace("loginFailExit=false", "loginFailExit=true");
        s.start(&p, &frpc).await?;
        let failed = wait_for(&s, &p.id, |r| r.state == "error" && r.pid.is_none()).await?;
        assert_eq!(failed.connect_attempts, 1);
        assert!(failed.login_fail_exit);
        Ok(())
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn crash_recovery_refuses_tampered_runtime_or_executable() {
        use std::os::unix::fs::PermissionsExt;
        for modify_binary in [false, true] {
            let d = tempfile::tempdir().unwrap();
            let bin = d.path().join("bin");
            store::private_dir(&bin).unwrap();
            let exe = bin.join("fixture-frpc");
            std::fs::write(&exe,"#!/bin/sh\nif [ \"$1\" = verify ]; then exit 0; fi\nprintf '[client/service.go:123] login to server success, get run id [fixture]\\n'\nexec sleep 60\n").unwrap();
            std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o700)).unwrap();
            let root = d.path().join("manager");
            let s = Supervisor::new(root.clone());
            let p = Profile {
                id: Uuid::new_v4().to_string(),
                name: "fixture".into(),
                enabled: true,
                auto_start: false,
                version: "latest".into(),
                config_toml: "serverAddr='localhost'".into(),
            };
            let pid = s.start(&p, &exe).await.unwrap().pid.unwrap();
            timeout(Duration::from_secs(3), async {
                loop {
                    if s.statuses().await[0].process_ready {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap();
            // Signal only the child created/owned by this test fixture.
            assert_eq!(unsafe { libc::kill(pid as i32, libc::SIGKILL) }, 0);
            timeout(Duration::from_secs(3), async {
                loop {
                    if s.statuses().await[0].state == "restarting" {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap();
            if modify_binary {
                std::fs::write(&exe, "#!/bin/sh\nexit 0\n").unwrap();
            } else {
                let path = root.join("runtime").join(&p.id).join("frpc.toml");
                std::fs::write(&path, "serverAddr='different.test'").unwrap();
            }
            timeout(Duration::from_secs(4), async {
                loop {
                    let r = s.statuses().await.remove(0);
                    if r.state == "error" && r.pid.is_none() {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap();
            let status = s.statuses().await.remove(0);
            assert_eq!(status.crash_restarts, 0);
            assert!(status.last_error.unwrap().contains("integrity"));
            s.stop(&p.id).await.unwrap();
        }
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn lifecycle_uses_owned_child() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let exe = d.path().join("fixture-frpc");
        std::fs::write(&exe,"#!/bin/sh\nif [ \"$1\" = verify ]; then exit 0; fi\nprintf '[client/service.go:123] login to server success, get run id [mytoken]\\n'\nexec sleep 60\n").unwrap();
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
