//! Read-only FRP telemetry, outside the forwarding path.
//! Official FRP v0.72.1:
//! https://github.com/fatedier/frp/blob/v0.72.1/pkg/metrics/prometheus/server.go
//! https://github.com/fatedier/frp/blob/v0.72.1/server/api_router.go
//! https://github.com/fatedier/frp/blob/v0.72.1/client/api_router.go
//! https://github.com/fatedier/frp/blob/v0.72.1/client/http/model/types.go
use anyhow::{Result, anyhow, bail};
use reqwest::{Client, Url, redirect::Policy};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const MAX_BODY: usize = 2 * 1024 * 1024;

#[derive(Clone, Serialize, Deserialize)]
pub struct MetricsConfig {
    /// Authorized FRPS dashboard origin or exact /metrics endpoint.
    pub server_url: String,
    pub username: Option<String>,
    pub password: Option<String>,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct ProxyMetrics {
    /// Exact upstream proxy name (may include FRP user prefix).
    pub name: String,
    pub proxy_type: String,
    pub traffic_in_bytes: Option<u64>,
    pub traffic_out_bytes: Option<u64>,
    pub current_connections: Option<u64>,
    pub status: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct MetricsSnapshot {
    pub source: &'static str,
    pub sampled_at: u64,
    pub proxies: Vec<ProxyMetrics>,
    pub warning: Option<String>,
    /// These are raw cumulative server counters, never estimates of lifetime usage.
    pub counter_scope: &'static str,
    /// If available, the server process start time (milliseconds since epoch).
    /// A different value between samples means the server counters may have reset.
    pub server_started_at: Option<u64>,
    /// Dashboard aggregates are never attributed to a profile or synthetic proxy.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub totals: Option<DashboardTotals>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct DashboardTotals {
    #[serde(rename(deserialize = "totalTrafficIn"))]
    traffic_in_bytes: u64,
    #[serde(rename(deserialize = "totalTrafficOut"))]
    traffic_out_bytes: u64,
    #[serde(rename(deserialize = "curConns"))]
    current_connections: u64,
}

#[derive(Debug)]
pub(crate) struct MissingEndpoint;

impl std::fmt::Display for MissingEndpoint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "telemetry endpoint returned HTTP 404")
    }
}

impl std::error::Error for MissingEndpoint {}

#[derive(Clone, Debug, Serialize)]
pub struct ClientProxyStatus {
    pub name: String,
    pub proxy_type: String,
    pub status: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct ClientSnapshot {
    pub source: &'static str,
    pub sampled_at: u64,
    pub proxies: Vec<ClientProxyStatus>,
    pub warning: Option<String>,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(u64::MAX as u128) as u64
}

fn loopback(url: &Url) -> bool {
    url.host_str()
        .and_then(|host| {
            host.trim_start_matches('[')
                .trim_end_matches(']')
                .parse::<std::net::IpAddr>()
                .ok()
        })
        .is_some_and(|ip| ip.is_loopback()) // Literal address only: avoid DNS rebinding.
}

fn endpoint(raw: &str, path: &str, client_only: bool) -> Result<Url> {
    let mut url = Url::parse(raw).map_err(|_| anyhow!("invalid telemetry URL"))?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        bail!(
            "telemetry URL must be an HTTP(S) endpoint with no embedded credentials, query or fragment"
        );
    }
    if client_only && !loopback(&url) {
        bail!("client admin endpoint must use a literal loopback address");
    }
    // FRPS dashboards commonly serve plain HTTP. The administrator explicitly
    // configures this origin; preserve its scheme instead of forcing TLS.
    // Client admin APIs remain literal loopback-only and redirects stay disabled.
    if url.path() == "/" {
        url.set_path(path);
    } else if url.path() != path {
        bail!("telemetry URL must be the authorized origin or expected endpoint");
    }
    Ok(url)
}

