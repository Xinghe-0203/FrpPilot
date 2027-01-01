mod app_updates;
mod auth;
mod backup;
#[cfg(feature = "bundled-frp")]
mod bundled_pin;
mod config;
mod desktop_boot;
mod diagnostics;
mod exports;
mod local_stats;
mod metrics;
mod store;
mod supervisor;
mod telemetry;
mod versions;
mod web;
use anyhow::{Context, Result, anyhow, bail};
use auth::Auth;
use axum::{
    Json, Router,
    extract::{Path as ApiPath, Query, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    response::{IntoResponse, Redirect, Response},
    routing::{delete, get, post},
};
use clap::Parser;
use diagnostics::{Code, Journal};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs,
    net::SocketAddr,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use store::{Profile, ProfileInput, Store, check_private_file, private_dir, write_private_atomic};
use supervisor::{RuntimeStatus, Supervisor};
use tokio::sync::{Mutex, RwLock, watch};
use tower_http::set_header::SetResponseHeaderLayer;
use versions::VersionManager;

#[derive(Parser, Debug)]
#[command(name = "frp-pilot", version, about = "Native FRP management service")]
struct Args {
    #[arg(long, env = "FRP_PILOT_BIND", default_value = "127.0.0.1:8877")]
    bind: SocketAddr,
    #[arg(long, env = "FRP_PILOT_DATA_DIR")]
    data_dir: Option<PathBuf>,
    #[arg(long, env = "FRP_PILOT_UNIX_SOCKET")]
    unix_socket: Option<PathBuf>,
    #[arg(long)]
    allow_remote: bool,
    #[arg(long, conflicts_with = "desktop_background")]
    desktop: bool,
    /// Same-user managed background mode; no stdin dependency. Windows boot
    /// integration is registered separately by the desktop launcher.
    #[arg(long, conflicts_with = "desktop")]
    desktop_background: bool,
    /// A restricted re-launch must never become a new launcher.
    #[cfg(windows)]
    #[arg(long, requires = "desktop_background", hide = true)]
    desktop_background_child: bool,
    #[arg(long, default_value = "/", env = "FRP_PILOT_COOKIE_PATH")]
    cookie_path: String,
    #[arg(long, env = "FRP_PILOT_SECURE_COOKIE")]
    secure_cookie: bool,
    /// Disable first-launch automatic core installation (including bundled core).
    #[arg(long)]
    no_auto_download: bool,
}
#[derive(Clone, Serialize)]
struct DownloadState {
    state: String,
    message: Option<String>,
}
#[derive(Clone)]
struct App {
    auth: Auth,
    desktop_boot: Option<desktop_boot::DesktopBoot>,
    store: Store,
    supervisor: Supervisor,
    local_stats: local_stats::Monitor,
    telemetry: telemetry::TelemetryManager,
    versions: VersionManager,
    root: PathBuf,
    update_mode: app_updates::UpdateMode,
    updates: app_updates::UpdateDownloads,
    exports: exports::ExportDownloads,
    shutdown: watch::Sender<bool>,
    mutation: Arc<RwLock<()>>,
    profile_ops: Arc<Mutex<std::collections::HashMap<String, std::sync::Weak<Mutex<()>>>>>,
    lifecycle_slots: Arc<tokio::sync::Semaphore>,
    download: watch::Sender<DownloadState>,
    metrics: Arc<RwLock<Option<metrics::MetricsConfig>>>,
    metrics_cache: Arc<Mutex<Option<(Instant, Value)>>>,
}
#[derive(Debug)]
struct ApiError(StatusCode, String);
type ApiResult<T> = std::result::Result<T, ApiError>;
impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(json!({"error":self.1}))).into_response()
    }
}
impl From<anyhow::Error> for ApiError {
    fn from(e: anyhow::Error) -> Self {
        Self(StatusCode::BAD_REQUEST, e.to_string())
    }
}
fn guard(app: &App, h: &HeaderMap, mutating: bool) -> ApiResult<()> {
    if *app.shutdown.borrow() {
        return Err(ApiError(
            StatusCode::SERVICE_UNAVAILABLE,
            "Service is shutting down".into(),
        ));
    }
    app.auth.authorize(h, mutating).map_err(|e| {
        ApiError(
            if !app.auth.view(h).authenticated {
                StatusCode::UNAUTHORIZED
            } else {
                StatusCode::FORBIDDEN
            },
            e.to_string(),
        )
    })
}
async fn cancelled(tx: &watch::Sender<bool>) {
    let mut rx = tx.subscribe();
    if !*rx.borrow() {
        let _ = rx.wait_for(|v| *v).await;
    }
}
fn ensure_running(a: &App) -> Result<()> {
    if *a.shutdown.borrow() {
        bail!("Service is shutting down")
    }
    Ok(())
}
fn response(v: impl Serialize) -> ApiResult<Json<Value>> {
    Ok(Json(serde_json::to_value(v).map_err(|e| {
        ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
    })?))
}
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(u64::MAX as u128) as u64
}
#[derive(Deserialize)]
struct Login {
    password: String,
}
#[derive(Deserialize)]
struct ChangePassword {
    old_password: String,
    new_password: String,
}
#[derive(Deserialize)]
struct Bootstrap {
    token: String,
}
#[derive(Deserialize)]
struct Install {
    version: String,
}
async fn health(State(a): State<App>) -> Json<Value> {
    let mode = match a.update_mode {
        app_updates::UpdateMode::Desktop => "desktop",
        app_updates::UpdateMode::Web => "web",
        app_updates::UpdateMode::Nas => "nas",
    };
    Json(
        json!({"version":env!("CARGO_PKG_VERSION"),"platform":std::env::consts::OS,"arch":std::env::consts::ARCH,"setup_required":false,"mode":mode,"bundled_core":a.versions.bundled_release()}),
    )
}
async fn session(State(app): State<App>, h: HeaderMap) -> Json<auth::SessionView> {
    Json(app.auth.view(&h))
}
async fn login(
    State(app): State<App>,
    h: HeaderMap,
    Json(input): Json<Login>,
) -> ApiResult<Response> {
    let (c, s) = app
        .auth
        .login(&h, input.password)
        .await
        .map_err(|e| ApiError(StatusCode::UNAUTHORIZED, e.to_string()))?;
    Ok(([(header::SET_COOKIE, c)], Json(s)).into_response())
}
async fn logout(State(app): State<App>, h: HeaderMap) -> ApiResult<Response> {
    let c = app
        .auth
        .logout(&h)
        .map_err(|e| ApiError(StatusCode::FORBIDDEN, e.to_string()))?;
    Ok(([(header::SET_COOKIE, c)], Json(json!({"ok":true}))).into_response())
}
async fn password(
    State(app): State<App>,
    h: HeaderMap,
    Json(input): Json<ChangePassword>,
) -> ApiResult<Json<Value>> {
    app.auth
        .change(&h, input.old_password, input.new_password)
        .await?;
    response(json!({"ok":true}))
}
async fn bootstrap(
    State(app): State<App>,
    axum::extract::Query(q): axum::extract::Query<Bootstrap>,
) -> ApiResult<Response> {
    let c = app
        .auth
        .bootstrap(&q.token)
        .map_err(|e| ApiError(StatusCode::FORBIDDEN, e.to_string()))?;
    Ok(([(header::SET_COOKIE, c)], Redirect::to("./")).into_response())
}
async fn desktop_probe(
    State(a): State<App>,
    h: HeaderMap,
    Json(req): Json<desktop_boot::ChallengeRequest>,
) -> ApiResult<Json<Value>> {
    let control = a
        .desktop_boot
        .as_ref()
        .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "Unknown API endpoint".into()))?;
    if *a.shutdown.borrow() {
        return Err(ApiError(
            StatusCode::SERVICE_UNAVAILABLE,
            "Service is shutting down".into(),
        ));
    }
    auth::same_origin(&h).map_err(|_| {
        ApiError(
            StatusCode::FORBIDDEN,
            "Desktop control authentication refused".into(),
        )
    })?;
    let proof = control.probe(req).map_err(|_| {
        ApiError(
            StatusCode::FORBIDDEN,
            "Desktop control authentication refused".into(),
        )
    })?;
    response(proof)
}
async fn desktop_challenge(
    State(a): State<App>,
    h: HeaderMap,
    Json(req): Json<desktop_boot::ChallengeRequest>,
) -> ApiResult<Json<Value>> {
    let control = a
        .desktop_boot
        .as_ref()
        .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "Unknown API endpoint".into()))?;
    if *a.shutdown.borrow() {
        return Err(ApiError(
            StatusCode::SERVICE_UNAVAILABLE,
            "Service is shutting down".into(),
        ));
    }
    auth::same_origin(&h).map_err(|_| {
        ApiError(
            StatusCode::FORBIDDEN,
            "Desktop control authentication refused".into(),
        )
    })?;
    let challenge = control.challenge(req).map_err(|_| {
        ApiError(
            StatusCode::FORBIDDEN,
            "Desktop control authentication refused".into(),
        )
    })?;
    response(challenge)
}
async fn desktop_control(
    State(a): State<App>,
    h: HeaderMap,
    Json(req): Json<desktop_boot::ControlRequest>,
) -> ApiResult<Json<Value>> {
    let control = a
        .desktop_boot
        .as_ref()
        .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "Unknown API endpoint".into()))?;
    if *a.shutdown.borrow() {
        return Err(ApiError(
            StatusCode::SERVICE_UNAVAILABLE,
            "Service is shutting down".into(),
        ));
    }
    auth::same_origin(&h).map_err(|_| {
        ApiError(
            StatusCode::FORBIDDEN,
            "Desktop control authentication refused".into(),
        )
    })?;
    let (proof, stop) = control.control(req, &a.auth).map_err(|_| {
        ApiError(
            StatusCode::FORBIDDEN,
            "Desktop control authentication refused".into(),
        )
    })?;
    if stop {
        a.shutdown.send_replace(true);
    }
    response(proof)
}
// A validator only saves serialization after the normal session check. The
// response remains no-store and clients without validators still get full JSON.
fn poll_revision(headers: &HeaderMap) -> Option<uuid::Uuid> {
    let tag = headers.get(header::IF_NONE_MATCH)?.to_str().ok()?;
    let inner = tag.strip_prefix('"')?.strip_suffix('"')?;
    uuid::Uuid::parse_str(inner)
        .ok()
        .filter(|id| id.to_string() == inner)
}
fn poll_reply<T: Serialize>(tag: uuid::Uuid, data: Option<T>) -> Response {
    let mut response = match data {
        Some(rows) => Json(rows).into_response(),
        None => StatusCode::NOT_MODIFIED.into_response(),
    };
    if let Ok(value) = HeaderValue::from_str(&format!("\"{tag}\"")) {
        response.headers_mut().insert(header::ETAG, value);
    }
    response
}
async fn list_profiles(State(a): State<App>, h: HeaderMap) -> ApiResult<Response> {
    guard(&a, &h, false)?;
    let profiles = a.store.snapshot();
    let rows = (poll_revision(&h) != Some(profiles.revision))
        .then(|| profiles.summaries.values().collect::<Vec<_>>());
    Ok(poll_reply(profiles.revision, rows))
}
fn profile_view(p: &Profile) -> ApiResult<Value> {
    let mut value = serde_json::to_value(p).map_err(|_| {
        ApiError(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Unable to serialize profile".into(),
        )
    })?;
    value
        .as_object_mut()
        .unwrap()
        .insert("revision".into(), json!(p.revision()));
    Ok(value)
}
fn expected_revision(headers: &HeaderMap) -> ApiResult<String> {
    let values = headers.get_all(header::IF_MATCH);
    let mut it = values.iter();
    let value = it
        .next()
        .and_then(|h| h.to_str().ok())
        .and_then(|v| v.strip_prefix('"'))
        .and_then(|v| v.strip_suffix('"'));
    match value{
        Some(v) if it.next().is_none()&&v.len()==64&&v.bytes().all(|b|b.is_ascii_digit()||(b'a'..=b'f').contains(&b))=>Ok(v.into()),
        _=>Err(ApiError(StatusCode::PRECONDITION_REQUIRED,"A current profile revision (If-Match) is required; reopen the saved profile before editing".into()))
    }
}
fn check_revision(p: &Profile, expected: &str) -> ApiResult<()> {
    if p.revision() != expected {
        return Err(ApiError(StatusCode::CONFLICT,"This profile changed since you opened it. Refresh and review the saved configuration before applying your edits; nothing was stopped or overwritten.".into()));
    }
    Ok(())
}
async fn get_profile(
    State(a): State<App>,
    h: HeaderMap,
    ApiPath(id): ApiPath<String>,
) -> ApiResult<Json<Value>> {
    guard(&a, &h, false)?;
    response(profile_view(&a.store.get(&id).await?)?)
}
/// Await a manager-owned transaction without tying its lifetime to the HTTP
/// waiter. Once accepted, the structural mutation keeps its exclusive gate
/// through the durable store write and post-commit runtime cleanup.
async fn owned_task<T, F>(future: F) -> ApiResult<T>
where
    T: Send + 'static,
    F: std::future::Future<Output = ApiResult<T>> + Send + 'static,
{
    tokio::spawn(future).await.map_err(|_| {
        ApiError(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Manager task failed".into(),
        )
    })?
}

