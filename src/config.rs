//! FRP TOML configuration policy and typed editor support. Only official frpc executes tunnels.
use anyhow::{Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

pub const MAX_CONFIG_BYTES: usize = 256 * 1024;

fn default_server_port() -> u16 {
    7000
}
fn localhost() -> String {
    "127.0.0.1".into()
}
fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct FrpConfig {
    pub server_addr: String,
    #[serde(default = "default_server_port")]
    pub server_port: u16,
    #[serde(default = "default_true")]
    pub login_fail_exit: bool,
    #[serde(default)]
    pub auth: AuthConfig,
    #[serde(default)]
    pub transport: ClientTransport,
    #[serde(default)]
    pub proxies: Vec<ProxyConfig>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct AuthConfig {
    #[serde(default = "token_method")]
    pub method: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub token: String,
}
fn token_method() -> String {
    "token".into()
}
impl Default for AuthConfig {
    fn default() -> Self {
        Self {
            method: token_method(),
            token: String::new(),
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct ClientTransport {
    #[serde(default)]
    pub tls: TlsConfig,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<String>,
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct TlsConfig {
    #[serde(default = "default_true")]
    pub enable: bool,
}
impl Default for TlsConfig {
    fn default() -> Self {
        Self { enable: true }
    }
}
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ProxyTransport {
    #[serde(default)]
    pub use_encryption: bool,
    #[serde(default)]
    pub use_compression: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bandwidth_limit: Option<String>,
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ProxyConfig {
    pub name: String,
    #[serde(rename = "type")]
    pub proxy_type: String,
    #[serde(default = "localhost", rename = "localIP")]
    pub local_ip: String,
    pub local_port: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_port: Option<u16>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub custom_domains: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subdomain: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret_key: Option<String>,
    #[serde(default)]
    pub transport: ProxyTransport,
}
impl FrpConfig {
    pub fn to_toml(&self) -> Result<String> {
        let s =
            toml::to_string(self).map_err(|_| anyhow!("unable to serialize FRP configuration"))?;
        validate(&s)?;
        Ok(s)
    }
}

/// Imported TOML is data, never shell syntax, an include, template, executable command,
/// an unmanaged HTTP control server, or a plugin exposing the manager's filesystem.
/// Full option/version validation is delegated to `frpc verify -c` before launch.
pub fn validate(raw: &str) -> Result<toml::Value> {
    if raw.len() > MAX_CONFIG_BYTES || raw.trim().is_empty() {
        bail!("FRP configuration is empty or exceeds 256 KiB");
    }
    if raw.contains("{{") || raw.contains("}}") {
        bail!("environment templates are not supported; supply explicit configuration values");
    }
    let v: toml::Value = toml::from_str(raw).map_err(|_| anyhow!("invalid TOML configuration"))?;
    let root = v
        .as_table()
        .ok_or_else(|| anyhow!("configuration must be a TOML table"))?;
    inspect_policy(&v, 0)?;
    let addr = root
        .get("serverAddr")
        .and_then(toml::Value::as_str)
        .ok_or_else(|| anyhow!("serverAddr is required"))?;
    if addr.is_empty()
        || addr.len() > 253
        || addr.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        bail!("invalid serverAddr");
    }
    if let Some(p) = root.get("serverPort") {
        validate_port(p, "serverPort", false)?;
    }
    for (key, value) in root {
        if key.eq_ignore_ascii_case("start") && key != "start" {
            bail!("start must use canonical spelling");
        }
        if key.eq_ignore_ascii_case("loginFailExit")
            && (key != "loginFailExit" || value.as_bool().is_none())
        {
            bail!("loginFailExit must be a boolean with canonical spelling");
        }
    }
    if let Some(log) = root.get("log") {
        if let Some(to) = log.get("to") {
            if to.as_str() != Some("console") {
                bail!("only console logging is supported");
            }
        }
    }
    let mut names = HashSet::new();
    for key in ["proxies", "visitors"] {
        if let Some(entries) = root.get(key) {
            let arr = entries
                .as_array()
                .ok_or_else(|| anyhow!("{} must be an array of tables", key))?;
            if arr.len() > 512 {
                bail!("too many {}", key);
            }
            for entry in arr {
                let t = entry
                    .as_table()
                    .ok_or_else(|| anyhow!("invalid {} entry", key))?;
                let name = t
                    .get("name")
                    .and_then(toml::Value::as_str)
                    .ok_or_else(|| anyhow!("entry name required"))?;
                if name == NO_PROXY_SENTINEL
                    || name.trim().is_empty()
                    || name.len() > 128
                    || name.chars().any(char::is_control)
                {
                    bail!("invalid entry name");
                }
                if !names.insert((key, name)) {
                    bail!("duplicate {} name", key);
                }
                let kind = t.get("type").and_then(toml::Value::as_str).unwrap_or("");
                let allowed = if key == "proxies" {
                    &[
                        "tcp", "udp", "http", "https", "tcpmux", "stcp", "sudp", "xtcp",
                    ][..]
                } else {
                    &["stcp", "sudp", "xtcp"][..]
                };
                if !allowed.contains(&kind) {
                    bail!("unsupported {} type", key);
                }
                for p in ["localPort", "remotePort"] {
                    if let Some(val) = t.get(p) {
                        validate_port(val, p, p == "remotePort")?;
                    }
                }
                if let Some(p) = t.get("bindPort") {
                    if p.as_integer() != Some(-1) {
                        validate_port(p, "bindPort", false)?;
                    }
                }
            }
        }
    }
    start_set(&v)?;
    Ok(v)
}

/// Display-only safe TOML preview. Never return original arbitrary strings,
/// comments or dynamic keys; unknown fields are omitted rather than gambling
/// on a credential denylist. Known numeric/boolean/enum settings are retained.
pub fn masked_preview(raw: &str) -> Result<(String, usize)> {
    const MASK: &str = "***";
    fn mask() -> toml::Value {
        toml::Value::String(MASK.into())
    }
    fn child_table(context: &str, key: &str) -> Option<&'static str> {
        match (context, key) {
            ("root", "auth") => Some("auth"),
            ("root", "transport") => Some("client-transport"),
            ("root", "log") => Some("log"),
            ("auth", "oidc") => Some("oidc"),
            ("client-transport", "tls") => Some("tls"),
            ("proxy", "transport") => Some("proxy-transport"),
            ("visitor", "transport") => Some("visitor-transport"),
            ("proxy", "loadBalancer") => Some("load-balancer"),
            ("proxy", "healthCheck") => Some("health-check"),
            _ => None,
        }
    }
    // Context-specific allowlist: a familiar key in an arbitrary/incorrect
    // table does not qualify its value for display.
    fn allowed(context: &str, key: &str) -> bool {
        match context {
            "root" => [
                "serverAddr",
                "serverPort",
                "user",
                "clientID",
                "clientId",
                "loginFailExit",
                "start",
                "dnsServer",
                "natHoleStunServer",
                "udpPacketSize",
                "metadatas",
            ]
            .contains(&key),
            "auth" => ["method", "token", "tokenSource"].contains(&key),
            "oidc" => [
                "clientID",
                "clientId",
                "clientSecret",
                "tokenEndpointURL",
                "audience",
                "scope",
                "additionalEndpointParams",
            ]
            .contains(&key),
            "client-transport" => [
                "protocol",
                "proxyURL",
                "poolCount",
                "tcpMux",
                "tcpMuxKeepaliveInterval",
                "dialServerTimeout",
                "dialServerKeepalive",
                "heartbeatInterval",
                "heartbeatTimeout",
                "connectServerLocalIP",
            ]
            .contains(&key),
            "tls" => [
                "enable",
                "useSystemCa",
                "disableCustomTLSFirstByte",
                "serverName",
                "trustedCaFile",
            ]
            .contains(&key),
            "log" => ["level", "maxDays", "disablePrintColor"].contains(&key),
            "proxy" => [
                "name",
                "type",
                "enabled",
                "localIP",
                "localPort",
                "remotePort",
                "customDomains",
                "subdomain",
                "locations",
                "routeByHTTPUser",
                "httpUser",
                "httpPassword",
                "secretKey",
                "allowUsers",
                "metadatas",
                "annotations",
                "requestHeaders",
                "responseHeaders",
                "multiplexer",
                "httpConnectUser",
                "httpConnectPassword",
            ]
            .contains(&key),
            "visitor" => [
                "name",
                "type",
                "enabled",
                "serverName",
                "serverUser",
                "secretKey",
                "bindAddr",
                "bindPort",
                "keepTunnelOpen",
                "maxRetriesAnHour",
                "minRetryInterval",
                "fallbackTo",
            ]
            .contains(&key),
            "proxy-transport" => [
                "useEncryption",
                "useCompression",
                "bandwidthLimit",
                "bandwidthLimitMode",
                "proxyProtocolVersion",
            ]
            .contains(&key),
            "visitor-transport" => ["useEncryption", "useCompression", "protocol"].contains(&key),
            "load-balancer" => ["group", "groupKey"].contains(&key),
            "health-check" => [
                "type",
                "path",
                "timeoutSeconds",
                "intervalSeconds",
                "maxFailed",
            ]
            .contains(&key),
            _ => false,
        }
    }
    fn opaque(key: &str) -> bool {
        [
            "token",
            "secretKey",
            "groupKey",
            "password",
            "httpPassword",
            "httpUser",
            "clientSecret",
            "clientID",
            "clientId",
            "tokenEndpointURL",
            "audience",
            "scope",
            "proxyURL",
            "serverAddr",
            "localIP",
            "bindAddr",
            "serverName",
            "user",
            "serverUser",
            "name",
            "subdomain",
            "customDomains",
            "locations",
            "routeByHTTPUser",
            "dnsServer",
            "natHoleStunServer",
            "connectServerLocalIP",
            "bandwidthLimit",
            "group",
            "path",
            "serverName",
            "additionalEndpointParams",
            "metadatas",
            "annotations",
            "requestHeaders",
            "responseHeaders",
            "start",
            "allowUsers",
            "fallbackTo",
            "tokenSource",
            "trustedCaFile",
            "serverName",
            "httpConnectUser",
            "httpConnectPassword",
        ]
        .contains(&key)
    }
    fn number(key: &str) -> bool {
        [
            "serverPort",
            "localPort",
            "remotePort",
            "bindPort",
            "logMaxDays",
            "maxDays",
            "poolCount",
            "dialServerTimeout",
            "dialServerKeepalive",
            "heartbeatInterval",
            "heartbeatTimeout",
            "tcpMuxKeepaliveInterval",
            "udpPacketSize",
            "timeoutSeconds",
            "intervalSeconds",
            "maxFailed",
            "maxRetriesAnHour",
            "minRetryInterval",
        ]
        .contains(&key)
    }
    fn boolean(key: &str) -> bool {
        [
            "enable",
            "enabled",
            "loginFailExit",
            "useEncryption",
            "useCompression",
            "useSystemCa",
            "disableCustomTLSFirstByte",
            "tcpMux",
            "disablePrintColor",
            "force",
            "keepTunnelOpen",
            "natholeKeepalive",
            "tcpMuxPassthrough",
        ]
        .contains(&key)
    }
    fn allowed_enum(key: &str, value: &str) -> bool {
        match key {
            "type" => [
                "tcp", "udp", "http", "https", "tcpmux", "stcp", "sudp", "xtcp",
            ]
            .contains(&value),
            "protocol" => ["tcp", "kcp", "quic", "websocket", "wss"].contains(&value),
            "method" => ["token", "oidc"].contains(&value),
            "level" => ["trace", "debug", "info", "warn", "error"].contains(&value),
            "bandwidthLimitMode" => ["client", "server"].contains(&value),
            "proxyProtocolVersion" => ["v1", "v2"].contains(&value),
            _ => false,
        }
    }
    fn walk(
        table: &toml::map::Map<String, toml::Value>,
        omitted: &mut usize,
        context: &str,
    ) -> toml::map::Map<String, toml::Value> {
        let mut clean = toml::map::Map::new();
        for (key, value) in table {
            let masked = if context == "root" && ["proxies", "visitors"].contains(&key.as_str()) {
                if let Some(arr) = value.as_array() {
                    toml::Value::Array(
                        arr.iter()
                            .map(|v| {
                                v.as_table()
                                    .map(|t| {
                                        toml::Value::Table(walk(
                                            t,
                                            omitted,
                                            if key == "proxies" { "proxy" } else { "visitor" },
                                        ))
                                    })
                                    .unwrap_or_else(mask)
                            })
                            .collect(),
                    )
                } else {
                    mask()
                }
            } else if let Some(child) = child_table(context, key) {
                value
                    .as_table()
                    .map(|t| toml::Value::Table(walk(t, omitted, child)))
                    .unwrap_or_else(mask)
            } else if !allowed(context, key) {
                *omitted += 1;
                continue;
            } else if opaque(key) {
                if let Some(arr) = value.as_array() {
                    toml::Value::Array(arr.iter().map(|_| mask()).collect())
                } else {
                    mask()
                }
            } else if number(key) {
                value
                    .as_integer()
                    .map(toml::Value::Integer)
                    .unwrap_or_else(mask)
            } else if boolean(key) {
                value
                    .as_bool()
                    .map(toml::Value::Boolean)
                    .unwrap_or_else(mask)
            } else if [
                "type",
                "protocol",
                "method",
                "level",
                "bandwidthLimitMode",
                "proxyProtocolVersion",
            ]
            .contains(&key.as_str())
            {
                value
                    .as_str()
                    .filter(|s| allowed_enum(key, s))
                    .map(|s| toml::Value::String(s.into()))
                    .unwrap_or_else(mask)
            } else {
                *omitted += 1;
                continue;
            };
            clean.insert(key.clone(), masked);
        }
        clean
    }
    let original = validate(raw)?;
    let mut omitted = 0;
    let cleaned = walk(
        original
            .as_table()
            .ok_or_else(|| anyhow!("Invalid configuration"))?,
        &mut omitted,
        "root",
    );
    let body = toml::to_string_pretty(&cleaned)
        .map_err(|_| anyhow!("Unable to construct masked preview"))?;
    Ok((
        format!(
            "# Masked read-only preview — not an importable configuration.\n# Unknown fields and all original comments are omitted.\n{body}"
        ),
        omitted,
    ))
}

pub const NO_PROXY_SENTINEL: &str = "__frp_pilot_no_proxy__";
#[derive(Serialize)]
pub struct ProxySummary {
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub enabled: bool,
    pub local_ip: Option<String>,
    pub local_port: Option<u16>,
    pub remote_port: Option<u16>,
    pub remote_domains: Vec<String>,
    pub subdomain: Option<String>,
}
fn safe_host(value: &str) -> Option<String> {
    if value
        .trim_matches(['[', ']'])
        .parse::<std::net::IpAddr>()
        .is_ok()
    {
        return Some(value.trim_matches(['[', ']']).into());
    }
    if !value.is_empty()
        && value.len() <= 253
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    {
        Some(value.into())
    } else {
        None
    }
}
fn start_set(v: &toml::Value) -> Result<Option<HashSet<String>>> {
    match v.get("start") {
        None => Ok(None),
        Some(x) => {
            let arr = x
                .as_array()
                .ok_or_else(|| anyhow!("start must be a string array"))?;
            let mut set = HashSet::new();
            for name in arr {
                let n = name
                    .as_str()
                    .ok_or_else(|| anyhow!("start must contain only names"))?;
                set.insert(n.to_owned());
            }
            Ok(if set.is_empty() { None } else { Some(set) })
        }
    }
}
fn proxy_enabled(p: &toml::Value, starts: &Option<HashSet<String>>) -> bool {
    let name = p.get("name").and_then(toml::Value::as_str).unwrap_or("");
    p.get("enabled")
        .and_then(toml::Value::as_bool)
        .unwrap_or(true)
        && starts.as_ref().is_none_or(|s| s.contains(name))
}
pub fn proxy_summaries(raw: &str) -> Result<Vec<ProxySummary>> {
    let v = validate(raw)?;
    let starts = start_set(&v)?;
    Ok(v.get("proxies")
        .and_then(toml::Value::as_array)
        .into_iter()
        .flatten()
        .map(|p| ProxySummary {
            name: p["name"].as_str().unwrap_or("").into(),
            kind: p["type"].as_str().unwrap_or("").into(),
            enabled: proxy_enabled(p, &starts),
            local_ip: p
                .get("localIP")
                .and_then(toml::Value::as_str)
                .and_then(safe_host),
            local_port: p
                .get("localPort")
                .and_then(toml::Value::as_integer)
                .map(|n| n as u16),
            remote_port: p
                .get("remotePort")
                .and_then(toml::Value::as_integer)
                .map(|n| n as u16),
            remote_domains: p
                .get("customDomains")
                .and_then(toml::Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(toml::Value::as_str)
                .filter_map(|d| {
                    safe_host(d).or_else(|| {
                        d.strip_prefix("*.")
                            .and_then(safe_host)
                            .map(|s| format!("*.{s}"))
                    })
                })
                .collect(),
            subdomain: p
                .get("subdomain")
                .and_then(toml::Value::as_str)
                .and_then(safe_host),
        })
        .collect())
}
/// Use official root start selection (works across supported FRP releases).
/// Preserve existing visitor selection and all unrelated TOML fields. A reserved
/// nonmatching selection represents none because an empty FRP start means all.
pub fn select_proxies(raw: &str, names: &[String], enabled: bool) -> Result<String> {
    if names.is_empty() || names.len() > 512 {
        bail!("select 1–512 configured proxies");
    }
    let mut requested = HashSet::new();
    for name in names {
        if !requested.insert(name.clone()) {
            bail!("duplicate proxy name");
        }
    }
    let mut v = validate(raw)?;
    let prior = start_set(&v)?;
    let root = v.as_table_mut().unwrap();
    let mut selected = std::collections::BTreeSet::new();
    // Preserve existing selection of visitors. A proxy and visitor sharing a
    // name cannot be independently filtered by FRP's common start list.
    let visitors: HashSet<String> = root
        .get("visitors")
        .and_then(toml::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|p| {
            p.get("name")
                .and_then(toml::Value::as_str)
                .map(str::to_owned)
        })
        .collect();
    if requested.iter().any(|n| visitors.contains(n)) {
        bail!("proxy shares a name with a visitor; rename one before independent selection");
    }
    for name in &visitors {
        if prior.as_ref().is_none_or(|s| s.contains(name)) {
            selected.insert(name.clone());
        }
    }
    let proxies = root
        .get_mut("proxies")
        .and_then(toml::Value::as_array_mut)
        .ok_or_else(|| anyhow!("no configured proxies"))?;
    let mut found = HashSet::new();
    let mut changed = false;
    for p in proxies {
        let name = p
            .get("name")
            .and_then(toml::Value::as_str)
            .unwrap()
            .to_owned();
        if requested.contains(&name) {
            changed |= proxy_enabled(p, &prior) != enabled;
            found.insert(name.clone());
            if enabled {
                // Explicitly enabling also clears newer FRP per-entry disabled
                // field when present; older versions do not require it.
                p.as_table_mut().unwrap().remove("enabled");
                selected.insert(name);
            }
        } else if prior.as_ref().is_none_or(|s| s.contains(&name)) {
            selected.insert(name);
        }
    }
    if found != requested {
        bail!("one or more selected proxies not found");
    }
    // Preserve the original start list, comments and formatting on a no-op.
    // Still validate every requested name before treating the request as done.
    if !changed {
        return Ok(raw.to_owned());
    }
    if selected.is_empty() {
        selected.insert(NO_PROXY_SENTINEL.into());
    }
    root.insert(
        "start".into(),
        toml::Value::Array(selected.into_iter().map(toml::Value::String).collect()),
    );
    let output = toml::to_string(&v).map_err(|_| anyhow!("unable to serialize proxy selection"))?;
    validate(&output)?;
    Ok(output)
}
/// Saved endpoint only. No arbitrary request-supplied target, or direct check
/// when the configured transport uses UDP or an upstream proxy.
pub fn probe_target(raw: &str, proxy_name: Option<&str>) -> Result<(String, u16)> {
    let v = validate(raw)?;
    let host = v
        .get("serverAddr")
        .and_then(toml::Value::as_str)
        .and_then(safe_host)
        .ok_or_else(|| anyhow!("configured server address is not a supported hostname or IP"))?;
    let transport = v.get("transport");
    let protocol = transport
        .and_then(|t| t.get("protocol"))
        .and_then(toml::Value::as_str)
        .unwrap_or("tcp");
    if proxy_name.is_none() {
        if !["tcp", "websocket", "wss"].contains(&protocol)
            || transport.and_then(|t| t.get("proxyURL")).is_some()
        {
            bail!("TCP reachability is not representative of this configured transport");
        }
        return Ok((
            host,
            v.get("serverPort")
                .and_then(toml::Value::as_integer)
                .unwrap_or(7000) as u16,
        ));
    }
    let name = proxy_name.unwrap();
    let proxy = proxy_summaries(raw)?
        .into_iter()
        .find(|p| p.name == name)
        .ok_or_else(|| anyhow!("configured proxy not found"))?;
    if ["http", "https"].contains(&proxy.kind.as_str()) {
        let config = v
            .get("proxies")
            .and_then(toml::Value::as_array)
            .into_iter()
            .flatten()
            .find(|p| p.get("name").and_then(toml::Value::as_str) == Some(name))
            .unwrap();
        let domain=config.get("customDomains").and_then(toml::Value::as_array).into_iter().flatten()
            .filter_map(toml::Value::as_str).find_map(safe_host)
            .ok_or_else(||anyhow!("proxy has no explicit custom domain; subdomain base and wildcard targets are unknown"))?;
        return Ok((domain, if proxy.kind == "https" { 443 } else { 80 }));
    }
    if proxy.kind != "tcp" {
        bail!("only configured TCP port or HTTP/HTTPS explicit domain probes are supported");
    }
    let port = proxy
        .remote_port
        .filter(|p| *p > 0)
        .ok_or_else(|| anyhow!("proxy has no fixed remote TCP port"))?;
    Ok((host, port))
}

fn validate_port(v: &toml::Value, name: &str, zero_allowed: bool) -> Result<()> {
    match v.as_integer() {
        Some(n) if n <= 65535 && n >= if zero_allowed { 0 } else { 1 } => Ok(()),
        _ => bail!("invalid {}", name),
    }
}
fn inspect_policy(v: &toml::Value, depth: usize) -> Result<()> {
    if depth > 24 {
        bail!("configuration nesting too deep");
    }
    match v {
        toml::Value::Table(t) => {
            let mut keys = HashSet::new();
            for (key, value) in t {
                let k = key.to_ascii_lowercase();
                // FRP supports these fields, but launching an arbitrary local-file servant
                // under the manager is not permitted by its safe import contract.
                if [
                    "includes",
                    "store",
                    "plugin",
                    "tokensource",
                    "webserver",
                    "metricsserver",
                    "pprof",
                    "command",
                    "keyfile",
                    "crtfile",
                    "certfile",
                    "trustedcafile",
                    "crtpath",
                    "certpath",
                    "keypath",
                    "socketpath",
                    "localpath",
                ]
                .contains(&k.as_str())
                {
                    bail!(
                        "configuration option {} is not supported in managed mode",
                        key
                    );
                }
                if !keys.insert(k.clone()) {
                    bail!("case-insensitive duplicate configuration keys");
                }
                if depth == 0 && k == "log" {
                    if key != "log" {
                        bail!("log must use canonical key spelling");
                    }
                    let table = value
                        .as_table()
                        .ok_or_else(|| anyhow!("log must be a table"))?;
                    for (name, value) in table {
                        if name.eq_ignore_ascii_case("to")
                            && (name != "to" || value.as_str() != Some("console"))
                        {
                            bail!("only canonical console logging is supported");
                        }
                        if name.eq_ignore_ascii_case("level") && name != "level"
                            || name.eq_ignore_ascii_case("disablePrintColor")
                                && name != "disablePrintColor"
                        {
                            bail!("log keys must use canonical spelling");
                        }
                    }
                }
                inspect_policy(value, depth + 1)?;
            }
        }
        toml::Value::Array(a) => {
            for item in a {
                inspect_policy(item, depth + 1)?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// Distinguish the FRP default from an explicit request to stop after a failed
/// login. Only the former may be retried by the unattended startup supervisor.
pub fn login_fail_exit(raw: &str) -> Result<Option<bool>> {
    Ok(validate(raw)?
        .get("loginFailExit")
        .and_then(toml::Value::as_bool))
}

pub fn runtime_config(raw: &str) -> Result<String> {
    let mut value = validate(raw)?;
    let root = value
        .as_table_mut()
        .ok_or_else(|| anyhow!("configuration must be a table"))?;
    root.entry("loginFailExit")
        .or_insert(toml::Value::Boolean(true));
    if !root.contains_key("log") {
        root.insert("log".into(), toml::Value::Table(Default::default()));
    }
    let log = root
        .get_mut("log")
        .and_then(toml::Value::as_table_mut)
        .ok_or_else(|| anyhow!("log must be a table"))?;
    log.insert("to".into(), "console".into());
    log.insert("level".into(), "info".into());
    log.insert("disablePrintColor".into(), toml::Value::Boolean(true));
    toml::to_string(&value).map_err(|_| anyhow!("unable to serialize FRP configuration"))
}

/// Generate an authenticated, ephemeral loopback admin endpoint after rejecting
/// all user-supplied administrative listener options in the input config.
pub(crate) fn runtime_config_with_admin(
    raw: &str,
    port: u16,
    user: &str,
    password: &str,
) -> Result<String> {
    let normalized = runtime_config(raw)?;
    let mut value: toml::Value =
        toml::from_str(&normalized).map_err(|_| anyhow!("invalid runtime configuration"))?;
    let mut admin = toml::map::Map::new();
    admin.insert("addr".into(), "127.0.0.1".into());
    admin.insert("port".into(), toml::Value::Integer(port.into()));
    admin.insert("user".into(), user.into());
    admin.insert("password".into(), password.into());
    value
        .as_table_mut()
        .ok_or_else(|| anyhow!("invalid runtime configuration"))?
        .insert("webServer".into(), toml::Value::Table(admin));
    toml::to_string(&value).map_err(|_| anyhow!("unable to serialize runtime configuration"))
}

/// Extract authentication and proxy credentials, including nested values. These are
/// removed from captured child output before logs are admitted to any API.
pub fn secrets(raw: &str) -> Vec<String> {
    fn sensitive(key: &str) -> bool {
        let k = key.to_ascii_lowercase();
        [
            "token",
            "secret",
            "password",
            "credential",
            "passphrase",
            "authorization",
            "apikey",
            "proxyurl",
            "httpuser",
            "groupkey",
        ]
        .iter()
        .any(|s| k.contains(s))
    }
    fn collect(v: &toml::Value, is_secret: bool, out: &mut Vec<String>) {
        match v {
            toml::Value::Table(t) => {
                for (k, v) in t {
                    collect(v, is_secret || sensitive(k), out);
                }
            }
            toml::Value::Array(a) => {
                for v in a {
                    collect(v, is_secret, out);
                }
            }
            toml::Value::String(s) if is_secret && !s.is_empty() => out.push(s.clone()),
            _ => {}
        }
    }
    let mut out = Vec::new();
    if let Ok(v) = validate(raw) {
        collect(&v, false, &mut out);
    }
    // Also redact the user/password component of proxy URLs if a logger formats
    // the endpoint separately rather than printing the entire original URL.
    let extra: Vec<String> = out
        .iter()
        .filter_map(|s| url::Url::parse(s).ok())
        .flat_map(|u| {
            [
                u.username().to_owned(),
                u.password().unwrap_or("").to_owned(),
            ]
        })
        .filter(|s| !s.is_empty())
        .collect();
    out.extend(extra);
    out.sort_by_key(|s| (std::cmp::Reverse(s.len()), s.clone()));
    out.dedup();
    out
}

/// Compile once for every owned child, then scan each bounded log line once.
/// Never scan inserted markers (which could themselves contain a short secret).
/// Overlapping original matches are merged rather than exposing suffixes of
/// whichever credential happened to lose the match-order race.
pub enum Redactor {
    Empty,
    Patterns(aho_corasick::AhoCorasick),
    Omit,
}
impl Redactor {
    pub fn new(secrets: &[String]) -> Self {
        let patterns: Vec<&str> = secrets
            .iter()
            .map(String::as_str)
            .filter(|s| !s.is_empty())
            .collect();
        if patterns.is_empty() {
            return Self::Empty;
        }
        // Protect process startup from huge automata. When the pattern budget
        // cannot be honored, omit diagnostics, never print unredacted input.
        if patterns.len() > 4096 || patterns.iter().map(|p| p.len()).sum::<usize>() > 64 * 1024 {
            return Self::Omit;
        }
        match aho_corasick::AhoCorasick::builder()
            .kind(Some(aho_corasick::AhoCorasickKind::ContiguousNFA))
            .build(patterns)
        {
            Ok(ac) => Self::Patterns(ac),
            Err(_) => Self::Omit,
        }
    }

    /// None means omit the complete line. Cap matches as well as output
    /// because same-prefix credentials can overlap thousands of times.
    pub fn redact_bounded(&self, text: &str, max: usize) -> Option<String> {
        if text.len() > max {
            return None;
        }
        let Self::Patterns(ac) = self else {
            return match self {
                Self::Empty => Some(text.to_owned()),
                _ => None,
            };
        };
        let mut ranges: Vec<(usize, usize)> = Vec::new();
        for (i, m) in ac.find_overlapping_iter(text).enumerate() {
            if i >= 16_384 {
                return None;
            }
            let mut start = m.start();
            let end = m.end();
            // Aho-Corasick reports matches in ascending end position; merge
            // adjacent ranges too, so repetitive one-byte secrets cannot
            // amplify a line into thousands of replacement markers.
            while ranges
                .last()
                .is_some_and(|&(_, last_end)| last_end >= start)
            {
                start = start.min(ranges.pop().unwrap().0);
            }
            ranges.push((start, end));
        }
        if ranges.is_empty() {
            return Some(text.to_owned());
        }
        let mut out = String::with_capacity(text.len());
        let mut offset = 0;
        const MARKER: &str = "[REDACTED]";
        for (start, end) in ranges {
            if !text.is_char_boundary(start)
                || !text.is_char_boundary(end)
                || out
                    .len()
                    .saturating_add(start - offset)
                    .saturating_add(MARKER.len())
                    > max
            {
                return None;
            }
            out.push_str(&text[offset..start]);
            out.push_str(MARKER);
            offset = end;
        }
        if out.len().saturating_add(text.len() - offset) > max {
            return None;
        }
        out.push_str(&text[offset..]);
        Some(out)
    }
}

#[cfg(test)]
pub fn redact(text: &str, secrets: &[String]) -> String {
    Redactor::new(secrets)
        .redact_bounded(text, 4096)
        .unwrap_or_else(|| "FRP diagnostic omitted".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    const VALID: &str = r#"serverAddr = "127.0.0.1"
serverPort = 7000
auth.token = "my-private-token"
[[proxies]]
name = "web"
type = "tcp"
localPort = 8080
remotePort = 8888
transport.useCompression = true
transport.useEncryption = true
"#;
    #[test]
    fn normalize_and_redact() {
        let s = runtime_config(VALID).unwrap();
        let v = validate(&s).unwrap();
        assert_eq!(v["log"]["to"].as_str(), Some("console"));
        assert!(
            v["proxies"][0]["transport"]["useEncryption"]
                .as_bool()
                .unwrap()
        );
        assert_eq!(
            redact("secret=my-private-token", &secrets(VALID)),
            "secret=[REDACTED]"
        );
    }
    #[test]
    fn repeated_proxy_selection_preserves_original_bytes() {
        let raw = "# user notes\nserverAddr='localhost'\n[[proxies]]\nname='a'\ntype='tcp'\nlocalPort=12\nremotePort=34";
        let names = ["a".to_owned()];
        assert_eq!(select_proxies(raw, &names, true).unwrap(), raw);
        for disabled in [
            format!("start=['other']\n{raw}"),
            format!("{raw}\nenabled=false"),
        ] {
            assert_eq!(select_proxies(&disabled, &names, false).unwrap(), disabled);
            let enabled = select_proxies(&disabled, &names, true).unwrap();
            assert!(proxy_summaries(&enabled).unwrap()[0].enabled);
        }
        assert!(select_proxies(raw, &["a".into(), "missing".into()], true).is_err());
    }
    #[test]
    fn proxy_selection_preserves_unknown_fields_visitors_and_none() {
        let raw = "serverAddr='localhost'\ntransport.protocol='tcp'\n[[proxies]]\nname='a'\ntype='tcp'\nlocalPort=12\nremotePort=34\ntransport.bandwidthLimit='10MB'\n[[proxies]]\nname='b'\ntype='udp'\nlocalPort=23\nremotePort=45\n[[visitors]]\nname='visit'\ntype='stcp'\nserverName='other'\nbindPort=9999";
        let off = select_proxies(raw, &["a".into(), "b".into()], false).unwrap();
        let summary = proxy_summaries(&off).unwrap();
        assert!(summary.iter().all(|x| !x.enabled));
        let parsed = validate(&off).unwrap();
        assert_eq!(
            parsed["start"].as_array().unwrap(),
            &vec![toml::Value::String("visit".into())]
        );
        assert_eq!(
            parsed["proxies"][0]["transport"]["bandwidthLimit"].as_str(),
            Some("10MB")
        );
        let on = select_proxies(&off, &["a".into()], true).unwrap();
        assert!(
            proxy_summaries(&on).unwrap()[0].enabled && !proxy_summaries(&on).unwrap()[1].enabled
        );
        let raw = "serverAddr='localhost'\n[[proxies]]\nname='a'\ntype='tcp'\nlocalPort=12\nremotePort=34";
        let off = select_proxies(raw, &["a".into()], false).unwrap();
        assert_eq!(
            validate(&off).unwrap()["start"][0].as_str(),
            Some(NO_PROXY_SENTINEL)
        );
        assert!(!proxy_summaries(&off).unwrap()[0].enabled);
        assert!(
            validate(&raw.replace("name='a'", &format!("name='{NO_PROXY_SENTINEL}'"))).is_err()
        );
        assert!(select_proxies(raw, &["unknown".into()], true).is_err());
    }
    #[test]
    fn probe_targets_only_saved_configured_endpoints() {
        let raw = "serverAddr='localhost'\nserverPort=7001\n[[proxies]]\nname='a'\ntype='tcp'\nlocalPort=12\nremotePort=34\n[[proxies]]\nname='web'\ntype='https'\nlocalPort=443\ncustomDomains=['example.org']";
        assert_eq!(probe_target(raw, None).unwrap(), ("localhost".into(), 7001));
        assert_eq!(
            probe_target(raw, Some("a")).unwrap(),
            ("localhost".into(), 34)
        );
        assert_eq!(
            probe_target(raw, Some("web")).unwrap(),
            ("example.org".into(), 443)
        );
        assert!(probe_target(raw, Some("unknown")).is_err());
        assert!(probe_target("serverAddr='secret@example.org'", None).is_err());
        assert!(probe_target("serverAddr='localhost'\ntransport.protocol='quic'", None).is_err());
    }
    #[test]
    fn login_fail_exit_default_and_explicit_opt_in() {
        assert_eq!(login_fail_exit("serverAddr='localhost'").unwrap(), None);
        assert_eq!(
            login_fail_exit("serverAddr='localhost'\nloginFailExit=false").unwrap(),
            Some(false)
        );
        assert_eq!(
            login_fail_exit("serverAddr='localhost'\nloginFailExit=true").unwrap(),
            Some(true)
        );
        assert!(validate("serverAddr='localhost'\nLOGINFAILEXIT=false").is_err());
        assert!(validate("serverAddr='localhost'\nloginFailExit='false'").is_err());
        let normalized = runtime_config("serverAddr='localhost'").unwrap();
        assert!(
            validate(&normalized).unwrap()["loginFailExit"]
                .as_bool()
                .unwrap()
        );
    }
    #[test]
    fn masked_preview_never_echoes_unknown_keys_strings_or_comments() {
        let raw = r#"serverAddr="private-server.example"
serverPort=7000
# PRIVATE_COMMENT
user="PRIVATE_USER"
loginFailExit=false
[auth]
method="oidc"
token="PRIVATE_TOKEN"
serverPort=987654
[auth.oidc]
clientSecret="PRIVATE_OIDC"
tokenEndpointURL="https://PRIVATE_ENDPOINT.example/"
[auth.oidc.additionalEndpointParams]
PRIVATE_HEADER_KEY="PRIVATE_HEADER_VALUE"
[[proxies]]
name="PRIVATE_PROXY_NAME"
type="tcp"
localIP="192.168.1.1"
localPort=80
remotePort=1234
customUnknown="PRIVATE_UNKNOWN"
PRIVATE_UNKNOWN_KEY=123456
[proxies.loadBalancer]
groupKey="PRIVATE_GROUP_KEY"
[proxies.transport]
useEncryption=true
"#;
        let (preview, omitted) = masked_preview(raw).unwrap();
        assert!(omitted >= 2);
        for secret in [
            "private-server.example",
            "PRIVATE_COMMENT",
            "PRIVATE_USER",
            "PRIVATE_TOKEN",
            "PRIVATE_OIDC",
            "PRIVATE_ENDPOINT",
            "PRIVATE_HEADER_KEY",
            "PRIVATE_HEADER_VALUE",
            "PRIVATE_PROXY_NAME",
            "192.168.1.1",
            "PRIVATE_UNKNOWN",
            "PRIVATE_UNKNOWN_KEY",
            "123456",
            "987654",
            "PRIVATE_GROUP_KEY",
        ] {
            assert!(!preview.contains(secret), "leaked {secret}");
        }
        assert!(
            preview.contains("clientSecret")
                && preview.contains("groupKey")
                && preview.contains("***")
        );
        assert!(preview.contains("serverPort = 7000") && preview.contains("useEncryption = true"));
    }
    #[test]
    fn redact_merges_overlap_without_rescanning_markers_and_bounds_output() {
        let r = Redactor::new(&["abc".into(), "cdef".into(), "A".into(), "D".into()]);
        assert_eq!(
            r.redact_bounded("abcdef A", 100).unwrap(),
            "[REDACTED] [REDACTED]"
        );
        let r = Redactor::new(&["é🙂".into(), "🙂中文".into()]);
        assert_eq!(
            r.redact_bounded("before é🙂中文 after", 100).unwrap(),
            "before [REDACTED] after"
        );
        let r = Redactor::new(&["x".into()]);
        assert_eq!(
            r.redact_bounded(&"x".repeat(4096), 4096).unwrap(),
            "[REDACTED]"
        );
        assert!(r.redact_bounded(&"x ".repeat(2048), 4096).is_none());
        let overlap = Redactor::new(&(1..=128).map(|n| "a".repeat(n)).collect::<Vec<_>>());
        assert!(overlap.redact_bounded(&"a".repeat(4096), 4096).is_none());
        assert!(
            Redactor::new(&["b".repeat(65 * 1024)])
                .redact_bounded("safe", 4096)
                .is_none()
        );
    }

    #[test]
    fn group_key_is_redacted_from_diagnostics() {
        let raw = "serverAddr='localhost'\n[[proxies]]\nname='a'\ntype='tcp'\nlocalPort=12\nremotePort=34\nloadBalancer.group='example'\nloadBalancer.groupKey='PRIVATE_GROUP_KEY'";
        assert!(
            !redact("group key PRIVATE_GROUP_KEY", &secrets(raw)).contains("PRIVATE_GROUP_KEY")
        );
    }
    #[test]
    fn dangerous_imports_refused() {
        for s in [
            "serverAddr='x'\nincludes=['/tmp/*.toml']",
            "serverAddr='x'\nstore.path='/tmp/private.json'",
            "serverAddr='{{ .Envs.TOKEN }}'",
            "serverAddr='x'\nwebServer.port=1234",
            "serverAddr='x'\nlog.to='/etc/passwd'",
            "serverAddr='x'\nauth.tokenSource.file.path='/etc/passwd'",
            "serverAddr='x'\n[[proxies]]\nname='file'\ntype='tcp'\nplugin.type='static_file'",
        ] {
            assert!(validate(s).is_err(), "{s}");
        }
    }
    #[test]
    fn invalid_ports_and_duplicates() {
        assert!(validate("serverAddr='x'\nserverPort=0").is_err());
        assert!(
            validate(&format!(
                "{VALID}\n[[proxies]]\nname='web'\ntype='tcp'\nlocalPort=80"
            ))
            .is_err()
        );
    }
}
