//! Local user authentication; no implicit trust of reverse proxy headers.
use crate::store::{check_private_file, write_private_atomic};
use anyhow::{Context, Result, anyhow, bail};
use argon2::{
    Argon2, PasswordHash, PasswordHasher, PasswordVerifier,
    password_hash::{SaltString, rand_core::OsRng},
};
use axum::http::{HeaderMap, HeaderValue, header};
use rand::{Rng, RngCore, distributions::Alphanumeric, rngs::OsRng as RandOs};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use subtle::ConstantTimeEq;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
const SESSION_TTL: Duration = Duration::from_secs(12 * 3600);
const MAX_SESSIONS: usize = 128;
const PASSWORD_WORKERS: usize = 2;
const LOGIN_ATTEMPTS_PER_MINUTE: usize = 12;
const CHANGE_ATTEMPTS_PER_MINUTE: usize = 6;
const ATTEMPT_WINDOW: Duration = Duration::from_secs(60);
fn random() -> String {
    let mut b = [0u8; 32];
    RandOs.fill_bytes(&mut b);
    hex::encode(b)
}
fn digest(s: &str) -> [u8; 32] {
    Sha256::digest(s.as_bytes()).into()
}
fn eq(a: &str, b: &str) -> bool {
    a.len() == b.len() && bool::from(a.as_bytes().ct_eq(b.as_bytes()))
}
#[derive(Clone)]
struct Session {
    csrf: String,
    expires: Instant,
    desktop: bool,
}
#[derive(Clone)]
pub struct Auth {
    hash: Arc<Mutex<String>>,
    path: PathBuf,
    initial_path: PathBuf,
    sessions: Arc<Mutex<HashMap<[u8; 32], Session>>>,
    desktop: Arc<Mutex<Vec<(String, Instant)>>>,
    attempts: Arc<Mutex<Vec<Instant>>>,
    change_attempts: Arc<Mutex<Vec<Instant>>>,
    password_workers: Arc<Semaphore>,
    cookie_path: String,
    secure: bool,
}
#[derive(Serialize)]
pub struct SessionView {
    pub authenticated: bool,
    pub csrf_token: Option<String>,
    pub setup_required: bool,
    /// True only after the native launcher exchanged a one-use launch token.
    /// A loopback listener or a password login does not confer native identity.
    pub desktop_session: bool,
}
impl Auth {
    pub fn open(
        root: &Path,
        secret: Option<String>,
        bootstrap: Option<String>,
        cookie_path: String,
        secure: bool,
    ) -> Result<Self> {
        if !cookie_path.starts_with('/') || cookie_path.contains([';', '\r', '\n']) {
            bail!("invalid cookie path")
        }
        let path = root.join("admin-password.hash");
        let initial_path = root.join("initial-admin-password.txt");
        let hash = match fs::symlink_metadata(&path) {
            Ok(_) => {
                check_private_file(&path)?;
                let s = fs::read_to_string(&path)?;
                PasswordHash::new(s.trim()).map_err(|_| anyhow!("invalid password hash"))?;
                s.trim().to_owned()
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let generated = secret.is_none();
                let pw = secret.unwrap_or_else(|| {
                    RandOs
                        .sample_iter(&Alphanumeric)
                        .take(32)
                        .map(char::from)
                        .collect()
                });
                if pw.len() < 12 || pw.len() > 256 {
                    bail!("admin password must contain 12–256 bytes")
                }
                let salt = SaltString::generate(&mut OsRng);
                let h = Argon2::default()
                    .hash_password(pw.as_bytes(), &salt)
                    .map_err(|_| anyhow!("password hashing failed"))?
                    .to_string();
                // A fresh headless installation gets a private one-time credential file.
                if generated {
                    write_private_atomic(&initial_path, pw.as_bytes())?;
                }
                write_private_atomic(&path, h.as_bytes())?;
                h
            }
            Err(e) => return Err(e.into()),
        };
        let bootstrap = bootstrap
            .filter(|s| s.len() >= 32 && s.len() <= 256)
            .map(|s| (s, Instant::now() + Duration::from_secs(120)));
        Ok(Self {
            hash: Arc::new(Mutex::new(hash)),
            path,
            initial_path,
            sessions: Arc::new(Mutex::new(HashMap::new())),
            desktop: Arc::new(Mutex::new(bootstrap.into_iter().collect())),
            attempts: Arc::new(Mutex::new(Vec::new())),
            change_attempts: Arc::new(Mutex::new(Vec::new())),
            password_workers: Arc::new(Semaphore::new(PASSWORD_WORKERS)),
            cookie_path,
            secure,
        })
    }
    fn cookie(headers: &HeaderMap) -> Option<String> {
        headers
            .get(header::COOKIE)?
            .to_str()
            .ok()?
            .split(';')
            .find_map(|x| {
                let (k, v) = x.trim().split_once('=')?;
                (k == "frppilot_session"
                    && v.len() == 64
                    && v.bytes().all(|b| b.is_ascii_hexdigit()))
                .then(|| v.to_owned())
            })
    }
    fn get(&self, headers: &HeaderMap) -> Option<Session> {
        let k = digest(&Self::cookie(headers)?);
        let mut m = self.sessions.lock().ok()?;
        let t = Instant::now();
        m.retain(|_, s| s.expires > t);
        m.get(&k).cloned()
    }
    pub fn view(&self, h: &HeaderMap) -> SessionView {
        let s = self.get(h);
        SessionView {
            authenticated: s.is_some(),
            desktop_session: s.as_ref().is_some_and(|s| s.desktop),
            csrf_token: s.map(|s| s.csrf),
            setup_required: false,
        }
    }
    pub fn authorize(&self, headers: &HeaderMap, mutation: bool) -> Result<()> {
        let s = self.get(headers).context("authentication required")?;
        if mutation {
            same_origin(headers)?;
            let value = headers
                .get("x-csrf-token")
                .and_then(|h| h.to_str().ok())
                .unwrap_or("");
            if !eq(value, &s.csrf) {
                bail!("invalid CSRF token")
            }
        }
        Ok(())
    }
    fn issue(&self, desktop: bool) -> Result<(HeaderValue, SessionView)> {
        let token = random();
        let csrf = random();
        let mut m = self
            .sessions
            .lock()
            .map_err(|_| anyhow!("session store busy"))?;
        let now = Instant::now();
        m.retain(|_, s| s.expires > now);
        if m.len() >= MAX_SESSIONS {
            bail!("too many active sessions")
        }
        m.insert(
            digest(&token),
            Session {
                csrf: csrf.clone(),
                expires: now + SESSION_TTL,
                desktop,
            },
        );
        let suffix = if self.secure { "; Secure" } else { "" };
        let cookie = HeaderValue::from_str(&format!(
            "frppilot_session={token}; Path={}; HttpOnly; SameSite=Strict; Max-Age=43200{suffix}",
            self.cookie_path
        ))?;
        Ok((
            cookie,
            SessionView {
                authenticated: true,
                csrf_token: Some(csrf),
                setup_required: false,
                desktop_session: desktop,
            },
        ))
    }
    pub async fn login(
        &self,
        headers: &HeaderMap,
        pw: String,
    ) -> Result<(HeaderValue, SessionView)> {
        same_origin(headers)?;
        if pw.len() > 256 || pw.is_empty() {
            bail!("invalid credentials")
        }
        let permit = self.admit_password_work(false)?;
        let h = self
            .hash
            .lock()
            .map_err(|_| anyhow!("authentication unavailable"))?
            .clone();
        let original = h.clone();
        let ok = tokio::task::spawn_blocking(move || {
            // Keep the permit inside the blocking worker: cancellation of the
            // HTTP waiter must not let more memory-hard work enter the pool.
            let _permit = permit;
            PasswordHash::new(&h)
                .ok()
                .is_some_and(|h| Argon2::default().verify_password(pw.as_bytes(), &h).is_ok())
        })
        .await?;
        if !ok {
            bail!("invalid credentials")
        }
        self.issue_if_hash(&original)
    }
    fn admit_password_work(&self, change: bool) -> Result<OwnedSemaphorePermit> {
        let permit = self
            .password_workers
            .clone()
            .try_acquire_owned()
            .map_err(|_| anyhow!("authentication busy; retry shortly"))?;
        let (attempts, limit) = if change {
            (&self.change_attempts, CHANGE_ATTEMPTS_PER_MINUTE)
        } else {
            (&self.attempts, LOGIN_ATTEMPTS_PER_MINUTE)
        };
        let mut attempts = attempts
            .lock()
            .map_err(|_| anyhow!("authentication unavailable"))?;
        let now = Instant::now();
        attempts.retain(|t| now.duration_since(*t) < ATTEMPT_WINDOW);
        if attempts.len() >= limit {
            bail!("too many attempts; wait one minute")
        }
        attempts.push(now);
        Ok(permit)
    }