async fn create_profile(
    State(a): State<App>,
    h: HeaderMap,
    Json(i): Json<ProfileInput>,
) -> ApiResult<Json<Value>> {
    guard(&a, &h, true)?;
    owned_task(async move {
        let _g = a.mutation.write().await;
        ensure_running(&a)?;
        response(profile_view(&a.store.create(i).await?)?)
    })
    .await
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProfileAutostart {
    auto_start: bool,
}

// This flag belongs to the manager, not the live frpc TOML. Update just the
// next-launch policy without requesting secrets or restarting a connection.
async fn set_profile_autostart(
    State(a): State<App>,
    h: HeaderMap,
    ApiPath(id): ApiPath<String>,
    Json(policy): Json<ProfileAutostart>,
) -> ApiResult<Json<Value>> {
    guard(&a, &h, true)?;
    let expected = expected_revision(&h)?;
    owned_task(async move {
        let _g = a.mutation.write().await;
        ensure_running(&a)?;
        let profile = a.store.get(&id).await?;
        check_revision(&profile, &expected)?;
        let mut input = profile.input();
        input.auto_start = policy.auto_start;
        let saved = a.store.update(&id, input).await?;
        response(json!({"auto_start":saved.auto_start,"revision":saved.revision()}))
    })
    .await
}

async fn update_profile(
    State(a): State<App>,
    h: HeaderMap,
    ApiPath(id): ApiPath<String>,
    Json(i): Json<ProfileInput>,
) -> ApiResult<Json<Value>> {
    guard(&a, &h, true)?;
    let expected = expected_revision(&h)?;
    owned_task(async move {
        let _g = a.mutation.write().await;
        ensure_running(&a)?;
        i.validate()?;
        let prior = a.store.get(&id).await?;
        check_revision(&prior, &expected)?;
        // Never change the on-disk config beneath an active instance. Disable may
        // stop it explicitly; other edits require a deliberate stop before saving.
        let live = a.supervisor.statuses().await.iter().any(|s| {
            s.profile_id == id
                && (s.pid.is_some()
                    || matches!(
                        s.state.as_str(),
                        "running" | "starting" | "stopping" | "restarting"
                    ))
        });
        if live {
            if !i.enabled {
                a.supervisor.stop(&id).await?;
            } else {
                return Err(ApiError(
                    StatusCode::CONFLICT,
                    "Stop the active profile before changing its configuration".into(),
                ));
            }
        }
        response(profile_view(&a.store.update(&id, i).await?)?)
    })
    .await
}
async fn delete_profile(
    State(a): State<App>,
    h: HeaderMap,
    ApiPath(id): ApiPath<String>,
) -> ApiResult<Json<Value>> {
    guard(&a, &h, true)?;
    let expected = expected_revision(&h)?;
    owned_task(async move {
        let _g = a.mutation.write().await;
        ensure_running(&a)?;
        let prior = a.store.get(&id).await?;
        check_revision(&prior, &expected)?;
        a.supervisor.stop(&id).await?;
        a.store.delete(&id).await?;
        a.supervisor.forget(&id).await?;
        let warning = a
            .telemetry
            .bind(&id, None)
            .await
            .err()
            .map(|_| "Profile deleted; remove stale telemetry binding in settings");
        response(json!({"ok":true,"warning":warning}))
    })
    .await
}
async fn clone_profile(
    State(a): State<App>,
    h: HeaderMap,
    ApiPath(id): ApiPath<String>,
) -> ApiResult<Json<Value>> {
    guard(&a, &h, true)?;
    owned_task(async move {
        let _g = a.mutation.write().await;
        ensure_running(&a)?;
        response(profile_view(&a.store.clone_profile(&id).await?)?)
    })
    .await
}
async fn pinned_profile(a: &App, id: &str) -> Result<Profile> {
    let p = a.store.get(id).await?;
    if !p.enabled {
        bail!("Enable this profile before starting it")
    }
    if p.version != "latest" {
        return Ok(p);
    }
    let version = a.versions.latest_installed_version().await?.version;
    a.store
        .update(
            id,
            ProfileInput {
                name: p.name,
                enabled: p.enabled,
                auto_start: p.auto_start,
                version,
                config_toml: p.config_toml,
            },
        )
        .await
}
#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum ProfileAction {
    Start,
    Stop,
    Restart,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BatchRequest {
    action: ProfileAction,
    ids: Vec<String>,
}
async fn profile_operation_lock(a: &App, id: &str) -> Arc<Mutex<()>> {
    let mut locks = a.profile_ops.lock().await;
    locks.retain(|_, v| v.strong_count() > 0);
    if let Some(lock) = locks.get(id).and_then(std::sync::Weak::upgrade) {
        return lock;
    }
    let lock = Arc::new(Mutex::new(()));
    locks.insert(id.into(), Arc::downgrade(&lock));
    lock
}
async fn run_profile_action(a: App, id: String, action: ProfileAction) -> Result<RuntimeStatus> {
    let _slot = a
        .lifecycle_slots
        .try_acquire()
        .map_err(|_| anyhow!("Lifecycle manager busy; retry this profile"))?;
    let _gate = tokio::select! {biased;_=cancelled(&a.shutdown)=>bail!("Service is shutting down"),g=a.mutation.read()=>g};
    ensure_running(&a)?;
    let _ = a.store.get(&id).await?;
    let lock = profile_operation_lock(&a, &id).await;
    let _profile = tokio::select! {biased;_=cancelled(&a.shutdown)=>bail!("Service is shutting down"),g=lock.lock()=>g};
    ensure_running(&a)?;
    match action {
        ProfileAction::Stop => a.supervisor.stop(&id).await,
        ProfileAction::Start | ProfileAction::Restart => {
            // Must not cancel pinned_profile mid durable store transaction:
            // retain both gates until commit returns, then observe shutdown.
            let p = pinned_profile(&a, &id).await?;
            ensure_running(&a)?;
            let exe = tokio::select! {biased;_=cancelled(&a.shutdown)=>bail!("Service is shutting down"),v=a.versions.executable(&p.version)=>v?};
            ensure_running(&a)?;
            tokio::select! {biased;_=cancelled(&a.shutdown)=>bail!("Service is shutting down"),result=async{
                match action{
                    ProfileAction::Start=>a.supervisor.start(&p,&exe).await,
                    ProfileAction::Restart=>a.supervisor.restart(&p,&exe).await,
                    ProfileAction::Stop=>unreachable!()
                }
            }=>result}
        }
    }
}
async fn single_profile_action(
    a: App,
    h: HeaderMap,
    id: String,
    action: ProfileAction,
) -> ApiResult<Json<Value>> {
    guard(&a, &h, true)?;
    let result = tokio::spawn(run_profile_action(a, id, action))
        .await
        .map_err(|_| anyhow!("Lifecycle task failed"))??;
    response(result)
}
async fn start_profile(
    State(a): State<App>,
    h: HeaderMap,
    ApiPath(id): ApiPath<String>,
) -> ApiResult<Json<Value>> {
    single_profile_action(a, h, id, ProfileAction::Start).await
}
async fn stop_profile(
    State(a): State<App>,
    h: HeaderMap,
    ApiPath(id): ApiPath<String>,
) -> ApiResult<Json<Value>> {
    single_profile_action(a, h, id, ProfileAction::Stop).await
}
async fn restart_profile(
    State(a): State<App>,
    h: HeaderMap,
    ApiPath(id): ApiPath<String>,
) -> ApiResult<Json<Value>> {
    single_profile_action(a, h, id, ProfileAction::Restart).await
}
async fn batch_profiles(
    State(a): State<App>,
    h: HeaderMap,
    Json(req): Json<BatchRequest>,
) -> ApiResult<Json<Value>> {
    guard(&a, &h, true)?;
    if req.ids.is_empty() || req.ids.len() > 32 {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "Batch requires 1–32 profile IDs".into(),
        ));
    }
    let mut seen = std::collections::HashSet::new();
    for id in &req.ids {
        store::validate_id(id)?;
        if !seen.insert(id) {
            return Err(ApiError(
                StatusCode::BAD_REQUEST,
                "Duplicate profile ID in batch".into(),
            ));
        }
    }
    let mut jobs = Vec::with_capacity(req.ids.len());
    // Each owned task executes independently, with at most 32 per request.
    // Dropped HTTP waiters do not abort commands already handed to the manager.
    for id in req.ids {
        jobs.push((
            id.clone(),
            tokio::spawn(run_profile_action(a.clone(), id, req.action)),
        ));
    }
    let mut results = Vec::with_capacity(jobs.len());
    for (id, job) in jobs {
        results.push(match job.await {
            Ok(Ok(status)) => json!({"id":id,"ok":true,"status":status}),
            Ok(Err(e)) => json!({"id":id,"ok":false,"error":e.to_string()}),
            Err(_) => json!({"id":id,"ok":false,"error":"Lifecycle task failed"}),
        });
    }
    response(json!({"action":req.action,"results":results}))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProxyBatchRequest {
    names: Vec<String>,
    enabled: bool,
    restart: bool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProbeRequest {
    #[serde(default)]
    proxy_name: Option<String>,
}
async fn list_proxies(
    State(a): State<App>,
    h: HeaderMap,
    ApiPath(id): ApiPath<String>,
) -> ApiResult<Json<Value>> {
    guard(&a, &h, false)?;
    let p = a.store.get(&id).await?;
    response(json!({"proxies":config::proxy_summaries(&p.config_toml)?,"revision":p.revision()}))
}
async fn probe_profile(
    State(a): State<App>,
    h: HeaderMap,
    ApiPath(id): ApiPath<String>,
    Json(req): Json<ProbeRequest>,
) -> ApiResult<Json<Value>> {
    guard(&a, &h, true)?;
    static PROBE_SLOTS: std::sync::OnceLock<tokio::sync::Semaphore> = std::sync::OnceLock::new();
    let _slot = PROBE_SLOTS
        .get_or_init(|| tokio::sync::Semaphore::new(4))
        .try_acquire()
        .map_err(|_| {
            ApiError(
                StatusCode::TOO_MANY_REQUESTS,
                "Too many simultaneous reachability checks".into(),
            )
        })?;
    let p = a.store.get(&id).await?;
    let (host, port) = match config::probe_target(&p.config_toml, req.proxy_name.as_deref()) {
        Ok(v) => v,
        Err(e) => return response(json!({"ok":false,"latency_ms":null,"error":e.to_string()})),
    };
    let time = Instant::now();
    let result = tokio::select! {biased;_=cancelled(&a.shutdown)=>return Err(ApiError(StatusCode::SERVICE_UNAVAILABLE,"Service is shutting down".into())),v=tokio::time::timeout(Duration::from_secs(4),tokio::net::TcpStream::connect((host.as_str(),port)))=>v};
    response(match result {
        Ok(Ok(stream)) => {
            drop(stream);
            json!({"ok":true,"latency_ms":time.elapsed().as_millis() as u64,"error":null})
        }
        Ok(Err(_)) => json!({"ok":false,"latency_ms":null,"error":"TCP handshake failed"}),
        Err(_) => json!({"ok":false,"latency_ms":null,"error":"TCP handshake timed out"}),
    })
}
async fn batch_proxy_selection(
    State(a): State<App>,
    h: HeaderMap,
    ApiPath(id): ApiPath<String>,
    Json(req): Json<ProxyBatchRequest>,
) -> ApiResult<Json<Value>> {
    guard(&a, &h, true)?;
    let expected = expected_revision(&h)?;
    owned_task(async move{
        let _gate=a.mutation.write().await;
        ensure_running(&a)?;
        let mut p=a.store.get(&id).await?;
        check_revision(&p,&expected)?;
        let next=config::select_proxies(&p.config_toml,&req.names,req.enabled)?;
        if next == p.config_toml {
            let proxies = config::proxy_summaries(&next)?;
            return response(json!({"ok":true,"saved":true,"restarted":false,"proxies":proxies}));
        }
        let active=a.supervisor.statuses().await.iter().any(|s|s.profile_id==id&&(s.pid.is_some()||matches!(s.state.as_str(),"running"|"starting"|"stopping"|"restarting")));
        if active&&!req.restart{return Err(ApiError(StatusCode::CONFLICT,"Stop this profile or explicitly confirm restart to apply proxy selection".into()));}
        let executable=if active{
            let exe=a.versions.executable(&p.version).await?;
            a.supervisor.verify_config(&next,&exe).await?;
            a.supervisor.stop(&id).await?;
            Some(exe)
        }else{None};
        p.config_toml=next;
        p=match a.store.update(&id,ProfileInput{name:p.name,enabled:p.enabled,auto_start:p.auto_start,version:p.version,config_toml:p.config_toml}).await{
            Ok(p)=>p,
            Err(e) if active=>return response(json!({"ok":false,"saved":false,"restarted":false,"error":format!("Profile stopped; durable save failed. Previous configuration retained; start it manually: {e}")})),
            Err(e)=>return Err(e.into()),
        };
        let proxies=config::proxy_summaries(&p.config_toml)?;
        if let Some(exe)=executable{
            if *a.shutdown.borrow(){return response(json!({"ok":false,"saved":true,"restarted":false,"error":"Service is shutting down; configuration saved","proxies":proxies}));}
            return response(match a.supervisor.start(&p,&exe).await{
                Ok(status)=>json!({"ok":true,"saved":true,"restarted":true,"status":status,"proxies":proxies}),
                Err(e)=>json!({"ok":false,"saved":true,"restarted":false,"error":e.to_string(),"proxies":proxies})
            });
        }
        response(json!({"ok":true,"saved":true,"restarted":false,"proxies":proxies}))
    }).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ConfigApplyRequest {
    profile: ProfileInput,
    restart: bool,
}
async fn apply_config(
    State(a): State<App>,
    h: HeaderMap,
    ApiPath(id): ApiPath<String>,
    Json(req): Json<ConfigApplyRequest>,
) -> ApiResult<Json<Value>> {
    guard(&a, &h, true)?;
    let expected = expected_revision(&h)?;
    owned_task(async move{
        let _gate=a.mutation.write().await;
        ensure_running(&a)?;
        let old=a.store.get(&id).await?;
        check_revision(&old,&expected)?;
        let mut input=req.profile;
        input.validate()?;
        // No-op changes do not disrupt an active connection.
        if old.name==input.name.trim()&&old.enabled==input.enabled&&old.auto_start==input.auto_start&&old.version==input.version&&old.config_toml==input.config_toml{
            return response(json!({"ok":true,"saved":true,"restarted":false}));
        }
        let active=a.supervisor.statuses().await.iter().any(|s|s.profile_id==id&&(s.pid.is_some()||matches!(s.state.as_str(),"running"|"starting"|"stopping"|"restarting")));
        if active&&!req.restart{return Err(ApiError(StatusCode::CONFLICT,"Stop this profile or explicitly confirm restart to apply configuration".into()));}
        let exe=if active{
            if input.version=="latest"{
                input.version=a.versions.latest_installed_version().await?.version;
            }
            let exe=a.versions.executable(&input.version).await?;
            // Validate the proposed bytes before disconnecting any current
            // owned process; invalid/unsupported settings leave it untouched.
            a.supervisor.verify_config(&input.config_toml,&exe).await?;
            a.supervisor.stop(&id).await?;
            Some(exe)
        }else{None};
        let p=match a.store.update(&id,input).await{
            Ok(p)=>p,
            Err(e) if active=>return response(json!({"ok":false,"saved":false,"restarted":false,"error":format!("Profile stopped; durable save failed. Previous configuration retained; start it manually: {e}")})),
            Err(e)=>return Err(e.into()),
        };
        if let Some(exe)=exe.filter(|_|p.enabled){
            if *a.shutdown.borrow(){return response(json!({"ok":false,"saved":true,"restarted":false,"error":"Service is shutting down; configuration saved"}));}
            return response(match a.supervisor.start(&p,&exe).await{
                Ok(status)=>json!({"ok":true,"saved":true,"restarted":true,"status":status}),
                Err(e)=>json!({"ok":false,"saved":true,"restarted":false,"error":e.to_string()})
            });
        }
        // A stopped profile or deliberately disabled active profile stays stopped.
        response(json!({"ok":true,"saved":true,"restarted":false}))
    }).await
}
async fn client_status(
    State(a): State<App>,
    h: HeaderMap,
    ApiPath(id): ApiPath<String>,
) -> ApiResult<Json<Value>> {
    guard(&a, &h, false)?;
    let _ = a.store.get(&id).await?;
    if let Some((server_url, username, password)) = a.supervisor.client_admin(&id).await {
        let m = metrics::MetricsConfig {
            server_url,
            username: Some(username),
            password: Some(password),
        };
        match metrics::client_status(&m).await {
            Ok(v) => response(v),
            Err(e) => response(
                json!({"source":"frpc-admin","sampled_at":now(),"proxies":[],"warning":e.to_string()}),
            ),
        }
    } else {
        response(
            json!({"source":"unavailable","sampled_at":now(),"proxies":[],"warning":"The managed FRP admin listener is not ready"}),
        )
    }
}
async fn runtime(State(a): State<App>, h: HeaderMap) -> ApiResult<Response> {
    guard(&a, &h, false)?;
    let (tag, rows) = a
        .supervisor
        .runtime_view(&a.store.snapshot(), poll_revision(&h))
        .await;
    Ok(poll_reply(tag, rows))
}
async fn logs(
    State(a): State<App>,
    h: HeaderMap,
    ApiPath(id): ApiPath<String>,
) -> ApiResult<Response> {
    guard(&a, &h, false)?;
    store::validate_id(&id)?;
    if !a.store.snapshot().summaries.contains_key(&id) {
        return Err(anyhow!("profile not found").into());
    }
    let (tag, rows) = a.supervisor.log_view(&id, poll_revision(&h)).await;
    Ok(poll_reply(tag, rows))
}
async fn config_preview(
    State(a): State<App>,
    h: HeaderMap,
    ApiPath(id): ApiPath<String>,
) -> ApiResult<Json<Value>> {
    guard(&a, &h, false)?;
    let p = a.store.get(&id).await?;
    let revision = p.revision();
    let (config_toml, omitted_fields) =
        tokio::task::spawn_blocking(move || config::masked_preview(&p.config_toml))
            .await
            .map_err(|_| anyhow!("Failed to generate masked preview"))??;
    response(
        json!({"config_toml":config_toml,"redacted":true,"omitted_fields":omitted_fields,"revision":revision}),
    )
}
async fn clear_logs(
    State(a): State<App>,
    h: HeaderMap,
    ApiPath(id): ApiPath<String>,
) -> ApiResult<Json<Value>> {
    guard(&a, &h, true)?;
    let _gate = a.mutation.read().await;
    ensure_running(&a)?;
    let _ = a.store.get(&id).await?;
    response(json!({"ok":true,"cleared":a.supervisor.clear_logs(&id).await}))
}
async fn installed(State(a): State<App>, h: HeaderMap) -> ApiResult<Json<Value>> {
    guard(&a, &h, false)?;
    response(a.versions.installed().await?)
}
async fn version_problems(State(a): State<App>, h: HeaderMap) -> ApiResult<Json<Value>> {
    guard(&a, &h, false)?;
    let mut problems = tokio::select! {v=a.versions.problems()=>v?,_=cancelled(&a.shutdown)=>return Err(ApiError(StatusCode::SERVICE_UNAVAILABLE,"Service is shutting down".into()))};
    let profiles = a.store.list_summaries().await;
    for problem in &mut problems {
        problem.blocked_by_profiles = profiles
            .iter()
            .any(|p| p.version == problem.version || p.version == "latest");
        problem.can_quarantine &= !problem.blocked_by_profiles;
    }
    response(problems)
}

async fn quarantine_version(
    State(a): State<App>,
    h: HeaderMap,
    ApiPath(version): ApiPath<String>,
) -> ApiResult<Json<Value>> {
    guard(&a, &h, true)?;
    owned_task(async move {
        // Keep the same exclusion as version removal: no profile may start,
        // change version, or be created while invalid cache is isolated.
        let _g = a.mutation.write().await;
        ensure_running(&a)?;
        if a.store
            .list_summaries()
            .await
            .iter()
            .any(|p| p.version == version || p.version == "latest")
        {
            return Err(ApiError(
                StatusCode::CONFLICT,
                "Version referenced by a profile; select another version first".into(),
            ));
        }
        a.versions.quarantine(&version).await?;
        response(json!({"version":version,"status":"quarantined"}))
    })
    .await
}

async fn releases(State(a): State<App>, h: HeaderMap) -> ApiResult<Json<Value>> {
    guard(&a, &h, false)?;
    response(
        tokio::select! {v=a.versions.releases()=>v?,_=cancelled(&a.shutdown)=>return Err(ApiError(StatusCode::SERVICE_UNAVAILABLE,"Service is shutting down".into()))},
    )
}
async fn versions_status(State(a): State<App>, h: HeaderMap) -> ApiResult<Json<Value>> {
    guard(&a, &h, false)?;
    response(a.download.borrow().clone())
}

/// Reserve exactly one manager-owned installation. Reservation and task spawn
/// have no await between them; HTTP cancellation cannot strand "downloading".
/// A detached finalizer also converts an unexpected worker panic into an error.
fn launch_download<F>(
    state: &watch::Sender<DownloadState>,
    shutdown: &watch::Sender<bool>,
    work: F,
) -> Option<tokio::sync::oneshot::Receiver<Result<versions::InstalledVersion>>>
where
    F: std::future::Future<Output = Result<versions::InstalledVersion>> + Send + 'static,
{
    if *shutdown.borrow() {
        return None;
    }
    if !state.send_if_modified(|d| {
        if d.state == "downloading" {
            return false;
        }
        *d = DownloadState {
            state: "downloading".into(),
            message: None,
        };
        true
    }) {
        return None;
    }
    let state = state.clone();
    let shutdown = shutdown.clone();
    let (tx, rx) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        let result=tokio::spawn(async move{
            tokio::select!{biased;_=cancelled(&shutdown)=>Err(anyhow!("Download cancelled during shutdown")),v=work=>v}
        }).await.unwrap_or_else(|_|Err(anyhow!("FRP installation worker ended unexpectedly")));
        state.send_replace(match &result {
            Ok(x) => DownloadState {
                state: "ready".into(),
                message: Some(format!("Installed official frpc {}", x.version)),
            },
            Err(e) => DownloadState {
                state: "error".into(),
                message: Some(e.to_string()),
            },
        });
        let _ = tx.send(result);
    });
    Some(rx)
}
fn begin_install(
    a: &App,
    version: String,
) -> Option<tokio::sync::oneshot::Receiver<Result<versions::InstalledVersion>>> {
    let versions = a.versions.clone();
    launch_download(&a.download, &a.shutdown, async move {
        versions.install(&version).await
    })
}
async fn wait_for_download(state: &watch::Sender<DownloadState>) {
    let mut rx = state.subscribe();
    let _ = rx.wait_for(|s| s.state != "downloading").await;
}
async fn install_version(
    State(a): State<App>,
    h: HeaderMap,
    Json(i): Json<Install>,
) -> ApiResult<Json<Value>> {
    guard(&a, &h, true)?;
    let done = begin_install(&a, i.version).ok_or_else(|| {
        if *a.shutdown.borrow() {
            ApiError(
                StatusCode::SERVICE_UNAVAILABLE,
                "Service is shutting down".into(),
            )
        } else {
            ApiError(
                StatusCode::CONFLICT,
                "A frpc download is already in progress".into(),
            )
        }
    })?;
    response(
        done.await
            .map_err(|_| anyhow!("FRP installation completion unavailable"))??,
    )
}
async fn remove_version(
    State(a): State<App>,
    h: HeaderMap,
    ApiPath(version): ApiPath<String>,
) -> ApiResult<Json<Value>> {
    guard(&a, &h, true)?;
    owned_task(async move {
        let _g = a.mutation.write().await;
        ensure_running(&a)?;
        if a.store
            .list_summaries()
            .await
            .iter()
            .any(|p| p.version == version || p.version == "latest")
        {
            return Err(ApiError(
                StatusCode::CONFLICT,
                "Version referenced by a profile; select another version first".into(),
            ));
        }
        a.versions.remove(&version).await?;
        response(json!({"ok":true}))
    })
    .await
}
async fn metrics_settings(State(a): State<App>, h: HeaderMap) -> ApiResult<Json<Value>> {
    guard(&a, &h, false)?;
    response(a.metrics.read().await.as_ref().map(|m|json!({"server_url":m.server_url,"username":m.username,"has_password":m.password.is_some()})))
}
async fn set_metrics(
    State(a): State<App>,
    h: HeaderMap,
    Json(m): Json<Option<metrics::MetricsConfig>>,
) -> ApiResult<Json<Value>> {
    guard(&a, &h, true)?;
    owned_task(async move {
        let _g = a.mutation.write().await;
        ensure_running(&a)?;
        if let Some(m) = &m {
            m.validate()?;
        }
        write_private_atomic(
            &a.root.join("metrics.json"),
            &serde_json::to_vec(&m).map_err(anyhow::Error::from)?,
        )?;
        *a.metrics.write().await = m;
        *a.metrics_cache.lock().await = None;
        response(json!({"ok":true}))
    })
    .await
}
async fn sample_metrics(State(a): State<App>, h: HeaderMap) -> ApiResult<Json<Value>> {
    guard(&a, &h, false)?;
    let mut cache = a.metrics_cache.lock().await;
    if let Some((at, v)) = cache.as_ref() {
        if at.elapsed() < Duration::from_secs(5) {
            return Ok(Json(v.clone()));
        }
    }
    let m = a.metrics.read().await.clone();
    let v = if let Some(m) = m {
        match metrics::sample(&m).await {
            Ok(s) => serde_json::to_value(s).map_err(anyhow::Error::from)?,
            Err(e) => {
                json!({"source":"frps","sampled_at":now(),"proxies":[],"warning":e.to_string(),"counter_scope":"unavailable"})
            }
        }
    } else {
        json!({"source":"unconfigured","sampled_at":now(),"proxies":[],"warning":"Configure an authorized FRPS dashboard to view server-side proxy counters","counter_scope":"unavailable"})
    };
    *cache = Some((Instant::now(), v.clone()));
    Ok(Json(v))
}

