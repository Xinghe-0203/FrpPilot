//! Diagnostics contain fixed event identifiers, timestamps and optional profile UUIDs.
//! No FRP output, credentials, arbitrary error messages, network addresses or paths
//! cross this boundary. A slow or full disk must never block a client reader.
use crate::{now, store};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    fs,
    io::Read,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    time::Duration,
};
use tokio::sync::oneshot;

const DAY: u64 = 86_400_000;
const DAYS: usize = 7;
const LIMIT: usize = 512;
const FILE_LIMIT: usize = 128 * 1024;
const PAGE: usize = 500;

macro_rules! catalog {
    ($($code:ident => ($level:literal, $text:literal)),* $(,)?) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
        #[serde(rename_all = "snake_case")]
        pub enum Code { $($code,)* }
        impl Code {
            pub fn detail(self) -> (&'static str, &'static str) {
                match self { $(Self::$code => ($level, $text),)* }
            }
        }
    }
}

catalog! {
    DesktopReady => ("info", "桌面管理服务已就绪。"),
    BootReady => ("info", "独立后台已就绪，开始检查随服务启动的连接。"),
    WebReady => ("info", "Web 管理服务已就绪。"),
    UncleanExit => ("warn", "上次运行没有记录完整的退出过程。请检查是否断电、进程异常退出或日志写入失败。"),
    Shutdown => ("info", "管理服务已结束运行，受管连接已停止。"),
    ShutdownFailed => ("error", "管理服务退出时出现异常。请检查进程和数据目录状态。"),
    StartupSkipped => ("info", "没有同时启用并勾选随服务启动的连接。"),
    StartupFailed => ("error", "自动启动任务异常结束。请检查对应连接并手动启动。"),
    AutoStart => ("info", "正在自动启动连接。"),
    ProfileUnavailable => ("error", "自动启动时无法读取或固定配置版本。请检查配置和数据目录权限。"),
    CoreUnavailable => ("error", "所需的 FRP 核心不可用。请在「FRP 版本」中检查完整性并安装对应版本。"),
    CoreInstallFailed => ("error", "FRP 核心安装失败。请检查网络、可用空间与版本完整性。"),
    CoreInstalled => ("info", "已安装并校验 FRP 核心。"),
    StartFailed => ("error", "客户端启动失败。请检查实时日志、配置和核心文件。"),
    Launched => ("info", "客户端进程已启动，等待登录 FRPS。"),
    Connected => ("info", "已登录 FRPS，代理注册和业务连通性需另行确认。"),
    Reconnected => ("info", "客户端已恢复与 FRPS 的连接。"),
    LoginFailed => ("warn", "连接 FRPS 失败。请核对服务器地址、端口和网络状态。"),
    AuthRejected => ("error", "FRPS 拒绝登录。请核对认证方式及凭据后手动启动。"),
    ControlRejected => ("error", "FRPS 拒绝控制连接，请核对认证信息及服务端日志后手动启动。"),
    CertificateRejected => ("error", "FRPS 证书验证失败，请核对证书和服务器地址后手动启动。"),
    PermissionDenied => ("error", "FRP 连接受到权限限制，请检查本机网络和访问策略后手动启动。"),
    IntegrityFailed => ("error", "无法确认核心或运行配置的完整性，已停止恢复。请检查安装文件和数据目录。"),
    CrashLimit => ("error", "客户端连续异常退出，已达到自动恢复上限。请检查日志和核心后手动启动。"),
    RetryLimit => ("error", "首次登录重试已达上限。请检查网络、认证和服务端日志后手动启动。"),
    Disconnected => ("warn", "与 FRPS 的控制连接已中断，等待恢复。"),
    NetworkRetry => ("warn", "网络暂时不可用，已安排退避重连。手动停止可取消。"),
    CrashRetry => ("warn", "客户端意外退出，正在等待重新启动。"),
    ProcessFailed => ("error", "客户端已异常停止。请检查实时日志和核心完整性后手动启动。"),
    CleanupFailed => ("warn", "未能确认运行文件已清理。请检查磁盘权限与文件占用。"),
    Stopped => ("info", "客户端已停止。"),
}

