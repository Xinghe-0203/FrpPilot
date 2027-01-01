//! Managed official FRP release cache. No arbitrary URLs/binaries are accepted.
use anyhow::{Context, Result, anyhow, bail, ensure};
use reqwest::{Client, Url, redirect};
use semver::Version;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{Cursor, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::{
    io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt},
    sync::Mutex,
};
use uuid::Uuid;

const REPO_API: &str = "https://api.github.com/repos/fatedier/frp/releases";
#[cfg(feature = "bundled-frp")]
const MAX_ARCHIVE: u64 = crate::bundled_pin::MAX_ARCHIVE;
#[cfg(not(feature = "bundled-frp"))]
const MAX_ARCHIVE: u64 = 64 * 1024 * 1024;
const MAX_EXPANSION: u64 = 192 * 1024 * 1024;
const MAX_BINARY: u64 = 64 * 1024 * 1024;
const MAX_LICENSE: u64 = 256 * 1024;
const MAX_API: u64 = 8 * 1024 * 1024;
const MANIFEST_NAME: &str = "frp_sha256_checksums.txt";
const MAX_MANIFEST: u64 = 64 * 1024;
const MAX_ENTRIES: usize = 1024;
const RELEASE_TTL: Duration = Duration::from_secs(300);
const OFFLINE_RELEASE_TTL: Duration = Duration::from_secs(30);
#[cfg(feature = "bundled-frp")]
use crate::bundled_pin;
#[cfg(feature = "bundled-frp")]
const BUNDLED_VERSION: &str = bundled_pin::VERSION;
#[cfg(feature = "bundled-frp")]
const BUNDLED_ARCHIVE: &[u8] = include_bytes!(env!("FRP_PILOT_BUNDLED_ARCHIVE"));

#[cfg(feature = "bundled-frp")]
fn bundled_release(platform: Platform) -> Option<ReleaseVersion> {
    Some(ReleaseVersion {
        version: BUNDLED_VERSION.into(),
        published_at: "2026-12-11".into(),
        asset_size: BUNDLED_ARCHIVE.len() as u64,
        sha256: Some(bundled_pin::archive_sha256(platform.os, platform.arch).expect("Supported bundle target").into()),
        verification_source: "bundled_official_archive".into(),
        is_latest: false, // Only a successful live query can assert this.
        catalog_warning: None,
    })
}