    fn issue_if_hash(&self, verified_hash: &str) -> Result<(HeaderValue, SessionView)> {
        let current = self
            .hash
            .lock()
            .map_err(|_| anyhow!("authentication unavailable"))?;
        if *current != verified_hash {
            bail!("password changed; sign in again")
        }
        self.attempts
            .lock()
            .map_err(|_| anyhow!("authentication unavailable"))?
            .clear();
        self.issue(false)
    }
    /// Only the private, signed background-control endpoint can request
    /// these additional one-use desktop tokens. No password or cookie is
    /// exposed through the control channel.
    pub fn issue_desktop_bootstrap(&self) -> Result<String> {
        let _hash = self
            .hash
            .lock()
            .map_err(|_| anyhow!("authentication unavailable"))?;
        let mut pending = self
            .desktop
            .lock()
            .map_err(|_| anyhow!("bootstrap unavailable"))?;
        let now = Instant::now();
        pending.retain(|(_, expires)| *expires > now);
        if pending.len() >= 8 {
            bail!("too many pending desktop attachments");
        }
        let token = random();
        pending.push((token.clone(), now + Duration::from_secs(30)));
        Ok(token)
    }

    pub fn bootstrap(&self, t: &str) -> Result<HeaderValue> {
        let _hash = self
            .hash
            .lock()
            .map_err(|_| anyhow!("authentication unavailable"))?;
        let mut b = self
            .desktop
            .lock()
            .map_err(|_| anyhow!("bootstrap unavailable"))?;
        b.retain(|(_, expires)| *expires > Instant::now());
        let index = b
            .iter()
            .position(|(token, _)| eq(token, t))
            .ok_or_else(|| anyhow!("invalid or consumed desktop launch token"))?;
        b.swap_remove(index);
        let (c, _) = self.issue(true)?;
        Ok(c)
    }
    pub fn logout(&self, headers: &HeaderMap) -> Result<HeaderValue> {
        self.authorize(headers, true)?;
        if let Some(v) = Self::cookie(headers) {
            self.sessions
                .lock()
                .map_err(|_| anyhow!("session store busy"))?
                .remove(&digest(&v));
        }
        let suffix = if self.secure { "; Secure" } else { "" };
        Ok(HeaderValue::from_str(&format!(
            "frppilot_session=; Path={}; HttpOnly; SameSite=Strict; Max-Age=0{suffix}",
            self.cookie_path
        ))?)
    }
    pub async fn change(&self, h: &HeaderMap, old: String, new: String) -> Result<()> {
        self.authorize(h, true)?;
        if old.is_empty() || old.len() > 256 {
            bail!("invalid credentials")
        }
        if !(12..=256).contains(&new.len()) {
            bail!("new password must contain 12–256 bytes")
        }
        let permit = self.admit_password_work(true)?;
        let hash = self
            .hash
            .lock()
            .map_err(|_| anyhow!("authentication unavailable"))?
            .clone();
        let previous = hash.clone();
        let next = tokio::task::spawn_blocking(move || -> Result<String> {
            let _permit = permit;
            let parsed = PasswordHash::new(&hash).map_err(|_| anyhow!("invalid password hash"))?;
            Argon2::default()
                .verify_password(old.as_bytes(), &parsed)
                .map_err(|_| anyhow!("invalid credentials"))?;
            Argon2::default()
                .hash_password(new.as_bytes(), &SaltString::generate(&mut OsRng))
                .map(|h| h.to_string())
                .map_err(|_| anyhow!("password hashing failed"))
        })
        .await??;
        let mut h = self
            .hash
            .lock()
            .map_err(|_| anyhow!("authentication unavailable"))?;
        if *h != previous {
            bail!("password changed by another session; sign in again")
        }
        write_private_atomic(&self.path, next.as_bytes())?;
        *h = next;
        self.sessions
            .lock()
            .map_err(|_| anyhow!("session store busy"))?
            .clear();
        self.desktop
            .lock()
            .map_err(|_| anyhow!("bootstrap unavailable"))?
            .clear();
        // A successful change revokes every old session and resets this
        // endpoint's short-lived retry budget; login has its own independent
        // budget. No permanent lockout or account disable is introduced.
        if let Ok(mut attempts) = self.change_attempts.lock() {
            attempts.clear();
        }
        if self.initial_path.exists() {
            if let Err(e) = check_private_file(&self.initial_path)
                .and_then(|_| fs::remove_file(&self.initial_path).map_err(Into::into))
            {
                tracing::warn!(error=%e,"old initial password file cleanup failed; credential is invalid")
            }
        }
        Ok(())
    }
}
// Browser-origin requests must be same host; no cross-origin browser access.
// SameSite cookies, unguessable session/CSRF and no public setup route are
// additional independent protections. Reverse proxies must preserve Host.
pub fn same_origin(h: &HeaderMap) -> Result<()> {
    if h.get("sec-fetch-site")
        .and_then(|s| s.to_str().ok())
        .is_some_and(|s| s == "cross-site")
    {
        bail!("cross-site request refused")
    }
    if let Some(o) = h.get(header::ORIGIN) {
        let u = url::Url::parse(o.to_str()?).context("invalid request origin")?;
        if !matches!(u.scheme(), "http" | "https")
            || !u.username().is_empty()
            || u.password().is_some()
        {
            bail!("invalid request origin")
        }
        let host = h
            .get(header::HOST)
            .and_then(|h| h.to_str().ok())
            .unwrap_or("");
        let expected = url::Url::parse(&format!("{}://{}", u.scheme(), host))
            .context("invalid request host")?;
        if expected.host() != u.host()
            || expected.port_or_known_default() != u.port_or_known_default()
            || !expected.username().is_empty()
            || expected.password().is_some()
        {
            bail!("request origin mismatch")
        }
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;

    fn cookie_headers(cookie: &HeaderValue) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::COOKIE,
            HeaderValue::from_str(cookie.to_str().unwrap().split(';').next().unwrap()).unwrap(),
        );
        headers
    }

    #[tokio::test]
    async fn native_sessions_require_one_use_proof_and_keep_csrf_protection() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("auth");
        crate::store::private_dir(&root).unwrap();
        let proof = "n".repeat(48);
        let auth = Auth::open(
            &root,
            Some("fixture-password-123".into()),
            Some(proof.clone()),
            "/".into(),
            false,
        )
        .unwrap();
        let anonymous = auth.view(&HeaderMap::new());
        assert!(!anonymous.authenticated && !anonymous.desktop_session);
        assert!(auth.authorize(&HeaderMap::new(), false).is_err());

        let (browser_cookie, browser_view) = auth
            .login(&HeaderMap::new(), "fixture-password-123".into())
            .await
            .unwrap();
        assert!(browser_view.authenticated && !browser_view.desktop_session);
        assert!(!auth.view(&cookie_headers(&browser_cookie)).desktop_session);

        assert!(auth.bootstrap(&"x".repeat(48)).is_err());
        let native_cookie = auth.bootstrap(&proof).unwrap();
        assert!(
            auth.bootstrap(&proof).is_err(),
            "launch proof is single-use"
        );
        let mut headers = cookie_headers(&native_cookie);
        let view = auth.view(&headers);
        assert!(view.authenticated && view.desktop_session);
        assert!(auth.authorize(&headers, false).is_ok());
        assert!(auth.authorize(&headers, true).is_err());
        headers.insert(
            "x-csrf-token",
            HeaderValue::from_str(view.csrf_token.as_deref().unwrap()).unwrap(),
        );
        assert!(auth.authorize(&headers, true).is_ok());
        headers.insert("sec-fetch-site", HeaderValue::from_static("cross-site"));
        assert!(auth.authorize(&headers, true).is_err());

        // An expired native session cannot become anonymous access. Only a
        // fresh one-use token supplied by the native launcher restores access.
        for session in auth.sessions.lock().unwrap().values_mut() {
            session.expires = Instant::now() - Duration::from_secs(1);
        }
        assert!(!auth.view(&headers).authenticated);
        assert!(!auth.view(&headers).desktop_session);
        let fresh_proof = auth.issue_desktop_bootstrap().unwrap();
        let renewed = auth.bootstrap(&fresh_proof).unwrap();
        assert!(auth.view(&cookie_headers(&renewed)).desktop_session);
        assert!(auth.bootstrap(&fresh_proof).is_err());
    }

    #[test]
    fn rejects_cross_site_and_other_host() {
        let mut h = HeaderMap::new();
        h.insert(header::HOST, HeaderValue::from_static("127.0.0.1:8080"));
        h.insert(
            header::ORIGIN,
            HeaderValue::from_static("http://evil.invalid"),
        );
        assert!(same_origin(&h).is_err());
        h.insert(
            header::ORIGIN,
            HeaderValue::from_static("http://127.0.0.1:8080"),
        );
        assert!(same_origin(&h).is_ok());
        h.insert("sec-fetch-site", HeaderValue::from_static("cross-site"));
        assert!(same_origin(&h).is_err())
    }
    #[tokio::test]
    async fn password_work_is_bounded_and_change_rate_limit_does_not_lock_out_login() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("auth");
        crate::store::private_dir(&root).unwrap();
        let a = Auth::open(
            &root,
            Some("old-password-123".into()),
            Some("t".repeat(48)),
            "/".into(),
            false,
        )
        .unwrap();
        let cookie = a.bootstrap(&"t".repeat(48)).unwrap();
        let mut h = HeaderMap::new();
        h.insert(
            header::COOKIE,
            HeaderValue::from_str(cookie.to_str().unwrap().split(';').next().unwrap()).unwrap(),
        );
        h.insert(
            "x-csrf-token",
            HeaderValue::from_str(a.view(&h).csrf_token.as_deref().unwrap()).unwrap(),
        );
        // Two active memory-hard workers make either endpoint fail promptly,
        // without counting rejected busy requests against the retry budgets.
        let held = a
            .password_workers
            .clone()
            .try_acquire_many_owned(PASSWORD_WORKERS as u32)
            .unwrap();
        let login = a.login(&HeaderMap::new(), "old-password-123".into()).await;
        assert!(login.err().unwrap().to_string().contains("busy"));
        let change = a
            .change(&h, "old-password-123".into(), "new-password-456".into())
            .await;
        assert!(change.err().unwrap().to_string().contains("busy"));
        assert!(a.attempts.lock().unwrap().is_empty());
        assert!(a.change_attempts.lock().unwrap().is_empty());
        drop(held);

        // Exhausting the change budget cannot exhaust the independent ordinary
        // login budget. Simulate expiry without sleeping a minute.
        *a.change_attempts.lock().unwrap() = vec![Instant::now(); CHANGE_ATTEMPTS_PER_MINUTE];
        let change = a
            .change(&h, "old-password-123".into(), "new-password-456".into())
            .await;
        assert!(
            change
                .err()
                .unwrap()
                .to_string()
                .contains("wait one minute")
        );
        assert!(
            a.login(&HeaderMap::new(), "old-password-123".into())
                .await
                .is_ok()
        );
        *a.change_attempts.lock().unwrap() =
            vec![Instant::now() - ATTEMPT_WINDOW; CHANGE_ATTEMPTS_PER_MINUTE];
        a.change(&h, "old-password-123".into(), "new-password-456".into())
            .await
            .unwrap();
        assert!(a.change_attempts.lock().unwrap().is_empty());
        assert!(!a.view(&h).authenticated);
        assert_eq!(a.password_workers.available_permits(), PASSWORD_WORKERS);
    }

    #[tokio::test]
    async fn password_change_revokes_sessions_even_when_legacy_file_cleanup_fails() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("auth");
        crate::store::private_dir(&root).unwrap();
        let a = Auth::open(
            &root,
            Some("old-password-123".into()),
            Some("x".repeat(48)),
            "/".into(),
            false,
        )
        .unwrap();
        let previous = a.hash.lock().unwrap().clone();
        let (cookie, view) = a
            .login(&HeaderMap::new(), "old-password-123".into())
            .await
            .unwrap();
        let mut h = HeaderMap::new();
        h.insert(
            header::COOKIE,
            HeaderValue::from_str(cookie.to_str().unwrap().split(';').next().unwrap()).unwrap(),
        );
        h.insert(
            "x-csrf-token",
            HeaderValue::from_str(view.csrf_token.as_deref().unwrap()).unwrap(),
        );
        // A non-file inode at the old credential location must not prevent revocation.
        fs::create_dir(&a.initial_path).unwrap();
        a.change(&h, "old-password-123".into(), "new-password-456".into())
            .await
            .unwrap();
        assert!(!a.view(&h).authenticated);
        assert!(a.issue_if_hash(&previous).is_err());
        assert!(a.bootstrap(&"x".repeat(48)).is_err());
        assert!(
            a.login(&HeaderMap::new(), "old-password-123".into())
                .await
                .is_err()
        );
        assert!(
            a.login(&HeaderMap::new(), "new-password-456".into())
                .await
                .is_ok()
        );
    }
}
