mod app_updates;
mod auth;
mod backup;
mod config;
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
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Redirect, Response},
    routing::{delete, get, post},
};
use clap::Parser;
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
    #[arg(long)]
    desktop: bool,
    #[arg(long, default_value = "/", env = "FRP_PILOT_COOKIE_PATH")]
    cookie_path: String,
    #[arg(long, env = "FRP_PILOT_SECURE_COOKIE")]
    secure_cookie: bool,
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
    store: Store,
    supervisor: Supervisor,
    telemetry: telemetry::TelemetryManager,
    versions: VersionManager,
    root: PathBuf,
    update_mode: app_updates::UpdateMode,
    shutdown: watch::Sender<bool>,
    mutation: Arc<Mutex<()>>,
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
async fn health() -> Json<Value> {
    Json(
        json!({"version":env!("CARGO_PKG_VERSION"),"platform":std::env::consts::OS,"arch":std::env::consts::ARCH,"setup_required":false}),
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
async fn list_profiles(State(a): State<App>, h: HeaderMap) -> ApiResult<Json<Value>> {
    guard(&a, &h, false)?;
    response(a.store.list_summaries().await)
}
async fn get_profile(
    State(a): State<App>,
    h: HeaderMap,
    ApiPath(id): ApiPath<String>,
) -> ApiResult<Json<Value>> {
    guard(&a, &h, false)?;
    response(a.store.get(&id).await?)
}
async fn create_profile(
    State(a): State<App>,
    h: HeaderMap,
    Json(i): Json<ProfileInput>,
) -> ApiResult<Json<Value>> {
    guard(&a, &h, true)?;
    let _g = a.mutation.lock().await;
    ensure_running(&a)?;
    response(a.store.create(i).await?)
}
async fn update_profile(
    State(a): State<App>,
    h: HeaderMap,
    ApiPath(id): ApiPath<String>,
    Json(i): Json<ProfileInput>,
) -> ApiResult<Json<Value>> {
    guard(&a, &h, true)?;
    let _g = a.mutation.lock().await;
    ensure_running(&a)?;
    i.validate()?;
    let _ = a.store.get(&id).await?;
    // Never change the on-disk config beneath an active instance. Disable may
    // stop it explicitly; other edits require a deliberate stop before saving.
    let live = a.supervisor.statuses().await.iter().any(|s| {
        s.profile_id == id
            && (s.pid.is_some() || matches!(s.state.as_str(), "running" | "starting" | "stopping"))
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
    response(a.store.update(&id, i).await?)
}
async fn delete_profile(
    State(a): State<App>,
    h: HeaderMap,
    ApiPath(id): ApiPath<String>,
) -> ApiResult<Json<Value>> {
    guard(&a, &h, true)?;
    let _g = a.mutation.lock().await;
    ensure_running(&a)?;
    let _ = a.store.get(&id).await?;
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
}
async fn clone_profile(
    State(a): State<App>,
    h: HeaderMap,
    ApiPath(id): ApiPath<String>,
) -> ApiResult<Json<Value>> {
    guard(&a, &h, true)?;
    let _g = a.mutation.lock().await;
    ensure_running(&a)?;
    response(a.store.clone_profile(&id).await?)
}
async fn pinned_profile(a: &App, id: &str) -> Result<Profile> {
    let p = a.store.get(id).await?;
    if !p.enabled {
        bail!("Enable this profile before starting it")
    }
    if p.version != "latest" {
        return Ok(p);
    }
    let installed = a.versions.installed().await?;
    let version = installed
        .first()
        .context("No installed verified frpc version; complete initial download or install one")?
        .version
        .clone();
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
async fn start_profile(
    State(a): State<App>,
    h: HeaderMap,
    ApiPath(id): ApiPath<String>,
) -> ApiResult<Json<Value>> {
    guard(&a, &h, true)?;
    let _g = a.mutation.lock().await;
    ensure_running(&a)?;
    let p = pinned_profile(&a, &id).await?;
    let exe = a.versions.executable(&p.version).await?;
    response(a.supervisor.start(&p, &exe).await?)
}
async fn stop_profile(
    State(a): State<App>,
    h: HeaderMap,
    ApiPath(id): ApiPath<String>,
) -> ApiResult<Json<Value>> {
    guard(&a, &h, true)?;
    let _g = a.mutation.lock().await;
    ensure_running(&a)?;
    let _ = a.store.get(&id).await?;
    response(a.supervisor.stop(&id).await?)
}
async fn restart_profile(
    State(a): State<App>,
    h: HeaderMap,
    ApiPath(id): ApiPath<String>,
) -> ApiResult<Json<Value>> {
    guard(&a, &h, true)?;
    let _g = a.mutation.lock().await;
    ensure_running(&a)?;
    let p = pinned_profile(&a, &id).await?;
    let exe = a.versions.executable(&p.version).await?;
    response(a.supervisor.restart(&p, &exe).await?)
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
async fn runtime(State(a): State<App>, h: HeaderMap) -> ApiResult<Json<Value>> {
    guard(&a, &h, false)?;
    let current = a.supervisor.statuses().await;
    let mut all = current;
    for p in a.store.list_summaries().await {
        if !all.iter().any(|s| s.profile_id == p.id) {
            let mut status = RuntimeStatus::stopped(&p.id);
            status.login_fail_exit = p.login_fail_exit;
            all.push(status);
        }
    }
    response(all)
}
async fn logs(
    State(a): State<App>,
    h: HeaderMap,
    ApiPath(id): ApiPath<String>,
) -> ApiResult<Json<Value>> {
    guard(&a, &h, false)?;
    let _ = a.store.get(&id).await?;
    response(a.supervisor.logs(&id).await)
}
async fn installed(State(a): State<App>, h: HeaderMap) -> ApiResult<Json<Value>> {
    guard(&a, &h, false)?;
    response(a.versions.installed().await?)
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
    let _g = a.mutation.lock().await;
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
    let _g = a.mutation.lock().await;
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
    let _g = a.mutation.lock().await;
    ensure_running(&a)?;
    response(backup::import(&a.store, req).await?)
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
    let _g = a.mutation.lock().await;
    ensure_running(&a)?;
    response(a.telemetry.create_source(i).await?)
}
async fn update_telemetry_source(
    State(a): State<App>,
    h: HeaderMap,
    ApiPath(id): ApiPath<String>,
    Json(i): Json<telemetry::SourceInput>,
) -> ApiResult<Json<Value>> {
    guard(&a, &h, true)?;
    let _g = a.mutation.lock().await;
    ensure_running(&a)?;
    response(a.telemetry.update_source(&id, i).await?)
}
async fn remove_telemetry_source(
    State(a): State<App>,
    h: HeaderMap,
    ApiPath(id): ApiPath<String>,
) -> ApiResult<Json<Value>> {
    guard(&a, &h, true)?;
    let _g = a.mutation.lock().await;
    ensure_running(&a)?;
    a.telemetry.remove_source(&id).await?;
    response(json!({"ok":true}))
}
async fn bind_telemetry(
    State(a): State<App>,
    h: HeaderMap,
    ApiPath(id): ApiPath<String>,
    Json(i): Json<TelemetryBinding>,
) -> ApiResult<Json<Value>> {
    guard(&a, &h, true)?;
    let _g = a.mutation.lock().await;
    ensure_running(&a)?;
    if i.source_id.is_some() {
        let _ = a.store.get(&id).await?;
    }
    a.telemetry.bind(&id, i.source_id.as_deref()).await?;
    response(json!({"ok":true}))
}
async fn telemetry_sample(State(a): State<App>, h: HeaderMap) -> ApiResult<Json<Value>> {
    guard(&a, &h, false)?;
    let profiles = a.store.list().await;
    response(
        tokio::select! {s=a.telemetry.sample(&profiles,&a.supervisor)=>s,_=cancelled(&a.shutdown)=>return Err(ApiError(StatusCode::SERVICE_UNAVAILABLE,"Service is shutting down".into()))},
    )
}
async fn app_update(State(a): State<App>, h: HeaderMap) -> ApiResult<Json<Value>> {
    guard(&a, &h, false)?;
    response(
        tokio::select! {v=app_updates::check(a.update_mode)=>v?,_=cancelled(&a.shutdown)=>return Err(ApiError(StatusCode::SERVICE_UNAVAILABLE,"Service is shutting down".into()))},
    )
}
fn router(a: App) -> Router {
    let api = Router::new()
        .route("/health", get(health))
        .route("/session", get(session))
        .route("/login", post(login))
        .route("/logout", post(logout))
        .route("/password", post(password))
        .route("/profiles", get(list_profiles).post(create_profile))
        .route(
            "/profiles/{id}",
            get(get_profile)
                .patch(update_profile)
                .delete(delete_profile),
        )
        .route("/profiles/{id}/clone", post(clone_profile))
        .route("/profiles/{id}/start", post(start_profile))
        .route("/profiles/{id}/stop", post(stop_profile))
        .route("/profiles/{id}/restart", post(restart_profile))
        .route("/profiles/{id}/logs", get(logs))
        .route("/profiles/{id}/client-status", get(client_status))
        .route("/runtime", get(runtime))
        .route("/backup", get(export_profiles))
        .route(
            "/backup/import",
            post(import_profiles).layer(axum::extract::DefaultBodyLimit::max(17 * 1024 * 1024)),
        )
        .route("/app-update", get(app_update))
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
        .route("/telemetry", get(telemetry_sample))
        .route("/versions/installed", get(installed))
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
    // An interactive install can win the startup race. Wait for that manager-
    // owned job rather than returning early and skipping every auto-start profile.
    tokio::select! {_=wait_for_download(&a.download)=>{},_=cancelled(&a.shutdown)=>return}
    if auto_download && a.versions.installed().await.is_ok_and(|v| v.is_empty()) {
        if let Some(done) = begin_install(&a, "latest".into()) {
            tokio::select! {_=done=>{},_=cancelled(&a.shutdown)=>return}
        } else {
            tokio::select! {_=wait_for_download(&a.download)=>{},_=cancelled(&a.shutdown)=>return}
        }
    }
    for p in a
        .store
        .list_summaries()
        .await
        .into_iter()
        .filter(|p| p.enabled && p.auto_start)
    {
        let _g = a.mutation.lock().await;
        if ensure_running(&a).is_err() {
            return;
        }
        if !a
            .store
            .get(&p.id)
            .await
            .is_ok_and(|p| p.enabled && p.auto_start)
        {
            continue;
        }
        if let Ok(p) = pinned_profile(&a, &p.id).await {
            if let Ok(exe) = a.versions.executable(&p.version).await {
                if let Err(e) = a.supervisor.start(&p, &exe).await {
                    tracing::warn!(profile=%p.id,error=%e,"automatic connection failed")
                }
            }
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
    if directories::BaseDirs::new().is_some_and(|x| x.home_dir() == p.as_path()) {
        bail!("data directory must be dedicated to FRP Pilot, not home")
    }
    private_dir(&p)?;
    let canon = fs::canonicalize(&p)?;
    Ok(canon)
}
async fn signal(desktop: bool) {
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    if desktop {
        std::thread::spawn(move || {
            use std::io::Read;
            let mut b = [0u8; 256];
            while let Ok(n) = std::io::stdin().read(&mut b) {
                if n == 0 {
                    break;
                }
            }
            let _ = tx.send(());
        });
    }
    #[cfg(unix)]
    {
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("install TERM handler");
        tokio::select! {_=tokio::signal::ctrl_c()=>{},_=term.recv()=>{},_=rx,if desktop=>{}}
    }
    #[cfg(not(unix))]
    {
        tokio::select! {_=tokio::signal::ctrl_c()=>{},_=rx,if desktop=>{}}
    }
}
async fn wait_shutdown(mut rx: watch::Receiver<bool>) {
    if !*rx.borrow() {
        let _ = rx.wait_for(|v| *v).await;
    }
}
async fn serve_bounded<F>(server: F, a: &App, desktop: bool) -> Result<()>
where
    F: std::future::IntoFuture<Output = std::io::Result<()>>,
{
    let server = server.into_future();
    tokio::pin!(server);
    tokio::select! {r=&mut server=>{a.shutdown.send_replace(true);r?;},_=signal(desktop)=>{
     a.shutdown.send_replace(true);
     match tokio::time::timeout(Duration::from_secs(18),&mut server).await{Ok(r)=>r?,Err(_)=>tracing::warn!("HTTP drain deadline exceeded; proceeding with owned process cleanup")}
    }}
    Ok(())
}
#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();
    let args = Args::parse();
    if !args.bind.ip().is_loopback() && !args.allow_remote && args.unix_socket.is_none() {
        bail!("non-loopback bind requires --allow-remote; use a trusted TLS reverse proxy")
    }
    if args.desktop && (!args.bind.ip().is_loopback() || args.unix_socket.is_some()) {
        bail!("desktop requires loopback TCP")
    }
    let root = data_path(args.data_dir)?;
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
    let (shutdown, _) = watch::channel(false);
    let a = App {
        auth,
        shutdown,
        store: Store::open(root.join("profiles"))?,
        supervisor: Supervisor::new(root.join("runtime")),
        telemetry: telemetry::TelemetryManager::new(root.join("telemetry.json"))?,
        versions: VersionManager::new(root.join("versions"))?,
        root: root.clone(),
        update_mode: if args.desktop {
            app_updates::UpdateMode::Desktop
        } else if args.unix_socket.is_some() {
            app_updates::UpdateMode::Nas
        } else {
            app_updates::UpdateMode::Web
        },
        mutation: Arc::new(Mutex::new(())),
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
    let background;
    let server_result;
    if let Some(socket) = args.unix_socket {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if !socket.is_absolute() {
                bail!("Unix socket path must be absolute")
            }
            if fs::symlink_metadata(&socket).is_ok() {
                bail!("socket path already exists; verify stale socket manually")
            }
            let listener = tokio::net::UnixListener::bind(&socket)?;
            fs::set_permissions(&socket, fs::Permissions::from_mode(0o600))?;
            println!("FRP_PILOT_READY unix:{}", socket.display());
            background = tokio::spawn(startup(a.clone(), !args.no_auto_download));
            let owner = fs::symlink_metadata(&socket)?;
            let result = serve_bounded(
                axum::serve(listener, api)
                    .with_graceful_shutdown(wait_shutdown(a.shutdown.subscribe())),
                &a,
                args.desktop,
            )
            .await;
            use std::os::unix::fs::MetadataExt;
            if fs::symlink_metadata(&socket)
                .is_ok_and(|m| m.ino() == owner.ino() && m.dev() == owner.dev())
            {
                let _ = fs::remove_file(socket);
            }
            server_result = result;
        }
        #[cfg(not(unix))]
        {
            let _ = socket;
            bail!("Unix socket mode is only supported on Unix")
        }
    } else {
        let listener = tokio::net::TcpListener::bind(args.bind).await?;
        println!("FRP_PILOT_READY http://{}/", listener.local_addr()?);
        if root.join("initial-admin-password.txt").exists() {
            tracing::info!("initial credential file exists in private application directory")
        }
        background = tokio::spawn(startup(a.clone(), !args.no_auto_download));
        server_result = serve_bounded(
            axum::serve(listener, api)
                .with_graceful_shutdown(wait_shutdown(a.shutdown.subscribe())),
            &a,
            args.desktop,
        )
        .await;
    }
    background.abort();
    let _ = background.await;
    // The detached installer observes shutdown even if its HTTP waiter vanished.
    if tokio::time::timeout(Duration::from_secs(5), wait_for_download(&a.download))
        .await
        .is_err()
    {
        tracing::warn!("Download finalization deadline exceeded; continuing process cleanup");
    }
    let _g = tokio::time::timeout(Duration::from_secs(8), a.mutation.lock())
        .await
        .context("mutation drain deadline exceeded")?;
    tokio::time::timeout(Duration::from_secs(30), a.supervisor.stop_all())
        .await
        .context("process cleanup deadline exceeded")??;
    drop(lock);
    server_result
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