#[cfg(not(feature = "bundled-frp"))]
fn bundled_release(_platform: Platform) -> Option<ReleaseVersion> {
    None
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct InstalledVersion {
    pub version: String,
    pub installed_at: u64,
    /// SHA-256 digest of the original upstream archive (not just its executable).
    pub sha256: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct VersionProblem {
    pub version: String,
    pub reason: &'static str,
    pub can_quarantine: bool,
    pub blocked_by_profiles: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ReleaseVersion {
    pub version: String,
    pub published_at: String,
    pub asset_size: u64,
    /// Omitted for legacy catalog entries until their official publisher
    /// checksum manifest has been retrieved and validated.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    pub verification_source: String,
    pub is_latest: bool,
    /// A partial/offline catalog is explicitly labelled; never present it as a
    /// successful latest-version check.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub catalog_warning: Option<String>,
}

struct ReleaseCandidate {
    info: ReleaseVersion,
    manifest: Option<ChecksumManifest>,
}

struct ChecksumManifest {
    url: String,
    size: u64,
    digest: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct Receipt {
    #[serde(flatten)]
    installed: InstalledVersion,
    binary_sha256: String,
}

#[derive(Deserialize)]
struct GithubRelease {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    published_at: Option<String>,
    assets: Vec<GithubAsset>,
}

#[derive(Deserialize)]
struct GithubAsset {
    name: String,
    size: u64,
    digest: Option<String>,
    browser_download_url: String,
}

#[derive(Clone)]
pub struct VersionManager {
    root: PathBuf,
    client: Client,
    metadata: MetadataClient,
    platform: Platform,
    mutation: Arc<Mutex<()>>,
    install_lock: Arc<Mutex<()>>,
    release_cache: Arc<Mutex<Option<(Instant, Vec<ReleaseVersion>)>>>,
    metadata_retry_at: Arc<Mutex<Option<Instant>>>,
}

#[derive(Clone, Copy, Debug)]
struct Platform {
    os: &'static str,
    arch: &'static str,
    ext: &'static str,
    executable: &'static str,
}

impl Platform {
    fn current() -> Result<Self> {
        Self::new(std::env::consts::OS, std::env::consts::ARCH)
    }

    fn new(os: &str, arch: &str) -> Result<Self> {
        let arch = match arch {
            "x86_64" => "amd64",
            "aarch64" => "arm64",
            _ => bail!("Unsupported frpc architecture: {arch}"),
        };
        match os {
            "linux" => Ok(Self {
                os: "linux",
                arch,
                ext: "tar.gz",
                executable: "frpc",
            }),
            "windows" => Ok(Self {
                os: "windows",
                arch,
                ext: "zip",
                executable: "frpc.exe",
            }),
            _ => bail!("Unsupported frpc platform: {os}"),
        }
    }

    fn prefix(self, version: &str) -> String {
        format!("frp_{version}_{}_{}", self.os, self.arch)
    }

    fn asset(self, version: &str) -> String {
        format!("{}.{}", self.prefix(version), self.ext)
    }

    fn url(self, version: &str) -> String {
        format!(
            "https://github.com/fatedier/frp/releases/download/v{version}/{}",
            self.asset(version)
        )
    }

    fn verify_binary(self, bytes: &[u8]) -> Result<()> {
        self.verify_header(&mut Cursor::new(bytes), bytes.len() as u64)
    }

    /// Check ELF/PE machine type using only small fixed headers. PE header
    /// offsets are bounded by the actual file length, not used as allocations.
    fn verify_header(self, reader: &mut (impl Read + Seek), size: u64) -> Result<()> {
        let mut b = [0u8; 64];
        reader.seek(SeekFrom::Start(0))?;
        reader
            .read_exact(&mut b)
            .context("Truncated executable header")?;
        match self.os {
            "linux" => {
                ensure!(&b[..4] == b"\x7fELF", "Invalid ELF header");
                ensure!(
                    b[4] == 2 && b[5] == 1 && b[6] == 1,
                    "Expected 64-bit little-endian ELF"
                );
                let kind = u16::from_le_bytes([b[16], b[17]]);
                ensure!(kind == 2 || kind == 3, "Expected ELF executable/PIE");
                let machine = u16::from_le_bytes([b[18], b[19]]);
                let expected = if self.arch == "amd64" { 62 } else { 183 };
                ensure!(machine == expected, "Wrong ELF architecture");
            }
            "windows" => {
                ensure!(&b[..2] == b"MZ", "Invalid PE header");
                let off = u32::from_le_bytes([b[60], b[61], b[62], b[63]]) as u64;
                let end = off.checked_add(26).context("Invalid PE offset")?;
                ensure!(off >= 64 && end <= size, "Invalid PE header offset");
                reader.seek(SeekFrom::Start(off))?;
                let mut pe = [0u8; 26];
                reader.read_exact(&mut pe).context("Truncated PE header")?;
                ensure!(&pe[..4] == b"PE\0\0", "Invalid PE signature");
                let machine = u16::from_le_bytes([pe[4], pe[5]]);
                let expected = if self.arch == "amd64" { 0x8664 } else { 0xaa64 };
                ensure!(machine == expected, "Wrong PE architecture");
                let characteristics = u16::from_le_bytes([pe[22], pe[23]]);
                ensure!(
                    characteristics & 0x0002 != 0 && characteristics & 0x2000 == 0,
                    "PE file is not an executable"
                );
                ensure!(&pe[24..26] == b"\x0b\x02", "Expected PE32+");
            }
            _ => unreachable!(),
        }
        Ok(())
    }
}

impl VersionManager {
    pub fn new(root: PathBuf) -> Result<Self> {
        let root = if root.is_absolute() {
            root
        } else {
            std::env::current_dir()?.join(root)
        };
        crate::store::private_dir(&root).context("Prepare private frpc version cache")?;
        // Single instance lock is acquired by the caller before VersionManager::new.
        // Remove abandoned staging directories only if every entry is known and private.
        for entry in fs::read_dir(&root)? {
            let entry = entry?;
            if let Some(name) = entry.file_name().to_str() {
                if name
                    .strip_prefix(".install-")
                    .or_else(|| name.strip_prefix(".delete-"))
                    .is_some_and(|id| Uuid::parse_str(id).is_ok_and(|uuid| uuid.to_string() == id))
                {
                    let _ = cleanup_stage(&entry.path());
                }
            }
        }
        let client = Client::builder()
            .user_agent(concat!("frp-pilot/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(15))
            .timeout(Duration::from_secs(90))
            .https_only(true)
            .redirect(redirect::Policy::custom(|attempt| {
                if attempt.previous().len() >= 5 || !release_host_allowed(attempt.url()) {
                    attempt.error("Unsafe or excessive upstream redirect")
                } else {
                    attempt.follow()
                }
            }))
            .build()
            .map_err(|_| anyhow!("Could not initialize verified GitHub HTTPS client"))?;
        let metadata = MetadataClient::new(Duration::from_secs(15), Duration::from_secs(90))?;
        Ok(Self {
            root,
            client,
            metadata,
            platform: Platform::current()?,
            mutation: Arc::new(Mutex::new(())),
            install_lock: Arc::new(Mutex::new(())),
            release_cache: Arc::new(Mutex::new(None)),
            metadata_retry_at: Arc::new(Mutex::new(None)),
        })
    }

    /// Startup only needs to know if a usable core already exists. Keep the
    /// full digest and ownership checks, but don't hash older cores needlessly.
    pub async fn has_verified_core(&self) -> Result<bool> {
        let guard = self.mutation.clone().lock_owned().await;
        let root = self.root.clone();
        let platform = self.platform;
        tokio::task::spawn_blocking(move || {
            let _guard = guard;
            Ok(installed_candidates(&root)?.into_iter().any(|(version, path)| {
                validate_installed(&path, &version.to_string(), platform).is_ok()
            }))
        }).await?
    }

    pub async fn installed(&self) -> Result<Vec<InstalledVersion>> {
        let _guard = self.mutation.lock().await;
        self.installed_unlocked().await
    }

    async fn installed_unlocked(&self) -> Result<Vec<InstalledVersion>> {
        let root = self.root.clone();
        let platform = self.platform;
        tokio::task::spawn_blocking(move || {
            let mut versions = Vec::new();
            for (version, path) in installed_candidates(&root)? {
                // A broken directory is never presented as a usable version.
                if let Ok(receipt) = validate_installed(&path, &version.to_string(), platform) {
                    versions.push(receipt.installed);
                }
            }
            Ok(versions)
        })
        .await?
    }

    /// Discover recent stable releases for the current architecture, cache briefly.
    pub async fn releases(&self) -> Result<Vec<ReleaseVersion>> {
        match tokio::time::timeout(Duration::from_secs(150), self.releases_inner()).await {
            Ok(result) => result,
            Err(_) => {
                let error = anyhow!("Official frpc release discovery timed out");
                match self.bundled_release() {
                    Some(bundle) => Ok(offline_catalog(bundle, &error)),
                    None => Err(error),
                }
            }
        }
    }

    async fn releases_inner(&self) -> Result<Vec<ReleaseVersion>> {
        let mut cache = self.release_cache.lock().await;
        if let Some((fetched, versions)) = &*cache {
            let ttl = if versions.iter().any(|entry| entry.catalog_warning.is_some()) {
                OFFLINE_RELEASE_TTL
            } else {
                RELEASE_TTL
            };
            if fetched.elapsed() < ttl {
                // Cached successful catalog remains a recent observation,
                // but don't report a live latest check during a known throttle.
                if self.metadata_retry_at.try_lock().ok().and_then(|until| *until)
                    .is_some_and(|until| until > Instant::now())
                {
                    let hold = MetadataRateLimit { status: None, retry_after: Duration::from_secs(60) };
                    if let Some(bundle) = self.bundled_release() {
                        return Ok(offline_catalog(bundle, &hold.into()));
                    }
                }
                return Ok(versions.clone());
            }
        }
        // A packaged core is independently verified and can be exposed offline.
        // Do not swallow an unavailable live catalog or call it "latest".
        let output = match self.fetch_catalog().await {
            Ok(rows) => merge_bundled_release(rows, bundled_release(self.platform)),
            Err(error) => match bundled_release(self.platform) {
                Some(bundle) => offline_catalog(bundle, &error),
                None => return Err(error),
            },
        };
        *cache = Some((Instant::now(), output.clone()));
        Ok(output)
    }

    async fn fetch_catalog(&self) -> Result<Vec<ReleaseVersion>> {
        let latest = self.fetch_release("latest").await?;
        let mut releases = self
            .fetch_json::<Vec<GithubRelease>>(&format!("{REPO_API}?per_page=100"))
            .await?;
        let latest_version = latest.version.clone();
        releases.retain(|r| r.tag_name != format!("v{latest_version}"));
        let mut output = vec![latest];
        output.extend(releases.into_iter().filter_map(|r| {
            release_info(r, self.platform, false)
                .ok()
                .map(|entry| entry.info)
        }));
        output.sort_by(|a, b| {
            Version::parse(&b.version)
                .unwrap()
                .cmp(&Version::parse(&a.version).unwrap())
        });
        output.dedup_by(|a, b| a.version == b.version);
        Ok(output)
    }

    /// First launch must not use GitHub metadata if a verified core ships in
    /// the executable. Non-bundled development builds preserve online bootstrap.
    pub fn bundled_release(&self) -> Option<ReleaseVersion> {
        bundled_release(self.platform)
    }

    pub fn bootstrap_version(&self) -> String {
        self.bundled_release().map_or_else(|| "latest".into(), |entry| entry.version)
    }

    async fn fetch_release(&self, version: &str) -> Result<ReleaseVersion> {
        let url = if version == "latest" {
            format!("{REPO_API}/latest")
        } else {
            format!("{REPO_API}/tags/v{}", canonical_version(version)?)
        };
        let release = self.fetch_json::<GithubRelease>(&url).await?;
        let mut candidate = release_info(release, self.platform, version == "latest")?;
        ensure!(
            version == "latest" || candidate.info.version == version,
            "Unexpected upstream release version"
        );
        if let Some(manifest) = candidate.manifest {
            let bytes = request_bytes(
                self.client.get(&manifest.url),
                manifest.size,
                FetchPhase::Manifest,
            )
            .await?;
            ensure!(
                bytes.len() as u64 == manifest.size,
                "Official FRP checksum manifest size mismatch"
            );
            if let Some(hash) = manifest.digest {
                verify_digest(&bytes, &hash)
                    .context("Official FRP checksum manifest SHA-256 mismatch")?;
            }
            candidate.info.sha256 = Some(manifest_hash(
                &bytes,
                &self.platform.asset(&candidate.info.version),
            )?);
            candidate.info.verification_source = "official_publisher_manifest".into();
        }
        ensure!(
            candidate.info.sha256.is_some(),
            "No verified official FRP archive checksum"
        );
        Ok(candidate.info)
    }

    async fn fetch_json<T: serde::de::DeserializeOwned>(&self, url: &str) -> Result<T> {
        // Serialize metadata calls so a concurrent release query and install
        // cannot immediately re-hit a known rate limit. Never sleep inside the
        // HTTP request or rotate credentials to defeat GitHub limits.
        let mut retry_at = self.metadata_retry_at.lock().await;
        if let Some(until) = *retry_at {
            if let Some(remaining) = until.checked_duration_since(Instant::now()) {
                return Err(MetadataRateLimit {
                    status: None,
                    retry_after: remaining,
                }.into());
            }
            *retry_at = None;
        }
        let request = self.metadata.get(Url::parse(url)?)?;
        let bytes = match request_bytes(request, MAX_API, FetchPhase::Metadata).await {
            Ok(bytes) => bytes,
            Err(error) => {
                if let Some(limit) = error.downcast_ref::<MetadataRateLimit>() {
                    let now = Instant::now();
                    *retry_at = Some(now.checked_add(limit.retry_after)
                        .unwrap_or_else(|| now + Duration::from_secs(86400)));
                }
                return Err(error);
            }
        };
        serde_json::from_slice(&bytes).context("Decode upstream release metadata")
    }

    pub async fn install(&self, version: &str) -> Result<InstalledVersion> {
        tokio::time::timeout(Duration::from_secs(180), self.install_inner(version))
            .await
            .context("Official frpc install timed out; retry when network is available")?
    }

    async fn install_inner(&self, version: &str) -> Result<InstalledVersion> {
        // Serialize downloads, but do not block existing-version reads while networking.
        let install_guard = self.install_lock.clone().lock_owned().await;
        let version = if version == "latest" {
            version.to_owned()
        } else {
            canonical_version(version)?
        };
        let bundle = self.bundled_release();
        if version != "latest" {
            let path = self.root.join(&version);
            let _guard = self.mutation.lock().await;
            if path_present(&path)? {
                let receipt = self.validate_path(path, version.clone()).await?;
                if let Some(entry) = bundle.as_ref().filter(|entry| entry.version == version) {
                    ensure!(entry.sha256.as_deref() == Some(receipt.installed.sha256.as_str()),
                        "Existing installed version has different archive digest; refusing to replace it");
                }
                return Ok(receipt.installed);
            }
        }
        // Explicitly requesting the pinned version is an offline operation;
        // requesting "latest" always consults the official online release.
        let info = if let Some(entry) = bundle.as_ref().filter(|entry| entry.version == version) {
            entry.clone()
        } else {
            self.fetch_release(&version).await?
        };
        if let Some(entry) = bundle.as_ref().filter(|entry| entry.version == info.version) {
            ensure!(entry.sha256 == info.sha256 && entry.asset_size == info.asset_size,
                "Official published archive differs from pinned bundled core; refusing unexpected bytes");
        }
        let final_dir = self.root.join(&info.version);
        {
            let _guard = self.mutation.lock().await;
            if path_present(&final_dir)? {
                let receipt = self.validate_path(final_dir, info.version).await?;
                ensure!(info.sha256.as_deref() == Some(receipt.installed.sha256.as_str()),
                    "Existing installed version has different official archive digest; refusing to replace it");
                return Ok(receipt.installed);
            }
        }

        ensure!(
            info.sha256.as_deref().is_some_and(valid_digest),
            "No verified official archive checksum"
        );
        let archive = match bundle.filter(|entry| entry.version == info.version) {
            Some(_) => {
                check_archive_space(&self.root, info.asset_size)?;
                // Compiled-in bytes are read only and verified again before
                // extraction, not trusted merely because they were embedded.
                #[cfg(feature = "bundled-frp")]
                { ArchiveSource::Bundled(BUNDLED_ARCHIVE) }
                #[cfg(not(feature = "bundled-frp"))]
                unreachable!("A non-bundled build has no bundled release")
            }
            None => {
                let url = Url::parse(&self.platform.url(&info.version))?;
                // Download to private anonymous disk staging, not RAM.
                ArchiveSource::Downloaded(download_archive(&self.root, self.client.get(url), info.asset_size).await?)
            }
        };

        let root = self.root.clone();
        let platform = self.platform;
        let selected = info.clone();
        let (stage, receipt, install_guard) = tokio::task::spawn_blocking(move || {
            safe_dir(&root)?;
            let expected = selected.sha256.as_deref().context("No verified official archive checksum")?;
            let (binary, license) = archive.verify_and_unpack(&selected.version, platform, selected.asset_size, expected)?;
            let stage = Stage::new(&root)?;
            platform.verify_binary(&binary)?;
            let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
            let receipt = Receipt {
                installed: InstalledVersion {
                    version: selected.version,
                    installed_at: now,
                    sha256: selected
                        .sha256
                        .context("No verified official archive checksum")?,
                },
                binary_sha256: digest(&binary),
            };
            write_private(&stage.path.join(platform.executable), &binary, true)?;
            write_private(&stage.path.join("LICENSE"), &license, false)?;
            write_private(
                &stage.path.join("receipt.json"),
                &serde_json::to_vec_pretty(&receipt)?,
                false,
            )?;
            validate_installed(&stage.path, &receipt.installed.version, platform)?;
            Ok::<_, anyhow::Error>((stage, receipt, install_guard))
        })
        .await??;

        #[cfg(unix)]
        File::open(&stage.path)?.sync_all()?;
        // Move stage into a bounded task: cancellation while native version verification
        // is running must not delete the executable before the child is reaped.
        // Dropping this join handle detaches the bounded verification; when complete,
        // either it returns the stage to us or cleans it via Drop.
        let platform = self.platform;
        let version = info.version.clone();
        // Retain the owned installation lock with both detached operations:
        // cancellation must not allow another installer while extraction or
        // native version verification of this stage is still running.
        let (stage, _install_guard) = tokio::spawn(async move {
            validate_native_version(&stage.path.join(platform.executable), &version).await?;
            Ok::<_, anyhow::Error>((stage, install_guard))
        })
        .await??;
        let _guard = self.mutation.lock().await;
        ensure!(
            !path_present(&final_dir)?,
            "Version appeared concurrently; retry installation"
        );
        // A same-filesystem directory rename exposes a complete version or nothing.
        // A race with a fully committed directory fails rather than overwriting it.
        fs::rename(&stage.path, &final_dir).context("Commit verified frpc installation")?;
        #[cfg(unix)]
        // The directory rename has already committed. A post-commit flush
        // failure cannot roll it back; subsequent calls validate installed bytes.
        let _ = File::open(&self.root).and_then(|file| file.sync_all());
        Ok(receipt.installed)
    }

    async fn validate_path(&self, path: PathBuf, version: String) -> Result<Receipt> {
        let platform = self.platform;
        tokio::task::spawn_blocking(move || validate_installed(&path, &version, platform)).await?
    }

    /// Resolve an installed version only. "latest" means highest installed stable semver.
    /// No network or automatic executable selection from external paths.
    pub async fn executable(&self, version: &str) -> Result<PathBuf> {
        let _guard = self.mutation.lock().await;
        if version == "latest" {
            let root = self.root.clone();
            let platform = self.platform;
            return tokio::task::spawn_blocking(move || {
                let (_, path) = highest_verified(&root, platform)?;
                Ok(path.join(platform.executable))
            })
            .await?;
        }
        let version = canonical_version(version)?;
        safe_dir(&self.root)?;
        let path = self.root.join(&version);
        self.validate_path(path.clone(), version).await?;
        Ok(path.join(self.platform.executable))
    }

    /// Resolve the highest valid installed version for a durable profile pin
    /// without hashing every historical installation. The eventual explicit
    /// executable resolution still verifies that selected binary again.
    pub async fn latest_installed_version(&self) -> Result<InstalledVersion> {
        let guard = self.mutation.clone().lock_owned().await;
        let root = self.root.clone();
        let platform = self.platform;
        tokio::task::spawn_blocking(move || {
            let _guard = guard;
            let (receipt, _) = highest_verified(&root, platform)?;
            Ok(receipt.installed)
        })
        .await?
    }

    /// Diagnose canonical cache directories that fail validation. Do not
    /// include them in selectable installed versions or disclose filesystem paths.
    pub async fn problems(&self) -> Result<Vec<VersionProblem>> {
        let guard = self.mutation.clone().lock_owned().await;
        let root = self.root.clone();
        let platform = self.platform;
        tokio::task::spawn_blocking(move || {
            let _guard=guard;
            let mut rows=Vec::new();
            for (version,path) in installed_candidates(&root)? {
                let version=version.to_string();
                if validate_installed(&path,&version,platform).is_ok(){continue}
                let safe=quarantine_contents_safe(&path,platform).is_ok();
                rows.push(VersionProblem{
                    version,
                    reason:if safe{"Incomplete or invalid managed version; original files can be preserved in quarantine"}
                    else{"Unsafe or unrecognized cache contents; manual review required"},
                    can_quarantine:safe,
                    blocked_by_profiles:false,
                });
            }
            Ok(rows)
        }).await?
    }

    /// Explicitly isolate a broken managed cache without deleting its data.
    /// The outer authenticated route must hold its profile/lifecycle mutation
    /// write gate and reject any profile selecting this version or latest.
    pub async fn quarantine(&self, version: &str) -> Result<()> {
        let version = canonical_version(version)?;
        // Match install's lock ordering. Do not keep the global mutation gate
        // waiting across an active network download.
        let install_guard = self.install_lock.clone().try_lock_owned().map_err(|_| {
            anyhow!("A frpc installation is already in progress; retry quarantine afterward")
        })?;
        let guard = self.mutation.clone().lock_owned().await;
        let root = self.root.clone();
        let platform = self.platform;
        tokio::task::spawn_blocking(move || {
            let _install_guard = install_guard;
            let _guard = guard;
            safe_dir(&root)?;
            let path = root.join(&version);
            ensure!(path_present(&path)?, "Version cache does not exist");
            ensure!(
                validate_installed(&path, &version, platform).is_err(),
                "A verified installed version cannot be quarantined; use normal removal"
            );
            quarantine_contents_safe(&path, platform)
                .context("Unsafe or unrecognized cache contents; refusing quarantine")?;
            // Fresh private parent + absent fixed child ensures no existing
            // version/quarantine is overwritten. Quarantine is never auto-deleted.
            let destination = root.join(format!(".quarantine-{}", Uuid::new_v4()));
            ensure!(
                !path_present(&destination)?,
                "Unexpected quarantine collision"
            );
            crate::store::private_dir(&destination)?;
            let preserved = destination.join("version");
            ensure!(
                !path_present(&preserved)?,
                "Unexpected quarantine child collision"
            );
            if let Err(error) = fs::rename(&path, &preserved) {
                let _ = fs::remove_dir(&destination);
                return Err(error).context("Could not isolate invalid frpc version");
            }
            #[cfg(unix)]
            {
                let _ = File::open(&destination).and_then(|f| f.sync_all());
                let _ = File::open(&root).and_then(|f| f.sync_all());
            }
            Ok(())
        })
        .await?
    }

    /// Caller must prevent removing versions referenced by running/starting jobs or profiles.
    pub async fn remove(&self, version: &str) -> Result<()> {
        let _guard = self.mutation.lock().await;
        let version = canonical_version(version)?;
        let dir = self.root.join(&version);
        safe_dir(&self.root)?;
        safe_dir(&dir)?;
        let receipt: Receipt =
            serde_json::from_slice(&safe_read(&dir.join("receipt.json"), 4096)?)?;
        ensure!(
            receipt.installed.version == version && valid_digest(&receipt.installed.sha256),
            "No valid managed installation receipt; refusing deletion"
        );
        let allowed = ["receipt.json", "LICENSE", self.platform.executable];
        // Never recursively remove unknown or user-created data.
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let name = entry.file_name();
            ensure!(
                allowed.iter().any(|n| name == *n),
                "Version contains unexpected files; refusing deletion"
            );
            crate::store::check_private_file(&entry.path())
                .context("Version contains an unsafe entry; refusing deletion")?;
        }
        // Rename away first, so callers cannot see a partially deleted installation.
        let stage = self.root.join(format!(".delete-{}", Uuid::new_v4()));
        fs::rename(&dir, &stage).context("Detach managed version")?;
        for file in allowed {
            let target = stage.join(file);
            if target.exists() {
                fs::remove_file(target)?;
            }
        }
        fs::remove_dir(stage)?;
        Ok(())
    }
}

fn canonical_version(s: &str) -> Result<String> {
    let parsed = Version::parse(s).context("Use a stable numeric version, e.g. 0.72.1")?;
    ensure!(
        parsed.pre.is_empty()
            && parsed.build.is_empty()
            && parsed.to_string() == s
            && s.len() <= 40,
        "Only canonical stable FRP versions are supported"
    );
    Ok(s.to_owned())
}

/// Optional ephemeral CI token. Never persisted or installed as a default
/// header. Only exact official release metadata requests may receive it.
const METADATA_TOKEN_ENV: &str = "FRP_PILOT_GITHUB_METADATA_TOKEN";

#[derive(Clone)]
pub(crate) struct MetadataClient(Client);

fn metadata_redirect_policy() -> redirect::Policy {
    // Even a same-origin redirect could cross to a different repository or
    // API operation. Do not forward the credential to any redirect target.
    redirect::Policy::none()
}

impl MetadataClient {
    pub(crate) fn new(connect: Duration, timeout: Duration) -> Result<Self> {
        Ok(Self(
            Client::builder()
                .user_agent(concat!("frp-pilot/", env!("CARGO_PKG_VERSION")))
                .connect_timeout(connect)
                .timeout(timeout)
                .https_only(true)
                .redirect(metadata_redirect_policy())
                .build()
                .map_err(|_| {
                    anyhow!("Could not initialize official GitHub metadata HTTPS client")
                })?,
        ))
    }

    pub(crate) fn get(&self, url: Url) -> Result<reqwest::RequestBuilder> {
        let token = match std::env::var(METADATA_TOKEN_ENV) {
            Ok(value) if value.is_empty() => None,
            Ok(value) => Some(value),
            Err(std::env::VarError::NotPresent) => None,
            Err(_) => bail!("Invalid configured GitHub metadata authentication token"),
        };
        metadata_request_with_token(&self.0, url, token.as_deref())
    }
}

fn metadata_endpoint_allowed(url: &Url) -> bool {
    if !release_host_allowed(url)
        || url.host_str() != Some("api.github.com")
        || url.fragment().is_some()
    {
        return false;
    }
    match (url.path(), url.query()) {
        ("/repos/fatedier/frp/releases/latest", None)
        | ("/repos/fatedier/frp/releases", Some("per_page=100"))
        | ("/repos/Xinghe-0203/FrpPilot/releases/latest", None)
        | ("/repos/Xinghe-0203/FrpPilot/releases", Some("per_page=20")) => true,
        (path, None) => path
            .strip_prefix("/repos/fatedier/frp/releases/tags/v")
            .is_some_and(|version| canonical_version(version).is_ok()),
        _ => false,
    }
}

fn metadata_request_with_token(
    client: &Client,
    url: Url,
    token: Option<&str>,
) -> Result<reqwest::RequestBuilder> {
    ensure!(
        metadata_endpoint_allowed(&url),
        "Unsafe upstream GitHub release metadata endpoint"
    );
    let mut request = client
        .get(url)
        .header("Accept", "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28");
    if let Some(token) = token {
        // Treat bearer credentials as opaque. GitHub's newer stateless
        // installation tokens can contain a long JWT (including dots); do not
        // assume a prefix, fixed length or historical token alphabet.
        // Validate bounded RFC 6750 b64token syntax: nonempty base characters
        // followed by optional trailing padding only, with no whitespace.
        let unpadded = token.trim_end_matches('=');
        ensure!(
            token.len() <= 8192
                && !unpadded.is_empty()
                && unpadded.bytes().all(|b| {
                    b.is_ascii_alphanumeric()
                        || matches!(b, b'-' | b'.' | b'_' | b'~' | b'+' | b'/')
                }),
            "Invalid configured GitHub metadata authentication token"
        );
        let mut header = reqwest::header::HeaderValue::from_str(&format!("Bearer {token}"))
            .map_err(|_| anyhow!("Invalid configured GitHub metadata authentication token"))?;
        header.set_sensitive(true);
        request = request.header(reqwest::header::AUTHORIZATION, header);
    }
    Ok(request)
}

fn release_host_allowed(url: &Url) -> bool {
    url.scheme() == "https"
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && matches!(
            url.host_str(),
            Some(
                "github.com"
                    | "api.github.com"
                    | "release-assets.githubusercontent.com"
                    | "objects.githubusercontent.com"
                    | "github-releases.githubusercontent.com"
            )
        )
}

fn official_sha256(digest: &str) -> Result<String> {
    let hash = digest
        .strip_prefix("sha256:")
        .context("Unsupported upstream digest algorithm")?;
    ensure!(valid_digest(hash), "Invalid upstream SHA-256 digest");
    Ok(hash.into())
}

fn release_info(
    release: GithubRelease,
    platform: Platform,
    latest: bool,
) -> Result<ReleaseCandidate> {
    ensure!(
        !release.draft && !release.prerelease,
        "Not a stable published release"
    );
    let version = canonical_version(
        release
            .tag_name
            .strip_prefix('v')
            .context("Unexpected upstream tag")?,
    )?;
    let name = platform.asset(&version);
    let mut candidates = release.assets.iter().filter(|a| a.name == name);
    let asset = candidates
        .next()
        .context("No official archive for the current architecture")?;
    ensure!(candidates.next().is_none(), "Duplicate upstream archive");
    ensure!(
        asset.browser_download_url == platform.url(&version),
        "Unexpected upstream download location"
    );
    ensure!(
        asset.size > 0 && asset.size <= MAX_ARCHIVE,
        "Upstream archive size outside safe bounds"
    );
    // The GitHub archive digest remains authoritative when published. An
    // invalid/present digest never triggers a fallback to a different value.
    let (sha256, manifest, source) = if let Some(digest) = asset.digest.as_deref() {
        (Some(official_sha256(digest)?), None, "github_api_digest")
    } else {
        // Some older official FRP releases predate GitHub's asset-digest API.
        // Only their exact official publisher checksum asset is eligible.
        let mut manifests = release.assets.iter().filter(|a| a.name == MANIFEST_NAME);
        let m=manifests.next().context("Upstream SHA-256 digest and official checksum manifest unavailable; refusing unverified release")?;
        ensure!(
            manifests.next().is_none(),
            "Duplicate official FRP checksum manifest"
        );
        let url =
            format!("https://github.com/fatedier/frp/releases/download/v{version}/{MANIFEST_NAME}");
        ensure!(
            m.browser_download_url == url && release_host_allowed(&Url::parse(&url)?),
            "Unexpected official FRP checksum manifest location"
        );
        ensure!(
            m.size > 0 && m.size <= MAX_MANIFEST,
            "Official FRP checksum manifest size outside safe bounds"
        );
        let digest = m.digest.as_deref().map(official_sha256).transpose()?;
        (
            None,
            Some(ChecksumManifest {
                url,
                size: m.size,
                digest,
            }),
            "official_manifest_pending",
        )
    };
    Ok(ReleaseCandidate {
        info: ReleaseVersion {
            version,
            published_at: release
                .published_at
                .context("Missing upstream publication timestamp")?,
            sha256,
            verification_source: source.into(),
            asset_size: asset.size,
            is_latest: latest,
            catalog_warning: None,
        },
        manifest,
    })
}

fn merge_bundled_release(mut rows: Vec<ReleaseVersion>, bundled: Option<ReleaseVersion>) -> Vec<ReleaseVersion> {
    let Some(mut bundle) = bundled else { return rows };
    if let Some(index) = rows.iter().position(|r| r.version == bundle.version) {
        let reported = &rows[index];
        // The pinned bytes remain the only installable representation of this
        // version. A changed upstream tag is not a valid update.
        if reported.sha256.as_ref().is_some_and(|hash| Some(hash) != bundle.sha256.as_ref())
            || reported.asset_size != bundle.asset_size
        {
            bundle.catalog_warning = Some("Official metadata for bundled version does not match pinned archive; refusing changed bytes".into());
        } else {
            bundle.is_latest = reported.is_latest && reported.sha256 == bundle.sha256;
            bundle.published_at = reported.published_at.clone();
        }
        rows[index] = bundle;
    } else {
        rows.push(bundle);
    }
    rows.sort_by(|a, b| Version::parse(&b.version).unwrap().cmp(&Version::parse(&a.version).unwrap()));
    rows
}

fn offline_catalog(mut bundle: ReleaseVersion, error: &anyhow::Error) -> Vec<ReleaseVersion> {
    bundle.is_latest = false;
    bundle.catalog_warning = Some(
        if error.is::<MetadataRateLimit>() {
            "GitHub rate limit reached; online core versions are unavailable. The bundled official core is available offline."
        } else {
            "Online official release catalog unavailable; the bundled official core is available offline. Latest version not checked."
        }.into()
    );
    vec![bundle]
}

fn manifest_hash(bytes: &[u8], expected_name: &str) -> Result<String> {
    ensure!(
        bytes.len() as u64 <= MAX_MANIFEST,
        "Official FRP checksum manifest exceeds size limit"
    );
    let lines = std::str::from_utf8(bytes).context("Invalid FRP checksum manifest encoding")?;
    let mut seen = std::collections::BTreeSet::new();
    let mut expected = None;
    for line in lines.lines().filter(|l| !l.is_empty()) {
        let (hash, rest) = line
            .split_once(' ')
            .context("Malformed FRP checksum manifest line")?;
        ensure!(
            valid_digest(hash),
            "Invalid SHA-256 in FRP checksum manifest"
        );
        let name = rest
            .strip_prefix(' ')
            .or_else(|| rest.strip_prefix('*'))
            .context("Malformed FRP checksum filename")?;
        ensure!(
            !name.is_empty()
                && name != "."
                && name != ".."
                && name.len() <= 128
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.')),
            "Unsafe FRP checksum manifest filename"
        );
        ensure!(
            seen.insert(name),
            "Duplicate FRP checksum manifest filename"
        );
        if name == expected_name {
            expected = Some(hash.to_owned());
        }
    }
    expected.context("Expected official archive missing from FRP checksum manifest")
}

/// Never expose raw HTTP response bodies, redirect URLs (which may carry
/// temporary signed asset credentials) or low-level proxy/TLS error chains.
#[derive(Clone, Copy)]
enum FetchPhase {
    Metadata,
    Manifest,
    Archive,
}
impl FetchPhase {
    fn label(self) -> &'static str {
        match self {
            Self::Metadata => "Official FRP release metadata",
            Self::Manifest => "Official FRP checksum manifest",
            Self::Archive => "Official frpc archive download",
        }
    }

    fn failure(self, reason: &str) -> anyhow::Error {
        anyhow!("{}: {}", self.label(), reason)
    }
}

fn rate_limited(status: reqwest::StatusCode, headers: &reqwest::header::HeaderMap) -> bool {
    status == reqwest::StatusCode::TOO_MANY_REQUESTS
        || status == reqwest::StatusCode::FORBIDDEN
            && (headers
                .get("x-ratelimit-remaining")
                .is_some_and(|value| value == "0")
                || headers.contains_key(reqwest::header::RETRY_AFTER))
}

#[derive(Debug)]
struct MetadataRateLimit {
    status: Option<u16>,
    retry_after: Duration,
}
impl std::fmt::Display for MetadataRateLimit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Official FRP release metadata: ")?;
        if let Some(status) = self.status { write!(f, "HTTP {status}; ")?; }
        write!(f, "GitHub rate limit reached; wait before retrying ({}s)", self.retry_after.as_secs().max(1))
    }
}
impl std::error::Error for MetadataRateLimit {}

fn metadata_retry_delay(headers: &reqwest::header::HeaderMap, now: u64) -> Duration {
    // GitHub documents Retry-After (seconds) and x-ratelimit-reset (Unix
    // epoch). Absent/malformed hints: wait at least one minute. Never include
    // header values in diagnostics except the computed numeric wait.
    let retry_after = headers.get(reqwest::header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok()).and_then(|v| v.parse::<u64>().ok());
    let reset = headers.get("x-ratelimit-reset")
        .and_then(|v| v.to_str().ok()).and_then(|v| v.parse::<u64>().ok())
        .map(|v| v.saturating_sub(now));
    Duration::from_secs(retry_after.unwrap_or(0).max(reset.unwrap_or(0)).max(60))
}

fn http_failure(
    phase: FetchPhase,
    status: reqwest::StatusCode,
    headers: &reqwest::header::HeaderMap,
) -> anyhow::Error {
    let code = status.as_u16();
    if matches!(phase, FetchPhase::Metadata) && rate_limited(status, headers) {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
        return MetadataRateLimit { status: Some(code), retry_after: metadata_retry_delay(headers, now) }.into();
    }
    let reason = if rate_limited(status, headers) {
        "GitHub rate limit reached; wait before retrying"
    } else {
        match code {
            401 | 403 => "access denied by GitHub or network policy",
            404 => "official release or asset unavailable",
            408 | 500 | 502 | 503 | 504 => "upstream service temporarily unavailable",
            _ => "request unsuccessful",
        }
    };
    // Use only the allowlisted stage label, numeric status and static reason.
    // Never include a raw status body, Location, Retry-After or signed URL.
    phase.failure(&format!("HTTP {code}; {reason}"))
}

pub(crate) fn transient_status(
    status: reqwest::StatusCode,
    headers: &reqwest::header::HeaderMap,
) -> bool {
    !headers.contains_key(reqwest::header::RETRY_AFTER)
        && matches!(status.as_u16(), 408 | 500 | 502 | 503 | 504)
}

// Only used for send() and chunk(). reqwest classifies premature EOF while
// reading a frame as Decode. JSON parsing and digest checks stay outside retries.
pub(crate) fn transient_transport(error: &reqwest::Error) -> bool {
    !error.is_redirect()
        && (error.is_timeout() || error.is_connect() || error.is_body() || error.is_decode())
}

fn transport_failure(phase: FetchPhase, error: &reqwest::Error) -> anyhow::Error {
    let reason = if error.is_redirect() {
        "unsafe or excessive upstream redirect rejected"
    } else if error.is_timeout() {
        "HTTPS request timed out; retry when the network is available"
    } else if error.is_connect() {
        "could not establish verified HTTPS connection; check DNS, proxy and network"
    } else if error.is_body() || error.is_decode() {
        "HTTPS response was interrupted; retry when the network is available"
    } else {
        "HTTPS request failed"
    };
    phase.failure(reason)
}

async fn request_bytes(
    request: reqwest::RequestBuilder,
    limit: u64,
    phase: FetchPhase,
) -> Result<Vec<u8>> {
    tokio::time::timeout(
        Duration::from_secs(120),
        request_bytes_inner(request, limit, phase),
    )
    .await
    .map_err(|_| phase.failure("HTTPS request timed out after bounded retries"))?
}

async fn request_bytes_inner(
    request: reqwest::RequestBuilder,
    limit: u64,
    phase: FetchPhase,
) -> Result<Vec<u8>> {
    // Retry only transient transport or gateway errors, always restart the
    // response from byte zero. No retry for integrity/size violations,
    // authorization/rate limits, Retry-After, or rejected redirects.
    for attempt in 0..3 {
        let response = request
            .try_clone()
            .context("Uncloneable release request")?
            .send()
            .await;
        match response {
            Ok(response) => {
                ensure!(
                    release_host_allowed(response.url()),
                    "Unsafe upstream response location"
                );
                if !response.status().is_success() {
                    if attempt < 2 && transient_status(response.status(), response.headers()) {
                        tokio::time::sleep(Duration::from_secs(1 << attempt)).await;
                        continue;
                    }
                    return Err(http_failure(phase, response.status(), response.headers()));
                }
                match bounded_response(response, limit, phase).await {
                    Ok(bytes) => return Ok(bytes),
                    Err(error) => {
                        // The only raw reqwest error that can cross bounded_response
                        // represents body reading. Classify it here and never expose it.
                        if let Some(cause) = error.downcast_ref::<reqwest::Error>() {
                            if attempt < 2 && transient_transport(cause) {
                                tokio::time::sleep(Duration::from_secs(1 << attempt)).await;
                                continue;
                            }
                            return Err(transport_failure(phase, cause));
                        }
                        return Err(error);
                    }
                }
            }
            Err(error) if attempt < 2 && transient_transport(&error) => {
                tokio::time::sleep(Duration::from_secs(1 << attempt)).await;
            }
            Err(error) => return Err(transport_failure(phase, &error)),
        }
    }
    Err(phase.failure("HTTPS request failed after bounded retries"))
}

async fn bounded_response(
    mut response: reqwest::Response,
    limit: u64,
    phase: FetchPhase,
) -> Result<Vec<u8>> {
    if let Some(length) = response.content_length() {
        if length > limit {
            return Err(phase.failure("upstream response exceeds expected size limit"));
        }
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(reqwest::Error::without_url)?
    {
        if bytes.len() as u64 + chunk.len() as u64 > limit {
            return Err(phase.failure("upstream response exceeds expected size limit"));
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

enum ArchiveSource {
    Downloaded(File),
    #[cfg(feature = "bundled-frp")]
    Bundled(&'static [u8]),
}
impl ArchiveSource {
    fn verify_and_unpack(self, version: &str, platform: Platform, size: u64, expected: &str) -> Result<(Vec<u8>, Vec<u8>)> {
        match self {
            Self::Downloaded(mut archive) => {
                verify_file_digest(&mut archive, size, MAX_ARCHIVE, expected)?;
                archive.seek(SeekFrom::Start(0))?;
                unpack_reader(archive, version, platform)
            }
            #[cfg(feature = "bundled-frp")]
            Self::Bundled(bytes) => {
                ensure!(size > 0 && size <= MAX_ARCHIVE && bytes.len() as u64 == size, "Bundled official archive size mismatch");
                verify_digest(bytes, expected).context("Bundled official archive SHA-256 mismatch")?;
                unpack_reader(Cursor::new(bytes), version, platform)
            }
        }
    }
}

fn check_archive_space(root: &Path, size: u64) -> Result<()> {
    ensure!(
        size > 0 && size <= MAX_ARCHIVE,
        "Official archive size outside safe bounds"
    );
    safe_dir(root)?;
    let free = fs2::available_space(root)
        .map_err(|_| anyhow!("Could not determine free space for frpc installation"))?;
    let required = size
        .saturating_add(MAX_BINARY)
        .saturating_add(MAX_LICENSE)
        .saturating_add(16 * 1024 * 1024);
    ensure!(
        free >= required,
        "Not enough free space to safely stage official frpc archive and executable"
    );
    Ok(())
}

async fn download_archive(
    root: &Path,
    request: reqwest::RequestBuilder,
    size: u64,
) -> Result<File> {
    check_archive_space(root, size)?;
    tokio::time::timeout(
        Duration::from_secs(120),
        download_archive_inner(root, request, size),
    )
    .await
    .map_err(|_| FetchPhase::Archive.failure("HTTPS request timed out after bounded retries"))?
}

async fn download_archive_inner(
    root: &Path,
    request: reqwest::RequestBuilder,
    size: u64,
) -> Result<File> {
    for attempt in 0..3 {
        let response = request
            .try_clone()
            .context("Uncloneable official archive request")?
            .send()
            .await;
        let response = match response {
            Ok(response) => response,
            Err(error) if attempt < 2 && transient_transport(&error) => {
                tokio::time::sleep(Duration::from_secs(1 << attempt)).await;
                continue;
            }
            Err(error) => return Err(transport_failure(FetchPhase::Archive, &error)),
        };
        ensure!(
            release_host_allowed(response.url()),
            "Unsafe upstream archive response location"
        );
        if !response.status().is_success() {
            if attempt < 2 && transient_status(response.status(), response.headers()) {
                tokio::time::sleep(Duration::from_secs(1 << attempt)).await;
                continue;
            }
            return Err(http_failure(
                FetchPhase::Archive,
                response.status(),
                response.headers(),
            ));
        }
        match spool_archive(root, response, size).await {
            Ok(file) => return Ok(file),
            Err(error) => {
                if let Some(cause) = error.downcast_ref::<reqwest::Error>() {
                    if attempt < 2 && transient_transport(cause) {
                        tokio::time::sleep(Duration::from_secs(1 << attempt)).await;
                        continue;
                    }
                    return Err(transport_failure(FetchPhase::Archive, cause));
                }
                return Err(error);
            }
        }
    }
    Err(FetchPhase::Archive.failure("HTTPS request failed after bounded retries"))
}

async fn spool_archive(root: &Path, mut response: reqwest::Response, size: u64) -> Result<File> {
    ensure!(
        response.content_length().is_none_or(|n| n == size),
        "Official frpc archive size does not match release metadata"
    );
    let temporary = tempfile::NamedTempFile::new_in(root)
        .map_err(|_| anyhow!("Could not create private archive staging file"))?;
    crate::store::check_private_file(temporary.path())
        .context("Archive staging file is not private")?;
    let mut file = tokio::fs::File::from_std(temporary.into_file());
    let mut written = 0u64;
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(reqwest::Error::without_url)?
    {
        written = written
            .checked_add(chunk.len() as u64)
            .context("Archive size overflow")?;
        ensure!(
            written <= size,
            "Official frpc archive exceeds expected size"
        );
        file.write_all(&chunk)
            .await
            .map_err(|_| anyhow!("Could not write private archive staging file"))?;
    }
    ensure!(
        written == size,
        "Official frpc archive download size mismatch"
    );
    file.flush().await?;
    file.seek(SeekFrom::Start(0)).await?;
    Ok(file.into_std().await)
}

fn valid_digest(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

fn digest(data: &[u8]) -> String {
    format!("{:x}", Sha256::digest(data))
}

fn verify_digest(data: &[u8], expected: &str) -> Result<()> {
    ensure!(
        valid_digest(expected) && digest(data) == expected,
        "SHA-256 verification failed"
    );
    Ok(())
}

fn path_present(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

fn quarantine_contents_safe(path: &Path, platform: Platform) -> Result<()> {
    safe_dir(path)?;
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let name = entry.file_name();
        ensure!(
            name == "receipt.json" || name == "LICENSE" || name == platform.executable,
            "Unknown cache entry"
        );
        crate::store::check_private_file(&entry.path())?;
    }
    Ok(())
}

fn safe_dir(path: &Path) -> Result<()> {
    // This is a check, not a request to silently create or repair a missing entry.
    fs::symlink_metadata(path)
        .with_context(|| format!("Managed directory missing: {}", path.display()))?;
    crate::store::private_dir(path).context("Managed version directory is not private")
}

fn safe_open(path: &Path, max: u64) -> Result<(File, u64)> {
    crate::store::check_private_file(path).context("Managed version file is not private")?;
    let mut options = OpenOptions::new();
    options.read(true);
    // Reject links on open, not just through an earlier path inspection.
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    let file = options.open(path)?;
    let meta = file.metadata()?;
    ensure!(
        meta.is_file() && !meta.file_type().is_symlink() && meta.len() <= max,
        "Unsafe or oversized managed file"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        ensure!(
            meta.nlink() == 1
                && meta.uid() == unsafe { libc::geteuid() }
                && meta.mode() & 0o077 == 0,
            "Managed file ownership, permissions or link count unsafe"
        );
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        ensure!(meta.file_attributes() & 0x400 == 0, "Unsafe reparse point");
    }
    Ok((file, meta.len()))
}

fn safe_read(path: &Path, max: u64) -> Result<Vec<u8>> {
    let (file, _) = safe_open(path, max)?;
    read_limited(file, max)
}

fn installed_candidates(root: &Path) -> Result<Vec<(Version, PathBuf)>> {
    safe_dir(root)?;
    let mut versions = Vec::new();
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let Ok(version) = canonical_version(name) else {
            continue;
        };
        versions.push((Version::parse(&version)?, entry.path()));
    }
    versions.sort_by(|a, b| b.0.cmp(&a.0));
    Ok(versions)
}

fn highest_verified(root: &Path, platform: Platform) -> Result<(Receipt, PathBuf)> {
    // Order by semver before hashing. Validate only candidates up to the
    // highest intact version, independent of directory enumeration order.
    for (version, path) in installed_candidates(root)? {
        if let Ok(receipt) = validate_installed(&path, &version.to_string(), platform) {
            return Ok((receipt, path));
        }
    }
    bail!("No installed verified frpc version; complete initial download or install one")
}

fn verify_file_digest(file: &mut File, size: u64, max: u64, expected: &str) -> Result<()> {
    ensure!(valid_digest(expected), "Invalid managed file digest");
    ensure!(
        size > 0 && size <= max,
        "Managed file size outside safe bounds"
    );
    file.seek(SeekFrom::Start(0))?;
    let mut hash = Sha256::new();
    let mut bytes = [0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        let n = file.read(&mut bytes)?;
        if n == 0 {
            break;
        }
        total = total
            .checked_add(n as u64)
            .context("Managed file size overflow")?;
        ensure!(
            total <= size && total <= max,
            "Managed file size changed during verification"
        );
        hash.update(&bytes[..n]);
    }
    ensure!(
        total == size && file.metadata()?.len() == size,
        "Managed file size changed during verification"
    );
    ensure!(
        format!("{:x}", hash.finalize()) == expected,
        "SHA-256 verification failed"
    );
    Ok(())
}

fn verify_installed_binary(path: &Path, platform: Platform, expected: &str) -> Result<()> {
    let (mut file, size) = safe_open(path, MAX_BINARY)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        ensure!(
            file.metadata()?.permissions().mode() & 0o100 != 0,
            "Managed frpc executable is not executable by its owner"
        );
    }
    verify_file_digest(&mut file, size, MAX_BINARY, expected)?;
    platform.verify_header(&mut file, size)?;
    Ok(())
}

fn validate_installed(dir: &Path, version: &str, platform: Platform) -> Result<Receipt> {
    safe_dir(dir)?;
    let receipt: Receipt = serde_json::from_slice(&safe_read(&dir.join("receipt.json"), 4096)?)?;
    ensure!(
        receipt.installed.version == version && valid_digest(&receipt.installed.sha256),
        "Invalid version receipt"
    );
    ensure!(
        !safe_read(&dir.join("LICENSE"), MAX_LICENSE)?.is_empty(),
        "Missing managed FRP license"
    );
    verify_installed_binary(
        &dir.join(platform.executable),
        platform,
        &receipt.binary_sha256,
    )?;
    Ok(receipt)
}

fn read_limited(r: impl Read, max: u64) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    r.take(max + 1).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= max,
        "Archive member exceeds size limit"
    );
    Ok(bytes)
}

fn write_private(path: &Path, bytes: &[u8], executable: bool) -> Result<()> {
    // The stage is manager-exclusive; refuse unexpected collisions. Store's
    // private writer sets a protected owner-only DACL before writing Windows bytes.
    match fs::symlink_metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Ok(_) => bail!("Unexpected staging file collision"),
        Err(error) => return Err(error.into()),
    }
    crate::store::write_private_atomic(path, bytes)?;
    #[cfg(unix)]
    if executable {
        use std::os::unix::fs::PermissionsExt;
        let file = OpenOptions::new().read(true).write(true).open(path)?;
        file.set_permissions(fs::Permissions::from_mode(0o700))?;
        file.sync_all()?;
    }
    #[cfg(not(unix))]
    let _ = executable;
    crate::store::check_private_file(path)?;
    Ok(())
}

/// Refuse unknown or unsafe files rather than recursively deleting user data.
fn cleanup_stage(path: &Path) -> Result<()> {
    safe_dir(path)?;
    let mut known = Vec::new();
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        ensure!(
            matches!(
                entry.file_name().to_str(),
                Some("frpc" | "frpc.exe" | "LICENSE" | "receipt.json")
            ),
            "Unknown staging file; refusing cleanup"
        );
        crate::store::check_private_file(&entry.path())?;
        known.push(entry.path());
    }
    for file in known {
        fs::remove_file(file)?;
    }
    fs::remove_dir(path)?;
    Ok(())
}

struct Stage {
    path: PathBuf,
}
impl Stage {
    fn new(root: &Path) -> Result<Self> {
        let path = root.join(format!(".install-{}", Uuid::new_v4()));
        match fs::symlink_metadata(&path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Ok(_) => bail!("Unexpected staging directory collision"),
            Err(error) => return Err(error.into()),
        }
        crate::store::private_dir(&path)?;
        Ok(Self { path })
    }
}
impl Drop for Stage {
    fn drop(&mut self) {
        // Never recursively delete unknown content; leftover known private stage
        // entries can also be removed at the next exclusive manager startup.
        let _ = cleanup_stage(&self.path);
    }
}

fn wanted(path: &Path, prefix: &str, exe: &str) -> Result<Option<bool>> {
    use std::path::Component;
    let mut parts = path.components();
    let first = parts.next().ok_or_else(|| anyhow!("Empty archive path"))?;
    ensure!(
        first == Component::Normal(prefix.as_ref()),
        "Unexpected archive root"
    );
    let second = parts.next();
    let Some(Component::Normal(name)) = second else {
        ensure!(second.is_none(), "Unsafe archive path");
        return Ok(None);
    };
    ensure!(parts.next().is_none(), "Unexpected nested archive member");
    Ok(if name == exe {
        Some(true)
    } else if name == "LICENSE" {
        Some(false)
    } else {
        None
    })
}

#[cfg(test)]
fn unpack(bytes: &[u8], version: &str, platform: Platform) -> Result<(Vec<u8>, Vec<u8>)> {
    unpack_reader(Cursor::new(bytes), version, platform)
}

fn unpack_reader(
    reader: impl Read + Seek,
    version: &str,
    platform: Platform,
) -> Result<(Vec<u8>, Vec<u8>)> {
    let mut binary = None;
    let mut license = None;
    let prefix = platform.prefix(version);
    let mut save = |is_binary: bool, value: Vec<u8>| -> Result<()> {
        let slot = if is_binary { &mut binary } else { &mut license };
        ensure!(slot.is_none(), "Duplicate required archive member");
        ensure!(!value.is_empty(), "Empty required archive member");
        *slot = Some(value);
        Ok(())
    };
    if platform.ext == "zip" {
        let mut archive = zip::ZipArchive::new(reader)?;
        ensure!(archive.len() <= MAX_ENTRIES, "Too many archive entries");
        let mut total = 0_u64;
        for i in 0..archive.len() {
            let member = archive.by_index(i)?;
            total = total
                .checked_add(member.size())
                .context("Archive size overflow")?;
            ensure!(
                total <= MAX_EXPANSION,
                "Archive expansion exceeds size limit"
            );
            let enclosed = member.enclosed_name().context("Unsafe ZIP member path")?;
            if let Some(is_binary) = wanted(&enclosed, &prefix, platform.executable)? {
                ensure!(member.is_file(), "Required ZIP member is not regular");
                if let Some(mode) = member.unix_mode() {
                    ensure!(
                        mode & 0o170000 == 0 || mode & 0o170000 == 0o100000,
                        "Required ZIP member is not a regular file"
                    );
                }
                let max = if is_binary { MAX_BINARY } else { MAX_LICENSE };
                ensure!(member.size() <= max, "Required ZIP member too large");
                save(is_binary, read_limited(member, max)?)?;
            }
        }
    } else {
        let decoder = flate2::read::GzDecoder::new(reader);
        let mut archive = tar::Archive::new(decoder.take(MAX_EXPANSION + 1));
        let mut total = 0_u64;
        for (index, member) in archive.entries()?.raw(true).enumerate() {
            ensure!(index < MAX_ENTRIES, "Too many archive entries");
            let member = member?;
            total = total
                .checked_add(member.size())
                .context("Archive size overflow")?;
            ensure!(
                total <= MAX_EXPANSION,
                "Archive expansion exceeds size limit"
            );
            if let Some(is_binary) = wanted(&member.path()?, &prefix, platform.executable)? {
                ensure!(
                    member.header().entry_type().is_file(),
                    "Required tar member is not a regular file"
                );
                let max = if is_binary { MAX_BINARY } else { MAX_LICENSE };
                ensure!(member.size() <= max, "Required tar member too large");
                save(is_binary, read_limited(member, max)?)?;
            }
        }
    }
    Ok((
        binary.context("Archive lacks frpc executable")?,
        license.context("Archive lacks LICENSE")?,
    ))
}

async fn validate_native_version(path: &Path, expected: &str) -> Result<()> {
    let mut command = tokio::process::Command::new(path);
    command.env_clear();
    command.env_remove(METADATA_TOKEN_ENV);
    #[cfg(windows)]
    {
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        for key in ["SystemRoot", "WINDIR"] {
            if let Some(value) = std::env::var_os(key) {
                command.env(key, value);
            }
        }
    }
    let mut child = command
        .arg("--version")
        .current_dir(path.parent().context("Missing stage directory")?)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .context("Run verified upstream frpc --version")?;
    let result = tokio::time::timeout(Duration::from_secs(10), async {
        let stdout = child.stdout.take().context("Missing process stdout")?;
        let mut output = Vec::new();
        stdout.take(1025).read_to_end(&mut output).await?;
        ensure!(output.len() <= 1024, "Unexpected version output length");
        ensure!(
            child.wait().await?.success(),
            "Upstream frpc --version failed"
        );
        let version = std::str::from_utf8(&output)?.trim();
        ensure!(
            version == expected,
            "Downloaded executable reports a different version"
        );
        Ok::<_, anyhow::Error>(())
    })
    .await;
    let result = result
        .context("Upstream frpc --version timed out")
        .and_then(|inner| inner);
    if result.is_err() {
        // Explicitly terminate and reap before stage cleanup on early output,
        // timeout or version mismatch. Drop still provides a final kill safeguard.
        let _ = child.start_kill();
        let _ = tokio::time::timeout(Duration::from_secs(3), child.wait()).await;
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn example_bundled_release() -> ReleaseVersion {
        ReleaseVersion {
            version: "0.72.1".into(),
            published_at: "2026-12-11".into(),
            asset_size: 100,
            sha256: Some("a".repeat(64)),
            verification_source: "bundled_official_archive".into(),
            is_latest: false,
            catalog_warning: None,
        }
    }

    #[test]
    fn forbidden_and_too_many_requests_never_mark_bundle_as_latest() {
        use reqwest::{StatusCode, header::{HeaderMap, HeaderValue, RETRY_AFTER}};
        let mut headers = HeaderMap::new();
        headers.insert("x-ratelimit-remaining", HeaderValue::from_static("0"));
        headers.insert("x-ratelimit-reset", HeaderValue::from_static("1600"));
        headers.insert(RETRY_AFTER, HeaderValue::from_static("100"));
        assert_eq!(metadata_retry_delay(&headers, 1000), Duration::from_secs(600));
        for code in [StatusCode::FORBIDDEN, StatusCode::TOO_MANY_REQUESTS] {
            let err = http_failure(FetchPhase::Metadata, code, &headers);
            assert!(err.is::<MetadataRateLimit>());
            let mut bundle = example_bundled_release();
            bundle.is_latest = true; // A stale previous online result must be cleared.
            let fallback = offline_catalog(bundle, &err);
            assert_eq!(fallback.len(), 1);
            assert!(!fallback[0].is_latest);
            assert!(fallback[0].catalog_warning.as_deref().unwrap().contains("rate limit"));
        }
        let plain_denial = http_failure(FetchPhase::Metadata, StatusCode::FORBIDDEN, &HeaderMap::new());
        assert!(!plain_denial.is::<MetadataRateLimit>());
        assert!(offline_catalog(example_bundled_release(), &plain_denial)[0].catalog_warning.is_some());
    }

    #[test]
    fn catalog_marks_latest_only_when_remote_matches_pinned_bytes() {
        let bundle = example_bundled_release();
        let mut remote = bundle.clone();
        remote.verification_source = "github_api_digest".into();
        remote.is_latest = true;
        assert!(merge_bundled_release(vec![remote.clone()], Some(bundle.clone()))[0].is_latest);
        remote.sha256 = Some("b".repeat(64));
        let changed = merge_bundled_release(vec![remote], Some(bundle.clone()));
        assert!(!changed[0].is_latest && changed[0].catalog_warning.is_some());
        assert_eq!(changed[0].sha256, bundle.sha256);
        let mut newer = bundle.clone();
        newer.version = "0.73.0".into();
        newer.is_latest = true;
        let rows = merge_bundled_release(vec![newer], Some(bundle));
        assert_eq!(rows.len(), 2);
        assert!(rows[0].is_latest && !rows[1].is_latest);
    }

    #[tokio::test]
    async fn metadata_cooldown_short_circuits_before_http_request() {
        let temp = tempfile::tempdir().unwrap();
        let manager = VersionManager::new(temp.path().join("versions")).unwrap();
        *manager.metadata_retry_at.lock().await = Some(Instant::now() + Duration::from_secs(120));
        let err = manager.fetch_json::<GithubRelease>(&format!("{REPO_API}/latest")).await.err().unwrap();
        assert!(err.is::<MetadataRateLimit>());
        let current = manager.metadata_retry_at.lock().await;
        assert!(current.unwrap() > Instant::now());
    }

    #[cfg(feature = "bundled-frp")]
    #[tokio::test]
    async fn bundled_core_install_and_restore_works_during_metadata_throttle() {
        let temp = tempfile::tempdir().unwrap();
        let manager = VersionManager::new(temp.path().join("versions")).unwrap();
        let info = manager.bundled_release().unwrap();
        *manager.metadata_retry_at.lock().await = Some(Instant::now() + Duration::from_secs(120));
        assert_eq!(manager.bootstrap_version(), info.version);
        assert!(manager.install("latest").await.unwrap_err().is::<MetadataRateLimit>());
        let fallback = manager.releases().await.unwrap();
        assert_eq!(fallback.len(), 1);
        assert!(!fallback[0].is_latest);
        assert_eq!(fallback[0].version, info.version);
        assert!(fallback[0].catalog_warning.is_some());

        // Normal transaction and native --version check, no metadata request.
        let installed = manager.install(&info.version).await.unwrap();
        assert_eq!(installed.sha256, info.sha256.unwrap());
        let path = manager.executable(&installed.version).await.unwrap();
        let (actual, license) = ArchiveSource::Bundled(BUNDLED_ARCHIVE).verify_and_unpack(
            &installed.version, manager.platform, info.asset_size, &installed.sha256).unwrap();
        assert_eq!(fs::read(&path).unwrap(), actual);
        assert_eq!(fs::read(path.parent().unwrap().join("LICENSE")).unwrap(), license);
        assert!(ArchiveSource::Bundled(b"tampered").verify_and_unpack(&installed.version,
            manager.platform, 8, &installed.sha256).is_err());

        // Refuse damaged existing version rather than overwriting, and retain
        // user files. Exact-version install after explicit quarantine works.
        manager.remove(&installed.version).await.unwrap();
        let damaged = manager.root.join(&installed.version);
        crate::store::private_dir(&damaged).unwrap();
        write_private(&damaged.join("LICENSE"), b"keep me", false).unwrap();
        assert!(manager.install(&installed.version).await.is_err());
        assert_eq!(fs::read(damaged.join("LICENSE")).unwrap(), b"keep me");
        manager.quarantine(&installed.version).await.unwrap();
        let restored = manager.install(&installed.version).await.unwrap();
        assert_eq!(restored.sha256, installed.sha256);
        assert_eq!(manager.installed().await.unwrap().len(), 1);
    }

    #[test]
    fn strict_versions_and_redirects() {
        for version in [
            "../0.72.1",
            "v0.72.1",
            "0.72.1-beta.1",
            "0.72.1+foo",
            "01.2.3",
            "latest",
        ] {
            assert!(canonical_version(version).is_err(), "{version}");
        }
        assert_eq!(canonical_version("0.72.1").unwrap(), "0.72.1");
        for url in [
            "http://github.com/x",
            "https://github.com.evil.test/x",
            "https://github.com:8080/x",
            "https://evil@github.com/x",
            "https://evil.test",
        ] {
            assert!(!release_host_allowed(&Url::parse(url).unwrap()), "{url}");
        }
        assert!(release_host_allowed(
            &Url::parse("https://release-assets.githubusercontent.com/some/path").unwrap()
        ));
    }

    #[test]
    fn mapping_and_required_binary_headers() {
        for (os, arch, asset) in [
            ("linux", "x86_64", "frp_0.72.1_linux_amd64.tar.gz"),
            ("linux", "aarch64", "frp_0.72.1_linux_arm64.tar.gz"),
            ("windows", "x86_64", "frp_0.72.1_windows_amd64.zip"),
            ("windows", "aarch64", "frp_0.72.1_windows_arm64.zip"),
        ] {
            let platform = Platform::new(os, arch).unwrap();
            assert_eq!(platform.asset("0.72.1"), asset);
            let mut b = vec![0_u8; 128];
            let machine;
            if os == "linux" {
                b[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
                b[16] = 2;
                machine = 18;
                b[machine] = if arch == "x86_64" { 62 } else { 183 };
            } else {
                b[..2].copy_from_slice(b"MZ");
                b[60] = 64;
                b[64..68].copy_from_slice(b"PE\0\0");
                machine = 68;
                let m: u16 = if arch == "x86_64" { 0x8664 } else { 0xaa64 };
                b[machine..machine + 2].copy_from_slice(&m.to_le_bytes());
                b[86] = 2;
                b[88..90].copy_from_slice(b"\x0b\x02");
            }
            assert!(platform.verify_binary(&b).is_ok());
            b[machine] = 0;
            assert!(platform.verify_binary(&b).is_err());
        }
    }

    #[test]
    fn rejects_unverified_and_unexpected_release_asset() {
        let p = Platform::new("linux", "x86_64").unwrap();
        let value = serde_json::json!({
            "tag_name":"v0.72.1", "draft":false, "prerelease":false,
            "published_at":"2026-01-01T00:00:00Z",
            "assets":[{"name":p.asset("0.72.1"),"size":100,"digest":format!("sha256:{}", "a".repeat(64)),
                "browser_download_url":p.url("0.72.1")}]
        });
        let info = release_info(serde_json::from_value(value.clone()).unwrap(), p, true).unwrap();
        assert!(info.info.is_latest);
        let mut bad = value.clone();
        bad["assets"][0]["digest"] = serde_json::Value::Null;
        assert!(release_info(serde_json::from_value(bad).unwrap(), p, true).is_err());
        let mut bad = value;
        bad["assets"][0]["browser_download_url"] = serde_json::json!("https://evil.test/file");
        assert!(release_info(serde_json::from_value(bad).unwrap(), p, true).is_err());
    }

    #[test]
    fn checks_archive_names_and_hashes() {
        assert!(wanted(Path::new("frp_x/../LICENSE"), "frp_x", "frpc").is_err());
        assert!(wanted(Path::new("/frp_x/frpc"), "frp_x", "frpc").is_err());
        assert_eq!(
            wanted(Path::new("frp_x/frpc"), "frp_x", "frpc").unwrap(),
            Some(true)
        );
        assert_eq!(
            wanted(Path::new("frp_x/LICENSE"), "frp_x", "frpc").unwrap(),
            Some(false)
        );
        assert!(verify_digest(b"actual", &digest(b"different")).is_err());
    }

    #[test]
    fn extraction_ignores_server_and_rejects_duplicate_client() {
        use flate2::{Compression, write::GzEncoder};
        fn archive(duplicate: bool) -> Vec<u8> {
            let mut tar = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
            let mut names = vec![
                "frp_1.2.3_linux_amd64/frpc",
                "frp_1.2.3_linux_amd64/LICENSE",
                "frp_1.2.3_linux_amd64/frps",
            ];
            if duplicate {
                names.push(names[0]);
            }
            for name in names {
                let value = name.as_bytes();
                let mut header = tar::Header::new_gnu();
                header.set_size(value.len() as u64);
                header.set_mode(0o755);
                header.set_cksum();
                tar.append_data(&mut header, name, value).unwrap();
            }
            tar.into_inner().unwrap().finish().unwrap()
        }
        let p = Platform::new("linux", "x86_64").unwrap();
        let (binary, license) = unpack(&archive(false), "1.2.3", p).unwrap();
        assert!(binary.ends_with(b"/frpc"));
        assert!(license.ends_with(b"/LICENSE"));
        assert!(unpack(&archive(true), "1.2.3", p).is_err());
    }

    #[tokio::test]
    async fn latest_is_local_and_invalid_removal_is_refused() {
        let root = std::env::temp_dir().join(format!("frp-pilot-version-test-{}", Uuid::new_v4()));
        let manager = VersionManager::new(root.clone()).unwrap();
        assert!(manager.executable("latest").await.is_err());
        assert!(manager.remove("../anything").await.is_err());
        assert!(manager.installed().await.unwrap().is_empty());
        std::fs::remove_dir(root).unwrap();
    }

    #[test]
    fn zip_extracts_only_two_required_regular_members() {
        use zip::{ZipWriter, write::SimpleFileOptions};
        let make_zip = |malicious: bool| {
            let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
            let options = SimpleFileOptions::default().unix_permissions(0o644);
            for name in ["frpc.exe", "LICENSE", "frps.exe"] {
                writer
                    .start_file(format!("frp_1.2.3_windows_arm64/{name}"), options)
                    .unwrap();
                writer.write_all(name.as_bytes()).unwrap();
            }
            if malicious {
                writer.start_file("../frpc.exe", options).unwrap();
                writer.write_all(b"malicious").unwrap();
            }
            writer.finish().unwrap().into_inner()
        };
        let p = Platform::new("windows", "aarch64").unwrap();
        let (binary, license) = unpack(&make_zip(false), "1.2.3", p).unwrap();
        assert_eq!(binary, b"frpc.exe");
        assert_eq!(license, b"LICENSE");
        assert!(unpack(&make_zip(true), "1.2.3", p).is_err());
    }

    #[tokio::test]
    async fn corrupt_binary_is_never_resolved() {
        let root = std::env::temp_dir().join(format!("frp-pilot-version-test-{}", Uuid::new_v4()));
        let manager = VersionManager::new(root.clone()).unwrap();
        let dir = root.join("0.72.1");
        crate::store::private_dir(&dir).unwrap();
        let bytes = b"not frpc";
        write_private(&dir.join(manager.platform.executable), bytes, false).unwrap();
        write_private(&dir.join("LICENSE"), b"test license", false).unwrap();
        let receipt = Receipt {
            installed: InstalledVersion {
                version: "0.72.1".into(),
                installed_at: 0,
                sha256: digest(b"archive"),
            },
            binary_sha256: digest(b"original file"),
        };
        write_private(
            &dir.join("receipt.json"),
            &serde_json::to_vec(&receipt).unwrap(),
            false,
        )
        .unwrap();
        assert!(manager.executable("0.72.1").await.is_err());
        assert!(manager.installed().await.unwrap().is_empty());
        assert!(manager.executable("latest").await.is_err());
        let unexpected = dir.join("unknown-user-file");
        fs::write(&unexpected, b"do not remove").unwrap();
        assert!(manager.remove("0.72.1").await.is_err());
        assert!(unexpected.exists());
        std::fs::remove_dir_all(root).unwrap();
    }

    // Run separately in a native acceptance environment with egress to official GitHub.
    #[tokio::test]
    #[ignore = "requires official GitHub access and native executable launch"]
    async fn official_latest_install_and_remove() {
        let root = std::env::temp_dir().join(format!("frp-pilot-live-test-{}", Uuid::new_v4()));
        let manager = VersionManager::new(root.clone()).unwrap();
        let releases = manager.releases().await.unwrap();
        let latest = releases.iter().find(|r| r.is_latest).unwrap();
        let receipt = manager.install("latest").await.unwrap();
        assert_eq!(latest.version, receipt.version);
        assert_eq!(latest.sha256.as_deref(), Some(receipt.sha256.as_str()));
        let binary = manager.executable("latest").await.unwrap();
        validate_native_version(&binary, &receipt.version)
            .await
            .unwrap();
        assert_eq!(manager.installed().await.unwrap().len(), 1);
        manager.remove(&receipt.version).await.unwrap();
        assert!(manager.installed().await.unwrap().is_empty());
        fs::remove_dir(root).unwrap();
    }

    // Independently obtained official fixtures for regression; no external input is executed.
    #[test]
    #[ignore = "requires downloaded official v0.72.1 regression archives"]
    fn inspect_real_linux_and_windows_archives() {
        for (env, hash, platform) in [
            (
                "FRP_TEST_LINUX_ARCHIVE",
                "2cd1ea94ad059d457d52a74a5346fa7807ed196187405e834f5547df20ee4394",
                Platform::new("linux", "x86_64").unwrap(),
            ),
            (
                "FRP_TEST_WINDOWS_ARCHIVE",
                "3f32faa3c893a044372fd028f4fd52458d5b048337692d92bad812525e41a758",
                Platform::new("windows", "aarch64").unwrap(),
            ),
        ] {
            let bytes =
                fs::read(std::env::var_os(env).expect("Supply official fixture path")).unwrap();
            verify_digest(&bytes, hash).unwrap();
            let (binary, license) = unpack(&bytes, "0.72.1", platform).unwrap();
            platform.verify_binary(&binary).unwrap();
            assert!(
                license.starts_with(b"                                 Apache License")
                    || String::from_utf8_lossy(&license).contains("Apache License")
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn insecure_existing_cache_is_rejected_without_permission_rewrite() {
        use std::os::unix::fs::PermissionsExt;
        let path =
            std::env::temp_dir().join(format!("frp-pilot-insecure-cache-{}", Uuid::new_v4()));
        fs::create_dir(&path).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(VersionManager::new(path.clone()).is_err());
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o755
        );
        fs::remove_dir(path).unwrap();
    }

    #[test]
    fn staging_cleanup_is_conservative_and_recovers_abandoned_private_files() {
        let root = std::env::temp_dir().join(format!("frp-pilot-stage-test-{}", Uuid::new_v4()));
        crate::store::private_dir(&root).unwrap();
        let stage = Stage::new(&root).unwrap();
        let path = stage.path.clone();
        write_private(&path.join("LICENSE"), b"license", false).unwrap();
        drop(stage);
        assert!(!path.exists());
        let stage = Stage::new(&root).unwrap();
        let path = stage.path.clone();
        write_private(&path.join("LICENSE"), b"license", false).unwrap();
        write_private(&path.join("unknown"), b"user data", false).unwrap();
        drop(stage);
        assert!(path.join("unknown").exists());
        // Simulate startup with one leftover private stage containing only
        // recognized files, plus a suspicious directory that must survive.
        let clean = root.join(format!(".install-{}", Uuid::new_v4()));
        crate::store::private_dir(&clean).unwrap();
        write_private(&clean.join("receipt.json"), b"receipt", false).unwrap();
        VersionManager::new(root.clone()).unwrap();
        assert!(!clean.exists());
        assert!(path.join("unknown").exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn private_file_rejects_readable_and_hardlinked_payloads() {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!("frp-pilot-file-test-{}", Uuid::new_v4()));
        crate::store::private_dir(&root).unwrap();
        let path = root.join("receipt.json");
        write_private(&path, b"secret", false).unwrap();
        assert_eq!(safe_read(&path, 100).unwrap(), b"secret");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(safe_read(&path, 100).is_err());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        fs::hard_link(&path, root.join("link")).unwrap();
        assert!(safe_read(&path, 100).is_err());
        fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn cancelled_install_owner_cleans_detached_stage() {
        let root = std::env::temp_dir().join(format!("frp-pilot-cancel-test-{}", Uuid::new_v4()));
        crate::store::private_dir(&root).unwrap();
        let stage = Stage::new(&root).unwrap();
        let path = stage.path.clone();
        write_private(&path.join("LICENSE"), b"license", false).unwrap();
        // Equivalent to an aborted API future during bounded native version verification.
        let handle = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            stage
        });
        drop(handle);
        tokio::time::timeout(Duration::from_secs(2), async {
            while path.exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        fs::remove_dir(root).unwrap();
    }

    #[test]
    fn upstream_diagnostics_preserve_status_without_exposing_headers() {
        use reqwest::{
            StatusCode,
            header::{HeaderMap, HeaderValue, LOCATION, RETRY_AFTER},
        };
        let mut headers = HeaderMap::new();
        headers.insert(
            LOCATION,
            HeaderValue::from_static(
                "https://release-assets.githubusercontent.com/asset?token=DO-NOT-EXPOSE",
            ),
        );
        headers.insert("x-ratelimit-remaining", HeaderValue::from_static("0"));
        let message =
            http_failure(FetchPhase::Metadata, StatusCode::FORBIDDEN, &headers).to_string();
        assert!(
            message.contains("metadata")
                && message.contains("HTTP 403")
                && message.contains("rate limit")
        );
        assert!(!message.contains("DO-NOT-EXPOSE") && !message.contains("https://"));
        assert!(!transient_status(StatusCode::FORBIDDEN, &headers));
        let mut headers = HeaderMap::new();
        let message =
            http_failure(FetchPhase::Archive, StatusCode::NOT_FOUND, &headers).to_string();
        assert!(message.contains("archive download") && message.contains("HTTP 404"));
        assert!(!transient_status(StatusCode::NOT_FOUND, &headers));
        assert!(transient_status(StatusCode::BAD_GATEWAY, &headers));
        assert!(transient_status(
            StatusCode::INTERNAL_SERVER_ERROR,
            &headers
        ));
        headers.insert(RETRY_AFTER, HeaderValue::from_static("120"));
        assert!(!transient_status(StatusCode::SERVICE_UNAVAILABLE, &headers));
        assert!(!transient_status(StatusCode::TOO_MANY_REQUESTS, &headers));
        assert!(
            http_failure(FetchPhase::Archive, StatusCode::TOO_MANY_REQUESTS, &headers)
                .to_string()
                .contains("HTTP 429")
        );
    }

    #[tokio::test]
    #[ignore = "requires native execution; non-bundled builds also need official GitHub access"]
    async fn official_pinned_install_0721() {
        let root = std::env::temp_dir().join(format!("frp-pilot-pinned-test-{}", Uuid::new_v4()));
        let manager = VersionManager::new(root.clone()).unwrap();
        // Tests the exact API /releases/tags path used by mandatory loopback CI.
        let receipt = manager.install("0.72.1").await.unwrap();
        let expected = match (manager.platform.os, manager.platform.arch) {
            ("linux", "amd64") => {
                "2cd1ea94ad059d457d52a74a5346fa7807ed196187405e834f5547df20ee4394"
            }
            ("linux", "arm64") => {
                "3e871c34999cc25a20078fe3ccd3e58c6bdd339abe7a07320c5431cb08f0ce2d"
            }
            ("windows", "amd64") => {
                "a84999c49c57a6a984b294b569b4432529a526d3772e213da21eb8a2802f4e25"
            }
            ("windows", "arm64") => {
                "3f32faa3c893a044372fd028f4fd52458d5b048337692d92bad812525e41a758"
            }
            _ => unreachable!(),
        };
        assert_eq!(receipt.version, "0.72.1");
        assert_eq!(receipt.sha256, expected);
        let binary = manager.executable("0.72.1").await.unwrap();
        validate_native_version(&binary, "0.72.1").await.unwrap();
        manager.remove("0.72.1").await.unwrap();
        fs::remove_dir(root).unwrap();
    }

    #[test]
    fn metadata_credential_is_exactly_scoped_and_sensitive() {
        use reqwest::header::AUTHORIZATION;
        let client = MetadataClient::new(Duration::from_secs(2), Duration::from_secs(3)).unwrap();
        let fake = "fixture_token_never_real_123";
        for url in [
            "https://api.github.com/repos/fatedier/frp/releases/latest",
            "https://api.github.com/repos/fatedier/frp/releases?per_page=100",
            "https://api.github.com/repos/fatedier/frp/releases/tags/v0.72.1",
            "https://api.github.com/repos/Xinghe-0203/FrpPilot/releases/latest",
            "https://api.github.com/repos/Xinghe-0203/FrpPilot/releases?per_page=20",
        ] {
            let url = Url::parse(url).unwrap();
            let request = metadata_request_with_token(&client.0, url.clone(), Some(fake))
                .unwrap()
                .build()
                .unwrap();
            let header = &request.headers()[AUTHORIZATION];
            assert!(header.is_sensitive());
            assert_eq!(header.to_str().unwrap(), format!("Bearer {fake}"));
            assert!(!format!("{request:?}").contains(fake));
            let anonymous = metadata_request_with_token(&client.0, url, None)
                .unwrap()
                .build()
                .unwrap();
            assert!(!anonymous.headers().contains_key(AUTHORIZATION));
        }
        for url in [
            "https://github.com/fatedier/frp/releases/download/v0.72.1/file",
            "https://release-assets.githubusercontent.com/file",
            "https://api.github.com/repos/fatedier/frp/releases/assets/123",
            "https://api.github.com/repos/evil/project/releases/latest",
            "https://api.github.com/repos/fatedier/frp/releases/tags/v0.72.1?extra=1",
            "https://api.github.com/repos/fatedier/frp/releases?per_page=101",
            "https://api.github.com/repos/Xinghe-0203/FrpPilot/releases/latest#extra",
            "http://api.github.com/repos/fatedier/frp/releases/latest",
            "https://api.github.com:8443/repos/fatedier/frp/releases/latest",
            "https://user@api.github.com/repos/fatedier/frp/releases/latest",
        ] {
            assert!(
                metadata_request_with_token(&client.0, Url::parse(url).unwrap(), Some(fake))
                    .is_err(),
                "{url}"
            );
        }
        let error = metadata_request_with_token(
            &client.0,
            Url::parse("https://api.github.com/repos/fatedier/frp/releases/latest").unwrap(),
            Some("invalid\nsecret-value-not-logged"),
        )
        .err()
        .unwrap();
        assert!(!error.to_string().contains("secret-value-not-logged"));
        let root =
            std::env::temp_dir().join(format!("frp-pilot-metadata-scope-test-{}", Uuid::new_v4()));
        let manager = VersionManager::new(root.clone()).unwrap();
        let archive = manager
            .client
            .get(manager.platform.url("0.72.1"))
            .build()
            .unwrap();
        assert!(!archive.headers().contains_key(AUTHORIZATION));
        fs::remove_dir(root).unwrap();
    }

    #[test]
    fn metadata_accepts_long_opaque_bearer_without_injection_or_leakage() {
        use reqwest::header::AUTHORIZATION;
        let client = MetadataClient::new(Duration::from_secs(2), Duration::from_secs(3)).unwrap();
        let url =
            Url::parse("https://api.github.com/repos/fatedier/frp/releases/tags/v0.72.1").unwrap();
        // Synthetic JWT-shaped token, deliberately over the historical 512-byte
        // cap. No real token is read, decoded, format-inferred, or printed.
        let jwt = format!(
            "ghs_123_{}.{}.{}",
            "a".repeat(1100),
            "b".repeat(1100),
            "c".repeat(512)
        );
        for valid in [jwt.as_str(), "opaque-._~+/==", "x"] {
            let request = metadata_request_with_token(&client.0, url.clone(), Some(valid))
                .unwrap()
                .build()
                .unwrap();
            assert!(request.headers()[AUTHORIZATION].is_sensitive());
            assert_eq!(
                request.headers()[AUTHORIZATION].to_str().unwrap(),
                format!("Bearer {valid}")
            );
            if valid.len() > 10 {
                assert!(!format!("{request:?}").contains(valid));
            }
        }
        let over_limit = "a".repeat(8193);
        for invalid in [
            "",
            "=",
            "ab=cd",
            "ab c",
            "ab\tcd",
            "ab\r\nX-Injected: yes",
            "ab\nsecret",
            "ä",
            "ab\0cd",
            over_limit.as_str(),
        ] {
            let error = metadata_request_with_token(&client.0, url.clone(), Some(invalid))
                .err()
                .unwrap();
            assert_eq!(
                error.to_string(),
                "Invalid configured GitHub metadata authentication token"
            );
        }
    }

    #[tokio::test]
    async fn metadata_redirect_policy_never_forwards_even_fixture_auth() {
        // Test the same production redirect policy with a synthetic local HTTP
        // server and a non-secret fixture credential. Production metadata client
        // additionally requires HTTPS and exact API origin/path.
        use tokio::io::AsyncWriteExt;
        use tokio::net::TcpListener;
        let first = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let second = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let first_addr = first.local_addr().unwrap();
        let second_addr = second.local_addr().unwrap();
        let responder = tokio::spawn(async move {
            let (mut conn, _) = first.accept().await.unwrap();
            let mut bytes = Vec::new();
            let mut buf = [0u8; 1024];
            while !bytes.ends_with(b"\r\n\r\n") && bytes.len() < 8192 {
                let n = conn.read(&mut buf).await.unwrap();
                if n == 0 {
                    break;
                }
                bytes.extend_from_slice(&buf[..n]);
            }
            assert!(
                String::from_utf8_lossy(&bytes)
                    .to_ascii_lowercase()
                    .contains("authorization: bearer fixture-token")
            );
            conn.write_all(format!("HTTP/1.1 302 Found\r\nLocation: http://{second_addr}/must-not-follow\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").as_bytes()).await.unwrap();
        });
        let client = Client::builder()
            .no_proxy()
            .redirect(metadata_redirect_policy())
            .timeout(Duration::from_secs(2))
            .build()
            .unwrap();
        let response = client
            .get(format!("http://{first_addr}/release"))
            .bearer_auth("fixture-token")
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), reqwest::StatusCode::FOUND);
        responder.await.unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(100), second.accept())
                .await
                .is_err()
        );
    }

    #[test]
    fn official_legacy_manifest_is_exact_and_hash_conflicts_fail_closed() {
        let platform = Platform::new("linux", "x86_64").unwrap();
        let version = "0.61.0";
        let value = serde_json::json!({
            "tag_name":format!("v{version}"),"draft":false,"prerelease":false,
            "published_at":"2025-01-01T00:00:00Z","assets":[
                {"name":platform.asset(version),"size":123,"digest":null,"browser_download_url":platform.url(version)},
                {"name":MANIFEST_NAME,"size":150,"digest":null,
                    "browser_download_url":format!("https://github.com/fatedier/frp/releases/download/v{version}/{MANIFEST_NAME}")}
            ]
        });
        let candidate = release_info(
            serde_json::from_value(value.clone()).unwrap(),
            platform,
            false,
        )
        .unwrap();
        assert_eq!(candidate.info.sha256, None);
        assert_eq!(
            candidate.info.verification_source,
            "official_manifest_pending"
        );
        assert!(candidate.manifest.is_some());
        let mut bad = value.clone();
        bad["assets"][0]["digest"] = serde_json::json!("sha256:invalid");
        assert!(release_info(serde_json::from_value(bad).unwrap(), platform, false).is_err());
        let mut bad = value.clone();
        bad["assets"][1]["browser_download_url"] = serde_json::json!("https://evil.test/file");
        assert!(release_info(serde_json::from_value(bad).unwrap(), platform, false).is_err());
        let mut bad = value.clone();
        bad["assets"][1]["digest"] = serde_json::json!("sha256:invalid");
        assert!(release_info(serde_json::from_value(bad).unwrap(), platform, false).is_err());
        let mut bad = value;
        let extra = bad["assets"][1].clone();
        bad["assets"].as_array_mut().unwrap().push(extra);
        assert!(release_info(serde_json::from_value(bad).unwrap(), platform, false).is_err());

        let name = platform.asset(version);
        let hash = digest(b"trusted bytes");
        let valid = format!("{hash}  {name}\n");
        assert_eq!(manifest_hash(valid.as_bytes(), &name).unwrap(), hash);
        for malformed in [
            format!("{hash}  ../{name}\n"),
            format!("{hash}  not-the-expected-file\n"),
            format!("{hash}  {name}\n{hash}  {name}\n"),
            format!("invalid  {name}\n"),
        ] {
            assert!(manifest_hash(malformed.as_bytes(), &name).is_err());
        }
        assert!(
            verify_digest(
                b"tampered bytes",
                &manifest_hash(valid.as_bytes(), &name).unwrap()
            )
            .is_err()
        );
    }

    #[tokio::test]
    #[ignore = "requires native Linux x64 and official GitHub access; verifies legacy manifest-backed installer"]
    async fn official_legacy_manifest_install_0610() {
        if std::env::consts::OS != "linux" || std::env::consts::ARCH != "x86_64" {
            return;
        }
        let root = std::env::temp_dir().join(format!("frp-pilot-legacy-test-{}", Uuid::new_v4()));
        let manager = VersionManager::new(root.clone()).unwrap();
        synthetic_cache(&root, manager.platform, "0.61.0", false);
        manager.quarantine("0.61.0").await.unwrap();
        let receipt = manager.install("0.61.0").await.unwrap();
        assert_eq!(
            receipt.sha256,
            "720a9fe2a3299346572544909a78c023344c88bde13c55b921e298e8c5ded21f"
        );
        let binary = manager.executable("0.61.0").await.unwrap();
        validate_native_version(&binary, "0.61.0").await.unwrap();
        manager.remove("0.61.0").await.unwrap();
        // Test-only fixture cleanup: quarantine intentionally retains the original data.
        fs::remove_dir_all(root).unwrap();
    }

    fn synthetic_native_header(platform: Platform) -> Vec<u8> {
        let mut bytes = vec![0; 128];
        if platform.os == "linux" {
            bytes[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
            bytes[16] = 2;
            bytes[18] = if platform.arch == "amd64" { 62 } else { 183 };
        } else {
            bytes[..2].copy_from_slice(b"MZ");
            bytes[60..64].copy_from_slice(&64u32.to_le_bytes());
            bytes[64..68].copy_from_slice(b"PE\0\0");
            let machine = if platform.arch == "amd64" {
                0x8664u16
            } else {
                0xaa64u16
            };
            bytes[68..70].copy_from_slice(&machine.to_le_bytes());
            bytes[86] = 2;
            bytes[88] = 0x0b;
            bytes[89] = 2;
        }
        bytes
    }

    fn synthetic_cache(root: &Path, platform: Platform, version: &str, receipt: bool) -> PathBuf {
        let path = root.join(version);
        crate::store::private_dir(&path).unwrap();
        let binary = synthetic_native_header(platform);
        write_private(&path.join(platform.executable), &binary, true).unwrap();
        write_private(&path.join("LICENSE"), b"fixture", false).unwrap();
        if receipt {
            let receipt = Receipt {
                installed: InstalledVersion {
                    version: version.into(),
                    installed_at: 1,
                    sha256: "ab".repeat(32),
                },
                binary_sha256: digest(&binary),
            };
            write_private(
                &path.join("receipt.json"),
                &serde_json::to_vec(&receipt).unwrap(),
                false,
            )
            .unwrap();
        }
        path
    }

    #[tokio::test]
    async fn quarantine_preserves_corrupt_and_missing_receipts_and_refuses_unsafe_or_valid() {
        let root =
            std::env::temp_dir().join(format!("frp-pilot-quarantine-test-{}", Uuid::new_v4()));
        let manager = VersionManager::new(root.clone()).unwrap();
        let p = manager.platform;
        let missing = synthetic_cache(&root, p, "1.0.0", false);
        let corrupt = synthetic_cache(&root, p, "1.0.1", false);
        write_private(&corrupt.join("receipt.json"), b"not json", false).unwrap();
        let valid = synthetic_cache(&root, p, "1.0.2", true);
        let unknown = synthetic_cache(&root, p, "1.0.3", false);
        write_private(&unknown.join("unrecognized-user-file"), b"preserve", false).unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&valid, root.join("1.0.4")).unwrap();
        }
        let problems = manager.problems().await.unwrap();
        assert!(
            problems
                .iter()
                .any(|r| r.version == "1.0.0" && r.can_quarantine)
        );
        assert!(
            problems
                .iter()
                .any(|r| r.version == "1.0.1" && r.can_quarantine)
        );
        assert!(
            problems
                .iter()
                .any(|r| r.version == "1.0.3" && !r.can_quarantine)
        );
        assert!(!problems.iter().any(|r| r.version == "1.0.2"));
        assert!(manager.quarantine("1.0.2").await.is_err());
        assert!(manager.quarantine("1.0.3").await.is_err());
        assert!(manager.quarantine("../1.0.0").await.is_err());
        #[cfg(unix)]
        {
            assert!(
                problems
                    .iter()
                    .any(|r| r.version == "1.0.4" && !r.can_quarantine)
            );
            assert!(manager.quarantine("1.0.4").await.is_err());
        }
        {
            let _busy = manager.install_lock.lock().await;
            assert!(manager.quarantine("1.0.0").await.is_err());
        }
        manager.quarantine("1.0.0").await.unwrap();
        manager.quarantine("1.0.1").await.unwrap();
        assert!(!missing.exists() && !corrupt.exists());
        assert!(valid.exists() && unknown.join("unrecognized-user-file").exists());
        let quarantines: Vec<_> = fs::read_dir(&root)
            .unwrap()
            .filter_map(|entry| entry.ok())
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".quarantine-")
            })
            .collect();
        assert_eq!(quarantines.len(), 2);
        assert!(
            quarantines.iter().all(|entry| entry
                .path()
                .join("version")
                .join(p.executable)
                .exists())
        );
        assert!(
            !manager
                .problems()
                .await
                .unwrap()
                .iter()
                .any(|r| r.version == "1.0.0" || r.version == "1.0.1")
        );
        assert!(
            manager
                .executable("latest")
                .await
                .unwrap()
                .ends_with(Path::new("1.0.2").join(p.executable))
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn latest_selects_highest_verified_semver_not_corrupt_or_lexicographic() {
        let root = std::env::temp_dir().join(format!("frp-pilot-latest-test-{}", Uuid::new_v4()));
        let manager = VersionManager::new(root.clone()).unwrap();
        synthetic_cache(&root, manager.platform, "1.2.9", true);
        synthetic_cache(&root, manager.platform, "1.2.10", true);
        synthetic_cache(&root, manager.platform, "1.3.0", false);
        assert_eq!(
            manager.latest_installed_version().await.unwrap().version,
            "1.2.10"
        );
        let binary = manager.executable("latest").await.unwrap();
        assert!(binary.ends_with(Path::new("1.2.10").join(manager.platform.executable)));
        assert_eq!(
            manager
                .installed()
                .await
                .unwrap()
                .iter()
                .map(|v| v.version.as_str())
                .collect::<Vec<_>>(),
            vec!["1.2.10", "1.2.9"]
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn missing_executable_permission_is_detected_before_launch() {
        use std::os::unix::fs::PermissionsExt;
        let root =
            std::env::temp_dir().join(format!("frp-pilot-file-mode-test-{}", Uuid::new_v4()));
        let manager = VersionManager::new(root.clone()).unwrap();
        let path = synthetic_cache(&root, manager.platform, "1.0.0", true);
        fs::set_permissions(
            path.join(manager.platform.executable),
            fs::Permissions::from_mode(0o600),
        )
        .unwrap();
        assert!(manager.executable("1.0.0").await.is_err());
        assert!(manager.installed().await.unwrap().is_empty());
        manager.quarantine("1.0.0").await.unwrap();
        fs::remove_dir_all(root).unwrap();
    }
}
