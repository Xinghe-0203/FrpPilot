//! Same-user background desktop control capability. The secret is published
//! only in the private manager data directory, not in arguments, logs or URLs.
use crate::{auth::Auth, store};
use anyhow::{Result, anyhow, bail};
use rand::{RngCore, rngs::OsRng};
use ring::hmac;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs::{self, File},
    io::Read,
    net::{Ipv4Addr, SocketAddr},
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

const DESCRIPTOR: &str = "desktop-endpoint.json";
const MAX_DESCRIPTOR_BYTES: u64 = 1024;
const MAX_PENDING: usize = 64;
const CHALLENGE_TTL: Duration = Duration::from_secs(30);

/// The interactive manager keeps its instance lock throughout a scheduler
/// check. Only acknowledge a fresh request *after* the usual token and root
/// ownership checks and an actual lock collision. A request cannot suppress
/// a real boot when the directory is free, or hide an ACL or I/O error.
#[cfg(windows)]
pub fn answer_identity_probe(root: &Path, error: &anyhow::Error) -> Result<()> {
    if error
        .downcast_ref::<std::io::Error>()
        .and_then(std::io::Error::raw_os_error)
        != fs2::lock_contended_error().raw_os_error()
    {
        bail!("no interactive lock");
    }
    let path = root.join("desktop-boot-check");
    store::verify_desktop_descriptor_owner(&path)?;
    let file = File::open(path)?;
    if file.metadata()?.modified()?.elapsed()? > CHALLENGE_TTL {
        bail!("expired boot check");
    }
    let mut nonce = Vec::new();
    file.take(33).read_to_end(&mut nonce)?;
    if nonce.len() != 32 || !nonce.iter().all(u8::is_ascii_hexdigit) {
        bail!("invalid boot check");
    }
    store::write_private_atomic(&root.join("desktop-boot-reply"), &nonce)
}

#[cfg(all(test, windows))]
#[test]
fn only_fresh_probes_with_real_lock_contention_are_answered() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("private");
    store::private_dir(&root)?;
    let _guard = crate::acquire_instance_lock(&root)?;
    let busy = crate::acquire_instance_lock(&root).unwrap_err();
    let request = root.join("desktop-boot-check");
    let reply = root.join("desktop-boot-reply");
    let nonce = b"aa11bb22cc33dd44aa11bb22cc33dd44";
    assert!(answer_identity_probe(&root, &busy).is_err());
    store::write_private_atomic(&request, b"short")?;
    assert!(answer_identity_probe(&root, &busy).is_err());
    store::write_private_atomic(&request, nonce)?;
    assert!(answer_identity_probe(&root, &std::io::Error::from_raw_os_error(5).into()).is_err());
    File::options()
        .write(true)
        .open(&request)?
        .set_modified(std::time::SystemTime::now() - Duration::from_secs(60))?;
    assert!(answer_identity_probe(&root, &busy).is_err());
    assert!(!reply.exists());
    store::write_private_atomic(&request, nonce)?;
    answer_identity_probe(&root, &busy)?;
    assert_eq!(fs::read(reply)?, nonce);
    Ok(())
}