impl Code {
    // Only recognize manager-generated reasons. Never persist an arbitrary
    // client message, even if it resembles a known error.
    pub(crate) fn failure(reason: &str) -> Option<Self> {
        match reason {
            "FRP authentication rejected; correct credentials and start manually" => {
                Some(Self::AuthRejected)
            }
            "Initial FRP connection retry limit reached; review settings and start manually" => {
                Some(Self::RetryLimit)
            }
            "FRP crash recovery limit reached; review logs and start manually" => {
                Some(Self::CrashLimit)
            }
            s if s.starts_with("FRP recovery refused because verified executable") => {
                Some(Self::IntegrityFailed)
            }
            _ => [
                Self::CoreUnavailable,
                Self::ProfileUnavailable,
                Self::ControlRejected,
                Self::PermissionDenied,
                Self::CertificateRejected,
            ]
            .into_iter()
            .find(|code| code.detail().1 == reason),
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Event {
    timestamp: u64,
    code: Code,
    #[serde(skip_serializing_if = "Option::is_none")]
    profile_id: Option<String>,
}

impl Event {
    fn public(&self) -> serde_json::Value {
        let (level, message) = self.code.detail();
        serde_json::json!({"timestamp":self.timestamp,"level":level,"code":self.code,
            "message":message,"profile_id":self.profile_id})
    }
}

struct History {
    dir: PathBuf,
    buckets: [VecDeque<Event>; DAYS],
    dirty: [bool; DAYS],
    // Invalid or unsafe files are never silently replaced. An explicit
    // clear can remove malformed regular private files, never links.
    blocked: [bool; DAYS],
    last_day: u64,
    writable: bool,
}

fn read_bucket(path: &Path, slot: usize) -> Result<VecDeque<Event>> {
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(VecDeque::new()),
        other => {
            other?;
        }
    }
    store::check_private_file(path)?;
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(FILE_LIMIT as u64 + 1)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= FILE_LIMIT, "oversized diagnostic file");
    let rows: VecDeque<Event> = serde_json::from_slice(&bytes)?;
    ensure!(rows.len() <= LIMIT, "too many events");
    for row in &rows {
        if let Some(id) = &row.profile_id {
            store::validate_id(id)?;
        }
        ensure!(
            (row.timestamp / DAY) % DAYS as u64 == slot as u64,
            "wrong event bucket"
        );
    }
    Ok(rows)
}

impl History {
    fn path(&self, slot: usize) -> PathBuf {
        self.dir.join(format!("events-{slot}.json"))
    }
    fn load(dir: PathBuf, stamp: u64) -> Self {
        let mut h = Self {
            dir,
            buckets: Default::default(),
            dirty: [false; DAYS],
            blocked: [false; DAYS],
            last_day: stamp / DAY,
            writable: false,
        };
        if store::private_dir(&h.dir).is_ok() {
            h.writable = true;
            for slot in 0..DAYS {
                match read_bucket(&h.path(slot), slot) {
                    Ok(rows) => h.buckets[slot] = rows,
                    Err(_) => h.blocked[slot] = true,
                }
            }
        } else {
            // Don't overwrite unexamined history after a transient ACL error.
            h.blocked.fill(true);
        }
        h.expire(stamp);
        h
    }
    fn expire(&mut self, stamp: u64) {
        self.last_day = stamp / DAY;
        let earliest = self.last_day.saturating_sub((DAYS - 1) as u64);
        for (slot, rows) in self.buckets.iter_mut().enumerate() {
            let before = rows.len();
            rows.retain(|e| (earliest..=self.last_day).contains(&(e.timestamp / DAY)));
            self.dirty[slot] |= rows.len() != before;
        }
    }
    fn push(&mut self, event: Event) {
        let day = event.timestamp / DAY;
        if day != self.last_day {
            self.expire(event.timestamp);
        }
        let slot = (day % DAYS as u64) as usize;
        // Retain the beginning of an outage, not thousands of equivalent
        // retries. The runtime counter still includes every single attempt.
        if matches!(event.code, Code::NetworkRetry | Code::LoginFailed)
            && self.buckets[slot]
                .iter()
                .rev()
                .find(|e| e.profile_id == event.profile_id)
                .is_some_and(|e| e.code == event.code)
        {
            return;
        }
        if self.buckets[slot].len() >= LIMIT {
            self.buckets[slot].pop_front();
        }
        self.buckets[slot].push_back(event);
        self.dirty[slot] = true;
    }
    fn persist(&mut self, slot: usize) -> Result<()> {
        let path = self.path(slot);
        store::private_dir(&self.dir)?;
        if self.buckets[slot].is_empty() {
            match fs::symlink_metadata(&path) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
                other => {
                    other?;
                }
            }
            store::check_private_file(&path)?;
            fs::remove_file(&path)?;
        } else {
            let encoded = serde_json::to_vec(&self.buckets[slot])?;
            ensure!(encoded.len() <= FILE_LIMIT, "event budget exceeded");
            store::write_private_atomic(&path, &encoded)?;
        }
        Ok(())
    }
    fn flush(&mut self) {
        for slot in 0..DAYS {
            if self.dirty[slot] && !self.blocked[slot] && self.persist(slot).is_ok() {
                self.dirty[slot] = false;
            }
        }
        self.writable = !(self.dirty.contains(&true) || self.blocked.contains(&true));
    }
    fn clear(&mut self) -> bool {
        self.buckets = Default::default();
        self.dirty.fill(true);
        self.blocked.fill(false);
        self.flush();
        // A failed clear must not later overwrite a file we couldn't trust.
        self.blocked = self.dirty;
        self.writable
    }
    fn ordered(&self) -> Vec<&Event> {
        let mut rows: Vec<_> = self.buckets.iter().flatten().collect();
        rows.sort_by_key(|e| e.timestamp);
        rows
    }
    fn last_run_unfinished(&self) -> bool {
        self.ordered()
            .into_iter()
            .rev()
            .find_map(|e| match e.code {
                Code::DesktopReady | Code::BootReady | Code::WebReady => Some(true),
                Code::Shutdown | Code::ShutdownFailed => Some(false),
                _ => None,
            })
            .unwrap_or(false)
    }
}

