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
                if name.trim().is_empty() || name.len() > 128 || name.chars().any(char::is_control)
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
    Ok(v)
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

/// Official FRP default: exit on initial login failure. The user may opt in to
/// FRP's own backed-off retry by explicitly setting loginFailExit=false.
pub fn login_fail_exit(raw: &str) -> Result<bool> {
    Ok(validate(raw)?
        .get("loginFailExit")
        .and_then(toml::Value::as_bool)
        .unwrap_or(true))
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

pub fn redact(text: &str, secrets: &[String]) -> String {
    let mut out = text.to_owned();
    for secret in secrets {
        if !secret.is_empty() {
            out = out.replace(secret, "[REDACTED]");
        }
    }
    out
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
    fn login_fail_exit_default_and_explicit_opt_in() {
        assert!(login_fail_exit("serverAddr='localhost'").unwrap());
        assert!(!login_fail_exit("serverAddr='localhost'\nloginFailExit=false").unwrap());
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
    fn dangerous_imports_refused() {
        for s in [
            "serverAddr='x'\nincludes=['/tmp/*.toml']",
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