/// Private, fixed-shape diagnostic for independent boot startup. No arbitrary
/// errors, credentials, user paths, command line or profile names are written.
/// Created only after token/owner gates and the exclusive instance lock.
pub struct StartupStatus {
    root: std::path::PathBuf,
    phase: &'static str,
    finished: bool,
}
#[derive(Serialize)]
struct StartupRecord {
    schema: u8,
    phase: &'static str,
    state: &'static str,
    updated_at: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    os_code: Option<i32>,
}
impl StartupStatus {
    pub fn new(root: &Path) -> Self {
        let status = Self {
            root: root.to_owned(),
            phase: "auth",
            finished: false,
        };
        status.write("starting", None, None);
        status
    }
    fn write(&self, state: &'static str, reason: Option<&'static str>, os_code: Option<i32>) {
        let record = StartupRecord {
            schema: 1,
            phase: self.phase,
            state,
            updated_at: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis()
                .min(u64::MAX as u128) as u64,
            reason,
            os_code,
        };
        let path = self.root.join("desktop-startup-status.json");
        if let Ok(bytes) = serde_json::to_vec(&record) {
            if store::write_private_atomic(&path, &bytes).is_err() {
                tracing::warn!("Background desktop startup diagnostic could not be persisted");
            }
        }
    }
    pub fn phase(&mut self, phase: &'static str) {
        self.phase = phase;
        self.write("starting", None, None);
    }
    pub fn ready(&mut self) {
        self.phase = "ready";
        self.write("ready", None, None);
    }
    pub fn finish(&mut self, success: bool, reason: Option<&'static str>) {
        self.finished = true;
        self.write(if success { "stopped" } else { "failed" }, reason, None);
    }
    pub fn finish_error(&mut self, reason: &'static str, error: &anyhow::Error) {
        self.finished = true;
        let code = error.chain().find_map(|cause| {
            cause
                .downcast_ref::<std::io::Error>()
                .and_then(std::io::Error::raw_os_error)
        });
        self.write("failed", Some(reason), code);
    }
}
impl Drop for StartupStatus {
    fn drop(&mut self) {
        if !self.finished {
            self.write("failed", Some("phase-failed"), None);
        }
    }
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Descriptor {
    schema: u8,
    origin: String,
    key: String,
}
#[derive(Clone)]
pub struct DesktopBoot {
    descriptor: Descriptor,
    signing_key: hmac::Key,
    // one-use server-issued challenge, not user-chosen nonce
    pending: Arc<Mutex<HashMap<String, Pending>>>,
}
struct Pending {
    client_nonce: String,
    expires: Instant,
    used: bool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChallengeRequest {
    nonce: String,
    mac: String,
}
#[derive(Serialize)]
pub struct ChallengeResponse {
    nonce: String,
    proof: String,
}
#[derive(Serialize)]
pub struct ProbeResponse {
    proof: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ControlRequest {
    action: String,
    nonce: String,
    mac: String,
}
#[derive(Serialize)]
pub struct ControlResponse {
    #[serde(skip_serializing_if = "Option::is_none")]
    token: Option<String>,
    proof: String,
}
fn random_hex() -> String {
    let mut bytes = [0u8; 32];
    OsRng.fill_bytes(&mut bytes);
    hex::encode(bytes)
}
fn valid_hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
impl DesktopBoot {
    pub fn new(address: SocketAddr) -> Result<Self> {
        if address.ip() != Ipv4Addr::LOCALHOST || address.port() == 0 {
            bail!("background desktop control requires a loopback IPv4 listener");
        }
        let key = random_hex();
        let bytes = hex::decode(&key)?;
        Ok(Self {
            descriptor: Descriptor {
                schema: 1,
                origin: format!("http://{address}"),
                key,
            },
            signing_key: hmac::Key::new(hmac::HMAC_SHA256, &bytes),
            pending: Arc::new(Mutex::new(HashMap::new())),
        })
    }
    fn message(&self, suffix: &str) -> String {
        format!("frp-pilot-desktop-v1\n{}\n{suffix}", self.descriptor.origin)
    }
    fn verify(&self, suffix: &str, supplied: &str) -> Result<()> {
        if !valid_hex(supplied)
            || hmac::verify(
                &self.signing_key,
                self.message(suffix).as_bytes(),
                &hex::decode(supplied)?,
            )
            .is_err()
        {
            bail!("invalid desktop control authentication");
        }
        Ok(())
    }
    fn proof(&self, suffix: &str) -> String {
        hex::encode(hmac::sign(&self.signing_key, self.message(suffix).as_bytes()).as_ref())
    }
    // Called only while holding the same manager instance lock which protects
    // profile storage. Existing files must satisfy strict owner/DACL/no-link
    // requirements; stale private descriptors can only be replaced by owner.
    pub fn publish(&self, root: &Path) -> Result<()> {
        let path = root.join(DESCRIPTOR);
        #[cfg(windows)]
        if path.exists() {
            store::verify_desktop_descriptor_owner(&path)?;
        }
        store::write_private_atomic(&path, &serde_json::to_vec(&self.descriptor)?)?;
        #[cfg(windows)]
        store::verify_desktop_descriptor_owner(&path)?;
        Ok(())
    }
    pub fn remove_owned(&self, root: &Path) -> Result<()> {
        let path = root.join(DESCRIPTOR);
        match fs::symlink_metadata(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e.into()),
            Ok(_) => {}
        }
        store::check_private_file(&path)?;
        #[cfg(windows)]
        store::verify_desktop_descriptor_owner(&path)?;
        let mut bytes = Vec::new();
        File::open(&path)?
            .take(MAX_DESCRIPTOR_BYTES + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_DESCRIPTOR_BYTES {
            bail!("desktop endpoint descriptor changed; not removing");
        }
        let record: Descriptor = serde_json::from_slice(&bytes)
            .map_err(|_| anyhow!("desktop endpoint descriptor changed; not removing"))?;
        if record != self.descriptor {
            bail!("desktop endpoint descriptor changed; not removing");
        }
        fs::remove_file(path)?;
        Ok(())
    }
    /// Read-only proof of the same running daemon. This allocates no challenge
    /// slots or credentials: frequent status/download checks must not exhaust
    /// the short-lived control challenge budget. The fresh client nonce binds
    /// the response, and a replayed probe can only obtain the same proof.
    pub fn probe(&self, req: ChallengeRequest) -> Result<ProbeResponse> {
        if !valid_hex(&req.nonce) {
            bail!("invalid desktop control authentication");
        }
        self.verify(&format!("request\nprobe\n{}", req.nonce), &req.mac)?;
        Ok(ProbeResponse {
            proof: self.proof(&format!("response\nprobe\n{}", req.nonce)),
        })
    }