enum Command {
    Append(Code, Option<String>),
    Snapshot(oneshot::Sender<(bool, Vec<serde_json::Value>)>),
    Clear(oneshot::Sender<bool>),
    Close(Code, oneshot::Sender<()>),
}

#[derive(Clone, Default)]
pub struct Journal {
    tx: Option<mpsc::SyncSender<Command>>,
    dropped: Arc<AtomicU64>,
}

fn worker(dir: PathBuf, rx: mpsc::Receiver<Command>) {
    let mut h = History::load(dir, now());
    // Rotation or a user clearing the event list can evict the last Ready.
    // Keep a separate, content-free liveness marker under the instance lock.
    let marker = h.dir.join("active-run");
    let previous = store::private_dir(&h.dir).is_ok() && store::check_private_file(&marker).is_ok();
    let marked = store::write_private_atomic(&marker, b"").is_ok();
    let interrupted = previous || h.last_run_unfinished();
    if interrupted {
        h.push(Event {
            timestamp: now(),
            code: Code::UncleanExit,
            profile_id: None,
        });
    }
    h.flush();
    // Debounce bursts, but use an absolute deadline so nonstop events cannot
    // starve writes. Rotation also occurs while a long-running daemon is idle.
    let mut deadline = None;
    loop {
        let delay = deadline
            .map(|d: std::time::Instant| d.saturating_duration_since(std::time::Instant::now()))
            .unwrap_or(Duration::from_secs(3600));
        let cmd = if delay.is_zero() {
            Err(mpsc::RecvTimeoutError::Timeout)
        } else {
            rx.recv_timeout(delay)
        };
        match cmd {
            Ok(Command::Append(code, profile_id)) => {
                h.push(Event {
                    timestamp: now(),
                    code,
                    profile_id,
                });
                deadline
                    .get_or_insert_with(|| std::time::Instant::now() + Duration::from_millis(250));
                continue;
            }
            Ok(Command::Clear(reply)) => {
                if !reply.is_closed() {
                    let _ = reply.send(h.clear());
                }
                continue;
            }
            Ok(Command::Snapshot(reply)) => {
                if reply.is_closed() {
                    continue;
                }
                let now = now();
                if h.last_day != now / DAY {
                    h.expire(now);
                    h.flush();
                }
                let rows = h.ordered();
                let view = rows[rows.len().saturating_sub(PAGE)..]
                    .iter()
                    .map(|e| e.public())
                    .collect();
                let _ = reply.send((h.writable && marked, view));
                continue;
            }
            Ok(Command::Close(code, reply)) => {
                h.push(Event {
                    timestamp: now(),
                    code,
                    profile_id: None,
                });
                h.flush();
                if marked
                    && store::check_private_file(&marker).is_ok()
                    && fs::remove_file(&marker).is_err()
                {
                    tracing::warn!("unable to remove diagnostic run marker");
                }
                if !h.writable {
                    tracing::warn!("diagnostic journal closed with incomplete history");
                }
                let _ = reply.send(());
                return;
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                h.flush();
                return;
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                h.expire(now());
                h.flush();
                deadline = None;
            }
        }
    }
}