#[derive(Deserialize)]
struct BackupQuery {
    #[serde(default = "redacted_default")]
    redacted: bool,
}
fn redacted_default() -> bool {
    true
}
async fn export_profiles(
    State(a): State<App>,
    h: HeaderMap,
    Query(q): Query<BackupQuery>,
) -> ApiResult<Json<Value>> {
    guard(&a, &h, false)?;
    response(backup::export(&a.store, q.redacted).await?)
}
async fn import_profiles(
    State(a): State<App>,
    h: HeaderMap,
    Json(req): Json<backup::ImportRequest>,
) -> ApiResult<Json<Value>> {
    guard(&a, &h, true)?;
    owned_task(async move {
        let _g = a.mutation.write().await;
        ensure_running(&a)?;
        response(backup::import(&a.store, req).await?)
    })
    .await
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TelemetryBinding {
    source_id: Option<String>,
}
async fn telemetry_settings(State(a): State<App>, h: HeaderMap) -> ApiResult<Json<Value>> {
    guard(&a, &h, false)?;
    response(a.telemetry.settings().await)
}
async fn add_telemetry_source(
    State(a): State<App>,
    h: HeaderMap,
    Json(i): Json<telemetry::SourceInput>,
) -> ApiResult<Json<Value>> {
    guard(&a, &h, true)?;
    owned_task(async move {
        let _g = a.mutation.write().await;
        ensure_running(&a)?;
        response(a.telemetry.create_source(i).await?)
    })
    .await
}
async fn update_telemetry_source(
    State(a): State<App>,
    h: HeaderMap,
    ApiPath(id): ApiPath<String>,
    Json(i): Json<telemetry::SourceInput>,
) -> ApiResult<Json<Value>> {
    guard(&a, &h, true)?;
    owned_task(async move {
        let _g = a.mutation.write().await;
        ensure_running(&a)?;
        response(a.telemetry.update_source(&id, i).await?)
    })
    .await
}
async fn remove_telemetry_source(
    State(a): State<App>,
    h: HeaderMap,
    ApiPath(id): ApiPath<String>,
) -> ApiResult<Json<Value>> {
    guard(&a, &h, true)?;
    owned_task(async move {
        let _g = a.mutation.write().await;
        ensure_running(&a)?;
        a.telemetry.remove_source(&id).await?;
        response(json!({"ok":true}))
    })
    .await
}
async fn bind_telemetry(
    State(a): State<App>,
    h: HeaderMap,
    ApiPath(id): ApiPath<String>,
    Json(i): Json<TelemetryBinding>,
) -> ApiResult<Json<Value>> {
    guard(&a, &h, true)?;
    owned_task(async move {
        let _g = a.mutation.write().await;
        ensure_running(&a)?;
        if i.source_id.is_some() {
            let _ = a.store.get(&id).await?;
        }
        a.telemetry.bind(&id, i.source_id.as_deref()).await?;
        response(json!({"ok":true}))
    })
    .await
}
async fn local_sample(State(a): State<App>, h: HeaderMap) -> ApiResult<Json<Value>> {
    guard(&a, &h, false)?;
    response(a.local_stats.sample(&a.supervisor).await?)
}
async fn telemetry_sample(State(a): State<App>, h: HeaderMap) -> ApiResult<Json<Value>> {
    guard(&a, &h, false)?;
    response(
        tokio::select! {s=a.telemetry.sample_store(&a.store,&a.supervisor)=>s,_=cancelled(&a.shutdown)=>return Err(ApiError(StatusCode::SERVICE_UNAVAILABLE,"Service is shutting down".into()))},
    )
}
async fn app_update(State(a): State<App>, h: HeaderMap) -> ApiResult<Json<Value>> {
    guard(&a, &h, false)?;
    response(
        tokio::select! {v=app_updates::check(a.update_mode)=>v?,_=cancelled(&a.shutdown)=>return Err(ApiError(StatusCode::SERVICE_UNAVAILABLE,"Service is shutting down".into()))},
    )
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PrepareAppUpdate {
    version: String,
}

fn update_session_binding(a: &App, h: &HeaderMap) -> ApiResult<String> {
    a.auth
        .view(h)
        .csrf_token
        .ok_or_else(|| ApiError(StatusCode::UNAUTHORIZED, "Authentication required".into()))
}

async fn prepare_app_update(
    State(a): State<App>,
    h: HeaderMap,
    Json(input): Json<PrepareAppUpdate>,
) -> ApiResult<Json<Value>> {
    guard(&a, &h, true)?;
    let binding = update_session_binding(&a, &h)?;
    let ticket = tokio::select! {
        v=a.updates.prepare(a.update_mode,&input.version,&binding)=>v?,
        _=cancelled(&a.shutdown)=>return Err(ApiError(StatusCode::SERVICE_UNAVAILABLE,"Service is shutting down".into()))
    };
    // The long-running preparation may have finished after logout or expiry.
    // The session-bound ticket remains unusable and automatically expires.
    guard(&a, &h, false)?;
    response(ticket)
}

async fn download_app_update(
    State(a): State<App>,
    method: Method,
    h: HeaderMap,
    ApiPath(ticket): ApiPath<String>,
) -> ApiResult<Response> {
    guard(&a, &h, false)?;
    // Axum's GET routing supports automatic HEAD handling. HEAD must never
    // consume a one-use authenticated download ticket.
    if method != Method::GET {
        return Err(ApiError(
            StatusCode::METHOD_NOT_ALLOWED,
            "Application update downloads require GET".into(),
        ));
    }
    let binding = update_session_binding(&a, &h)?;
    let (version, download) = a.updates.take(&ticket, &binding).await?;
    // Defense in depth: only canonical, fixed release asset names become an
    // attachment filename. Never use a client-supplied path or filename.
    if download.name.len() > 128
        || download.name.is_empty()
        || !download
            .name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return Err(ApiError(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Invalid verified application attachment name".into(),
        ));
    }
    // The native desktop saver verifies the received bytes independently
    // against the official manifest digest retained by this verified ticket.
    if download.sha256.len() != 64
        || !download
            .sha256
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    {
        return Err(ApiError(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Invalid verified application attachment digest".into(),
        ));
    }
    // The AsyncRead implementation retains the verified unnamed file and its
    // transfer permit until the response body completes or is dropped.
    Response::builder()
        .header(header::CONTENT_TYPE, "application/octet-stream")
        .header(
            header::CONTENT_DISPOSITION,
            format!("attachment; filename=\"{}\"", download.name),
        )
        .header(header::CONTENT_LENGTH, download.size.to_string())
        .header("x-frp-pilot-sha256", &download.sha256)
        .header("x-frp-pilot-version", version)
        .header(header::CACHE_CONTROL, "no-store")
        .body(axum::body::Body::from_stream(
            tokio_util::io::ReaderStream::new(download),
        ))
        .map_err(|_| {
            ApiError(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Could not stream verified application package".into(),
            )
        })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ExportPrepareRequest {
    name: String,
    text: Option<String>,
}
async fn prepare_export(
    State(a): State<App>,
    h: HeaderMap,
    Json(req): Json<ExportPrepareRequest>,
) -> ApiResult<Json<Value>> {
    guard(&a, &h, true)?;
    let name = exports::ExportName::parse(&req.name)?;
    let binding = update_session_binding(&a, &h)?;
    let _slot = a.exports.preparation_slot()?;
    let bytes = if let Some(redacted) = name.backup() {
        if req.text.is_some() {
            return Err(ApiError(StatusCode::BAD_REQUEST,"Generate backup directly from the saved profiles; do not upload private backup text".into()));
        }
        let backup = backup::export(&a.store, redacted).await?;
        serde_json::to_vec(&backup).map_err(|_| anyhow!("Unable to serialize backup export"))?
    } else {
        let text = req
            .text
            .ok_or_else(|| anyhow!("Text is required for this attachment"))?;
        if text.len() > exports::MAX_TEXT {
            return Err(ApiError(
                StatusCode::PAYLOAD_TOO_LARGE,
                "Text export exceeds 512 KiB".into(),
            ));
        }
        text.into_bytes()
    };
    ensure_running(&a)?;
    response(a.exports.issue(name, bytes, &binding)?)
}
async fn download_export(
    State(a): State<App>,
    method: Method,
    h: HeaderMap,
    ApiPath(ticket): ApiPath<String>,
) -> ApiResult<Response> {
    guard(&a, &h, false)?;
    if method != Method::GET {
        return Err(ApiError(
            StatusCode::METHOD_NOT_ALLOWED,
            "Export downloads require GET".into(),
        ));
    }
    let binding = update_session_binding(&a, &h)?;
    let payload = a.exports.take(&ticket, &binding)?;
    Response::builder()
        .header(header::CONTENT_TYPE, "application/octet-stream")
        .header(
            header::CONTENT_DISPOSITION,
            format!("attachment; filename=\"{}\"", payload.name),
        )
        .header(header::CONTENT_LENGTH, payload.size.to_string())
        .header(header::CACHE_CONTROL, "no-store")
        .body(axum::body::Body::from_stream(
            tokio_util::io::ReaderStream::new(payload),
        ))
        .map_err(|_| {
            ApiError(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Unable to stream export attachment".into(),
            )
        })
}

fn router(a: App) -> Router {
    let api = Router::new()
        .route(
            "/desktop/probe",
            post(desktop_probe).layer(axum::extract::DefaultBodyLimit::max(1024)),
        )
        .route(
            "/desktop/challenge",
            post(desktop_challenge).layer(axum::extract::DefaultBodyLimit::max(1024)),
        )
        .route(
            "/desktop/control",
            post(desktop_control).layer(axum::extract::DefaultBodyLimit::max(1024)),
        )
        .route("/health", get(health))
        .route("/diagnostics", get(diagnostics::report))
        .route("/diagnostics/clear", post(diagnostics::clear))
        .route("/session", get(session))
        .route("/login", post(login))
        .route("/logout", post(logout))
        .route("/password", post(password))
        .route("/profiles", get(list_profiles).post(create_profile))
        .route("/profiles/batch", post(batch_profiles))
        .route(
            "/profiles/{id}",
            get(get_profile)
                .patch(update_profile)
                .delete(delete_profile),
        )
        .route("/profiles/{id}/clone", post(clone_profile))
        .route(
            "/profiles/{id}/auto-start",
            axum::routing::put(set_profile_autostart),
        )
        .route("/profiles/{id}/start", post(start_profile))
        .route("/profiles/{id}/stop", post(stop_profile))
        .route("/profiles/{id}/restart", post(restart_profile))
        .route("/profiles/{id}/logs", get(logs))
        .route("/profiles/{id}/logs/clear", post(clear_logs))
        .route("/profiles/{id}/config-preview", get(config_preview))
        .route("/profiles/{id}/config-apply", post(apply_config))
        .route("/profiles/{id}/client-status", get(client_status))
        .route("/profiles/{id}/proxies", get(list_proxies))
        .route("/profiles/{id}/proxies/batch", post(batch_proxy_selection))
        .route("/profiles/{id}/probe", post(probe_profile))
        .route("/runtime", get(runtime))
        .route("/backup", get(export_profiles))
        .route(
            "/backup/import",
            post(import_profiles).layer(axum::extract::DefaultBodyLimit::max(17 * 1024 * 1024)),
        )
        .route("/app-update", get(app_update))
        .route("/app-update/prepare", post(prepare_app_update))
        .route("/app-update/download/{ticket}", get(download_app_update))
        .route(
            "/exports/prepare",
            post(prepare_export).layer(axum::extract::DefaultBodyLimit::max(1024 * 1024)),
        )
        .route("/exports/download/{ticket}", get(download_export))
        .route("/telemetry/settings", get(telemetry_settings))
        .route("/telemetry/sources", post(add_telemetry_source))
        .route(
            "/telemetry/sources/{id}",
            axum::routing::put(update_telemetry_source).delete(remove_telemetry_source),
        )
        .route(
            "/telemetry/bindings/{id}",
            axum::routing::put(bind_telemetry),
        )
        .route("/telemetry/local", get(local_sample))
        .route("/telemetry", get(telemetry_sample))
        .route("/versions/installed", get(installed))
        .route("/versions/problems", get(version_problems))
        .route("/versions/{version}/quarantine", post(quarantine_version))
        .route("/versions/releases", get(releases))
        .route("/versions/status", get(versions_status))
        .route("/versions/install", post(install_version))
        .route("/versions/{version}", delete(remove_version))
        .route("/metrics", get(sample_metrics))
        .route("/metrics/settings", get(metrics_settings).put(set_metrics))
        .fallback(|| async {
            (
                StatusCode::NOT_FOUND,
                Json(json!({"error":"unknown API endpoint"})),
            )
        })
        .layer(axum::extract::DefaultBodyLimit::max(512 * 1024));
    Router::new().nest("/api/v1",api).route("/bootstrap",get(bootstrap)).fallback(web::asset).with_state(a)
  .layer(SetResponseHeaderLayer::if_not_present(header::CACHE_CONTROL,HeaderValue::from_static("no-store")))
  .layer(SetResponseHeaderLayer::overriding(header::X_CONTENT_TYPE_OPTIONS,HeaderValue::from_static("nosniff")))
  .layer(SetResponseHeaderLayer::overriding(header::X_FRAME_OPTIONS,HeaderValue::from_static("SAMEORIGIN")))
  .layer(SetResponseHeaderLayer::overriding(header::REFERRER_POLICY,HeaderValue::from_static("no-referrer")))
  .layer(SetResponseHeaderLayer::overriding(header::CONTENT_SECURITY_POLICY,HeaderValue::from_static("default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; connect-src 'self'; object-src 'none'; frame-ancestors 'self'; base-uri 'self'; form-action 'self'")))
}
async fn startup(a: App, auto_download: bool) {
    let journal = &a.supervisor.journal;
    let ready = if a.desktop_boot.is_some() {
        Code::BootReady
    } else if matches!(a.update_mode, app_updates::UpdateMode::Desktop) {
        Code::DesktopReady
    } else {
        Code::WebReady
    };
    journal.record(ready, None);
    // An interactive install can win the startup race. Wait for that manager-
    // owned job rather than returning early and skipping every auto-start profile.
    // A stop already received during initialization wins before any install or
    // client launch. The Windows launcher can also close before readiness.
    tokio::select! {biased;_=cancelled(&a.shutdown)=>return,_=wait_for_download(&a.download)=>{}}
    if auto_download
        && match a.versions.has_verified_core().await {
            Ok(installed) => !installed,
            Err(_) => {
                journal.record(Code::CoreUnavailable, None);
                false
            }
        }
    {
        if let Some(done) = begin_install(&a, a.versions.bootstrap_version()) {
            tokio::select! {result=done=>{
                journal.record(if matches!(result,Ok(Ok(_))) {Code::CoreInstalled} else {Code::CoreInstallFailed}, None);
            },_=cancelled(&a.shutdown)=>return}
        } else {
            tokio::select! {_=wait_for_download(&a.download)=>{},_=cancelled(&a.shutdown)=>return}
        }
    }
    let profiles = a.store.list_summaries().await;
    if !profiles.iter().any(|p| p.enabled && p.auto_start) {
        journal.record(Code::StartupSkipped, None);
    }
    let mut tasks = tokio::task::JoinSet::new();
    for p in profiles.into_iter().filter(|p| p.enabled && p.auto_start) {
        if *a.shutdown.borrow() {
            break;
        }
        // Avoid a startup stampede; at most eight independent startups at once.
        if tasks.len() >= 8 {
            if let Some(Err(_)) = tasks.join_next().await {
                journal.record(Code::StartupFailed, None);
            }
        }
        let app = a.clone();
        tasks.spawn(async move {
            // Re-check saved auto-start intent under structural exclusion before
            // taking ownership; ordinary user commands share the per-profile lock.
            let Ok(_slot) = app.lifecycle_slots.acquire().await else {
                return;
            };
            let _gate = app.mutation.read().await;
            if ensure_running(&app).is_err() {
                return;
            }
            let lock = profile_operation_lock(&app, &p.id).await;
            let _profile = lock.lock().await;
            // A manual start/stop/restart that won this profile's startup race
            // takes precedence over the boot-time auto-start intent.
            if app.supervisor.contains(&p.id).await {
                return;
            }
            let current = app.store.snapshot();
            if !current.summaries.get(&p.id).is_some_and(|p| p.enabled && p.auto_start) {
                return;
            }
            drop(current);
            app.supervisor.journal.record(Code::AutoStart, Some(&p.id));
            let profile = match pinned_profile(&app, &p.id).await {
                Ok(value) => value,
                Err(_) => {
                    let code = if p.version == "latest" { Code::CoreUnavailable } else { Code::ProfileUnavailable };
                    app.supervisor.startup_failure(&p.id, code).await;
                    return;
                }
            };
            if ensure_running(&app).is_err() { return; }
            let Ok(exe) = app.versions.executable(&profile.version).await else {
                app.supervisor.startup_failure(&p.id, Code::CoreUnavailable).await;
                return;
            };
            if let Err(e) = tokio::select!{biased;_=cancelled(&app.shutdown)=>return,v=app.supervisor.start_automatic(&profile,&exe)=>v} {
                tracing::warn!(profile=%p.id,error=%e,"automatic connection failed");
            }
        });
    }
    while let Some(result) = tasks.join_next().await {
        if result.is_err() {
            journal.record(Code::StartupFailed, None);
        }
    }
}
fn data_path(p: Option<PathBuf>) -> Result<PathBuf> {
    let p = match p {
        Some(p) => p,
        None => directories::ProjectDirs::from("org", "FrpPilot", "FrpPilot")
            .context("no standard data path")?
            .data_local_dir()
            .to_path_buf(),
    };
    if !p.is_absolute() {
        bail!("data-dir must be absolute")
    }
    if p.parent().is_none()
        || p.components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        bail!("refusing unsafe data root")
    }
    #[cfg(windows)]
    let is_home = {
        let home = store::windows_profile_directory()?;
        home == p || home.as_os_str().eq_ignore_ascii_case(p.as_os_str())
    };
    #[cfg(not(windows))]
    let is_home = directories::BaseDirs::new().is_some_and(|x| x.home_dir() == p.as_path());
    if is_home {
        bail!("data directory must be dedicated to FRP Pilot, not home")
    }
    private_dir(&p)?;
    let canon = fs::canonicalize(&p)?;
    Ok(canon)
}
/// A detached Windows process may have no console and signal registration
/// can fail. That is not a shutdown request; the authenticated watch channel
/// remains available even without Ctrl+C support.
#[cfg(any(not(unix), test))]
async fn successful_ctrl_c(signal: impl std::future::Future<Output = std::io::Result<()>>) {
    if signal.await.is_err() {
        tracing::warn!("Console shutdown signal unavailable; waiting for another shutdown request");
        std::future::pending::<()>().await;
    }
}
/// Register the Unix handlers synchronously, *before* binding a filesystem
/// socket. A signal future alone is lazy: a lifecycle hook can send TERM
/// between UnixListener::bind and its first poll, killing the process and
/// stranding the socket on disk. Tokio buffers notifications on the retained
/// receivers until the shutdown watcher polls them.
struct ShutdownSignals {
    #[cfg(unix)]
    terminate: tokio::signal::unix::Signal,
    #[cfg(unix)]
    interrupt: tokio::signal::unix::Signal,
}
impl ShutdownSignals {
    fn register() -> Result<Self> {
        #[cfg(unix)]
        {
            use tokio::signal::unix::{SignalKind, signal};
            Ok(Self {
                terminate: signal(SignalKind::terminate())
                    .context("Install TERM shutdown handler")?,
                interrupt: signal(SignalKind::interrupt())
                    .context("Install INT shutdown handler")?,
            })
        }
        #[cfg(not(unix))]
        {
            Ok(Self {})
        }
    }

    async fn wait(self, desktop: bool, auth: Auth) {
        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        if desktop {
            std::thread::spawn(move || {
                // Launcher-owned inherited pipe, never exposed as an HTTP endpoint.
                // A fixed-length ASCII nonce requests a fresh, short-lived one-use
                // bootstrap; EOF retains its existing shutdown semantics.
                use std::io::{Read, Write};
                let mut pipe = std::io::stdin().lock();
                let mut nonce = [0u8; 32];
                while pipe.read_exact(&mut nonce).is_ok() {
                    if !nonce.iter().all(u8::is_ascii_hexdigit) {
                        continue;
                    }
                    // Even a refused issuance must resolve the exact private
                    // request, so the parent can retry explicitly later.
                    let token = auth
                        .issue_desktop_bootstrap()
                        .unwrap_or_else(|_| "ERROR".to_owned());
                    let mut stdout = std::io::stdout().lock();
                    // A failed reply path is not a shutdown request.
                    // Continue until the actual inherited input reaches EOF.
                    let _ = writeln!(
                        stdout,
                        "FRP_PILOT_RECONNECT {} {token}",
                        std::str::from_utf8(&nonce).expect("checked ASCII")
                    )
                    .and_then(|_| stdout.flush());
                }
                let _ = tx.send(());
            });
        }
        #[cfg(unix)]
        {
            let Self {
                mut terminate,
                mut interrupt,
            } = self;
            tokio::select! {_=terminate.recv()=>{},_=interrupt.recv()=>{},_=rx,if desktop=>{}}
        }
        #[cfg(not(unix))]
        {
            tokio::select! {_=successful_ctrl_c(tokio::signal::ctrl_c())=>{},_=rx,if desktop=>{}}
        }
    }
}

#[cfg(unix)]
struct OwnedUnixSocket {
    path: PathBuf,
    device: u64,
    inode: u64,
    uid: u32,
}
#[cfg(unix)]
impl OwnedUnixSocket {
    /// Capture the pathname immediately after successful OS bind and before
    /// chmod, reactor registration, logging or startup tasks can fail.
    fn record(path: &std::path::Path) -> Result<Self> {
        use std::os::unix::fs::{FileTypeExt, MetadataExt};
        let owner = fs::symlink_metadata(path).context("Read newly bound Unix socket identity")?;
        let uid = unsafe { libc::geteuid() };
        anyhow::ensure!(
            owner.file_type().is_socket() && owner.uid() == uid,
            "New Unix socket identity is not owned; refusing cleanup guess"
        );
        Ok(Self {
            path: path.to_owned(),
            device: owner.dev(),
            inode: owner.ino(),
            uid,
        })
    }
}
#[cfg(unix)]
impl Drop for OwnedUnixSocket {
    fn drop(&mut self) {
        use std::os::unix::fs::{FileTypeExt, MetadataExt};
        match fs::symlink_metadata(&self.path) {
            Ok(meta)
                if meta.file_type().is_socket()
                    && meta.uid() == self.uid
                    && meta.dev() == self.device
                    && meta.ino() == self.inode =>
            {
                if let Err(error) = fs::remove_file(&self.path) {
                    tracing::warn!(%error, "Could not remove owned Unix socket; manual inspection may be needed");
                }
            }
            Ok(_) => tracing::warn!(
                "Unix socket pathname identity changed; leaving replacement untouched"
            ),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                tracing::warn!(%error, "Could not verify Unix socket pathname identity; leaving it untouched")
            }
        }
    }
}

