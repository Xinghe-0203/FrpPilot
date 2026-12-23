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
        Client::builder()
            .no_proxy()
            .redirect(redirect::Policy::none())
            .connect_timeout(Duration::from_secs(1))
            .timeout(Duration::from_secs(3))
            .build()
            .map_err(|_| "无法连接本地后台服务")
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