impl Journal {
    pub fn open(dir: PathBuf) -> Self {
        let (tx, rx) = mpsc::sync_channel(1024);
        let spawned = std::thread::Builder::new()
            .name("pilot-journal".to_owned())
            .spawn(move || worker(dir, rx));
        if spawned.is_err() {
            tracing::warn!("diagnostic worker unavailable");
        }
        Self {
            tx: spawned.ok().map(|_| tx),
            ..Default::default()
        }
    }

    pub fn record(&self, code: Code, id: Option<&str>) {
        let Some(tx) = &self.tx else {
            return;
        };
        let profile_id = id
            .filter(|s| store::validate_id(s).is_ok())
            .map(str::to_owned);
        if tx.try_send(Command::Append(code, profile_id)).is_err() {
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub async fn snapshot(&self) -> serde_json::Value {
        let (reply, rx) = oneshot::channel();
        let mut health = false;
        let mut events = Vec::new();
        if self
            .tx
            .as_ref()
            .is_some_and(|tx| tx.try_send(Command::Snapshot(reply)).is_ok())
        {
            if let Ok(Ok(data)) = tokio::time::timeout(Duration::from_secs(2), rx).await {
                (health, events) = data;
            }
        }
        serde_json::json!({"enabled":self.tx.is_some(),"healthy":health,
            "dropped":self.dropped.load(Ordering::Relaxed),"retention_days":DAYS,
            "max_bytes":DAYS*FILE_LIMIT,"daily_limit":LIMIT,"events":events})
    }
    pub async fn clear(&self) -> bool {
        let (reply, rx) = oneshot::channel();
        self.tx
            .as_ref()
            .is_some_and(|tx| tx.try_send(Command::Clear(reply)).is_ok())
            && matches!(
                tokio::time::timeout(Duration::from_secs(4), rx).await,
                Ok(Ok(true))
            )
    }
    /// False means the worker may still be writing. Retain the process lock
    /// until OS exit in that case, even after the forwarding cleanup finished.
    pub async fn close(&self, success: bool) -> bool {
        let Some(tx) = &self.tx else {
            return true;
        };
        let code = if success {
            Code::Shutdown
        } else {
            Code::ShutdownFailed
        };
        let (reply, rx) = oneshot::channel();
        let mut command = Command::Close(code, reply);
        let drain = async {
            loop {
                match tx.try_send(command) {
                    Ok(()) => break,
                    Err(mpsc::TrySendError::Disconnected(_)) => return,
                    Err(mpsc::TrySendError::Full(c)) => {
                        command = c;
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                }
            }
            let _ = rx.await;
        };
        if tokio::time::timeout(Duration::from_secs(3), drain)
            .await
            .is_err()
        {
            tracing::warn!("diagnostic flush deadline exceeded");
            return false;
        }
        true
    }
}

use crate::{ApiError, ApiResult, App, guard};
use axum::{
    Json,
    extract::State,
    http::{HeaderMap, StatusCode},
};
use serde_json::{Value, json};

fn check(level: &str, code: &str, message: &str, profile_id: Option<&str>) -> Value {
    json!({"level":level,"code":code,"message":message,"profile_id":profile_id})
}

/// Read only cached runtime and profile state. Diagnosing a failed connection
/// must never dial a target, reconfigure it, or scan the full core cache.
pub(crate) async fn report(State(a): State<App>, headers: HeaderMap) -> ApiResult<Json<Value>> {
    guard(&a, &headers, false)?;
    let mut report = a.supervisor.journal.snapshot().await;
    let profiles = a.store.list_summaries().await;
    let runtimes = a.supervisor.statuses().await;
    let mut checks = vec![];
    if a.desktop_boot.is_some() {
        checks.push(check(
            "info",
            "background",
            "当前管理服务由独立后台运行。此状态不能证明设备在无人登录时已完成转发。",
            None,
        ));
    } else if matches!(a.update_mode, crate::app_updates::UpdateMode::Desktop) {
        checks.push(check(
            "info",
            "desktop",
            "当前使用桌面管理服务。可在启动设置核对系统登记和登录前任务结果。",
            None,
        ));
    } else {
        checks.push(check(
            "info",
            "web",
            "管理服务正在运行。请通过系统服务管理器核对开机启动方式。",
            None,
        ));
    }
    if report["healthy"] != true {
        checks.push(check(
            "error",
            "journal",
            "历史日志读写异常。请检查数据目录权限、剩余空间和诊断文件。连接将继续运行。",
            None,
        ));
    }
    if report["dropped"].as_u64().unwrap_or(0) > 0 {
        checks.push(check(
            "warn",
            "backpressure",
            "诊断写入队列繁忙，部分事件未记录。请检查磁盘和异常重试频率。",
            None,
        ));
    }
    let auto = profiles
        .iter()
        .filter(|p| p.enabled && p.auto_start)
        .count();
    if auto == 0 {
        checks.push(check(
            "info",
            "no_auto_start",
            "没有配置会随服务恢复。需要自动连接时，请启用配置并勾选随服务启动。",
            None,
        ));
    }
    let download = a.download.borrow().state.clone();
    if download == "error" {
        checks.push(check(
            "error",
            "core_install",
            "最近一次核心安装失败。请在「FRP 版本」检查并重试。",
            None,
        ));
    }
    let mut ready = 0;
    for profile in &profiles {
        let id = Some(profile.id.as_str());
        if !profile.enabled {
            if profile.auto_start {
                checks.push(check(
                    "warn",
                    "disabled",
                    "已勾选随服务启动，但配置被禁用。如需恢复，请先启用配置。",
                    id,
                ));
            }
            continue;
        }
        let runtime = runtimes
            .binary_search_by(|r| r.profile_id.cmp(&profile.id))
            .ok()
            .map(|i| &runtimes[i]);
        let Some(r) = runtime.filter(|r| r.state != "stopped") else {
            if profile.auto_start {
                if download == "downloading" {
                    checks.push(check(
                        "info",
                        "installing",
                        "正在安装核心，请稍后刷新连接状态。",
                        id,
                    ));
                } else {
                    checks.push(check("info","not_running","配置允许随服务启动，目前未运行。若已手动停止则无需处理，否则请检查启动记录或手动启动。",id));
                }
            }
            continue;
        };
        if r.state == "error" || r.connection_state == "failed" {
            let hint = r
                .last_error
                .as_deref()
                .and_then(Code::failure)
                .map(|c| c.detail().1)
                .unwrap_or(
                    "连接已失败。请核对最近事件和实时日志，检查配置、认证和核心版本后手动启动。",
                );
            checks.push(check("error", "connection_failed", hint, id));
        } else if r.state == "restarting" || r.connection_state == "reconnecting" {
            checks.push(check(
                "warn",
                "recovering",
                "正在恢复连接。请检查服务器和网络，手动停止可取消重试。",
                id,
            ));
        } else if r.process_ready {
            ready += 1;
        } else if r.state == "running" || r.state == "starting" {
            checks.push(check(
                "info",
                "connecting",
                "正在等待 FRPS 登录确认。长时间未就绪时请检查网络和登录日志。",
                id,
            ));
        }
    }
    checks.push(check(
        "info",
        "connection_summary",
        &format!(
            "随服务启动 {auto} 个，当前已登录 FRPS {ready} 个。实际业务可达性需通过映射服务确认。"
        ),
        None,
    ));
    report["checks"] = Value::Array(checks);
    guard(&a, &headers, false)?;
    Ok(Json(report))
}

pub(crate) async fn clear(State(a): State<App>, headers: HeaderMap) -> ApiResult<Json<Value>> {
    guard(&a, &headers, true)?;
    if !a.supervisor.journal.clear().await {
        return Err(ApiError(
            StatusCode::SERVICE_UNAVAILABLE,
            "未能确认全部诊断文件已清除，请检查数据目录权限和剩余空间后重试。".into(),
        ));
    }
    Ok(Json(json!({"ok":true})))
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    #[test]
    fn daily_quota_expiry_coalescing_and_incomplete_exit() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("events");
        let start = DAY * 14;
        let id = Uuid::new_v4().to_string();
        let mut h = History::load(dir.clone(), start);
        for i in 0..(LIMIT + 40) {
            h.push(Event {
                timestamp: start + i as u64,
                code: Code::Connected,
                profile_id: Some(id.clone()),
            });
        }
        assert_eq!(h.ordered().len(), LIMIT);
        assert_eq!(h.ordered()[0].timestamp, start + 40);
        for n in 0..30 {
            h.push(Event {
                timestamp: start + DAY + n,
                code: Code::NetworkRetry,
                profile_id: Some(id.clone()),
            });
        }
        h.push(Event {
            timestamp: start + DAY + 32,
            code: Code::DesktopReady,
            profile_id: None,
        });
        assert_eq!(h.ordered().len(), LIMIT + 2);
        h.flush();
        assert!(h.writable);
        let h = History::load(dir.clone(), start + DAY);
        assert!(h.last_run_unfinished());
        let mut h = History::load(dir.clone(), start + 7 * DAY);
        assert_eq!(h.ordered().len(), 2);
        h.flush();
        assert!(!h.path(0).exists());
        assert!(h.path(1).exists());
        assert!(h.clear());
        assert!(History::load(dir, start + 7 * DAY).ordered().is_empty());
    }

    #[tokio::test]
    async fn journal_restart_clear_order_and_private_fields() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("journal");
        let journal = Journal::open(dir.clone());
        let id = Uuid::new_v4().to_string();
        journal.record(Code::BootReady, None);
        journal.record(Code::LoginFailed, Some("token-not-a-uuid"));
        journal.record(Code::NetworkRetry, Some(&id));
        journal.close(true).await;
        let data = fs::read_dir(&dir)
            .unwrap()
            .map(|entry| {
                let path = entry.unwrap().path();
                store::check_private_file(&path).unwrap();
                fs::read_to_string(path).unwrap()
            })
            .collect::<String>();
        assert!(data.contains("network_retry") && data.contains(&id));
        assert!(!data.contains("token-not-a-uuid") && !data.contains("message"));
        let j = Journal::open(dir.clone());
        let state = j.snapshot().await;
        assert_eq!(state["healthy"], true);
        assert_eq!(state["events"].as_array().unwrap().len(), 4);
        assert_eq!(state["events"][3]["code"], "shutdown");
        j.record(Code::Connected, Some(&id));
        assert!(j.clear().await);
        j.record(Code::Stopped, Some(&id));
        j.close(true).await;
        let j = Journal::open(dir);
        let state = j.snapshot().await;
        assert_eq!(state["events"].as_array().unwrap().len(), 2);
        assert_eq!(state["events"][0]["code"], "stopped");
        j.close(true).await;
    }

    #[tokio::test]
    async fn crash_after_clearing_or_rotating_events_retains_only_run_marker() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("journal");
        let (tx, rx) = mpsc::sync_channel(1);
        let path = dir.clone();
        let thread = std::thread::spawn(move || worker(path, rx));
        let j = Journal {
            tx: Some(tx),
            ..Default::default()
        };
        assert!(j.clear().await);
        drop(j);
        thread.join().unwrap();
        assert_eq!(fs::metadata(dir.join("active-run")).unwrap().len(), 0);
        let j = Journal::open(dir.clone());
        assert_eq!(j.snapshot().await["events"][0]["code"], "unclean_exit");
        assert!(j.close(true).await);
        assert!(!dir.join("active-run").exists());
    }