async fn wait_shutdown(mut rx: watch::Receiver<bool>) {
    if !*rx.borrow() {
        let _ = rx.wait_for(|v| *v).await;
    }
}
async fn serve_bounded<F>(server: F, a: &App) -> Result<()>
where
    F: std::future::IntoFuture<Output = std::io::Result<()>>,
{
    let server = server.into_future();
    tokio::pin!(server);
    tokio::select! {biased;
        _=wait_shutdown(a.shutdown.subscribe())=>{
            match tokio::time::timeout(Duration::from_secs(18),&mut server).await{Ok(r)=>r?,Err(_)=>tracing::warn!("HTTP drain deadline exceeded; proceeding with owned process cleanup")}
        },
        r=&mut server=>{a.shutdown.send_replace(true);r?;}
    }
    Ok(())
}
fn boot_preflight_exit(code: i32, reason: &'static str) -> ! {
    // Task Scheduler LastTaskResult is authoritative before the private root
    // and singleton are known. Never log the underlying OS path/token.
    use std::io::Write;
    let _ = writeln!(std::io::stderr(), "FRP_PILOT_BOOT_FAILED {reason}");
    std::process::exit(code);
}
fn acquire_instance_lock(root: &std::path::Path) -> Result<fs::File> {
    let lockpath = root.join("instance.lock");
    match fs::symlink_metadata(&lockpath) {
        Ok(_) => check_private_file(&lockpath)?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    let mut lockopts = fs::OpenOptions::new();
    lockopts.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        lockopts
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC);
    }
    let lock = lockopts.open(&lockpath)?;
    check_private_file(&lockpath)?;
    fs2::FileExt::try_lock_exclusive(&lock).context("another manager owns this data directory")?;
    Ok(lock)
}
fn main() -> Result<()> {
    let args = Args::parse();
    if !args.bind.ip().is_loopback() && !args.allow_remote && args.unix_socket.is_none() {
        bail!("non-loopback bind requires --allow-remote; use a trusted TLS reverse proxy")
    }
    if args.desktop && (!args.bind.ip().is_loopback() || args.unix_socket.is_some()) {
        bail!("desktop requires loopback TCP")
    }
    if args.desktop_background
        && (args.bind.ip() != std::net::Ipv4Addr::LOCALHOST
            || args.bind.port() != 0
            || args.unix_socket.is_some()
            || args.allow_remote
            || args.secure_cookie
            || args.cookie_path != "/")
    {
        boot_preflight_exit(40, "invalid-background-mode");
    }
    // A privileged scheduler wrapper may only drop privileges, wait and
    // forward its child's result. No runtime, logs or user storage yet.
    #[cfg(windows)]
    if args.desktop_background {
        match store::desktop_background_preflight(args.desktop_background_child) {
            Ok(Some(code)) => std::process::exit(code),
            Ok(None) => (),
            Err((code, reason)) => boot_preflight_exit(code, reason),
        }
    }
    run(args)
}

