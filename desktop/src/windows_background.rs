//! Proof of possession for the detached same-user manager. No raw descriptor
//! key ever goes in a URL/header/child environment or logs.
use rand::{rngs::OsRng, RngCore};
use reqwest::{blocking::Client, redirect, StatusCode};
use ring::hmac;
use serde::{Deserialize, Serialize};
use std::{io::Read, path::Path, time::Duration};
use url::Url;

#[derive(Clone, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Endpoint {
    schema: u32,
    origin: String,
    key: String,
}
#[derive(Serialize)]
struct ChallengeRequest {
    nonce: String,
    mac: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ChallengeResponse {
    nonce: String,
    proof: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProbeResponse {
    proof: String,
}
#[derive(Serialize)]
struct ControlRequest {
    action: &'static str,
    nonce: String,
    mac: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ControlResponse {
    token: Option<String>,
    proof: String,
}

fn hex64(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub fn read_endpoint(root: &Path) -> Result<Endpoint, &'static str> {
    super::windows_privacy::check_boot_directory(root)
        .map_err(|_| "后台服务数据目录不可用或权限不安全")?;
    let bytes =
        super::windows_privacy::read_private_file(&root.join("desktop-endpoint.json"), 4096)
            .map_err(|_| "后台服务尚未就绪或身份文件不可用")?;
    let endpoint: Endpoint = serde_json::from_slice(&bytes).map_err(|_| "后台服务身份文件无效")?;
    endpoint.validate()?;
    Ok(endpoint)
}

// This file can outlive the process. It is never authority for a startup,
// shutdown, liveness check, or verification of a scheduled task.
pub fn last_startup(root: &Path) -> Option<serde_json::Value> {
    super::windows_privacy::check_boot_directory(root).ok()?;
    let bytes =
        super::windows_privacy::read_private_file(&root.join("desktop-startup-status.json"), 4096)
            .ok()?;
    startup_summary(&bytes)
}

fn startup_summary(bytes: &[u8]) -> Option<serde_json::Value> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Record<'a> {
        schema: u8,
        phase: &'a str,
        state: &'a str,
        updated_at: u64,
        reason: Option<&'a str>,
        os_code: Option<i32>,
    }
    let r: Record<'_> = serde_json::from_slice(bytes).ok()?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?;
    if r.schema != 1 || r.updated_at == 0 || u128::from(r.updated_at) > now.as_millis() {
        return None;
    }
    // Only fixed labels and integers cross the bridge. A diagnostic written
    // by an incompatible version must never put free-form text in the UI.
    let phase = match r.phase {
        "auth" => "初始化认证",
        "metrics" => "读取统计配置",
        "listener" => "绑定本机端口",
        "profile-store" => "读取连接配置",
        "telemetry" => "初始化监控",
        "version-store" => "检查核心目录",
        "update-store" => "检查更新目录",
        "publish" => "发布本机服务",
        "ready" => "管理服务就绪",
        "shutdown" => "关闭服务",
        _ => return None,
    };
    let result = match (r.state, r.reason) {
        ("ready", None) if r.phase == "ready" => "已就绪",
        ("stopped", None) => "正常停止",
        ("starting", None) if r.phase == "shutdown" => "正在关闭",
        ("starting", None) if r.phase != "ready" => "启动中",
        ("failed", Some("phase-failed")) => "阶段执行失败",
        ("failed", Some("descriptor-owner-mismatch")) => "身份文件归属不符",
        ("failed", Some("descriptor-publication-failed")) => "身份文件写入失败",
        ("failed", Some("descriptor-cleanup-failed")) => "身份文件清理失败",
        ("failed", Some("server-exit-error")) => "服务异常退出",
        ("failed", Some("mutation-drain-timeout")) => "等待配置写入超时",
        ("failed", Some("process-stop-unconfirmed")) => "未确认进程停止",
        ("failed", Some("process-cleanup-timeout")) => "等待进程停止超时",
        _ => return None,
    };
    if r.os_code.is_some() && r.state != "failed" {
        return None;
    }
    Some(serde_json::json!({
        "phase": phase, "result": result, "failed": r.state == "failed",
        "updatedAt": r.updated_at, "osCode": r.os_code,
    }))
}

impl Endpoint {
    fn validate(&self) -> Result<Url, &'static str> {
        let url = Url::parse(&self.origin).map_err(|_| "后台服务地址无效")?;
        if self.schema != 1
            || !hex64(&self.key)
            || url.scheme() != "http"
            || url.host_str() != Some("127.0.0.1")
            || url.port().unwrap_or(0) == 0
            || url.username() != ""
            || url.password().is_some()
            || url.path() != "/"
            || url.query().is_some()
            || url.fragment().is_some()
            || self.origin != format!("http://127.0.0.1:{}", url.port().unwrap_or(0))
        {
            return Err("后台服务身份文件无效");
        }
        Ok(url)
    }
    fn signing_key(&self) -> Result<hmac::Key, &'static str> {
        Ok(hmac::Key::new(
            hmac::HMAC_SHA256,
            &hex::decode(&self.key).map_err(|_| "后台服务身份文件无效")?,
        ))
    }
    fn message(&self, suffix: &str) -> String {
        format!("frp-pilot-desktop-v1\n{}\n{suffix}", self.origin)
    }
    fn sign(&self, suffix: &str) -> Result<String, &'static str> {
        Ok(hex::encode(
            hmac::sign(&self.signing_key()?, self.message(suffix).as_bytes()).as_ref(),
        ))
    }
    fn verify(&self, suffix: &str, proof: &str) -> Result<(), &'static str> {
        if !hex64(proof) {
            return Err("后台服务身份验证失败");
        }
        hmac::verify(
            &self.signing_key()?,
            self.message(suffix).as_bytes(),
            &hex::decode(proof).map_err(|_| "后台服务身份验证失败")?,
        )
        .map_err(|_| "后台服务身份验证失败")
    }
    fn client() -> Result<Client, &'static str> {
        // A one-second liveness probe should not create a new blocking runtime
        // every time. No cookie store, ambient proxies or redirects. Requests
        // still require fresh proof of possession on every call.
        static CLIENT: std::sync::OnceLock<Client> = std::sync::OnceLock::new();
        if let Some(client) = CLIENT.get() {
            return Ok(client.clone());
        }
        let client = Client::builder()
            .no_proxy()
            .redirect(redirect::Policy::none())
            .pool_max_idle_per_host(1)
            .pool_idle_timeout(Duration::from_secs(5))
            .connect_timeout(Duration::from_secs(1))
            .timeout(Duration::from_secs(3))
            .build()
            .map_err(|_| "无法连接本地后台服务")?;
        Ok(CLIENT.get_or_init(|| client).clone())
    }
    fn post<T: Serialize, R: for<'de> Deserialize<'de>>(
        &self,
        client: &Client,
        path: &str,
        value: &T,
    ) -> Result<R, &'static str> {
        let url = self
            .validate()?
            .join(path)
            .map_err(|_| "后台服务地址无效")?;
        let response = client
            .post(url.clone())
            .json(value)
            .send()
            .map_err(|_| "后台服务未响应")?;
        if response.status() != StatusCode::OK || response.url() != &url {
            return Err("后台服务身份验证失败");
        }
        let mut bytes = Vec::new();
        response
            .take(4097)
            .read_to_end(&mut bytes)
            .map_err(|_| "后台服务响应不完整")?;
        if bytes.len() > 4096 {
            return Err("后台服务响应无效");
        }
        serde_json::from_slice(&bytes).map_err(|_| "后台服务响应无效")
    }
    fn challenge(&self, client: &Client) -> Result<String, &'static str> {
        let mut random = [0u8; 32];
        OsRng.fill_bytes(&mut random);
        let nonce = hex::encode(random);
        let request = ChallengeRequest {
            mac: self.sign(&format!("request\nchallenge\n{nonce}"))?,
            nonce: nonce.clone(),
        };
        let response: ChallengeResponse =
            self.post(client, "/api/v1/desktop/challenge", &request)?;
        if !hex64(&response.nonce) {
            return Err("后台服务身份验证失败");
        }
        self.verify(
            &format!("response\nchallenge\n{nonce}\n{}", response.nonce),
            &response.proof,
        )?;
        Ok(response.nonce)
    }
    pub fn probe(&self) -> bool {
        let probe = (|| {
            let client = Self::client()?;
            let mut random = [0u8; 32];
            OsRng.fill_bytes(&mut random);
            let nonce = hex::encode(random);
            let request = ChallengeRequest {
                nonce: nonce.clone(),
                mac: self.sign(&format!("request\nprobe\n{nonce}"))?,
            };
            let response: ProbeResponse = self.post(&client, "/api/v1/desktop/probe", &request)?;
            self.verify(&format!("response\nprobe\n{nonce}"), &response.proof)
        })();
        probe.is_ok()
    }
    fn control(&self, action: &'static str) -> Result<Option<String>, &'static str> {
        let client = Self::client()?;
        let nonce = self.challenge(&client)?;
        let request = ControlRequest {
            action,
            mac: self.sign(&format!("request\n{action}\n{nonce}"))?,
            nonce: nonce.clone(),
        };
        let response: ControlResponse = self.post(&client, "/api/v1/desktop/control", &request)?;
        let token = response.token.as_deref().unwrap_or("");
        if (action == "attach" && !hex64(token)) || (action == "stop" && response.token.is_some()) {
            return Err("后台服务身份验证失败");
        }
        self.verify(
            &format!("response\n{action}\n{nonce}\n{token}"),
            &response.proof,
        )?;
        Ok(response.token)
    }
    pub fn attach(&self) -> Result<Url, &'static str> {
        let token = self.control("attach")?.ok_or("后台服务身份验证失败")?;
        let mut url = self.validate()?;
        url.set_path("/bootstrap");
        url.query_pairs_mut().append_pair("token", &token);
        Ok(url)
    }
    pub fn stop(&self) -> Result<(), &'static str> {
        self.control("stop").map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn startup_history_is_bounded_and_never_forwards_untrusted_fields() {
        let root = std::env::temp_dir().join(format!("pilot-history-{}", rand::random::<u64>()));
        use super::super::windows_privacy;
        windows_privacy::create_directory(&root).unwrap();
        windows_privacy::own_fixture(&root, true).unwrap();
        let file = root.join("desktop-startup-status.json");
        assert!(last_startup(&root).is_none());
        let record = serde_json::json!({"schema":1, "phase":"publish", "state":"failed",
            "reason":"descriptor-publication-failed", "os_code":5, "updated_at":1700000000000u64});
        std::fs::write(&file, record.to_string()).unwrap();
        windows_privacy::own_fixture(&file, false).unwrap();
        let summary = last_startup(&root).unwrap();
        assert_eq!(summary["osCode"], 5);
        assert_eq!(summary["failed"], true);
        assert_eq!(summary["phase"], "发布本机服务");
        for field in ["reason", "phase", "state", "raw_error"] {
            let mut bad = record.clone();
            bad[field] = serde_json::json!("private-fixture");
            assert!(startup_summary(bad.to_string().as_bytes()).is_none());
        }
        for invalid in [0, u64::MAX] {
            let mut bad = record.clone();
            bad["updated_at"] = invalid.into();
            assert!(startup_summary(bad.to_string().as_bytes()).is_none());
        }
        std::fs::write(&file, format!("{record}{}", " ".repeat(4096))).unwrap();
        assert!(last_startup(&root).is_none());
        std::fs::remove_file(file).unwrap();
        std::fs::remove_dir(root).unwrap();
    }

    #[test]
    fn endpoint_validation_and_role_proofs() {
        let e = Endpoint {
            schema: 1,
            origin: "http://127.0.0.1:12345".into(),
            key: "a".repeat(64),
        };
        assert!(e.validate().is_ok());
        let proof = e.sign("request\nchallenge\nabc").unwrap();
        assert!(e.verify("request\nchallenge\nabc", &proof).is_ok());
        assert!(e.verify("response\nchallenge\nabc", &proof).is_err());
        for bad in [
            "http://127.0.0.2:12345",
            "http://127.0.0.1:12345/",
            "http://127.0.0.1:12345/?x=1",
            "https://127.0.0.1:12345",
        ] {
            let mut b = e.clone();
            b.origin = bad.into();
            assert!(b.validate().is_err());
        }
    }
}
