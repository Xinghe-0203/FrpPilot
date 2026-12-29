//! Multi-server, explicitly bound, ownership-checked FRPS telemetry.
//! Prometheus labels contain only proxy name/type; current owner is verified
//! against FRPS v0.72.1 V2 proxy status and the managed frpc's local admin API.
//! Cumulative series are never attributed as profile lifetime totals.
use crate::{metrics, store, supervisor::Supervisor};
use anyhow::{Context, Result, bail, ensure};
use reqwest::{Client, Url};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs::{self, File},
    io::Read,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::{
    sync::{Mutex, Semaphore},
    task::JoinSet,
};
use uuid::Uuid;

const MAX_SOURCES: usize = 16;
const MAX_REGISTRY: u64 = 1024 * 1024;
const MAX_RESPONSE: usize = 2 * 1024 * 1024;
const MAX_OWNER_PAGES: usize = 4;
const PAGE_SIZE: usize = 200;
const CACHE_TTL: Duration = Duration::from_secs(5);
const MAX_INTERVAL: Duration = Duration::from_secs(30);

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceInput {
    pub name: String,
    pub server_url: String,
    pub username: Option<String>,
    pub password: Option<String>,
    #[serde(default)]
    pub clear_password: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct SourceView {
    pub id: String,
    pub name: String,
    pub server_url: String,
    pub username: Option<String>,
    pub has_password: bool,
}

#[derive(Clone, Serialize, Deserialize)]
struct Source {
    id: String,
    name: String,
    server_url: String,
    username: Option<String>,
    password: Option<String>,
}
impl Source {
    fn view(&self) -> SourceView {
        SourceView {
            id: self.id.clone(),
            name: self.name.clone(),
            server_url: self.server_url.clone(),
            username: self.username.clone(),
            has_password: self.password.is_some(),
        }
    }
    fn metrics(&self) -> metrics::MetricsConfig {
        metrics::MetricsConfig {
            server_url: self.server_url.clone(),
            username: self.username.clone(),
            password: self.password.clone(),
        }
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct Registry {
    revision: u64,
    sources: BTreeMap<String, Source>,
    bindings: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct TelemetrySettings {
    pub sources: Vec<SourceView>,
    pub bindings: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct SourceStatus {
    pub counter_scope: Option<&'static str>,
    pub source_id: String,
    pub name: String,
    pub status: String,
    pub sampled_at: Option<u64>,
    pub server_started_at: Option<u64>,
    pub warning: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ProxyTelemetry {
    pub profile_id: String,
    pub source_id: Option<String>,
    pub name: String,
    pub effective_name: String,
    pub proxy_type: String,
    pub attribution: String,
    pub warning: Option<String>,
    pub status: Option<String>,
    pub current_connections: Option<u64>,
    /// Server process series (may include previous owners), not profile lifetime total.
    pub server_series_in_bytes: Option<u64>,
    pub server_series_out_bytes: Option<u64>,
    /// Observed increment between consecutive ownership-verified samples only.
    pub observed_delta_in_bytes: Option<u64>,
    pub observed_delta_out_bytes: Option<u64>,
    pub sampled_at: Option<u64>,
    pub interval_start_at: Option<u64>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ProfileTelemetry {
    pub profile_id: String,
    pub expected_proxies: usize,
    pub verified_proxies: usize,
    pub delta_coverage: usize,
    /// Null unless every proxy has a valid observed delta for a common interval.
    pub observed_delta_in_bytes: Option<u64>,
    pub observed_delta_out_bytes: Option<u64>,
}

#[derive(Clone, Debug, Serialize)]
pub struct TelemetrySnapshot {
    pub sampled_at: u64,
    pub sources: Vec<SourceStatus>,
    pub profiles: Vec<ProfileTelemetry>,
    pub proxies: Vec<ProxyTelemetry>,
    pub counter_scope: &'static str,
    pub warning: &'static str,
}

#[derive(Clone)]
pub struct TelemetryManager {
    file: PathBuf,
    registry: Arc<Mutex<Registry>>,
    observation: Arc<Mutex<Observation>>,
    // Request-local credentials; reuse only the credential-free connection pool.
    client: Client,
}

#[derive(Default)]
struct Observation {
    revision: Option<u64>,
    cache: Option<(Instant, TelemetrySnapshot)>,
    previous: BTreeMap<SeriesKey, Baseline>,
}

type ProxyKey = (String, String);
type SeriesKey = (String, String, String, String); // source, profile, effective name, type

#[derive(Clone, Debug, PartialEq, Eq)]
struct Generation {
    pid: u32,
    runtime_started_at: u64,
    last_connected_at: u64,
    connect_attempts: u64,
    server_started_at: u64,
    owner: String,
    client_id: String,
    server_last_start: i64,
    server_last_close: i64,
    config_hash: [u8; 32],
}

#[derive(Clone)]
struct Baseline {
    generation: Generation,
    sampled_at: u64,
    seen: Instant,
    input: Option<u64>,
    output: Option<u64>,
}

#[derive(Clone)]
struct ProxySpec {
    name: String,
    effective_name: String,
    kind: String,
}
#[derive(Clone)]
struct ProfileSpec {
    profile_id: String,
    enabled: bool,
    user: String,
    client_id: Option<String>,
    config_hash: [u8; 32],
    proxies: Vec<ProxySpec>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
struct Owner {
    name: String,
    #[serde(default)]
    user: String,
    #[serde(default, rename = "clientID")]
    client_id: String,
    spec: OwnerSpec,
    status: OwnerStatus,
}
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
struct OwnerSpec {
    #[serde(rename = "type")]
    kind: String,
}
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
struct OwnerStatus {
    phase: String,
    #[serde(default, rename = "todayTrafficIn")]
    today_in: Option<u64>,
    #[serde(default, rename = "todayTrafficOut")]
    today_out: Option<u64>,
    #[serde(default, rename = "curConns")]
    connections: Option<u64>,
    #[serde(default, rename = "lastStartAt")]
    last_start: i64,
    #[serde(default, rename = "lastCloseAt")]
    last_close: i64,
}
#[derive(Deserialize)]
struct Envelope {
    code: u16,
    data: OwnerPage,
}
#[derive(Deserialize)]
struct OwnerPage {
    total: usize,
    page: usize,
    #[serde(rename = "pageSize")]
    page_size: usize,
    items: Vec<Owner>,
}

struct SourceSample {
    snapshot: metrics::MetricsSnapshot,
    stable_owners: BTreeMap<ProxyKey, Owner>,
}

impl TelemetryManager {
    pub fn new(file: PathBuf) -> Result<Self> {
        let parent = file.parent().context("Telemetry registry has no parent")?;
        store::private_dir(parent)?;
        let registry = match fs::symlink_metadata(&file) {
            Ok(_) => {
                store::check_private_file(&file)?;
                let mut bytes = Vec::new();
                File::open(&file)?
                    .take(MAX_REGISTRY + 1)
                    .read_to_end(&mut bytes)?;
                ensure!(
                    bytes.len() as u64 <= MAX_REGISTRY,
                    "Telemetry registry exceeds limit"
                );
                let value: Registry =
                    serde_json::from_slice(&bytes).context("Invalid private telemetry registry")?;
                validate_registry(&value)?;
                value
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Registry::default(),
            Err(err) => return Err(err.into()),
        };
        Ok(Self {
            file,
            registry: Arc::new(Mutex::new(registry)),
            observation: Arc::new(Mutex::new(Observation::default())),
            client: metrics::http_client()?,
        })
    }

    pub async fn settings(&self) -> TelemetrySettings {
        let registry = self.registry.lock().await;
        TelemetrySettings {
            sources: registry.sources.values().map(Source::view).collect(),
            bindings: registry.bindings.clone(),
        }
    }

    fn commit(&self, current: &mut Registry, mut next: Registry) -> Result<()> {
        next.revision = current
            .revision
            .checked_add(1)
            .context("Telemetry registry revision exhausted")?;
        validate_registry(&next)?;
        let bytes = serde_json::to_vec(&next)?;
        ensure!(
            bytes.len() as u64 <= MAX_REGISTRY,
            "Telemetry registry exceeds limit"
        );
        store::write_private_atomic(&self.file, &bytes)?;
        *current = next;
        Ok(())
    }

    pub async fn create_source(&self, input: SourceInput) -> Result<SourceView> {
        let mut registry = self.registry.lock().await;
        ensure!(
            registry.sources.len() < MAX_SOURCES,
            "Too many telemetry sources"
        );
        let source = build_source(Uuid::new_v4().to_string(), input, None)?;
        let view = source.view();
        let mut next = registry.clone();
        next.sources.insert(source.id.clone(), source);
        self.commit(&mut registry, next)?;
        Ok(view)
    }

    pub async fn update_source(&self, id: &str, input: SourceInput) -> Result<SourceView> {
        store::validate_id(id)?;
        let mut registry = self.registry.lock().await;
        let old = registry
            .sources
            .get(id)
            .context("Telemetry source not found")?;
        let source = build_source(id.into(), input, Some(old))?;
        let view = source.view();
        let mut next = registry.clone();
        next.sources.insert(id.into(), source);
        self.commit(&mut registry, next)?;
        Ok(view)
    }

    pub async fn remove_source(&self, id: &str) -> Result<()> {
        store::validate_id(id)?;
        let mut registry = self.registry.lock().await;
        ensure!(
            !registry.bindings.values().any(|v| v == id),
            "Unbind profiles before removing telemetry source"
        );
        let mut next = registry.clone();
        ensure!(
            next.sources.remove(id).is_some(),
            "Telemetry source not found"
        );
        self.commit(&mut registry, next)
    }

    pub async fn bind(&self, profile_id: &str, source_id: Option<&str>) -> Result<()> {
        store::validate_id(profile_id)?;
        let mut registry = self.registry.lock().await;
        if registry.bindings.get(profile_id).map(String::as_str) == source_id {
            return Ok(());
        }
        let mut next = registry.clone();
        if let Some(source) = source_id {
            store::validate_id(source)?;
            ensure!(
                next.sources.contains_key(source),
                "Telemetry source not found"
            );
            next.bindings.insert(profile_id.into(), source.into());
        } else {
            next.bindings.remove(profile_id);
        }
        self.commit(&mut registry, next)
    }

    /// Load full profiles only on a genuine cache miss, after acquiring the
    /// observation gate. Concurrent dashboard polls never clone the entire
    /// profile store while waiting for another sample to complete.
    pub async fn sample_store(
        &self,
        store: &store::Store,
        supervisor: &Supervisor,
    ) -> TelemetrySnapshot {
        self.sample_with(supervisor, || async {
            store
                .list()
                .await
                .into_iter()
                .filter_map(|p| profile_spec(&p))
                .collect()
        })
        .await
    }

    #[cfg(test)]
    async fn sample(
        &self,
        profiles: &[store::Profile],
        supervisor: &Supervisor,
    ) -> TelemetrySnapshot {
        self.sample_with(supervisor, || async {
            profiles.iter().filter_map(profile_spec).collect()
        })
        .await
    }

    async fn sample_with<F, Fut>(&self, supervisor: &Supervisor, load_specs: F) -> TelemetrySnapshot
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = Vec<ProfileSpec>>,
    {
        // Serialize observation/delta calculation, not the settings mutation lock.
        let mut obs = self.observation.lock().await;
        let registry_guard = self.registry.lock().await;
        if obs.revision == Some(registry_guard.revision) {
            if let Some((at, snapshot)) = &obs.cache {
                if at.elapsed() < CACHE_TTL {
                    return snapshot.clone();
                }
            }
        } else {
            obs.previous.clear();
            obs.revision = Some(registry_guard.revision);
        }
        // A cancelled refresh must neither expose an old snapshot under a new
        // revision nor allow the next delta to bridge an interrupted sample.
        obs.cache = None;
        let baselines = std::mem::take(&mut obs.previous);
        // Retain only the registry snapshot and prederived specs while polling
        // network endpoints. Never hold the store/settings locks during I/O.
        let registry = registry_guard.clone();
        drop(registry_guard);
        let mut specs = load_specs().await;
        let status_before = supervisor.statuses().await;
        let used: BTreeSet<_> = specs
            .iter()
            .filter_map(|p| registry.bindings.get(&p.profile_id).cloned())
            .collect();
        let targets: Vec<_> = used
            .iter()
            .filter_map(|id| registry.sources.get(id).cloned())
            .collect();
        let (samples, locals) = tokio::join!(
            sample_sources(targets, &self.client),
            sample_locals(&specs, &registry, supervisor, &self.client)
        );
        let status_after = supervisor.statuses().await;
        let before_by_id: HashMap<_, _> = status_before
            .iter()
            .map(|s| (s.profile_id.as_str(), s))
            .collect();
        let after_by_id: HashMap<_, _> = status_after
            .iter()
            .map(|s| (s.profile_id.as_str(), s))
            .collect();
        // FRPS uses the control session's run ID as the effective clientID
        // when none was explicitly configured. Never infer it from a name,
        // address, or the other clients visible in the dashboard.
        for spec in &mut specs {
            let before = before_by_id.get(spec.profile_id.as_str()).copied();
            let after = after_by_id.get(spec.profile_id.as_str()).copied();
            if spec.client_id.is_none() && stable_runtime(before, after).is_some() {
                spec.client_id = after.and_then(|status| status.run_id.clone());
            }
        }
        let mut source_statuses = Vec::new();
        for id in &used {
            if let Some(source) = registry.sources.get(id) {
                let result = samples.get(id);
                source_statuses.push(match result {
                    Some(Ok(sample)) => SourceStatus {
                        counter_scope: Some(sample.snapshot.counter_scope),
                        source_id: id.clone(),
                        name: source.name.clone(),
                        status: "available".into(),
                        sampled_at: Some(sample.snapshot.sampled_at),
                        server_started_at: sample.snapshot.server_started_at,
                        warning: sample.snapshot.warning.clone(),
                    },
                    Some(Err(error)) => SourceStatus {
                        counter_scope: None,
                        source_id: id.clone(),
                        name: source.name.clone(),
                        status: "unavailable".into(),
                        sampled_at: None,
                        server_started_at: None,
                        warning: Some(error.clone()),
                    },
                    None => SourceStatus {
                        counter_scope: None,
                        source_id: id.clone(),
                        name: source.name.clone(),
                        status: "unavailable".into(),
                        sampled_at: None,
                        server_started_at: None,
                        warning: Some("Telemetry sample deadline exceeded".into()),
                    },
                });
            }
        }
        let conflicts = collisions(&specs, &registry);
        let now = Instant::now();
        let mut proxies = Vec::new();
        let mut next = BTreeMap::new();
        for spec in &specs {
            let source_id = registry.bindings.get(&spec.profile_id);
            let source = source_id
                .and_then(|id| samples.get(id))
                .and_then(|r| r.as_ref().ok());
            let runtime = stable_runtime(
                before_by_id.get(spec.profile_id.as_str()).copied(),
                after_by_id.get(spec.profile_id.as_str()).copied(),
            );
            let local = locals.get(&spec.profile_id).map(local_running_index);
            for proxy in &spec.proxies {
                let mut row = ProxyTelemetry {
                    profile_id: spec.profile_id.clone(),
                    source_id: source_id.cloned(),
                    name: proxy.name.clone(),
                    effective_name: proxy.effective_name.clone(),
                    proxy_type: proxy.kind.clone(),
                    attribution: "unconfigured".into(),
                    warning: None,
                    status: None,
                    current_connections: None,
                    server_series_in_bytes: None,
                    server_series_out_bytes: None,
                    observed_delta_in_bytes: None,
                    observed_delta_out_bytes: None,
                    sampled_at: None,
                    interval_start_at: None,
                };
                let Some(source_id) = source_id else {
                    proxies.push(row);
                    continue;
                };
                if proxy.kind == "xtcp" {
                    row.attribution = "unsupported_direct".into();
                    row.warning = Some("Direct XTCP traffic bypasses FRPS".into());
                    proxies.push(row);
                    continue;
                }
                if conflicts
                    .names
                    .contains(&(source_id.clone(), proxy.effective_name.clone()))
                    || spec.client_id.as_ref().is_some_and(|client| {
                        conflicts.identities.contains(&(
                            source_id.clone(),
                            spec.user.clone(),
                            client.clone(),
                        ))
                    })
                {
                    row.attribution = "ambiguous".into();
                    row.warning = Some(
                        "Multiple configured profiles claim this source proxy name or client identity".into(),
                    );
                    proxies.push(row);
                    continue;
                }
                let Some(client_id) = spec.client_id.as_ref() else {
                    row.attribution = "client_id_missing".into();
                    row.warning =
                        Some("Set an explicit unique FRP clientID to verify ownership".into());
                    proxies.push(row);
                    continue;
                };
                let Some(source) = source else {
                    row.attribution = "unavailable".into();
                    proxies.push(row);
                    continue;
                };
                // Native FRPC 0.72.1 /api/status reports the original
                // config name; FRPS reports the user-prefixed registered name.
                let key = (proxy.effective_name.clone(), proxy.kind.clone());
                let owner = source.stable_owners.get(&key);
                if !spec.enabled
                    || runtime.is_none()
                    || !local.as_ref().is_some_and(|s| {
                        s.get(&(proxy.name.as_str(), proxy.kind.as_str())) == Some(&true)
                    })
                {
                    row.attribution = "client_unverified".into();
                    row.warning = Some("Managed client registration is not verified".into());
                    proxies.push(row);
                    continue;
                }
                let Some(owner) = owner.filter(|o| {
                    o.user == spec.user
                        && &o.client_id == client_id
                        && o.status.phase == "online"
                        && o.status.last_start > 0
                }) else {
                    row.attribution = "owner_unverified".into();
                    row.warning = Some("FRPS current proxy ownership not verified".into());
                    proxies.push(row);
                    continue;
                };
                // parse_metrics emits uniquely keyed rows in BTreeMap order.
                // Binary search avoids scanning every metric for every proxy.
                let metric = source
                    .snapshot
                    .proxies
                    .binary_search_by(|m| {
                        (m.name.as_str(), m.proxy_type.as_str())
                            .cmp(&(key.0.as_str(), key.1.as_str()))
                    })
                    .ok()
                    .map(|i| &source.snapshot.proxies[i]);
                row.attribution = "verified_current_owner".into();
                row.status = Some("online".into());
                row.sampled_at = Some(source.snapshot.sampled_at);
                let Some(metric) = metric else {
                    row.warning = Some("已核实代理归属，服务端尚未返回统计值。".into());
                    proxies.push(row);
                    continue;
                };
                if metric.status.as_deref() != Some("online") {
                    row.attribution = "owner_unverified".into();
                    row.status = None;
                    row.warning = Some("FRPS ownership and metric status disagree".into());
                    proxies.push(row);
                    continue;
                }
                row.current_connections = metric.current_connections;
                row.server_series_in_bytes = metric.traffic_in_bytes;
                row.server_series_out_bytes = metric.traffic_out_bytes;
                if source.snapshot.source == "frps_dashboard" {
                    // Daily counters can roll over independently of a process
                    // restart. Do not feed these into the lifetime deltas.
                    row.warning = Some("Dashboard 今日统计，跨日重置，不计算区间增量。".into());
                    proxies.push(row);
                    continue;
                }
                let Some(server_started_at) = source.snapshot.server_started_at else {
                    row.warning = Some(
                        "No server process start timestamp; cannot safely calculate delta".into(),
                    );
                    proxies.push(row);
                    continue;
                };
                let (pid, runtime_started_at, last_connected_at, connect_attempts) =
                    runtime.unwrap();
                let baseline = Baseline {
                    generation: Generation {
                        pid,
                        runtime_started_at,
                        last_connected_at,
                        connect_attempts,
                        server_started_at,
                        owner: spec.user.clone(),
                        client_id: client_id.clone(),
                        server_last_start: owner.status.last_start,
                        server_last_close: owner.status.last_close,
                        config_hash: spec.config_hash,
                    },
                    sampled_at: source.snapshot.sampled_at,
                    seen: now,
                    input: metric.traffic_in_bytes,
                    output: metric.traffic_out_bytes,
                };
                let series = (source_id.clone(), spec.profile_id.clone(), key.0, key.1);
                if let Some(previous) = baselines.get(&series) {
                    let delta = observed_delta(previous, &baseline);
                    row.observed_delta_in_bytes = delta.0;
                    row.observed_delta_out_bytes = delta.1;
                    row.interval_start_at = delta.2;
                }
                next.insert(series, baseline);
                proxies.push(row);
            }
        }
        let profile_totals = aggregate_profiles(&specs, &proxies);
        let snapshot = TelemetrySnapshot {
            sampled_at: now_ms(),
            sources: source_statuses,
            profiles: profile_totals,
            proxies,
            counter_scope: "frps_series_and_verified_observed_deltas",
            warning: "Server series may include older owners; verified deltas are observed increments, not lifetime or physical-network usage. TCP/HTTP bytes may appear after close; XTCP direct traffic is unknown. Sources are explicitly assigned and aliases are not globally deduplicated.",
        };
        // Settings changes during network I/O invalidate both old and in-flight baselines.
        if self.registry.lock().await.revision == registry.revision {
            obs.previous = next;
            obs.cache = Some((Instant::now(), snapshot.clone()));
        } else {
            obs.previous.clear();
            obs.cache = None;
            obs.revision = None;
            return TelemetrySnapshot {
                sampled_at: now_ms(),
                sources: vec![],
                profiles: vec![],
                proxies: vec![],
                counter_scope: "unavailable",
                warning: "Telemetry settings changed during sampling; request a fresh observation",
            };
        }
        snapshot
    }
}

fn validate_registry(registry: &Registry) -> Result<()> {
    ensure!(
        registry.sources.len() <= MAX_SOURCES && registry.bindings.len() <= 128,
        "Telemetry registry exceeds entry limits"
    );
    let mut urls = BTreeSet::new();
    for (id, source) in &registry.sources {
        store::validate_id(id)?;
        ensure!(&source.id == id, "Telemetry source identity mismatch");
        validate_source(source)?;
        ensure!(
            urls.insert(normalized_url(&source.server_url)?.to_string()),
            "Duplicate telemetry source endpoint"
        );
    }
    for (profile, source) in &registry.bindings {
        store::validate_id(profile)?;
        ensure!(
            registry.sources.contains_key(source),
            "Telemetry source binding is invalid"
        );
    }
    Ok(())
}

fn build_source(id: String, input: SourceInput, previous: Option<&Source>) -> Result<Source> {
    let server_url = normalized_url(&input.server_url)?.to_string();
    ensure!(
        !previous.is_some_and(|s| s.server_url != server_url && s.password.is_some())
            || input.clear_password
            || input.password.is_some(),
        "Changing a telemetry endpoint requires explicit new credentials or clearing credentials"
    );
    let (username, password) = if input.clear_password {
        ensure!(
            input.username.is_none() && input.password.is_none(),
            "Do not supply credentials while clearing them"
        );
        (None, None)
    } else {
        let username = input
            .username
            .or_else(|| previous.and_then(|s| s.username.clone()));
        let password = match input.password {
            Some(password) => Some(password),
            None => previous
                .filter(|s| s.username == username)
                .and_then(|s| s.password.clone()),
        };
        (username, password)
    };
    let source = Source {
        id,
        name: input.name.trim().into(),
        server_url,
        username,
        password,
    };
    validate_source(&source)?;
    Ok(source)
}

fn validate_source(source: &Source) -> Result<()> {
    ensure!(
        !source.name.is_empty()
            && source.name.len() <= 128
            && !source.name.chars().any(char::is_control),
        "Invalid telemetry source name"
    );
    ensure!(
        source
            .username
            .as_ref()
            .is_none_or(|u| u.len() <= 256 && !u.chars().any(char::is_control))
            && source.password.as_ref().is_none_or(|p| p.len() <= 4096),
        "Telemetry credentials exceed limits"
    );
    source.metrics().validate()?;
    normalized_url(&source.server_url)?;
    Ok(())
}

fn normalized_url(raw: &str) -> Result<Url> {
    ensure!(raw.len() <= 2048, "Telemetry URL exceeds limit");
    let config = metrics::MetricsConfig {
        server_url: raw.into(),
        username: None,
        password: None,
    };
    config.validate()?;
    let mut url = Url::parse(raw).map_err(|_| anyhow::anyhow!("Invalid telemetry URL"))?;
    url.set_path("/metrics");
    Ok(url)
}

fn profile_spec(profile: &store::Profile) -> Option<ProfileSpec> {
    let config: toml::Value = toml::from_str(&profile.config_toml).ok()?;
    let user = config
        .get("user")
        .and_then(toml::Value::as_str)
        .unwrap_or("")
        .to_owned();
    let client_id = config
        .get("clientID")
        .and_then(toml::Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let mut proxies = Vec::new();
    let start = config.get("start").and_then(toml::Value::as_array);
    if let Some(items) = config.get("proxies").and_then(toml::Value::as_array) {
        for item in items {
            let name = item.get("name")?.as_str()?.to_owned();
            if start.is_some_and(|list| {
                !list.is_empty() && !list.iter().any(|v| v.as_str() == Some(&name))
            }) {
                continue;
            }
            let kind = item.get("type")?.as_str()?.to_owned();
            let effective_name = if user.is_empty() {
                name.clone()
            } else {
                format!("{user}.{name}")
            };
            proxies.push(ProxySpec {
                name,
                effective_name,
                kind,
            });
        }
    }
    Some(ProfileSpec {
        profile_id: profile.id.clone(),
        enabled: profile.enabled,
        user,
        client_id,
        config_hash: Sha256::digest(profile.config_toml.as_bytes()).into(),
        proxies,
    })
}

#[derive(Default)]
struct Conflicts {
    names: BTreeSet<(String, String)>,
    identities: BTreeSet<(String, String, String)>,
}
fn collisions(specs: &[ProfileSpec], registry: &Registry) -> Conflicts {
    let mut seen_names = BTreeSet::new();
    let mut seen_identities = BTreeSet::new();
    let mut conflicts = Conflicts::default();
    for spec in specs {
        if let Some(source) = registry.bindings.get(&spec.profile_id) {
            if let Some(client) = &spec.client_id {
                let key = (source.clone(), spec.user.clone(), client.clone());
                if !seen_identities.insert(key.clone()) {
                    conflicts.identities.insert(key);
                }
            }
            for p in &spec.proxies {
                // FRPS registration names are globally unique within a server,
                // even when proxy types differ.
                let key = (source.clone(), p.effective_name.clone());
                if !seen_names.insert(key.clone()) {
                    conflicts.names.insert(key);
                }
            }
        }
    }
    conflicts
}

fn local_running_index(sample: &metrics::ClientSnapshot) -> HashMap<(&str, &str), bool> {
    let mut matches = HashMap::with_capacity(sample.proxies.len());
    for p in &sample.proxies {
        matches
            .entry((p.name.as_str(), p.proxy_type.as_str()))
            .and_modify(|running| *running = false)
            .or_insert(p.status == "running");
    }
    matches
}

use crate::supervisor::RuntimeStatus;
fn runtime_key(runtime: &RuntimeStatus) -> Option<(u32, u64, u64, u64)> {
    if !runtime.process_ready || !runtime.admin_ready {
        return None;
    }
    Some((
        runtime.pid?,
        runtime.started_at?,
        runtime.last_connected_at?,
        runtime.connect_attempts,
    ))
}
fn stable_runtime(
    before: Option<&RuntimeStatus>,
    after: Option<&RuntimeStatus>,
) -> Option<(u32, u64, u64, u64)> {
    let a = runtime_key(before?)?;
    let b = runtime_key(after?)?;
    (a == b && before?.run_id == after?.run_id).then_some(a)
}

fn observed_delta(
    previous: &Baseline,
    current: &Baseline,
) -> (Option<u64>, Option<u64>, Option<u64>) {
    // A slow peer can delay completion of the whole batch. Check this source's
    // actual sample interval as well as elapsed time on the monotonic clock.
    let interval = Duration::from_millis(current.sampled_at.saturating_sub(previous.sampled_at));
    if previous.generation != current.generation
        || interval.is_zero()
        || interval > MAX_INTERVAL
        || current.seen.saturating_duration_since(previous.seen) > MAX_INTERVAL
    {
        return (None, None, None);
    }
    // A decrease in either reported counter invalidates the entire sample pair.
    if matches!((current.input,previous.input),(Some(a),Some(b)) if a<b)
        || matches!((current.output,previous.output),(Some(a),Some(b)) if a<b)
    {
        return (None, None, None);
    }
    let input = current
        .input
        .zip(previous.input)
        .and_then(|(a, b)| a.checked_sub(b));
    let output = current
        .output
        .zip(previous.output)
        .and_then(|(a, b)| a.checked_sub(b));
    (
        input,
        output,
        (input.is_some() || output.is_some()).then_some(previous.sampled_at),
    )
}

struct ProfileAccumulator {
    count: usize,
    verified: usize,
    coverage: usize,
    interval: Option<(u64, u64)>,
    aligned: bool,
    input: Option<u64>,
    output: Option<u64>,
}
impl Default for ProfileAccumulator {
    fn default() -> Self {
        Self {
            count: 0,
            verified: 0,
            coverage: 0,
            interval: None,
            aligned: true,
            input: Some(0),
            output: Some(0),
        }
    }
}
impl ProfileAccumulator {
    fn add(&mut self, row: &ProxyTelemetry) {
        let interval = row.interval_start_at.zip(row.sampled_at);
        if self.count == 0 {
            self.interval = interval;
        }
        self.aligned &= interval.is_some() && interval == self.interval;
        self.count += 1;
        self.verified += usize::from(row.attribution == "verified_current_owner");
        self.coverage += usize::from(
            row.observed_delta_in_bytes.is_some() && row.observed_delta_out_bytes.is_some(),
        );
        self.input = self
            .input
            .zip(row.observed_delta_in_bytes)
            .and_then(|(a, b)| a.checked_add(b));
        self.output = self
            .output
            .zip(row.observed_delta_out_bytes)
            .and_then(|(a, b)| a.checked_add(b));
    }
}
fn aggregate_profiles(specs: &[ProfileSpec], rows: &[ProxyTelemetry]) -> Vec<ProfileTelemetry> {
    // One pass over rows instead of filtering all rows for every profile.
    let mut by_profile: HashMap<&str, ProfileAccumulator> = HashMap::with_capacity(specs.len());
    for row in rows {
        by_profile
            .entry(row.profile_id.as_str())
            .or_default()
            .add(row);
    }
    specs
        .iter()
        .map(|spec| {
            let a = by_profile
                .remove(spec.profile_id.as_str())
                .unwrap_or_default();
            let complete =
                a.count != 0 && a.count == spec.proxies.len() && a.coverage == a.count && a.aligned;
            ProfileTelemetry {
                profile_id: spec.profile_id.clone(),
                expected_proxies: spec.proxies.len(),
                verified_proxies: a.verified,
                delta_coverage: a.coverage,
                observed_delta_in_bytes: if complete { a.input } else { None },
                observed_delta_out_bytes: if complete { a.output } else { None },
            }
        })
        .collect()
}

async fn sample_sources(
    targets: Vec<Source>,
    client: &Client,
) -> BTreeMap<String, std::result::Result<SourceSample, String>> {
    let mut jobs = JoinSet::new();
    for source in targets {
        let client = client.clone();
        jobs.spawn(async move {
            let id = source.id.clone();
            let result = match tokio::time::timeout(
                Duration::from_secs(18),
                sample_source(&source, &client),
            )
            .await
            {
                Ok(result) => result.map_err(|e| e.to_string()),
                Err(_) => Err("FRPS telemetry sample deadline exceeded".into()),
            };
            (id, result)
        });
    }
    let mut results = BTreeMap::new();
    while let Some(job) = jobs.join_next().await {
        if let Ok((id, result)) = job {
            results.insert(id, result);
        }
    }
    results
}

async fn sample_locals(
    specs: &[ProfileSpec],
    registry: &Registry,
    supervisor: &Supervisor,
    client: &Client,
) -> BTreeMap<String, metrics::ClientSnapshot> {
    let mut jobs = JoinSet::new();
    let limit = Arc::new(Semaphore::new(8));
    for spec in specs
        .iter()
        .filter(|p| p.enabled && registry.bindings.contains_key(&p.profile_id))
    {
        if let Some((server_url, username, password)) =
            supervisor.client_admin(&spec.profile_id).await
        {
            let profile = spec.profile_id.clone();
            let limit = limit.clone();
            let client = client.clone();
            jobs.spawn(async move {
                let _permit = limit.acquire_owned().await.ok()?;
                let config = metrics::MetricsConfig {
                    server_url,
                    username: Some(username),
                    password: Some(password),
                };
                let status = metrics::client_status_with_client(&config, &client)
                    .await
                    .ok()?;
                Some((profile, status))
            });
        }
    }
    let mut results = BTreeMap::new();
    let _ = tokio::time::timeout(Duration::from_secs(12), async {
        while let Some(job) = jobs.join_next().await {
            if let Ok(Some((id, result))) = job {
                results.insert(id, result);
            }
        }
    })
    .await;
    jobs.abort_all();
    results
}

async fn sample_source(source: &Source, client: &Client) -> Result<SourceSample> {
    // Bracket raw counter scrape with two ownership observations. If ownership changes
    // during the scrape, the row is not attributed even to the latest visible owner.
    let config = source.metrics();
    let first = fetch_owners(&config, client).await?;
    let prometheus = match metrics::sample_with_client(&config, client).await {
        Ok(s) if s.proxies.is_empty() => None,
        Ok(s) => Some(s),
        Err(e) if e.is::<metrics::MissingEndpoint>() => None,
        Err(e) => return Err(e),
    };
    let second = fetch_owners(&config, client).await?;
    let snapshot = prometheus.unwrap_or_else(|| metrics::MetricsSnapshot {
        source: "frps_dashboard",
        sampled_at: now_ms(),
        proxies: proxy_rows(&second),
        totals: None,
        warning: Some("Dashboard 提供今日代理流量和当前连接数。".into()),
        counter_scope: "dashboard_daily",
        server_started_at: None,
    });
    let stable_owners = first
        .into_iter()
        .filter(|(key, owner)| {
            second
                .get(key)
                .is_some_and(|other| same_owner(owner, other))
        })
        .collect();
    Ok(SourceSample {
        snapshot,
        stable_owners,
    })
}

fn same_owner(a: &Owner, b: &Owner) -> bool {
    a.name == b.name
        && a.user == b.user
        && a.client_id == b.client_id
        && a.spec == b.spec
        && a.status.phase == b.status.phase
        && a.status.last_start == b.status.last_start
        && a.status.last_close == b.status.last_close
}

fn proxy_rows(owners: &BTreeMap<ProxyKey, Owner>) -> Vec<metrics::ProxyMetrics> {
    owners
        .values()
        .map(|p| {
            let measured = p.spec.kind != "xtcp";
            metrics::ProxyMetrics {
                name: p.name.clone(),
                proxy_type: p.spec.kind.clone(),
                traffic_in_bytes: p.status.today_in.filter(|_| measured),
                traffic_out_bytes: p.status.today_out.filter(|_| measured),
                current_connections: p.status.connections.filter(|_| measured),
                status: Some(
                    match p.status.phase.as_str() {
                        "online" => "online",
                        "offline" => "offline",
                        _ => "unknown",
                    }
                    .into(),
                ),
            }
        })
        .collect()
}

pub(crate) async fn dashboard_rows(
    config: &metrics::MetricsConfig,
    client: &Client,
) -> Result<Vec<metrics::ProxyMetrics>> {
    Ok(proxy_rows(&fetch_owners(config, client).await?))
}

async fn fetch_owners(
    source: &metrics::MetricsConfig,
    client: &Client,
) -> Result<BTreeMap<ProxyKey, Owner>> {
    let mut owners = BTreeMap::new();
    let mut total = None;
    for page in 1..=MAX_OWNER_PAGES {
        let mut url = normalized_url(&source.server_url)?;
        url.set_path("/api/v2/proxies");
        url.query_pairs_mut()
            .append_pair("page", &page.to_string())
            .append_pair("pageSize", &PAGE_SIZE.to_string());
        let mut request = client.get(url).header("Accept-Encoding", "identity");
        if let Some(user) = &source.username {
            request = request.basic_auth(user, source.password.as_deref());
        }
        let mut response = request
            .send()
            .await
            .map_err(|_| anyhow::anyhow!("FRPS ownership endpoint unavailable or timed out"))?;
        ensure!(
            response.status().is_success(),
            "FRPS ownership endpoint returned HTTP {}",
            response.status().as_u16()
        );
        ensure!(
            response
                .content_length()
                .is_none_or(|n| n <= MAX_RESPONSE as u64),
            "FRPS ownership response exceeds limit"
        );
        let mut body = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| anyhow::anyhow!("FRPS ownership response interrupted"))?
        {
            ensure!(
                chunk.len() <= MAX_RESPONSE.saturating_sub(body.len()),
                "FRPS ownership response exceeds limit"
            );
            body.extend_from_slice(&chunk);
        }
        let envelope: Envelope = serde_json::from_slice(&body)
            .map_err(|_| anyhow::anyhow!("Unsupported FRPS V2 ownership response"))?;
        ensure!(
            envelope.code == 200
                && envelope.data.page == page
                && envelope.data.page_size == PAGE_SIZE
                && envelope.data.total <= MAX_OWNER_PAGES * PAGE_SIZE
                && envelope.data.items.len() <= PAGE_SIZE,
            "Incomplete FRPS ownership page"
        );
        ensure!(
            total.is_none_or(|t| t == envelope.data.total),
            "FRPS ownership changed during pagination"
        );
        total = Some(envelope.data.total);
        let count = envelope.data.items.len();
        for owner in envelope.data.items {
            let key = (owner.name.clone(), owner.spec.kind.clone());
            ensure!(
                owners.insert(key, owner).is_none(),
                "Duplicate FRPS ownership row"
            );
        }
        if owners.len() == envelope.data.total {
            return Ok(owners);
        }
        ensure!(count == PAGE_SIZE, "Incomplete FRPS ownership rows");
    }
    bail!("FRPS ownership exceeds bounded pagination")
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .try_into()
        .unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(url: &str) -> SourceInput {
        SourceInput {
            name: "Test source".into(),
            server_url: url.into(),
            username: None,
            password: None,
            clear_password: false,
        }
    }
    fn spec(profile: &str, client: &str, kind: &str) -> ProfileSpec {
        ProfileSpec {
            profile_id: profile.into(),
            enabled: true,
            user: "tenant".into(),
            client_id: Some(client.into()),
            config_hash: [0; 32],
            proxies: vec![ProxySpec {
                name: "echo".into(),
                effective_name: "tenant.echo".into(),
                kind: kind.into(),
            }],
        }
    }
    fn baseline(input: Option<u64>, output: Option<u64>, at: u64) -> Baseline {
        Baseline {
            generation: Generation {
                pid: 1,
                runtime_started_at: 10,
                last_connected_at: 11,
                connect_attempts: 1,
                server_started_at: 5,
                owner: "tenant".into(),
                client_id: "owner".into(),
                server_last_start: 10,
                server_last_close: 0,
                config_hash: [0; 32],
            },
            sampled_at: at,
            seen: Instant::now(),
            input,
            output,
        }
    }

    #[tokio::test]
    async fn source_registry_private_atomic_auth_and_binding_guards() {
        let temp = tempfile::tempdir().unwrap();
        let manager =
            TelemetryManager::new(temp.path().join("private").join("telemetry.json")).unwrap();
        let mut initial = input("http://127.0.0.1:10001");
        initial.username = Some("admin".into());
        initial.password = Some("secret-test-password".into());
        let source = manager.create_source(initial).await.unwrap();
        assert!(source.has_password);
        assert!(
            !serde_json::to_string(&manager.settings().await)
                .unwrap()
                .contains("secret-test-password")
        );
        assert!(
            manager
                .create_source(input("http://127.0.0.1:10001/metrics"))
                .await
                .is_err()
        );
        let mut changed = input("http://127.0.0.1:10002");
        changed.name = "Changed".into();
        assert!(manager.update_source(&source.id, changed).await.is_err()); // no credential leakage to new endpoint
        let mut same = input("http://127.0.0.1:10001");
        same.name = "Renamed".into();
        assert!(
            manager
                .update_source(&source.id, same)
                .await
                .unwrap()
                .has_password
        );
        let profile = Uuid::new_v4().to_string();
        manager.bind(&profile, Some(&source.id)).await.unwrap();
        let revision = manager.registry.lock().await.revision;
        manager.bind(&profile, Some(&source.id)).await.unwrap();
        manager
            .bind(&Uuid::new_v4().to_string(), None)
            .await
            .unwrap();
        assert_eq!(
            manager.registry.lock().await.revision,
            revision,
            "No-op binding changes must not invalidate delta baselines"
        );
        assert!(manager.remove_source(&source.id).await.is_err());
        let reopened =
            TelemetryManager::new(temp.path().join("private").join("telemetry.json")).unwrap();
        assert_eq!(
            reopened.settings().await.bindings.get(&profile),
            Some(&source.id)
        );
        assert!(
            reopened.registry.lock().await.sources[&source.id]
                .password
                .as_deref()
                == Some("secret-test-password")
        );
        reopened.bind(&profile, None).await.unwrap();
        reopened.remove_source(&source.id).await.unwrap();
        assert!(reopened.settings().await.sources.is_empty());
    }

    #[test]
    fn rejects_unsafe_sources_and_explicit_credential_clear() {
        for url in [
            "https://user:pass@example.com",
            "https://example.com/path",
            "https://example.com/?query=x",
        ] {
            assert!(normalized_url(url).is_err(), "{url}");
        }
        assert!(normalized_url("http://127.0.0.1:7500").is_ok());
        assert!(normalized_url("http://localhost:7500").is_ok());
        assert!(normalized_url("http://example.com:7500/metrics").is_ok());
        let mut initial = input("https://example.com");
        initial.username = Some("user".into());
        initial.password = Some("old".into());
        let source = build_source("id".into(), initial, None).unwrap();
        let mut changed = input("https://another.example");
        changed.clear_password = true;
        let cleared = build_source("id".into(), changed, Some(&source)).unwrap();
        assert!(cleared.username.is_none() && cleared.password.is_none());
    }

    #[test]
    fn same_names_different_sources_and_duplicate_identity_are_distinguished() {
        let a = spec("a", "c1", "tcp");
        let b = spec("b", "c2", "tcp");
        let mut registry = Registry::default();
        registry.bindings.insert("a".into(), "s1".into());
        registry.bindings.insert("b".into(), "s2".into());
        let result = collisions(&[a.clone(), b.clone()], &registry);
        assert!(result.names.is_empty() && result.identities.is_empty());
        registry.bindings.insert("b".into(), "s1".into());
        let mut different_type = b;
        different_type.proxies[0].kind = "udp".into();
        let result = collisions(&[a.clone(), different_type], &registry);
        assert!(result.names.contains(&("s1".into(), "tenant.echo".into())));
        let mut same_identity = spec("b", "c1", "tcp");
        same_identity.proxies[0].effective_name = "tenant.other".into();
        let result = collisions(&[a, same_identity], &registry);
        assert!(
            result
                .identities
                .contains(&("s1".into(), "tenant".into(), "c1".into()))
        );
    }

    #[test]
    fn delta_is_baseline_not_history_and_rejects_owner_reconnect_reset_and_missing() {
        let a = baseline(Some(1000), Some(2000), 100);
        let b = baseline(Some(1100), Some(2200), 200);
        assert_eq!(observed_delta(&a, &b), (Some(100), Some(200), Some(100)));
        let mut changed = b.clone();
        changed.generation.client_id = "other".into();
        assert_eq!(observed_delta(&a, &changed), (None, None, None));
        let mut reset = b.clone();
        reset.generation.server_started_at = 6;
        assert_eq!(observed_delta(&a, &reset), (None, None, None));
        let mut reconnected = b.clone();
        reconnected.generation.server_last_start = 11;
        assert_eq!(observed_delta(&a, &reconnected), (None, None, None));
        let mut config_edit = b.clone();
        config_edit.generation.config_hash[0] = 1;
        assert_eq!(observed_delta(&a, &config_edit), (None, None, None));
        assert_eq!(
            observed_delta(&a, &baseline(Some(5), Some(2200), 200)),
            (None, None, None)
        );
        assert_eq!(
            observed_delta(&a, &baseline(None, None, 200)),
            (None, None, None)
        );
        let mut old = a.clone();
        old.seen = Instant::now() - Duration::from_secs(31);
        assert_eq!(observed_delta(&old, &b), (None, None, None));
        let mut delayed = b.clone();
        delayed.sampled_at = a.sampled_at + 30_000;
        assert_eq!(
            observed_delta(&a, &delayed),
            (Some(100), Some(200), Some(100))
        );
        delayed.sampled_at += 1;
        assert_eq!(observed_delta(&a, &delayed), (None, None, None));
    }

    #[test]
    fn actual_v2_wire_shape_and_local_status_match_exact_name() {
        let json = r#"{"code":200,"msg":"success","data":{"page":1,"pageSize":200,"total":1,"items":[{"name":"tenant.echo","user":"tenant","clientID":"c1","spec":{"type":"tcp"},"status":{"phase":"online","todayTrafficIn":99,"lastStartAt":123}}]}}"#;
        let result: Envelope = serde_json::from_str(json).unwrap();
        assert_eq!(result.data.items[0].status.phase, "online");
        assert_eq!(result.data.items[0].client_id, "c1");
        let original = &result.data.items[0];
        let mut changed = original.clone();
        changed.status.today_in = Some(120);
        changed.status.connections = Some(2);
        assert!(same_owner(original, &changed));
        let rows = proxy_rows(&BTreeMap::from([(
            ("tenant.echo".into(), "tcp".into()),
            changed.clone(),
        )]));
        assert_eq!(rows[0].traffic_in_bytes, Some(120));
        assert_eq!(rows[0].traffic_out_bytes, None);
        assert_eq!(rows[0].current_connections, Some(2));
        changed.client_id = "other".into();
        assert!(!same_owner(original, &changed));
        changed.client_id = "c1".into();
        changed.status.last_start += 1;
        assert!(!same_owner(original, &changed));
        let sample = metrics::ClientSnapshot {
            source: "frpc",
            sampled_at: 1,
            warning: None,
            proxies: vec![metrics::ClientProxyStatus {
                name: "echo".into(),
                proxy_type: "tcp".into(),
                status: "running".into(),
            }],
        };
        let index = local_running_index(&sample);
        assert_eq!(index.get(&("echo", "tcp")), Some(&true));
        assert_eq!(index.get(&("tenant.echo", "tcp")), None);
        assert_eq!(index.get(&("echo", "udp")), None);
        let mut duplicate = sample.clone();
        duplicate.proxies.push(sample.proxies[0].clone());
        assert_eq!(
            local_running_index(&duplicate).get(&("echo", "tcp")),
            Some(&false)
        );
    }

    #[test]
    fn profile_prefix_and_start_selection() {
        let profile=store::Profile{id:"profile".into(),name:"test".into(),enabled:true,auto_start:false,version:"0.72.1".into(),
            config_toml:"serverAddr='127.0.0.1'\nuser='tenant'\nclientID='unique'\nstart=['echo']\n[[proxies]]\nname='echo'\ntype='tcp'\n[[proxies]]\nname='ignored'\ntype='tcp'\n".into()};
        let s = profile_spec(&profile).unwrap();
        assert_eq!(s.client_id.as_deref(), Some("unique"));
        assert_eq!(s.proxies.len(), 1);
        assert_eq!(s.proxies[0].effective_name, "tenant.echo");
    }

    // Real integration: two distinct loopback FRPS instances expose the same
    // effective name. The supervisor starts official frpc, validates local
    // status, and traffic deltas must stay isolated per source.
    #[tokio::test]
    #[ignore = "requires verified official frpc/frps native binaries; loopback only"]
    async fn two_frps_real_isolated_deltas() -> Result<()> {
        use std::process::Stdio;
        use tokio::{
            io::{AsyncReadExt, AsyncWriteExt},
            net::{TcpListener, TcpStream},
        };
        let frpc = PathBuf::from(std::env::var_os("FRP_TEST_FRPC").context("Set FRP_TEST_FRPC")?);
        let frps = PathBuf::from(std::env::var_os("FRP_TEST_FRPS").context("Set FRP_TEST_FRPS")?);
        let temp = tempfile::tempdir()?;
        let manager = TelemetryManager::new(temp.path().join("private").join("telemetry.json"))?;
        let supervisor = Supervisor::new(temp.path().join("runtime"));
        let mut profiles = Vec::new();
        let mut servers = Vec::new();
        let mut remotes = Vec::new();
        let mut echoes = Vec::new();
        async fn port() -> Result<u16> {
            Ok(TcpListener::bind("127.0.0.1:0").await?.local_addr()?.port())
        }
        async fn transfer(port: u16, size: usize) -> Result<()> {
            let mut conn = TcpStream::connect(("127.0.0.1", port)).await?;
            let payload = vec![0x5au8; size];
            conn.write_all(&payload).await?;
            let mut got = vec![0; size];
            tokio::time::timeout(Duration::from_secs(5), conn.read_exact(&mut got)).await??;
            ensure!(payload == got, "Echo payload mismatch");
            conn.shutdown().await?;
            Ok(())
        }
        for i in 0..2 {
            let control = port().await?;
            let dashboard = port().await?;
            let remote = port().await?;
            remotes.push(remote);
            let listener = TcpListener::bind("127.0.0.1:0").await?;
            let local = listener.local_addr()?.port();
            echoes.push(tokio::spawn(async move {
                while let Ok((mut conn, _)) = listener.accept().await {
                    tokio::spawn(async move {
                        let mut bytes = [0u8; 8192];
                        while let Ok(n) = conn.read(&mut bytes).await {
                            if n == 0 {
                                break;
                            }
                            if conn.write_all(&bytes[..n]).await.is_err() {
                                break;
                            }
                        }
                    });
                }
            }));
            let server_config = temp.path().join(format!("frps{i}.toml"));
            fs::write(
                &server_config,
                format!(
                    "bindAddr='127.0.0.1'\nbindPort={control}\nproxyBindAddr='127.0.0.1'\nwebServer.addr='127.0.0.1'\nwebServer.port={dashboard}\nwebServer.user='monitor'\nwebServer.password='fixture-only-password'\nenablePrometheus=true\n"
                ),
            )?;
            let child = tokio::process::Command::new(&frps)
                .arg("-c")
                .arg(&server_config)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .kill_on_drop(true)
                .spawn()?;
            servers.push(child);
            let mut source = input(&format!("http://127.0.0.1:{dashboard}"));
            source.name = format!("Source {i}");
            source.username = Some("monitor".into());
            source.password = Some("fixture-only-password".into());
            let view = manager.create_source(source).await?;
            let profile = store::Profile {
                id: Uuid::new_v4().to_string(),
                name: format!("Profile {i}"),
                enabled: true,
                auto_start: false,
                version: "0.72.1".into(),
                config_toml: format!(
                    "serverAddr='127.0.0.1'\nserverPort={control}\nuser='tenant'\nclientID='owner-{i}'\nloginFailExit=false\n[[proxies]]\nname='echo'\ntype='tcp'\nlocalIP='127.0.0.1'\nlocalPort={local}\nremotePort={remote}\n"
                ),
            };
            manager.bind(&profile.id, Some(&view.id)).await?;
            tokio::time::sleep(Duration::from_millis(150)).await;
            supervisor.start(&profile, &frpc).await?;
            profiles.push(profile);
        }
        for &remote in &remotes {
            tokio::time::timeout(Duration::from_secs(15), async {
                loop {
                    if transfer(remote, 32).await.is_ok() {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(150)).await;
                }
            })
            .await?;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
        let first = manager.sample(&profiles, &supervisor).await;
        eprintln!(
            "initial ownership: {:?}",
            first
                .proxies
                .iter()
                .map(|r| (&r.attribution, &r.warning, &r.server_series_in_bytes))
                .collect::<Vec<_>>()
        );
        assert_eq!(first.proxies.len(), 2);
        assert!(
            first
                .proxies
                .iter()
                .all(|r| r.attribution == "verified_current_owner")
        );
        assert!(
            first
                .proxies
                .iter()
                .all(|r| r.observed_delta_in_bytes.is_none())
        );
        transfer(remotes[0], 4096).await?;
        transfer(remotes[1], 8192).await?;
        tokio::time::sleep(CACHE_TTL + Duration::from_secs(1)).await;
        let second = manager.sample(&profiles, &supervisor).await;
        for (i, profile) in profiles.iter().enumerate() {
            let row = second
                .proxies
                .iter()
                .find(|r| r.profile_id == profile.id)
                .unwrap();
            let bytes = if i == 0 { 4096 } else { 8192 };
            assert_eq!(row.observed_delta_in_bytes, Some(bytes));
            assert_eq!(row.observed_delta_out_bytes, Some(bytes));
        }
        // Replace one client identity under the same source/name/type. FRPS
        // retains the name-series history; a fresh owner must not inherit it.
        supervisor.stop(&profiles[0].id).await?;
        profiles[0].config_toml = profiles[0].config_toml.replace("owner-0", "owner-replaced");
        supervisor.start(&profiles[0], &frpc).await?;
        tokio::time::timeout(Duration::from_secs(15), async {
            loop {
                if transfer(remotes[0], 1024).await.is_ok() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(150)).await;
            }
        })
        .await?;
        tokio::time::sleep(CACHE_TTL + Duration::from_secs(1)).await;
        let replaced = manager.sample(&profiles, &supervisor).await;
        let row = replaced
            .proxies
            .iter()
            .find(|r| r.profile_id == profiles[0].id)
            .unwrap();
        assert_eq!(row.attribution, "verified_current_owner");
        assert!(row.server_series_in_bytes.unwrap_or(0) >= 4096 + 32);
        assert_eq!(row.observed_delta_in_bytes, None);
        assert_eq!(row.observed_delta_out_bytes, None);
        transfer(remotes[0], 2048).await?;
        tokio::time::sleep(CACHE_TTL + Duration::from_secs(1)).await;
        let next = manager.sample(&profiles, &supervisor).await;
        let row = next
            .proxies
            .iter()
            .find(|r| r.profile_id == profiles[0].id)
            .unwrap();
        assert_eq!(row.observed_delta_in_bytes, Some(2048));
        assert_eq!(row.observed_delta_out_bytes, Some(2048));
        supervisor.stop_all().await?;
        for child in &mut servers {
            let _ = child.kill().await;
        }
        for echo in echoes {
            echo.abort();
        }
        Ok(())
    }

    #[test]
    fn profile_aggregate_requires_complete_common_interval_and_no_overflow() {
        let mut a = spec("profile", "client", "tcp");
        a.proxies.push(ProxySpec {
            name: "other".into(),
            effective_name: "tenant.other".into(),
            kind: "tcp".into(),
        });
        let row = |name: &str, amount: Option<u64>, interval: Option<u64>| ProxyTelemetry {
            profile_id: "profile".into(),
            source_id: Some("source".into()),
            name: name.into(),
            effective_name: format!("tenant.{name}"),
            proxy_type: "tcp".into(),
            attribution: "verified_current_owner".into(),
            warning: None,
            status: Some("online".into()),
            current_connections: None,
            server_series_in_bytes: None,
            server_series_out_bytes: None,
            observed_delta_in_bytes: amount,
            observed_delta_out_bytes: amount,
            sampled_at: Some(200),
            interval_start_at: interval,
        };
        let complete = aggregate_profiles(
            &[a.clone()],
            &[
                row("echo", Some(10), Some(100)),
                row("other", Some(20), Some(100)),
            ],
        );
        assert_eq!(complete[0].observed_delta_in_bytes, Some(30));
        let partial = aggregate_profiles(
            &[a.clone()],
            &[row("echo", Some(10), Some(100)), row("other", None, None)],
        );
        assert_eq!(partial[0].delta_coverage, 1);
        assert_eq!(partial[0].observed_delta_in_bytes, None);
        let mixed = aggregate_profiles(
            &[a.clone()],
            &[
                row("echo", Some(10), Some(100)),
                row("other", Some(20), Some(101)),
            ],
        );
        assert_eq!(mixed[0].observed_delta_in_bytes, None);
        let overflow = aggregate_profiles(
            &[a],
            &[
                row("echo", Some(u64::MAX), Some(100)),
                row("other", Some(1), Some(100)),
            ],
        );
        assert_eq!(overflow[0].observed_delta_in_bytes, None);
    }

    #[test]
    fn aggregation_scales_across_profiles_and_rejects_missing_rows() {
        // Synthetic dashboard at the configured proxy/profile scale. No network
        // data, timings never gate correctness (CI host speed varies).
        let mut specs = Vec::new();
        let mut rows = Vec::new();
        for i in 0..128 {
            let mut p = spec(&format!("profile-{i}"), "client", "tcp");
            p.proxies.clear();
            for j in 0..64 {
                let name = format!("proxy-{j}");
                p.proxies.push(ProxySpec {
                    name: name.clone(),
                    effective_name: name.clone(),
                    kind: "tcp".into(),
                });
                rows.push(ProxyTelemetry {
                    profile_id: p.profile_id.clone(),
                    source_id: Some("source".into()),
                    name: name.clone(),
                    effective_name: name,
                    proxy_type: "tcp".into(),
                    attribution: "verified_current_owner".into(),
                    warning: None,
                    status: Some("online".into()),
                    current_connections: None,
                    server_series_in_bytes: None,
                    server_series_out_bytes: None,
                    observed_delta_in_bytes: Some(10),
                    observed_delta_out_bytes: Some(20),
                    sampled_at: Some(200),
                    interval_start_at: Some(100),
                });
            }
            specs.push(p);
        }
        // Reference legacy full scan for each profile, equivalent complete data.
        let start = Instant::now();
        let baseline: Vec<_> = specs
            .iter()
            .map(|p| {
                let matched: Vec<_> = rows
                    .iter()
                    .filter(|r| r.profile_id == p.profile_id)
                    .collect();
                (
                    matched.len(),
                    matched
                        .iter()
                        .map(|r| r.observed_delta_in_bytes.unwrap())
                        .sum::<u64>(),
                    matched
                        .iter()
                        .map(|r| r.observed_delta_out_bytes.unwrap())
                        .sum::<u64>(),
                )
            })
            .collect();
        let old = start.elapsed();
        let start = Instant::now();
        let actual = aggregate_profiles(&specs, &rows);
        let new = start.elapsed();
        for (value, expected) in actual.iter().zip(baseline) {
            assert_eq!(
                (
                    value.delta_coverage,
                    value.observed_delta_in_bytes,
                    value.observed_delta_out_bytes
                ),
                (expected.0, Some(expected.1), Some(expected.2))
            );
            assert_eq!(value.verified_proxies, 64);
        }
        rows.pop();
        let missing = aggregate_profiles(&specs, &rows);
        assert_eq!(missing.last().unwrap().delta_coverage, 63);
        assert_eq!(missing.last().unwrap().observed_delta_in_bytes, None);
        eprintln!("synthetic 128x64 aggregation reference/full-scan={old:?}, single-pass={new:?}");
    }

    #[tokio::test]
    async fn cancelled_refresh_cannot_reuse_snapshot_after_settings_change() {
        let temp = tempfile::tempdir().unwrap();
        let manager =
            TelemetryManager::new(temp.path().join("private").join("telemetry.json")).unwrap();
        let supervisor = Supervisor::new(temp.path().join("runtime"));
        let first = manager
            .sample_with(&supervisor, || async { vec![spec("old", "client", "tcp")] })
            .await;
        assert_eq!(first.profiles[0].profile_id, "old");
        manager
            .create_source(input("http://127.0.0.1:10003"))
            .await
            .unwrap();

        // Drop the future exactly when it starts loading the new revision.
        let (started, loading) = tokio::sync::oneshot::channel();
        tokio::select! {
            _ = manager.sample_with(&supervisor, || async move {
                started.send(()).unwrap();
                std::future::pending().await
            }) => panic!("refresh returned the old snapshot"),
            result = loading => result.unwrap(),
        }
        let next = manager
            .sample_with(&supervisor, || async { vec![spec("new", "client", "tcp")] })
            .await;
        assert_eq!(next.profiles[0].profile_id, "new");
    }

    #[tokio::test]
    async fn concurrent_cache_hits_load_profile_specs_only_once() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let temp = tempfile::tempdir().unwrap();
        let manager =
            TelemetryManager::new(temp.path().join("private").join("telemetry.json")).unwrap();
        let supervisor = Supervisor::new(temp.path().join("runtime"));
        let calls = AtomicUsize::new(0);
        let loader = || async {
            calls.fetch_add(1, Ordering::SeqCst);
            // Ensure concurrent callers reach the observation gate while the
            // cache-miss loader is still in progress.
            tokio::time::sleep(Duration::from_millis(30)).await;
            Vec::<ProfileSpec>::new()
        };
        let (a, b, c) = tokio::join!(
            manager.sample_with(&supervisor, loader),
            manager.sample_with(&supervisor, loader),
            manager.sample_with(&supervisor, loader),
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(a.sampled_at, b.sampled_at);
        assert_eq!(a.sampled_at, c.sampled_at);
        manager.sample_with(&supervisor, loader).await;
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        manager
            .create_source(input("http://127.0.0.1:10003"))
            .await
            .unwrap();
        manager.sample_with(&supervisor, loader).await;
        assert_eq!(
            calls.load(Ordering::SeqCst),
            2,
            "settings revision must invalidate cache"
        );
    }
}