#[tokio::main]
async fn run(args: Args) -> Result<()> {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();
    let root = match data_path(args.data_dir) {
        Ok(root) => root,
        Err(_) if args.desktop_background => boot_preflight_exit(45, "private-root-unavailable"),
        Err(e) => return Err(e),
    };
    #[cfg(windows)]
    if args.desktop_background && store::verify_desktop_background_owner(&root).is_err() {
        boot_preflight_exit(46, "root-owner-unavailable-or-mismatch");
    }
    let lock = match acquire_instance_lock(&root) {
        Ok(lock) => lock,
        #[cfg(windows)]
        Err(error)
            if args.desktop_background
                && desktop_boot::answer_identity_probe(&root, &error).is_ok() =>
        {
            return Ok(());
        }
        Err(_) if args.desktop_background => boot_preflight_exit(47, "instance-lock-unavailable"),
        Err(e) => return Err(e),
    };
    let mut boot_status = args
        .desktop_background
        .then(|| desktop_boot::StartupStatus::new(&root));
    let secret = std::env::var("FRP_PILOT_PASSWORD").ok();
    let bootstrap_token = if args.desktop {
        std::env::var("FRP_PILOT_DESKTOP_TOKEN").ok()
    } else {
        None
    };
    let auth = Auth::open(
        &root,
        secret,
        bootstrap_token,
        args.cookie_path,
        args.secure_cookie,
    )?;
    if let Some(status) = boot_status.as_mut() {
        status.phase("metrics");
    }
    let metrics = match fs::symlink_metadata(root.join("metrics.json")) {
        Ok(_) => {
            check_private_file(&root.join("metrics.json"))?;
            serde_json::from_slice::<Option<metrics::MetricsConfig>>(&fs::read(
                root.join("metrics.json"),
            )?)?
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e.into()),
    };
    if let Some(status) = boot_status.as_mut() {
        status.phase("listener");
    }
    let boot_listener = if args.desktop_background {
        Some(tokio::net::TcpListener::bind(args.bind).await?)
    } else {
        None
    };
    let desktop_boot = boot_listener
        .as_ref()
        .map(|l| desktop_boot::DesktopBoot::new(l.local_addr()?))
        .transpose()?;
    let (shutdown, _) = watch::channel(false);
    // Synchronously install Unix TERM/INT before exposing any Unix socket.
    // The same watcher also translates desktop launcher EOF or Ctrl+C into
    // the existing authenticated-manager shutdown channel.
    let signals = ShutdownSignals::register()?;
    let signal_shutdown = shutdown.clone();
    let desktop = args.desktop;
    let signal_auth = auth.clone();
    let _signal_task = tokio::spawn(async move {
        tokio::select! {biased;
            _=wait_shutdown(signal_shutdown.subscribe())=>{},
            _=signals.wait(desktop, signal_auth)=>{signal_shutdown.send_replace(true);}
        }
    });
    if let Some(status) = boot_status.as_mut() {
        status.phase("profile-store");
    }
    let profile_store = Store::open(root.join("profiles"))?;
    if let Some(status) = boot_status.as_mut() {
        status.phase("telemetry");
    }
    let telemetry = telemetry::TelemetryManager::new(root.join("telemetry.json"))?;
    if let Some(status) = boot_status.as_mut() {
        status.phase("version-store");
    }
    let versions = VersionManager::new(root.join("versions"))?;
    if let Some(status) = boot_status.as_mut() {
        status.phase("update-store");
    }
    let updates = app_updates::UpdateDownloads::new(root.join("updates"))?;
    let a = App {
        auth,
        desktop_boot,
        shutdown: shutdown.clone(),
        store: profile_store,
        supervisor: Supervisor::new(root.join("runtime"))
            .with_shutdown(shutdown)
            .with_journal(Journal::open(root.join("diagnostics"))),
        local_stats: local_stats::Monitor::default(),
        telemetry,
        versions,
        updates,
        exports: exports::ExportDownloads::new(),
        root: root.clone(),
        update_mode: if args.desktop || args.desktop_background {
            app_updates::UpdateMode::Desktop
        } else if args.unix_socket.is_some() {
            app_updates::UpdateMode::Nas
        } else {
            app_updates::UpdateMode::Web
        },
        mutation: Arc::new(RwLock::new(())),
        profile_ops: Arc::new(Mutex::new(std::collections::HashMap::new())),
        lifecycle_slots: Arc::new(tokio::sync::Semaphore::new(32)),
        download: watch::channel(DownloadState {
            state: "idle".into(),
            message: None,
        })
        .0,
        metrics: Arc::new(RwLock::new(metrics)),
        metrics_cache: Arc::new(Mutex::new(None)),
    };
    // Desktop token remains process-local; never pass any credential environment
    // to the managed client (supervisor sanitizes its child environment).
    let api = router(a.clone());
    // If stopped during private initialization, don't publish a listener or
    // start background work. No owned clients have been started yet.
    if *a.shutdown.borrow() {
        if let Some(status) = boot_status.as_mut() {
            status.finish(true, None);
        }
        return Ok(());
    }
    let background;
    let server_result;
    if let Some(socket) = args.unix_socket {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if !socket.is_absolute() {
                bail!("Unix socket path must be absolute")
            }
            match fs::symlink_metadata(&socket) {
                Ok(_) => bail!("socket path already exists; verify stale socket manually"),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error).context("Cannot inspect Unix socket path safely"),
            }
            // Capture ownership immediately after OS bind. Tokio's conversion
            // is itself fallible; the guard handles that and chmod/serve errors.
            let listener = std::os::unix::net::UnixListener::bind(&socket)?;
            let owner = OwnedUnixSocket::record(&socket)?;
            listener.set_nonblocking(true)?;
            let listener = tokio::net::UnixListener::from_std(listener)?;
            fs::set_permissions(&socket, fs::Permissions::from_mode(0o600))?;
            println!("FRP_PILOT_READY unix:{}", socket.display());
            background = tokio::spawn(startup(a.clone(), !args.no_auto_download));
            let result = serve_bounded(
                axum::serve(listener, api)
                    .with_graceful_shutdown(wait_shutdown(a.shutdown.subscribe())),
                &a,
            )
            .await;
            drop(owner);
            server_result = result;
        }
        #[cfg(not(unix))]
        {
            let _ = socket;
            bail!("Unix socket mode is only supported on Unix")
        }
    } else {
        let listener = match boot_listener {
            Some(listener) => listener,
            None => tokio::net::TcpListener::bind(args.bind).await?,
        };
        if let Some(control) = &a.desktop_boot {
            if let Some(status) = boot_status.as_mut() {
                status.phase("publish");
            }
            if let Err(error) = control.publish(&root) {
                let reason = if error.to_string().contains("storage owner differs") {
                    "descriptor-owner-mismatch"
                } else {
                    "descriptor-publication-failed"
                };
                if let Some(status) = boot_status.as_mut() {
                    status.finish_error(reason, &error);
                }
                return Err(error);
            }
            if let Some(status) = boot_status.as_mut() {
                status.ready();
            }
            // Task Scheduler is allowed to start an independent process with
            // no usable console stdout. Publication is the readiness contract.
            use std::io::Write;
            let _ = writeln!(
                std::io::stdout(),
                "FRP_PILOT_READY http://{}/",
                listener.local_addr()?
            );
        } else {
            println!("FRP_PILOT_READY http://{}/", listener.local_addr()?);
        }
        if root.join("initial-admin-password.txt").exists() {
            tracing::info!("initial credential file exists in private application directory")
        }
        background = tokio::spawn(startup(a.clone(), !args.no_auto_download));
        server_result = serve_bounded(
            axum::serve(listener, api)
                .with_graceful_shutdown(wait_shutdown(a.shutdown.subscribe())),
            &a,
        )
        .await;
    }
    if let Some(status) = boot_status.as_mut() {
        status.phase("shutdown");
    }
    a.updates.discard_pending().await;
    // The detached installer observes shutdown even if its HTTP waiter vanished.
    if tokio::time::timeout(Duration::from_secs(5), wait_for_download(&a.download))
        .await
        .is_err()
    {
        tracing::warn!("Download finalization deadline exceeded; continuing process cleanup");
    }
    let mutation = tokio::time::timeout(Duration::from_secs(25), a.mutation.write()).await;
    // Dropping the startup JoinSet cancels all child tasks. Let any profile
    // pinning transaction leave the mutation gate before aborting, otherwise a
    // detached blocking write could outlive the singleton lock.
    background.abort();
    let _ = background.await;
    // Even if a slow durable write exceeds its budget, make a best effort to
    // stop owned processes. Keep the instance handle until OS process exit on
    // an uncertain shutdown: an outstanding blocking store write may still be
    // finishing while Tokio tears down, and a replacement must not race it.
    let cleanup = tokio::time::timeout(Duration::from_secs(30), a.supervisor.stop_all()).await;
    if mutation.is_err() || !matches!(&cleanup, Ok(Ok(()))) {
        a.supervisor.journal.close(false).await;
    }
    match (mutation, cleanup) {
        (Ok(_guard), Ok(Ok(()))) => {
            // Keep endpoint publication and singleton lock together until
            // all owned clients have stopped and durable writes drained.
            if let Some(control) = &a.desktop_boot {
                if let Err(error) = control.remove_owned(&root) {
                    if !a.supervisor.journal.close(false).await {
                        std::mem::forget(lock);
                    }
                    if let Some(status) = boot_status.as_mut() {
                        status.finish_error("descriptor-cleanup-failed", &error);
                    }
                    return Err(error);
                }
            }
            let journal_drained = a.supervisor.journal.close(server_result.is_ok()).await;
            if let Some(status) = boot_status.as_mut() {
                status.finish(
                    server_result.is_ok(),
                    if server_result.is_err() {
                        Some("server-exit-error")
                    } else {
                        None
                    },
                );
            }
            if journal_drained {
                drop(lock);
            } else {
                std::mem::forget(lock);
            }
            server_result
        }
        (Err(_), _) => {
            if let Some(status) = boot_status.as_mut() {
                status.finish(false, Some("mutation-drain-timeout"));
            }
            std::mem::forget(lock);
            bail!("mutation drain deadline exceeded; process cleanup attempted")
        }
        (Ok(_), Ok(Err(e))) => {
            if let Some(status) = boot_status.as_mut() {
                status.finish(false, Some("process-stop-unconfirmed"));
            }
            std::mem::forget(lock);
            Err(e)
        }
        (Ok(_), Err(_)) => {
            if let Some(status) = boot_status.as_mut() {
                status.finish(false, Some("process-cleanup-timeout"));
            }
            std::mem::forget(lock);
            bail!("process cleanup deadline exceeded")
        }
    }
}