    #[tokio::test]
    async fn corrupt_private_bucket_never_exposes_untrusted_content() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("journal");
        let path = dir.join(format!("events-{}.json", (now() / DAY) % DAYS as u64));
        store::write_private_atomic(
            &path,
            br#"[{"code":"connected","profile_id":"secret","timestamp":9}]"#,
        )
        .unwrap();
        let j = Journal::open(dir);
        j.record(Code::Connected, None);
        let state = j.snapshot().await;
        assert_eq!(state["healthy"], false);
        assert_eq!(state["events"][0]["code"], "connected");
        assert!(!state.to_string().contains("secret"));
        assert!(j.clear().await);
        assert!(!path.exists());
        assert_eq!(j.snapshot().await["healthy"], true);
        j.close(true).await;
    }

    #[tokio::test]
    async fn unsafe_hard_link_is_not_written_or_removed() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("journal");
        store::private_dir(&dir).unwrap();
        let protected = dir.join("other");
        store::write_private_atomic(&protected, b"private-marker").unwrap();
        let path = dir.join("events-1.json");
        fs::hard_link(&protected, &path).unwrap();
        let j = Journal::open(dir);
        assert_eq!(j.snapshot().await["healthy"], false);
        assert!(!j.clear().await);
        j.close(true).await;
        assert_eq!(fs::read(&protected).unwrap(), b"private-marker");
        assert!(path.exists());
    }

    #[test]
    fn full_or_closed_queue_never_blocks_event_producers() {
        let (tx, rx) = mpsc::sync_channel(1);
        let j = Journal {
            tx: Some(tx),
            ..Default::default()
        };
        j.record(Code::BootReady, None);
        j.record(Code::Connected, None);
        drop(rx);
        j.record(Code::Stopped, None);
        assert_eq!(j.dropped.load(Ordering::Relaxed), 2);
    }
}