    pub fn challenge(&self, req: ChallengeRequest) -> Result<ChallengeResponse> {
        if !valid_hex(&req.nonce) {
            bail!("invalid desktop control authentication");
        }
        self.verify(&format!("request\nchallenge\n{}", req.nonce), &req.mac)?;
        let mut pending = self
            .pending
            .lock()
            .map_err(|_| anyhow!("desktop control unavailable"))?;
        let now = Instant::now();
        pending.retain(|_, item| item.expires > now);
        // Replaying a captured signed client request cannot allocate more
        // slots. The same pending client request is idempotent; a consumed
        // request remains rejected for the remainder of its TTL.
        let nonce = if let Some((nonce, item)) = pending
            .iter()
            .find(|(_, item)| item.client_nonce == req.nonce)
        {
            if item.used {
                bail!("desktop control challenge already used");
            }
            nonce.clone()
        } else {
            if pending.len() >= MAX_PENDING {
                bail!("too many pending desktop challenges");
            }
            let mut nonce = random_hex();
            while pending.contains_key(&nonce) {
                nonce = random_hex();
            }
            pending.insert(
                nonce.clone(),
                Pending {
                    client_nonce: req.nonce.clone(),
                    expires: now + CHALLENGE_TTL,
                    used: false,
                },
            );
            nonce
        };
        let proof = self.proof(&format!("response\nchallenge\n{}\n{nonce}", req.nonce));
        Ok(ChallengeResponse { nonce, proof })
    }
    pub fn control(&self, req: ControlRequest, auth: &Auth) -> Result<(ControlResponse, bool)> {
        if !valid_hex(&req.nonce) || !matches!(req.action.as_str(), "attach" | "stop") {
            bail!("invalid desktop control authentication");
        }
        self.verify(&format!("request\n{}\n{}", req.action, req.nonce), &req.mac)?;
        let mut pending = self
            .pending
            .lock()
            .map_err(|_| anyhow!("desktop control unavailable"))?;
        let now = Instant::now();
        pending.retain(|_, item| item.expires > now);
        let item = pending
            .get_mut(&req.nonce)
            .filter(|item| !item.used)
            .ok_or_else(|| anyhow!("desktop control challenge expired or already used"))?;
        item.used = true;
        drop(pending);
        let stop = req.action == "stop";
        let token = if stop {
            None
        } else {
            Some(auth.issue_desktop_bootstrap()?)
        };
        let proof = self.proof(&format!(
            "response\n{}\n{}\n{}",
            req.action,
            req.nonce,
            token.as_deref().unwrap_or("")
        ));
        Ok((ControlResponse { token, proof }, stop))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_status_records_only_safe_fixed_phase_and_result() -> Result<()> {
        let d = tempfile::tempdir()?;
        let root = d.path().join("private");
        store::private_dir(&root)?;
        let path = root.join("desktop-startup-status.json");
        let read =
            || -> Result<serde_json::Value> { Ok(serde_json::from_slice(&fs::read(&path)?)?) };
        {
            let mut status = StartupStatus::new(&root);
            store::check_private_file(&path)?;
            assert_eq!(read()?["phase"], "auth");
            status.finish(true, None);
        }
        // Shutdown before publishing the listener is a clean stop, not a
        // failure generated by the unfinished-startup Drop guard.
        assert_eq!(read()?["state"], "stopped");
        assert!(read()?.get("reason").is_none());
        {
            let mut status = StartupStatus::new(&root);
            status.phase("profile-store");
            assert_eq!(read()?["state"], "starting");
        }
        let failed = read()?;
        assert_eq!(failed["phase"], "profile-store");
        assert_eq!(failed["state"], "failed");
        assert_eq!(failed["reason"], "phase-failed");
        assert!(!failed.to_string().contains(root.to_string_lossy().as_ref()));
        {
            let mut status = StartupStatus::new(&root);
            status.phase("publish");
            use anyhow::Context;
            let error = Err::<(), _>(std::io::Error::from_raw_os_error(5))
                .context("private path or credential MUST NOT appear")
                .unwrap_err();
            status.finish_error("descriptor-publication-failed", &error);
        }
        let failed = read()?;
        assert_eq!(failed["os_code"], 5);
        assert!(!failed.to_string().contains("MUST NOT appear"));
        {
            let mut status = StartupStatus::new(&root);
            status.ready();
            assert_eq!(read()?["state"], "ready");
            status.phase("shutdown");
            status.finish(true, None);
        }
        assert_eq!(read()?["state"], "stopped");
        Ok(())
    }
    #[test]
    fn descriptor_private_and_removed_only_by_owner() -> Result<()> {
        let d = tempfile::tempdir()?;
        let root = d.path().join("private");
        store::private_dir(&root)?;
        let a = DesktopBoot::new("127.0.0.1:12345".parse()?)?;
        let b = DesktopBoot::new("127.0.0.1:12346".parse()?)?;
        a.publish(&root)?;
        store::check_private_file(&root.join(DESCRIPTOR))?;
        assert!(b.remove_owned(&root).is_err());
        assert!(root.join(DESCRIPTOR).exists());
        b.publish(&root)?; // owner holding instance lock replaces stale data
        assert!(a.remove_owned(&root).is_err());
        b.remove_owned(&root)?;
        assert!(!root.join(DESCRIPTOR).exists());
        assert!(DesktopBoot::new("0.0.0.0:12345".parse()?).is_err());
        Ok(())
    }
    #[test]
    fn liveness_probe_does_not_allocate_control_challenges() -> Result<()> {
        let a = DesktopBoot::new("127.0.0.1:12345".parse()?)?;
        // Repeated native status polls must not exhaust the 64-slot budget.
        for _ in 0..256 {
            let nonce = random_hex();
            let make_request = || ChallengeRequest {
                nonce: nonce.clone(),
                mac: a.proof(&format!("request\nprobe\n{nonce}")),
            };
            let response = a.probe(make_request())?;
            a.verify(&format!("response\nprobe\n{nonce}"), &response.proof)?;
            assert!(
                a.challenge(make_request()).is_err(),
                "probe proof cannot issue control challenges"
            );
        }
        assert!(a.pending.lock().unwrap().is_empty());
        let nonce = random_hex();
        assert!(
            a.probe(ChallengeRequest {
                nonce: nonce.clone(),
                mac: a.proof(&format!("request\nchallenge\n{nonce}"))
            })
            .is_err()
        );
        assert!(
            a.probe(ChallengeRequest {
                nonce: "invalid".into(),
                mac: "0".repeat(64)
            })
            .is_err()
        );
        Ok(())
    }
    #[test]
    fn challenge_proofs_actions_expiry_replay_and_multi_attach() -> Result<()> {
        let d = tempfile::tempdir()?;
        let root = d.path().join("private");
        store::private_dir(&root)?;
        let auth = Auth::open(
            &root,
            Some("test-password-do-not-use".into()),
            None,
            "/".into(),
            false,
        )?;
        let a = DesktopBoot::new("127.0.0.1:12345".parse()?)?;
        let other = DesktopBoot::new("127.0.0.1:12346".parse()?)?;
        let challenge = |a: &DesktopBoot| {
            let nonce = random_hex();
            let mac = a.proof(&format!("request\nchallenge\n{nonce}"));
            let result = a.challenge(ChallengeRequest {
                nonce: nonce.clone(),
                mac,
            })?;
            a.verify(
                &format!("response\nchallenge\n{nonce}\n{}", result.nonce),
                &result.proof,
            )?;
            Ok::<_, anyhow::Error>(result.nonce)
        };
        let send = |action: &str, nonce: &str| {
            let mac = a.proof(&format!("request\n{action}\n{nonce}"));
            a.control(
                ControlRequest {
                    action: action.into(),
                    nonce: nonce.into(),
                    mac,
                },
                &auth,
            )
        };
        let client_nonce = random_hex();
        let issue = || {
            a.challenge(ChallengeRequest {
                nonce: client_nonce.clone(),
                mac: a.proof(&format!("request\nchallenge\n{client_nonce}")),
            })
        };
        let nonce = issue()?.nonce;
        for _ in 0..128 {
            assert_eq!(issue()?.nonce, nonce);
        }
        assert_eq!(a.pending.lock().unwrap().len(), 1);
        assert!(
            a.control(
                ControlRequest {
                    action: "stop".into(),
                    nonce: nonce.clone(),
                    mac: other.proof(&format!("request\nstop\n{nonce}"))
                },
                &auth
            )
            .is_err()
        );
        let (first, stop) = send("attach", &nonce)?;
        assert!(!stop);
        assert!(issue().is_err());
        assert!(send("attach", &nonce).is_err());
        let nonce2 = challenge(&a)?;
        let (second, _) = send("attach", &nonce2)?;
        let t1 = first.token.unwrap();
        let t2 = second.token.unwrap();
        assert_ne!(t1, t2);
        a.verify(&format!("response\nattach\n{nonce}\n{t1}"), &first.proof)?;
        auth.bootstrap(&t1)?;
        assert!(auth.bootstrap(&t1).is_err());
        auth.bootstrap(&t2)?;
        let expired = challenge(&a)?;
        a.pending.lock().unwrap().get_mut(&expired).unwrap().expires = Instant::now();
        assert!(send("stop", &expired).is_err());
        let stop_nonce = challenge(&a)?;
        let (response, stop) = send("stop", &stop_nonce)?;
        assert!(stop && response.token.is_none());
        a.verify(&format!("response\nstop\n{stop_nonce}\n"), &response.proof)?;
        assert!(send("stop", &stop_nonce).is_err());
        Ok(())
    }
}