#[cfg(test)]
mod structural_lifecycle_tests {
    use super::*;
    #[cfg(unix)]
    #[test]
    fn owned_unix_socket_guard_removes_only_original_socket() {
        use std::os::unix::net::UnixListener;
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("app.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let guard = OwnedUnixSocket::record(&path).unwrap();
        drop(listener);
        drop(guard);
        assert!(!path.exists());

        let listener = UnixListener::bind(&path).unwrap();
        let guard = OwnedUnixSocket::record(&path).unwrap();
        let detached = root.path().join("detached.sock");
        fs::rename(&path, &detached).unwrap(); // Ensure old inode remains allocated.
        let replacement = UnixListener::bind(&path).unwrap();
        drop(listener);
        drop(guard);
        assert!(path.exists(), "Replacement socket must remain untouched");
        drop(replacement);
        fs::remove_file(&path).unwrap();
        fs::remove_file(&detached).unwrap();

        let listener = UnixListener::bind(&path).unwrap();
        let guard = OwnedUnixSocket::record(&path).unwrap();
        fs::rename(&path, &detached).unwrap();
        fs::write(&path, b"foreign file").unwrap();
        drop(listener);
        drop(guard);
        assert_eq!(fs::read(&path).unwrap(), b"foreign file");
    }

    #[tokio::test]
    async fn failed_console_signal_is_not_an_independent_shutdown() {
        let (shutdown, _) = watch::channel(false);
        let signal = successful_ctrl_c(async { Err(std::io::Error::other("fixture no console")) });
        tokio::pin!(signal);
        assert!(
            tokio::time::timeout(Duration::from_millis(10), &mut signal)
                .await
                .is_err()
        );
        shutdown.send_replace(true);
        tokio::select! {
            _ = &mut signal => panic!("failed console registration must not stop the manager"),
            _ = wait_shutdown(shutdown.subscribe()) => {}
        }
        successful_ctrl_c(async { Ok(()) }).await;
    }

    #[tokio::test]
    async fn dropped_structural_waiter_retains_exclusive_gate_until_durable_commit() {
        let gate = Arc::new(RwLock::new(()));
        let g = gate.clone();
        let (started, seen) = tokio::sync::oneshot::channel();
        let (finish, release) = std::sync::mpsc::channel();
        let committed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let c = committed.clone();
        let waiter = tokio::spawn(owned_task(async move {
            let _guard = g.write().await;
            tokio::task::spawn_blocking(move || {
                started.send(()).unwrap();
                release.recv().unwrap();
                c.store(true, std::sync::atomic::Ordering::SeqCst);
            })
            .await
            .unwrap();
            Ok(())
        }));
        seen.await.unwrap();
        waiter.abort();
        let _ = waiter.await;
        assert!(
            gate.try_read().is_err(),
            "HTTP disconnect released structural gate during commit"
        );
        finish.send(()).unwrap();
        let _read = tokio::time::timeout(Duration::from_secs(2), gate.read())
            .await
            .unwrap();
        assert!(committed.load(std::sync::atomic::Ordering::SeqCst));
    }
}

#[cfg(test)]
mod download_tests {
    use super::*;
    fn installed() -> versions::InstalledVersion {
        versions::InstalledVersion {
            version: "0.72.1".into(),
            installed_at: 1,
            sha256: "ab".repeat(32),
        }
    }
    #[tokio::test]
    async fn cancelled_waiter_does_not_strand_download_and_retry_works() {
        let state = watch::channel(DownloadState {
            state: "idle".into(),
            message: None,
        })
        .0;
        let shutdown = watch::channel(false).0;
        let (release, wait) = tokio::sync::oneshot::channel::<()>();
        let waiter = launch_download(&state, &shutdown, async move {
            wait.await.unwrap();
            Ok(installed())
        })
        .unwrap();
        drop(waiter);
        assert_eq!(state.borrow().state, "downloading");
        assert!(launch_download(&state, &shutdown, async { Ok(installed()) }).is_none());
        let startup_wait = tokio::spawn({
            let state = state.clone();
            async move { wait_for_download(&state).await }
        });
        assert!(!startup_wait.is_finished());
        release.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(2), startup_wait)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(state.borrow().state, "ready");
        let retry =
            launch_download(&state, &shutdown, async { Err(anyhow!("retry fixture")) }).unwrap();
        assert!(retry.await.unwrap().is_err());
        assert_eq!(state.borrow().state, "error");
        assert!(
            launch_download(&state, &shutdown, async { Ok(installed()) })
                .unwrap()
                .await
                .unwrap()
                .is_ok()
        );
    }
    #[tokio::test]
    async fn shutdown_cancels_owned_install_even_when_waiter_is_dropped() {
        let state = watch::channel(DownloadState {
            state: "idle".into(),
            message: None,
        })
        .0;
        let shutdown = watch::channel(false).0;
        drop(launch_download(&state, &shutdown, std::future::pending()).unwrap());
        shutdown.send_replace(true);
        tokio::time::timeout(Duration::from_secs(2), wait_for_download(&state))
            .await
            .unwrap();
        assert_eq!(state.borrow().state, "error");
        assert!(
            state
                .borrow()
                .message
                .as_deref()
                .unwrap()
                .contains("shutdown")
        );
        assert!(launch_download(&state, &shutdown, async { Ok(installed()) }).is_none());
    }
}

