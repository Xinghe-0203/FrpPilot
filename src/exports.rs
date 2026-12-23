//! Session-bound, single-use in-memory exports for native/browser HTTP
//! attachments. No arbitrary path, executable, persistent temp file or ticket log.
use anyhow::{Result, anyhow, bail};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use rand::{RngCore, rngs::OsRng};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    io::Cursor,
    pin::Pin,
    sync::{Arc, Mutex},
    task::{Context, Poll},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, ReadBuf},
    sync::{OwnedSemaphorePermit, Semaphore},
    time::Instant,
};

const TTL: Duration = Duration::from_secs(60);
pub const MAX_TEXT: usize = 512 * 1024;
const MAX_BACKUP: usize = crate::backup::MAX_BACKUP_BYTES;
const TOTAL_BYTES: usize = 32 * 1024 * 1024;
const MAX_COUNT: usize = 8;
const MAX_SESSION_PENDING: usize = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExportName {
    Toml,
    MaskedToml,
    Diagnostics,
    Template,
    PrivateBackup,
}
impl ExportName {
    pub fn parse(name: &str) -> Result<Self> {
        match name {
            "frpc.toml" => Ok(Self::Toml),
            "frpc.redacted.toml" => Ok(Self::MaskedToml),
            "frp-pilot-diagnostics.txt" => Ok(Self::Diagnostics),
            "frp-pilot-template.json" => Ok(Self::Template),
            "frp-pilot-private-backup.json" => Ok(Self::PrivateBackup),
            _ => bail!("Unsupported export attachment name"),
        }
    }
    pub fn filename(self) -> &'static str {
        match self {
            Self::Toml => "frpc.toml",
            Self::MaskedToml => "frpc.redacted.toml",
            Self::Diagnostics => "frp-pilot-diagnostics.txt",
            Self::Template => "frp-pilot-template.json",
            Self::PrivateBackup => "frp-pilot-private-backup.json",
        }
    }
    pub fn backup(self) -> Option<bool> {
        match self {
            Self::Template => Some(true),
            Self::PrivateBackup => Some(false),
            _ => None,
        }
    }
}
#[derive(Serialize)]
pub struct ExportTicket {
    pub ticket: String,
    pub name: &'static str,
    pub expires_in_seconds: u64,
}
struct Pending {
    binding: [u8; 32],
    expires: Instant,
    payload: VerifiedExport,
}
pub struct VerifiedExport {
    pub name: &'static str,
    pub size: usize,
    bytes: Cursor<Vec<u8>>,
    // Keep global byte and count permits held until transfer completes, not only
    // until ticket consumption; slow clients cannot bypass memory bounds.
    _byte_permit: OwnedSemaphorePermit,
    _count_permit: OwnedSemaphorePermit,
}
impl AsyncRead for VerifiedExport {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.bytes).poll_read(cx, buf)
    }
}
#[derive(Clone)]
pub struct ExportDownloads {
    pending: Arc<Mutex<HashMap<[u8; 32], Pending>>>,
    bytes: Arc<Semaphore>,
    count: Arc<Semaphore>,
    prep: Arc<Semaphore>,
}
fn digest(input: &str) -> [u8; 32] {
    Sha256::digest(input.as_bytes()).into()
}
fn binding_hash(input: &str) -> Result<[u8; 32]> {
    if input.len() < 32 || input.len() > 256 {
        bail!("Invalid export session binding");
    }
    Ok(digest(input))
}
fn valid_ticket(id: &str) -> bool {
    id.len() == 43
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}
impl ExportDownloads {
    pub fn new() -> Self {
        Self {
            pending: Arc::new(Mutex::new(HashMap::new())),
            bytes: Arc::new(Semaphore::new(TOTAL_BYTES)),
            count: Arc::new(Semaphore::new(MAX_COUNT)),
            prep: Arc::new(Semaphore::new(2)),
        }
    }
    pub fn preparation_slot(&self) -> Result<OwnedSemaphorePermit> {
        self.prep
            .clone()
            .try_acquire_owned()
            .map_err(|_| anyhow!("Too many export preparations; retry later"))
    }
    pub fn issue(&self, name: ExportName, text: Vec<u8>, session: &str) -> Result<ExportTicket> {
        // Service-generated backup uses bounded existing backup serialization;
        // supplied editor/diagnostic text must additionally satisfy text limits.
        let max = if name.backup().is_some() {
            MAX_BACKUP
        } else {
            MAX_TEXT
        };
        if text.len() > max {
            bail!("Export exceeds the supported size limit");
        }
        if std::str::from_utf8(&text).is_err() {
            bail!("Export must be UTF-8 text");
        }
        let binding = binding_hash(session)?;
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        pending.retain(|_, p| p.expires > now);
        if pending.values().filter(|p| p.binding == binding).count() >= MAX_SESSION_PENDING {
            bail!("Too many pending exports for this session; download or wait for expiry");
        }
        let count = self
            .count
            .clone()
            .try_acquire_owned()
            .map_err(|_| anyhow!("Export capacity busy; retry later"))?;
        let byte_permit = self
            .bytes
            .clone()
            .try_acquire_many_owned(text.capacity().max(1) as u32)
            .map_err(|_| anyhow!("Export memory capacity busy; retry later"))?;
        let (ticket, key) = loop {
            let mut nonce = [0u8; 32];
            OsRng.fill_bytes(&mut nonce);
            let id = URL_SAFE_NO_PAD.encode(nonce);
            let key = digest(&id);
            if !pending.contains_key(&key) {
                break (id, key);
            }
        };
        let expires = now + TTL;
        let filename = name.filename();
        let size = text.len();
        pending.insert(
            key,
            Pending {
                binding,
                expires,
                payload: VerifiedExport {
                    name: filename,
                    size,
                    bytes: Cursor::new(text),
                    _byte_permit: byte_permit,
                    _count_permit: count,
                },
            },
        );
        drop(pending);
        // Expired private exports are proactively discarded even if nobody
        // issues another request; only a weak reference survives in timer.
        let weak = Arc::downgrade(&self.pending);
        tokio::spawn(async move {
            tokio::time::sleep_until(expires).await;
            if let Some(pending) = weak.upgrade() {
                let mut pending = pending.lock().unwrap_or_else(|e| e.into_inner());
                if pending
                    .get(&key)
                    .is_some_and(|p| p.expires <= Instant::now())
                {
                    pending.remove(&key);
                }
            }
        });
        Ok(ExportTicket {
            ticket,
            name: filename,
            expires_in_seconds: TTL.as_secs(),
        })
    }
    pub fn take(&self, ticket: &str, session: &str) -> Result<VerifiedExport> {
        if !valid_ticket(ticket) {
            bail!("Export unavailable or expired");
        }
        let binding = binding_hash(session)?;
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        pending.retain(|_, p| p.expires > now);
        let key = digest(ticket);
        // Wrong session does not consume another session's ticket.
        if !pending.get(&key).is_some_and(|p| p.binding == binding) {
            bail!("Export unavailable or expired");
        }
        Ok(pending.remove(&key).unwrap().payload)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncReadExt;
    #[tokio::test]
    async fn exact_names_tickets_one_use_session_bound_and_bounded() {
        let downloads = ExportDownloads::new();
        assert!(ExportName::parse("../frpc.toml").is_err());
        assert!(ExportName::parse("frpc.toml\r\nInjected:yes").is_err());
        assert!(ExportName::parse("extra.exe").is_err());
        let a = "a".repeat(64);
        let b = "b".repeat(64);
        let name = ExportName::Toml;
        let ticket = downloads
            .issue(name, b"private fixture".to_vec(), &a)
            .unwrap();
        assert!(valid_ticket(&ticket.ticket));
        assert!(downloads.take(&ticket.ticket, &b).is_err());
        let mut payload = downloads.take(&ticket.ticket, &a).unwrap();
        assert_eq!(payload.name, "frpc.toml");
        assert!(downloads.take(&ticket.ticket, &a).is_err());
        assert_eq!(downloads.count.available_permits(), MAX_COUNT - 1);
        let mut bytes = Vec::new();
        payload.read_to_end(&mut bytes).await.unwrap();
        assert_eq!(&bytes, b"private fixture");
        drop(payload);
        assert_eq!(downloads.count.available_permits(), MAX_COUNT);
        assert!(downloads.issue(name, vec![b'x'; MAX_TEXT + 1], &a).is_err());
        for _ in 0..MAX_SESSION_PENDING {
            downloads.issue(name, b"ok".to_vec(), &a).unwrap();
        }
        assert!(downloads.issue(name, b"extra".to_vec(), &a).is_err());
    }
    #[tokio::test]
    async fn expired_ticket_releases_memory_and_is_unusable() {
        let downloads = ExportDownloads::new();
        let a = "a".repeat(64);
        let ticket = downloads
            .issue(ExportName::Diagnostics, b"fixture".to_vec(), &a)
            .unwrap();
        // Advance this individual record's expiry deterministically without
        // relying on wall sleep.
        downloads
            .pending
            .lock()
            .unwrap()
            .get_mut(&digest(&ticket.ticket))
            .unwrap()
            .expires = Instant::now();
        assert!(downloads.take(&ticket.ticket, &a).is_err());
        assert_eq!(downloads.bytes.available_permits(), TOTAL_BYTES);
    }
}