impl MetricsConfig {
    pub fn validate(&self) -> Result<()> {
        endpoint(&self.server_url, "/metrics", false)?;
        if self.username.is_some() != self.password.is_some() {
            bail!("specify both dashboard username and password, or neither");
        }
        if self
            .username
            .as_ref()
            .is_some_and(|u| u.is_empty() || u.contains(':'))
        {
            bail!("invalid dashboard username");
        }
        Ok(())
    }
}

pub(crate) fn http_client() -> Result<Client> {
    Client::builder()
        .no_proxy()
        .redirect(Policy::none())
        .connect_timeout(Duration::from_secs(3))
        .pool_max_idle_per_host(2)
        .pool_idle_timeout(Duration::from_secs(30))
        .timeout(Duration::from_secs(6))
        .build()
        .map_err(|_| anyhow!("could not initialize telemetry HTTP client"))
}

async fn fetch(
    client: &Client,
    url: Url,
    username: Option<&str>,
    password: Option<&str>,
) -> Result<Vec<u8>> {
    let mut request = client.get(url).header("Accept-Encoding", "identity");
    if let Some(user) = username {
        request = request.basic_auth(user, password);
    }
    let mut response = request
        .send()
        .await
        .map_err(|e| {
            if e.is_timeout() {
                anyhow!("telemetry endpoint timed out; check the dashboard address and network")
            } else if e.is_connect() {
                anyhow!("telemetry connection failed; check the dashboard address, port and HTTP/HTTPS scheme")
            } else {
                anyhow!("telemetry endpoint unavailable")
            }
        })?;
    if response.status() == reqwest::StatusCode::NOT_FOUND {
        return Err(MissingEndpoint.into());
    }
    if !response.status().is_success() {
        bail!(
            "telemetry endpoint returned HTTP {}",
            response.status().as_u16()
        );
    }
    if response
        .content_length()
        .is_some_and(|len| len > MAX_BODY as u64)
    {
        bail!("telemetry response exceeds size limit");
    }
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| anyhow!("telemetry response interrupted"))?
    {
        if chunk.len() > MAX_BODY.saturating_sub(body.len()) {
            bail!("telemetry response exceeds size limit");
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

/// The administrator supplies the endpoint and credentials; never expose as a public URL fetcher.
pub async fn sample(config: &MetricsConfig) -> Result<MetricsSnapshot> {
    let client = http_client()?;
    let initial = sample_with_client(config, &client).await;
    match &initial {
        Ok(s) if s.proxies.is_empty() => {}
        Err(e) if e.is::<MissingEndpoint>() => {}
        _ => return initial,
    }
    // FRPS exposes /api/serverinfo even with enablePrometheus=false. Reuse
    // only this dashboard's origin and never retry an auth or redirect error.
    // Dashboard v2 may also expose daily proxy counters independently of
    // Prometheus. Older servers can still supply totals without v2.
    let mut url = endpoint(&config.server_url, "/metrics", false)?;
    url.set_path("/api/serverinfo");
    let body = fetch(
        &client,
        url,
        config.username.as_deref(),
        config.password.as_deref(),
    )
    .await?;
    let totals = serde_json::from_slice::<DashboardTotals>(&body)
        .map_err(|_| anyhow!("invalid FRPS Dashboard statistics"))?;
    // The overview plots the server totals. Optional V2 pages can take up
    // to three more seconds and must not shift this point on the timeline.
    let sampled_at = now_ms();
    let (proxies, warning) = match tokio::time::timeout(
        Duration::from_secs(3),
        crate::telemetry::dashboard_rows(config, &client),
    )
    .await
    {
        Ok(Ok(rows)) => (rows, None),
        _ => (
            Vec::new(),
            Some("Dashboard 汇总正常，代理明细暂不可用，请核对 V2 接口和读取权限。".into()),
        ),
    };
    Ok(MetricsSnapshot {
        source: "frps_dashboard",
        sampled_at,
        proxies,
        totals: Some(totals),
        warning,
        counter_scope: "dashboard_server_totals_may_reset",
        server_started_at: None,
    })
}

pub(crate) async fn sample_with_client(
    config: &MetricsConfig,
    client: &Client,
) -> Result<MetricsSnapshot> {
    config.validate()?;
    let url = endpoint(&config.server_url, "/metrics", false)?;
    let body = fetch(
        client,
        url,
        config.username.as_deref(),
        config.password.as_deref(),
    )
    .await?;
    let body =
        std::str::from_utf8(&body).map_err(|_| anyhow!("telemetry response is not UTF-8"))?;
    parse_metrics(body)
}

#[derive(Clone, Copy)]
enum Kind {
    In,
    Out,
    Connections,
    Status,
}

fn family(name: &str) -> Option<Kind> {
    match name {
        "frp_server_traffic_in" | "frp_server_traffic_in_total" => Some(Kind::In),
        "frp_server_traffic_out" | "frp_server_traffic_out_total" => Some(Kind::Out),
        "frp_server_connection_counts" => Some(Kind::Connections),
        "frp_server_proxy_counts_detailed" => Some(Kind::Status),
        _ => None,
    }
}

/// Prometheus labels can contain escaped quotes, backslashes, commas and newlines.
/// Reject invalid or ambiguous series rather than merging unrelated proxy names.
fn labels_and_value(mut input: &str) -> Option<(BTreeMap<String, String>, &str)> {
    input = input.strip_prefix('{')?;
    let mut labels = BTreeMap::new();
    loop {
        input = input.trim_start();
        if let Some(remainder) = input.strip_prefix('}') {
            return Some((labels, remainder.split_whitespace().next()?));
        }
        let (key, rest) = input.split_once('=')?;
        let key = key.trim();
        if key.is_empty() || !key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
            return None;
        }
        let quoted = rest.trim_start().strip_prefix('"')?;
        let mut val = String::new();
        let mut escape = false;
        let mut end = None;
        for (index, c) in quoted.char_indices() {
            if escape {
                match c {
                    '\\' => val.push('\\'),
                    '"' => val.push('"'),
                    'n' => val.push('\n'),
                    _ => return None,
                }
                escape = false;
            } else if c == '\\' {
                escape = true;
            } else if c == '"' {
                end = Some(index + 1);
                break;
            } else {
                val.push(c);
            }
        }
        if labels.insert(key.to_owned(), val).is_some() {
            return None;
        }
        input = quoted.get(end?..)?.trim_start();
        if let Some(rest) = input.strip_prefix(',') {
            input = rest;
        } else if !input.starts_with('}') {
            return None;
        }
    }
}

fn count(value: &str) -> Option<u64> {
    // Prometheus often uses scientific notation. Do not convert non-integer,
    // negative, infinite or out-of-range gauges into plausible looking numbers.
    if let Ok(value) = value.parse::<u64>() {
        return Some(value);
    }
    let value = value.parse::<f64>().ok()?;
    if value.is_finite() && value >= 0.0 && value.fract() == 0.0 && value < u64::MAX as f64 {
        Some(value as u64)
    } else {
        None
    }
}

fn parse_metrics(body: &str) -> Result<MetricsSnapshot> {
    let mut proxies: BTreeMap<(String, String), ProxyMetrics> = BTreeMap::new();
    let mut started: Option<u64> = None;
    for line in body
        .lines()
        .map(str::trim)
        .filter(|line| !line.starts_with('#') && !line.is_empty())
    {
        let end = line
            .find(|ch: char| ch == '{' || ch.is_whitespace())
            .unwrap_or(line.len());
        let (metric, remainder) = line.split_at(end);
        if metric == "process_start_time_seconds" {
            started = remainder
                .split_whitespace()
                .next()
                .and_then(|s| s.parse::<f64>().ok())
                .map(|s| s * 1000.0)
                .filter(|s| s.is_finite() && *s >= 0.0 && *s < u64::MAX as f64)
                .map(|s| s as u64);
            continue;
        }
        let Some(kind) = family(metric) else { continue };
        let (labels, raw) =
            labels_and_value(remainder).ok_or_else(|| anyhow!("malformed FRP metric series"))?;
        if labels.len() != 2 {
            bail!("unexpected FRP metric label set");
        }
        let name = labels
            .get("name")
            .ok_or_else(|| anyhow!("FRP metric missing name"))?;
        let proxy_type = labels
            .get("type")
            .ok_or_else(|| anyhow!("FRP metric missing proxy type"))?;
        let Some(value) = count(raw) else { continue };
        let m = proxies
            .entry((name.clone(), proxy_type.clone()))
            .or_insert_with(|| ProxyMetrics {
                name: name.clone(),
                proxy_type: proxy_type.clone(),
                traffic_in_bytes: None,
                traffic_out_bytes: None,
                current_connections: None,
                status: None,
            });
        match kind {
            Kind::In => {
                if m.traffic_in_bytes.replace(value).is_some() {
                    bail!("duplicate FRP traffic series")
                }
            }
            Kind::Out => {
                if m.traffic_out_bytes.replace(value).is_some() {
                    bail!("duplicate FRP traffic series")
                }
            }
            Kind::Connections => {
                if m.current_connections.replace(value).is_some() {
                    bail!("duplicate FRP connection series")
                }
            }
            Kind::Status => {
                let status = match value {
                    0 => "offline",
                    1 => "online",
                    _ => "unknown",
                };
                if m.status.replace(status.to_owned()).is_some() {
                    bail!("duplicate FRP proxy status series");
                }
            }
        }
    }
    let warning = if proxies.is_empty() {
        "No FRPS proxy metric series reported. Check that the server has Prometheus enabled and proxies have been registered; missing values are unknown, not zero."
    } else {
        "Counters are FRPS-reported cumulative traffic, can reset, and TCP traffic may be recorded only after a connection closes. Direct XTCP traffic bypasses FRPS; unknown values are not zero. Not a live bitrate."
    };
    // XTCP bypasses the server, so don't render its incomplete byte stats as total traffic.
    for proxy in proxies.values_mut().filter(|p| p.proxy_type == "xtcp") {
        proxy.traffic_in_bytes = None;
        proxy.traffic_out_bytes = None;
        proxy.current_connections = None;
    }
    Ok(MetricsSnapshot {
        source: "frps_prometheus",
        totals: None,
        sampled_at: now_ms(),
        proxies: proxies.into_values().collect(),
        warning: Some(warning.to_owned()),
        counter_scope: "server_process_cumulative_may_reset",
        server_started_at: started,
    })
}

#[derive(Deserialize)]
struct StatusEntry {
    name: String,
    #[serde(rename = "type")]
    proxy_type: String,
    status: String,
}

/// Use only the manager-owned FRPC loopback admin origin. This samples proxy readiness,
/// not traffic or actual end-to-end reachability; /healthz only proves listener response.
pub async fn client_status(config: &MetricsConfig) -> Result<ClientSnapshot> {
    client_status_with_client(config, &http_client()?).await
}

pub(crate) async fn client_status_with_client(
    config: &MetricsConfig,
    client: &Client,
) -> Result<ClientSnapshot> {
    let url = endpoint(&config.server_url, "/api/status", true)?;
    if config.username.is_some() != config.password.is_some() {
        bail!("specify both client admin username and password, or neither");
    }
    let body = fetch(
        client,
        url,
        config.username.as_deref(),
        config.password.as_deref(),
    )
    .await?;
    let entries: BTreeMap<String, Vec<StatusEntry>> = serde_json::from_slice(&body)
        .map_err(|_| anyhow!("invalid client admin status response"))?;
    let mut proxies = Vec::new();
    for (kind, group) in entries {
        for entry in group {
            if kind != entry.proxy_type {
                bail!("inconsistent client proxy status response");
            }
            proxies.push(ClientProxyStatus {
                name: entry.name,
                proxy_type: entry.proxy_type,
                status: entry.status,
            });
        }
    }
    Ok(ClientSnapshot {
        source: "frpc_admin_status",
        sampled_at: now_ms(),
        proxies,
        warning: Some("FRPC admin status reports proxy registration/state; it does not prove end-to-end reachability.".into()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };

    #[test]
    fn real_metric_names_and_semantics() {
        let snapshot = parse_metrics(
            r#"
# HELP frp_server_traffic_in The total in traffic
frp_server_traffic_in{name="user.alpha",type="tcp"} 1.024e+03
frp_server_traffic_out{name="user.alpha",type="tcp"} 0
frp_server_connection_counts{type="tcp",name="user.alpha"} 2
frp_server_proxy_counts_detailed{name="user.alpha",type="tcp"} 1
frp_server_proxy_counts_detailed{name="user.beta",type="udp"} 1
frp_server_traffic_in{name="peer",type="xtcp"} 30
frp_server_connection_counts{name="peer",type="xtcp"} 1
process_start_time_seconds 1.70000000125e+09
go_goroutines 3
"#,
        )
        .unwrap();
        assert_eq!(snapshot.server_started_at, Some(1_700_000_001_250));
        let alpha = snapshot
            .proxies
            .iter()
            .find(|p| p.name == "user.alpha")
            .unwrap();
        assert_eq!(alpha.traffic_in_bytes, Some(1024));
        assert_eq!(alpha.traffic_out_bytes, Some(0));
        assert_eq!(alpha.current_connections, Some(2));
        assert_eq!(alpha.status.as_deref(), Some("online"));
        let beta = snapshot
            .proxies
            .iter()
            .find(|p| p.name == "user.beta")
            .unwrap();
        assert_eq!(beta.traffic_in_bytes, None);
        assert_eq!(beta.current_connections, None);
        let peer = snapshot.proxies.iter().find(|p| p.name == "peer").unwrap();
        assert_eq!(peer.traffic_in_bytes, None);
        assert_eq!(peer.current_connections, None);
    }

    #[test]
    fn strict_series_attribution() {
        let s = parse_metrics(r#"frp_server_traffic_in{name="a,b=\"\\\n",type="tcp"} 7"#).unwrap();
        assert_eq!(s.proxies[0].name, "a,b=\"\\\n");
        assert!(parse_metrics("frp_server_traffic_in{name=\"same\",type=\"tcp\"} 1\nfrp_server_traffic_in{name=\"same\",type=\"tcp\"} 2").is_err());
        assert!(
            parse_metrics("frp_server_traffic_in{name=\"same\",type=\"tcp\",owner=\"two\"} 1")
                .is_err()
        );
        assert!(
            parse_metrics("frp_server_traffic_in{name=\"same\",name=\"other\",type=\"tcp\"} 1")
                .is_err()
        );
        assert!(
            parse_metrics("frp_server_traffic_in{name=\"bad\",type=\"tcp\"} NaN")
                .unwrap()
                .proxies
                .is_empty()
        );
        assert!(
            parse_metrics("go_goroutines 30\nprocess_cpu_seconds_total 3")
                .unwrap()
                .proxies
                .is_empty()
        );
    }

    #[test]
    fn telemetry_urls_fail_closed() {
        assert!(endpoint("http://127.0.0.1:1234", "/metrics", false).is_ok());
        assert!(endpoint("http://[::1]:1234", "/api/status", true).is_ok());
        assert!(endpoint("https://frps.example.com/metrics", "/metrics", false).is_ok());
        for url in [
            "http://frps.example.com:7500",
            "http://frps.example.com:7500/metrics",
            "http://192.0.2.1:7500",
            "http://localhost:7500",
            "https://[2001:db8::1]:7500/metrics",
        ] {
            let parsed = endpoint(url, "/metrics", false).unwrap();
            assert_eq!(parsed.scheme(), Url::parse(url).unwrap().scheme());
            assert_eq!(parsed.path(), "/metrics");
        }
        for url in [
            "http://user:pass@127.0.0.1:1",
            "http://127.0.0.1:1/api/stop",
            "http://127.0.0.1:1/metrics?secret=1",
            "file:///metrics",
            "http://localhost/metrics#fragment",
        ] {
            assert!(endpoint(url, "/metrics", false).is_err(), "{url}");
        }
        assert!(
            endpoint(
                "https://external.example.com/api/status",
                "/api/status",
                true
            )
            .is_err()
        );
        assert!(endpoint("http://localhost:7500", "/api/status", true).is_err());
        assert!(endpoint("http://192.0.2.1:7500", "/api/status", true).is_err());
    }

    async fn fixture(
        path: &'static str,
        response: &'static str,
    ) -> (MetricsConfig, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                let byte = stream.read_u8().await.unwrap();
                request.push(byte);
                assert!(request.len() < 8192);
            }
            let request = String::from_utf8(request).unwrap();
            assert!(request.starts_with(&format!("GET {path} HTTP/1.1")));
            assert!(
                request
                    .to_ascii_lowercase()
                    .contains("authorization: basic dxnlcjpzzwnyzxq=")
            );
            stream.write_all(response.as_bytes()).await.unwrap();
        });
        (
            MetricsConfig {
                server_url: format!("http://{addr}"),
                username: Some("user".into()),
                password: Some("secret".into()),
            },
            task,
        )
    }

    #[tokio::test]
    async fn dashboard_totals_without_prometheus_stay_separate_from_proxies() {
        for status in ["404 Not Found", "200 OK"] {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let server = tokio::spawn(async move {
                let mut details_requested_at = None;
                for (path, code, body) in [
                    ("/metrics", status, "<html>dashboard</html>"),
                    (
                        "/api/serverinfo",
                        "200 OK",
                        r#"{"totalTrafficIn":1234,"totalTrafficOut":0,"curConns":2,"other":"sensitive"}"#,
                    ),
                    ("/api/v2/proxies?page=1&pageSize=200", "404 Not Found", ""),
                ] {
                    let (mut stream, _) = listener.accept().await.unwrap();
                    let mut request = Vec::new();
                    while !request.ends_with(b"\r\n\r\n") {
                        request.push(stream.read_u8().await.unwrap());
                        assert!(request.len() < 8192);
                    }
                    let request = String::from_utf8(request).unwrap();
                    assert!(request.starts_with(&format!("GET {path} HTTP/1.1")));
                    assert!(
                        request
                            .to_lowercase()
                            .contains("authorization: basic dxnlcjpzzwnyzxq=")
                    );
                    if path.starts_with("/api/v2/") {
                        details_requested_at = Some(now_ms());
                        // Ensure the delayed reply falls in a later clock tick.
                        tokio::time::sleep(Duration::from_millis(30)).await;
                    }
                    stream
                        .write_all(
                            format!("HTTP/1.1 {code}\r\nConnection: close\r\n\r\n{body}")
                                .as_bytes(),
                        )
                        .await
                        .unwrap();
                }
                details_requested_at.unwrap()
            });
            let config = MetricsConfig {
                server_url: format!("http://{addr}/metrics"),
                username: Some("user".into()),
                password: Some("secret".into()),
            };
            let result = sample(&config).await.unwrap();
            assert_eq!(result.source, "frps_dashboard");
            assert!(result.proxies.is_empty());
            assert!(result.warning.is_some());
            let details_requested_at = tokio::time::timeout(Duration::from_secs(3), server)
                .await
                .unwrap()
                .unwrap();
            assert!(result.sampled_at <= details_requested_at);
            let json = serde_json::to_value(result).unwrap();
            assert_eq!(
                json["totals"],
                serde_json::json!({"traffic_in_bytes":1234,"traffic_out_bytes":0,"current_connections":2})
            );
        }
        for invalid in [
            r#"{}"#,
            r#"{"totalTrafficIn":0,"totalTrafficOut":-1,"curConns":1}"#,
        ] {
            assert!(serde_json::from_str::<DashboardTotals>(invalid).is_err());
        }
    }

    #[tokio::test]
    async fn authenticated_server_metrics_fixture() {
        let (config, server) = fixture("/metrics", "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\nfrp_server_traffic_in{name=\"tcp1\",type=\"tcp\"} 10\n").await;
        let sample = sample(&config).await.unwrap();
        assert_eq!(sample.proxies[0].traffic_in_bytes, Some(10));
        server.await.unwrap();
    }

    #[tokio::test]
    async fn configured_http_hostname_keeps_scheme_and_authentication() {
        // Resolve an explicitly configured non-loopback hostname to our local
        // fixture, without contacting DNS or any user's actual dashboard.
        let (mut config, server) = fixture("/metrics", "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\nfrp_server_traffic_out{name=\"http-fixture\",type=\"tcp\"} 42\n").await;
        let local_url = Url::parse(&config.server_url).unwrap();
        let addr =
            std::net::SocketAddr::new("127.0.0.1".parse().unwrap(), local_url.port().unwrap());
        config.server_url = format!("http://dashboard.example.test:{}", addr.port());
        let client = Client::builder()
            .no_proxy()
            .redirect(Policy::none())
            .timeout(Duration::from_secs(3))
            .resolve("dashboard.example.test", addr)
            .build()
            .unwrap();
        let sample = sample_with_client(&config, &client).await.unwrap();
        assert_eq!(sample.proxies[0].traffic_out_bytes, Some(42));
        server.await.unwrap();
    }

    #[tokio::test]
    async fn authenticated_client_status_fixture() {
        let (config, server) = fixture("/api/status", "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n{\"tcp\":[{\"name\":\"demo\",\"type\":\"tcp\",\"status\":\"running\",\"err\":\"not returned\"}]}").await;
        let result = client_status(&config).await.unwrap();
        assert_eq!(result.proxies[0].status, "running");
        assert!(
            !serde_json::to_string(&result)
                .unwrap()
                .contains("not returned")
        );
        server.await.unwrap();
    }

    #[tokio::test]
    async fn refuses_redirects_and_oversized_responses_without_leaking_credentials() {
        let (config, server) = fixture("/metrics", "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:1/metrics\r\nContent-Length: 0\r\n\r\n").await;
        let error = sample(&config).await.unwrap_err().to_string();
        assert!(error.contains("302"));
        assert!(!error.contains("secret"));
        server.await.unwrap();
        let (config, server) = fixture(
            "/metrics",
            "HTTP/1.1 200 OK\r\nContent-Length: 2097153\r\n\r\n",
        )
        .await;
        assert!(
            sample(&config)
                .await
                .unwrap_err()
                .to_string()
                .contains("size limit")
        );
        server.await.unwrap();
    }

    /// Explicit opt-in integration test using a verified official FRP release.
    #[tokio::test]
    #[ignore = "requires official frpc and frps binaries (FRP_TEST_BIN_DIR)"]
    async fn real_frp_metrics() {
        use std::{
            path::Path,
            process::{Child, Command, Stdio},
        };
        use tokio::{net::TcpStream, time::sleep};

        struct ManagedChild(Child);
        impl Drop for ManagedChild {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
        fn binary(dir: &Path, name: &str) -> std::path::PathBuf {
            dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX))
        }
        fn spawn(path: &Path, cfg: &Path) -> ManagedChild {
            ManagedChild(
                Command::new(path)
                    .arg("-c")
                    .arg(cfg)
                    .env_remove("HTTP_PROXY")
                    .env_remove("http_proxy")
                    .env_remove("HTTPS_PROXY")
                    .env_remove("https_proxy")
                    .env_remove("ALL_PROXY")
                    .env_remove("all_proxy")
                    .stdin(Stdio::null())
                    .stdout(Stdio::inherit())
                    .stderr(Stdio::inherit())
                    .spawn()
                    .expect("start official FRP"),
            )
        }
        let dir = std::path::PathBuf::from(
            std::env::var_os("FRP_TEST_BIN_DIR").expect("FRP_TEST_BIN_DIR"),
        );
        let temp = tempfile::tempdir().unwrap();
        // Keep all reservations until configuration is ready, so ports are unique.
        let reservations: Vec<_> = (0..4)
            .map(|_| std::net::TcpListener::bind("127.0.0.1:0").unwrap())
            .collect();
        let ports: Vec<_> = reservations
            .iter()
            .map(|r| r.local_addr().unwrap().port())
            .collect();
        let (bind, dashboard, admin, remote) = (ports[0], ports[1], ports[2], ports[3]);
        let echo = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let echo_port = echo.local_addr().unwrap().port();
        let echo_task = tokio::spawn(async move {
            let (mut socket, _) = echo.accept().await.unwrap();
            let (mut reader, mut writer) = socket.split();
            let _ = tokio::io::copy(&mut reader, &mut writer).await;
        });
        let server_config = temp.path().join("frps.toml");
        let client_config = temp.path().join("frpc.toml");
        std::fs::write(
            &server_config,
            format!(
                r#"
bindAddr = "127.0.0.1"
bindPort = {bind}
proxyBindAddr = "127.0.0.1"
webServer.addr = "127.0.0.1"
webServer.port = {dashboard}
webServer.user = "tester"
webServer.password = "localfixture"
enablePrometheus = true
"#
            ),
        )
        .unwrap();
        std::fs::write(
            &client_config,
            format!(
                r#"
serverAddr = "127.0.0.1"
serverPort = {bind}
webServer.addr = "127.0.0.1"
webServer.port = {admin}
webServer.user = "tester"
webServer.password = "localfixture"
[[proxies]]
name = "echo"
type = "tcp"
localIP = "127.0.0.1"
localPort = {echo_port}
remotePort = {remote}
"#
            ),
        )
        .unwrap();
        drop(reservations);
        let metrics_config = MetricsConfig {
            server_url: format!("http://127.0.0.1:{dashboard}"),
            username: Some("tester".into()),
            password: Some("localfixture".into()),
        };
        let admin_config = MetricsConfig {
            server_url: format!("http://127.0.0.1:{admin}"),
            username: Some("tester".into()),
            password: Some("localfixture".into()),
        };
        let _server = spawn(&binary(&dir, "frps"), &server_config);
        let mut ready = false;
        for _ in 0..40 {
            if sample(&metrics_config).await.is_ok() {
                ready = true;
                break;
            }
            sleep(Duration::from_millis(100)).await;
        }
        assert!(ready, "FRPS metrics never responded");
        let _client = spawn(&binary(&dir, "frpc"), &client_config);
        ready = false;
        for _ in 0..80 {
            if client_status(&admin_config).await.is_ok_and(|s| {
                s.proxies
                    .iter()
                    .any(|p| p.name == "echo" && p.status == "running")
            }) {
                ready = true;
                break;
            }
            sleep(Duration::from_millis(100)).await;
        }
        assert!(ready, "FRPC proxy did not register");
        let mut socket = TcpStream::connect(("127.0.0.1", remote)).await.unwrap();
        let message = b"actual FRP bytes, not a placeholder";
        socket.write_all(message).await.unwrap();
        let mut received = vec![0; message.len()];
        tokio::time::timeout(Duration::from_secs(5), socket.read_exact(&mut received))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(received, message);
        // The gauge describes the actual work connection while traffic may still be absent.
        let live = sample(&metrics_config).await.unwrap();
        let live_proxy = live
            .proxies
            .iter()
            .find(|p| p.name == "echo" && p.proxy_type == "tcp")
            .unwrap();
        assert_eq!(live_proxy.current_connections, Some(1));
        socket.shutdown().await.unwrap();
        drop(socket);
        tokio::time::timeout(Duration::from_secs(5), echo_task)
            .await
            .unwrap()
            .unwrap();
        for _ in 0..80 {
            let snap = sample(&metrics_config).await.unwrap();
            if let Some(proxy) = snap
                .proxies
                .iter()
                .find(|p| p.name == "echo" && p.proxy_type == "tcp")
            {
                if proxy.traffic_in_bytes == Some(message.len() as u64)
                    && proxy.traffic_out_bytes == Some(message.len() as u64)
                    && proxy.current_connections == Some(0)
                    && proxy.status.as_deref() == Some("online")
                {
                    return;
                }
            }
            sleep(Duration::from_millis(100)).await;
        }
        panic!("FRPS did not report closed-connection traffic counters");
    }
}