#[cfg(test)]
mod app_update_route_tests {
    use super::*;
    use axum::{
        body::{Body, to_bytes},
        http::Request,
    };
    use tower::ServiceExt;

    const HOST: &str = "127.0.0.1:8877";
    const PASSWORD: &str = "fixture-test-password-only";
    fn request(
        method: Method,
        path: &str,
        cookie: Option<&str>,
        csrf: Option<&str>,
        json: Option<Value>,
    ) -> Request<Body> {
        let mut builder = Request::builder()
            .method(method)
            .uri(path)
            .header(header::HOST, HOST)
            .header(header::ORIGIN, format!("http://{HOST}"));
        if let Some(cookie) = cookie {
            builder = builder.header(header::COOKIE, cookie);
        }
        if let Some(csrf) = csrf {
            builder = builder.header("x-csrf-token", csrf);
        }
        let body = if let Some(value) = json {
            builder = builder.header(header::CONTENT_TYPE, "application/json");
            Body::from(value.to_string())
        } else {
            Body::empty()
        };
        builder.body(body).unwrap()
    }
    async fn session(router: &Router) -> (String, String) {
        let response = router
            .clone()
            .oneshot(request(
                Method::POST,
                "/api/v1/login",
                None,
                None,
                Some(json!({"password":PASSWORD})),
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let cookie = response.headers()[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_owned();
        let value: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap()).unwrap();
        let csrf = value["csrf_token"].as_str().unwrap().to_owned();
        (cookie, csrf)
    }

    fn fixture_app(temp: &tempfile::TempDir) -> App {
        let root = temp.path().join("private");
        private_dir(&root).unwrap();
        App {
            desktop_boot: None,
            auth: Auth::open(&root, Some(PASSWORD.into()), None, "/".into(), false).unwrap(),
            store: Store::open(root.join("profiles")).unwrap(),
            supervisor: Supervisor::new(root.join("runtime")),
            local_stats: local_stats::Monitor::default(),
            telemetry: telemetry::TelemetryManager::new(root.join("telemetry.json")).unwrap(),
            versions: VersionManager::new(root.join("versions")).unwrap(),
            updates: app_updates::UpdateDownloads::new(root.join("updates")).unwrap(),
            exports: exports::ExportDownloads::new(),
            root,
            update_mode: app_updates::UpdateMode::Desktop,
            shutdown: watch::channel(false).0,
            mutation: Arc::new(RwLock::new(())),
            profile_ops: Arc::new(Mutex::new(std::collections::HashMap::new())),
            lifecycle_slots: Arc::new(tokio::sync::Semaphore::new(32)),
            download: watch::channel(DownloadState {
                state: "idle".into(),
                message: None,
            })
            .0,
            metrics: Arc::new(RwLock::new(None)),
            metrics_cache: Arc::new(Mutex::new(None)),
        }
    }

    #[tokio::test]
    async fn diagnostics_need_auth_csrf_and_explain_skipped_autostart() {
        let temp = tempfile::tempdir().unwrap();
        let mut app = fixture_app(&temp);
        app.supervisor = app
            .supervisor
            .with_journal(Journal::open(app.root.join("diagnostics")));
        let router = router(app.clone());
        let path = "/api/v1/diagnostics";
        let clear = "/api/v1/diagnostics/clear";
        let anon = router
            .clone()
            .oneshot(request(Method::GET, path, None, None, None))
            .await
            .unwrap();
        assert_eq!(anon.status(), StatusCode::UNAUTHORIZED);
        let (cookie, token) = session(&router).await;
        let denied = router
            .clone()
            .oneshot(request(Method::POST, clear, Some(&cookie), None, None))
            .await
            .unwrap();
        assert_eq!(denied.status(), StatusCode::FORBIDDEN);
        let p = app
            .store
            .create(ProfileInput {
                name: "private-display-name".into(),
                enabled: true,
                auto_start: true,
                version: "0.72.1".into(),
                config_toml: "serverAddr='127.0.0.1'\nauth.token='sensitive-fixture'\n".into(),
            })
            .await
            .unwrap();
        startup(app.clone(), false).await;
        let result = router
            .clone()
            .oneshot(request(Method::GET, path, Some(&cookie), None, None))
            .await
            .unwrap();
        assert_eq!(result.status(), StatusCode::OK);
        let body = to_bytes(result.into_body(), 1024 * 1024).await.unwrap();
        let view: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(view["healthy"], true);
        assert!(
            view["events"]
                .as_array()
                .unwrap()
                .iter()
                .any(|e| e["code"] == "core_unavailable" && e["profile_id"] == p.id)
        );
        assert!(!view.to_string().contains("sensitive-fixture"));
        assert!(!view.to_string().contains("private-display-name"));
        assert_eq!(app.supervisor.statuses().await[0].state, "error");
        let cleared = router
            .oneshot(request(
                Method::POST,
                clear,
                Some(&cookie),
                Some(&token),
                None,
            ))
            .await
            .unwrap();
        assert_eq!(cleared.status(), StatusCode::OK);
        assert_eq!(app.supervisor.journal.snapshot().await["events"], json!([]));
        assert!(!app.supervisor.logs(&p.id).await.is_empty());
        assert_eq!(
            app.store.get(&p.id).await.unwrap().config_toml,
            p.config_toml
        );
        app.supervisor.journal.close(true).await;
    }

    #[tokio::test]
    async fn local_stats_requires_auth_and_works_without_dashboard() {
        let temp = tempfile::tempdir().unwrap();
        let router = router(fixture_app(&temp));
        let url = "/api/v1/telemetry/local";
        let unauthorized = router
            .clone()
            .oneshot(request(Method::GET, url, None, None, None))
            .await
            .unwrap();
        assert_eq!(unauthorized.status(), StatusCode::UNAUTHORIZED);
        let (cookie, _) = session(&router).await;
        let response = router
            .oneshot(request(Method::GET, url, Some(&cookie), None, None))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
        let value: Value = serde_json::from_slice(&body).unwrap();
        assert!(value["sampled_at"].is_u64());
        assert_eq!(value["profiles"], json!([]));
        for nic in value["interfaces"].as_array().unwrap() {
            assert_eq!(nic.as_object().unwrap().len(), 5);
            assert!(nic["id"].is_string() && nic["name"].is_string());
            assert!(nic["received_bytes"].is_u64() && nic["sent_bytes"].is_u64());
            assert!(nic["up"].is_boolean());
        }
    }

    #[tokio::test]
    async fn actual_router_verified_attachment_auth_session_and_head_guard() {
        let temp = tempfile::tempdir().unwrap();
        let app = fixture_app(&temp);
        let router = router(app.clone());
        let prep = "/api/v1/app-update/prepare";
        let unauthorized = router
            .clone()
            .oneshot(request(
                Method::POST,
                prep,
                None,
                None,
                Some(json!({"version":"999.0.0"})),
            ))
            .await
            .unwrap();
        assert_eq!(unauthorized.status(), StatusCode::UNAUTHORIZED);
        let (cookie_a, csrf_a) = session(&router).await;
        let (cookie_b, _csrf_b) = session(&router).await;
        let forbidden = router
            .clone()
            .oneshot(request(
                Method::POST,
                prep,
                Some(&cookie_a),
                None,
                Some(json!({"version":"999.0.0"})),
            ))
            .await
            .unwrap();
        assert_eq!(forbidden.status(), StatusCode::FORBIDDEN);
        let invalid = router
            .clone()
            .oneshot(request(
                Method::POST,
                prep,
                Some(&cookie_a),
                Some(&csrf_a),
                Some(json!({"version":"invalid"})),
            ))
            .await
            .unwrap();
        assert_eq!(invalid.status(), StatusCode::BAD_REQUEST);
        // Synthetic data enters only via the cfg(test) package issuer, then is
        // delivered through the actual production authenticated attachment route.
        let bytes = b"FrpPilot test package bytes; not an executable";
        let ticket = app
            .updates
            .issue_test_package(&csrf_a, bytes)
            .await
            .unwrap();
        let url = format!("/api/v1/app-update/download/{}", ticket.ticket);
        let anonymous = router
            .clone()
            .oneshot(request(Method::GET, &url, None, None, None))
            .await
            .unwrap();
        assert_eq!(anonymous.status(), StatusCode::UNAUTHORIZED);
        let head = router
            .clone()
            .oneshot(request(Method::HEAD, &url, Some(&cookie_a), None, None))
            .await
            .unwrap();
        assert_eq!(head.status(), StatusCode::METHOD_NOT_ALLOWED);
        let wrong = router
            .clone()
            .oneshot(request(Method::GET, &url, Some(&cookie_b), None, None))
            .await
            .unwrap();
        assert_eq!(wrong.status(), StatusCode::BAD_REQUEST);
        let response = router
            .clone()
            .oneshot(request(Method::GET, &url, Some(&cookie_a), None, None))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers()[header::CONTENT_TYPE],
            "application/octet-stream"
        );
        assert_eq!(
            response.headers()[header::CONTENT_LENGTH],
            bytes.len().to_string()
        );
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        assert_eq!(
            response.headers()[header::CONTENT_DISPOSITION],
            format!("attachment; filename=\"{}\"", ticket.name)
        );
        assert_eq!(response.headers()["x-frp-pilot-sha256"], ticket.sha256);
        assert_eq!(response.headers()["x-frp-pilot-version"], "999.0.0");
        let delivered = to_bytes(response.into_body(), 4096).await.unwrap();
        assert_eq!(delivered.as_ref(), bytes);
        use sha2::Digest;
        assert_eq!(
            format!("{:x}", sha2::Sha256::digest(&delivered)),
            ticket.sha256
        );
        let replay = router
            .clone()
            .oneshot(request(Method::GET, &url, Some(&cookie_a), None, None))
            .await
            .unwrap();
        assert_eq!(replay.status(), StatusCode::BAD_REQUEST);
        let unused = app
            .updates
            .issue_test_package(&csrf_a, b"unused")
            .await
            .unwrap();
        app.updates.discard_pending().await;
        let invalidated = router
            .clone()
            .oneshot(request(
                Method::GET,
                &format!("/api/v1/app-update/download/{}", unused.ticket),
                Some(&cookie_a),
                None,
                None,
            ))
            .await
            .unwrap();
        assert_eq!(invalidated.status(), StatusCode::BAD_REQUEST);
        // Same-origin text export routes, including real server-side backup.
        let prep = "/api/v1/exports/prepare";
        let request_body = json!({"name":"frpc.toml","text":"# Non-secret native export fixture"});
        let denied = router
            .clone()
            .oneshot(request(
                Method::POST,
                prep,
                None,
                None,
                Some(request_body.clone()),
            ))
            .await
            .unwrap();
        assert_eq!(denied.status(), StatusCode::UNAUTHORIZED);
        let denied = router
            .clone()
            .oneshot(request(
                Method::POST,
                prep,
                Some(&cookie_a),
                None,
                Some(request_body.clone()),
            ))
            .await
            .unwrap();
        assert_eq!(denied.status(), StatusCode::FORBIDDEN);
        let invalid = router
            .clone()
            .oneshot(request(
                Method::POST,
                prep,
                Some(&cookie_a),
                Some(&csrf_a),
                Some(json!({"name":"../danger.exe","text":"fixture"})),
            ))
            .await
            .unwrap();
        assert_eq!(invalid.status(), StatusCode::BAD_REQUEST);
        let prepared = router
            .clone()
            .oneshot(request(
                Method::POST,
                prep,
                Some(&cookie_a),
                Some(&csrf_a),
                Some(request_body),
            ))
            .await
            .unwrap();
        assert_eq!(prepared.status(), StatusCode::OK);
        let value: Value =
            serde_json::from_slice(&to_bytes(prepared.into_body(), 4096).await.unwrap()).unwrap();
        assert_eq!(value["name"], "frpc.toml");
        assert_eq!(value["expires_in_seconds"], 60);
        let ticket = value["ticket"].as_str().unwrap();
        assert_eq!(ticket.len(), 43);
        let url = format!("/api/v1/exports/download/{ticket}");
        assert_eq!(
            router
                .clone()
                .oneshot(request(Method::GET, &url, None, None, None))
                .await
                .unwrap()
                .status(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            router
                .clone()
                .oneshot(request(Method::HEAD, &url, Some(&cookie_a), None, None))
                .await
                .unwrap()
                .status(),
            StatusCode::METHOD_NOT_ALLOWED
        );
        assert_eq!(
            router
                .clone()
                .oneshot(request(Method::GET, &url, Some(&cookie_b), None, None))
                .await
                .unwrap()
                .status(),
            StatusCode::BAD_REQUEST
        );
        let response = router
            .clone()
            .oneshot(request(Method::GET, &url, Some(&cookie_a), None, None))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers()[header::CONTENT_DISPOSITION],
            "attachment; filename=\"frpc.toml\""
        );
        assert_eq!(
            response.headers()[header::CONTENT_TYPE],
            "application/octet-stream"
        );
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        assert_eq!(
            to_bytes(response.into_body(), 4096).await.unwrap().as_ref(),
            b"# Non-secret native export fixture"
        );
        assert_eq!(
            router
                .clone()
                .oneshot(request(Method::GET, &url, Some(&cookie_a), None, None))
                .await
                .unwrap()
                .status(),
            StatusCode::BAD_REQUEST
        );
        let backup = router
            .clone()
            .oneshot(request(
                Method::POST,
                prep,
                Some(&cookie_a),
                Some(&csrf_a),
                Some(json!({"name":"frp-pilot-template.json"})),
            ))
            .await
            .unwrap();
        assert_eq!(backup.status(), StatusCode::OK);
        let ticket: Value =
            serde_json::from_slice(&to_bytes(backup.into_body(), 4096).await.unwrap()).unwrap();
        let url = format!(
            "/api/v1/exports/download/{}",
            ticket["ticket"].as_str().unwrap()
        );
        let backup = router
            .clone()
            .oneshot(request(Method::GET, &url, Some(&cookie_a), None, None))
            .await
            .unwrap();
        assert_eq!(backup.status(), StatusCode::OK);
        let payload: Value =
            serde_json::from_slice(&to_bytes(backup.into_body(), 4096).await.unwrap()).unwrap();
        assert_eq!(payload["redacted"], true);
        assert_eq!(payload["profiles"].as_array().unwrap().len(), 0);
    }
}

#[cfg(test)]
mod version_recovery_route_tests {
    use super::*;

    #[tokio::test]
    async fn quarantine_requires_auth_csrf_and_rejects_exact_or_latest_profile_reference() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("private");
        private_dir(&root).unwrap();
        let password = "fixture-only-password";
        let app = App {
            desktop_boot: None,
            auth: Auth::open(&root, Some(password.into()), None, "/".into(), false).unwrap(),
            store: Store::open(root.join("profiles")).unwrap(),
            supervisor: Supervisor::new(root.join("runtime")),
            local_stats: local_stats::Monitor::default(),
            telemetry: telemetry::TelemetryManager::new(root.join("telemetry.json")).unwrap(),
            versions: VersionManager::new(root.join("versions")).unwrap(),
            updates: app_updates::UpdateDownloads::new(root.join("updates")).unwrap(),
            exports: exports::ExportDownloads::new(),
            root: root.clone(),
            update_mode: app_updates::UpdateMode::Desktop,
            shutdown: watch::channel(false).0,
            mutation: Arc::new(RwLock::new(())),
            profile_ops: Arc::new(Mutex::new(std::collections::HashMap::new())),
            lifecycle_slots: Arc::new(tokio::sync::Semaphore::new(32)),
            download: watch::channel(DownloadState {
                state: "idle".into(),
                message: None,
            })
            .0,
            metrics: Arc::new(RwLock::new(None)),
            metrics_cache: Arc::new(Mutex::new(None)),
        };
        let version = "0.61.0";
        let damaged = root.join("versions").join(version);
        private_dir(&damaged).unwrap();
        write_private_atomic(&damaged.join("LICENSE"), b"fixture-only damaged cache").unwrap();
        assert_eq!(
            version_problems(State(app.clone()), HeaderMap::new())
                .await
                .err()
                .unwrap()
                .0,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            quarantine_version(
                State(app.clone()),
                HeaderMap::new(),
                ApiPath(version.into())
            )
            .await
            .err()
            .unwrap()
            .0,
            StatusCode::UNAUTHORIZED
        );

        let mut headers = HeaderMap::new();
        headers.insert(header::HOST, HeaderValue::from_static("127.0.0.1:8877"));
        headers.insert(
            header::ORIGIN,
            HeaderValue::from_static("http://127.0.0.1:8877"),
        );
        let (cookie, session) = app.auth.login(&headers, password.into()).await.unwrap();
        headers.insert(
            header::COOKIE,
            HeaderValue::from_str(cookie.to_str().unwrap().split(';').next().unwrap()).unwrap(),
        );

        assert_eq!(
            quarantine_version(State(app.clone()), headers.clone(), ApiPath(version.into()))
                .await
                .err()
                .unwrap()
                .0,
            StatusCode::FORBIDDEN
        );
        headers.insert(
            "x-csrf-token",
            HeaderValue::from_str(&session.csrf_token.unwrap()).unwrap(),
        );
        for referenced in ["latest", version] {
            let profile = app
                .store
                .create(ProfileInput {
                    name: "fixture".into(),
                    enabled: false,
                    auto_start: false,
                    version: referenced.into(),
                    config_toml: "serverAddr='127.0.0.1'".into(),
                })
                .await
                .unwrap();
            let problems = version_problems(State(app.clone()), headers.clone())
                .await
                .unwrap()
                .0;
            assert_eq!(problems[0]["version"], version);
            assert_eq!(problems[0]["blocked_by_profiles"], true);
            assert_eq!(problems[0]["can_quarantine"], false);
            assert_eq!(
                quarantine_version(State(app.clone()), headers.clone(), ApiPath(version.into()))
                    .await
                    .err()
                    .unwrap()
                    .0,
                StatusCode::CONFLICT
            );
            assert!(damaged.exists());
            app.store.delete(&profile.id).await.unwrap();
        }
        let problems = version_problems(State(app.clone()), headers.clone())
            .await
            .unwrap()
            .0;
        assert_eq!(problems[0]["can_quarantine"], true);
        let result =
            quarantine_version(State(app.clone()), headers.clone(), ApiPath(version.into()))
                .await
                .unwrap()
                .0;
        assert_eq!(result["status"], "quarantined");
        assert!(!damaged.exists());
        assert!(!result.to_string().contains(root.to_str().unwrap()));
        assert!(
            version_problems(State(app.clone()), headers)
                .await
                .unwrap()
                .0
                .as_array()
                .unwrap()
                .is_empty()
        );

        // Profile pinning must choose the highest intact semver, not the
        // newest corrupt directory or lexical version ordering.
        use sha2::Digest;
        let mut executable = vec![0u8; 128];
        let machine = if std::env::consts::ARCH == "x86_64" {
            0x8664u16
        } else {
            0xaa64u16
        };
        let file_name = if cfg!(windows) {
            executable[..2].copy_from_slice(b"MZ");
            executable[60..64].copy_from_slice(&64u32.to_le_bytes());
            executable[64..68].copy_from_slice(b"PE\0\0");
            executable[68..70].copy_from_slice(&machine.to_le_bytes());
            executable[86] = 2;
            executable[88] = 0x0b;
            executable[89] = 2;
            "frpc.exe"
        } else {
            executable[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
            executable[16] = 2;
            executable[18] = if std::env::consts::ARCH == "x86_64" {
                62
            } else {
                183
            };
            "frpc"
        };
        let hash = format!("{:x}", sha2::Sha256::digest(&executable));
        for version in ["1.2.9", "1.2.10"] {
            let dir = root.join("versions").join(version);
            private_dir(&dir).unwrap();
            write_private_atomic(&dir.join("LICENSE"), b"fixture").unwrap();
            write_private_atomic(&dir.join(file_name), &executable).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(dir.join(file_name), fs::Permissions::from_mode(0o700))
                    .unwrap();
            }
            write_private_atomic(&dir.join("receipt.json"),&serde_json::to_vec(&json!({"version":version,"installed_at":1,"sha256":"ab".repeat(32),"binary_sha256":hash})).unwrap()).unwrap();
        }
        private_dir(&root.join("versions").join("1.3.0")).unwrap();
        let profile = app
            .store
            .create(ProfileInput {
                name: "pin fixture".into(),
                enabled: true,
                auto_start: false,
                version: "latest".into(),
                config_toml: "serverAddr='127.0.0.1'".into(),
            })
            .await
            .unwrap();
        let pinned = pinned_profile(&app, &profile.id).await.unwrap();
        assert_eq!(pinned.version, "1.2.10");
        assert_eq!(app.store.get(&profile.id).await.unwrap().version, "1.2.10");
    }
}
