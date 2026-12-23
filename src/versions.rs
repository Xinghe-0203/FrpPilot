//! Managed official FRP release cache. No arbitrary URLs/binaries are accepted.
use anyhow::{Context, Result, anyhow, bail, ensure};
use reqwest::{Client, Url, redirect};
use semver::Version;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{Cursor, Read},
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::{io::AsyncReadExt, sync::Mutex};
use uuid::Uuid;

const REPO_API: &str = "https://api.github.com/repos/fatedier/frp/releases";
const MAX_ARCHIVE: u64 = 64 * 1024 * 1024;
const MAX_EXPANSION: u64 = 192 * 1024 * 1024;
const MAX_BINARY: u64 = 64 * 1024 * 1024;
const MAX_LICENSE: u64 = 256 * 1024;
const MAX_API: u64 = 8 * 1024 * 1024;
const MAX_ENTRIES: usize = 1024;
const RELEASE_TTL: Duration = Duration::from_secs(300);

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct InstalledVersion {
    pub version: String,
    pub installed_at: u64,
    /// SHA-256 digest of the original upstream archive (not just its executable).
    pub sha256: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ReleaseVersion {
    pub version: String,
    pub published_at: String,
    pub asset_size: u64,
    pub sha256: String,
    pub is_latest: bool,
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

    fn verify_binary(self, b: &[u8]) -> Result<()> {
        match self.os {
            "linux" => {
                ensure!(b.len() >= 64 && &b[..4] == b"\x7fELF", "Invalid ELF header");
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
                ensure!(b.len() >= 64 && &b[..2] == b"MZ", "Invalid PE header");
                let off = u32::from_le_bytes(b[60..64].try_into().unwrap()) as usize;
                let end = off.checked_add(26).context("Invalid PE offset")?;
                ensure!(
                    off >= 64 && end <= b.len() && &b[off..off + 4] == b"PE\0\0",
                    "Invalid PE signature"
                );
                let machine = u16::from_le_bytes([b[off + 4], b[off + 5]]);
                let expected = if self.arch == "amd64" { 0x8664 } else { 0xaa64 };
                ensure!(machine == expected, "Wrong PE architecture");
                let characteristics = u16::from_le_bytes([b[off + 22], b[off + 23]]);
                ensure!(
                    characteristics & 0x0002 != 0 && characteristics & 0x2000 == 0,
                    "PE file is not an executable"
                );
                ensure!(&b[off + 24..off + 26] == b"\x0b\x02", "Expected PE32+");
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
        })
    }

    pub async fn installed(&self) -> Result<Vec<InstalledVersion>> {
        let _guard = self.mutation.lock().await;
        self.installed_unlocked().await
    }

    async fn installed_unlocked(&self) -> Result<Vec<InstalledVersion>> {
        let root = self.root.clone();
        let platform = self.platform;
        tokio::task::spawn_blocking(move || {
            safe_dir(&root)?;
            let mut versions = Vec::new();
            for entry in fs::read_dir(&root)? {
                let entry = entry?;
                let name = entry.file_name();
                let Some(name) = name.to_str() else { continue };
                let Ok(version) = canonical_version(name) else {
                    continue;
                };
                // A broken directory is never presented as a usable version.
                if let Ok(receipt) = validate_installed(&entry.path(), &version, platform) {
                    versions.push((Version::parse(&version)?, receipt.installed));
                }
            }
            versions.sort_by(|a, b| b.0.cmp(&a.0));
            Ok(versions.into_iter().map(|(_, v)| v).collect())
        })
        .await?
    }

    /// Discover recent stable releases for the current architecture, cache briefly.
    pub async fn releases(&self) -> Result<Vec<ReleaseVersion>> {
        tokio::time::timeout(Duration::from_secs(150), self.releases_inner())
            .await
            .context("Official frpc release discovery timed out")?
    }

    async fn releases_inner(&self) -> Result<Vec<ReleaseVersion>> {
        let mut cache = self.release_cache.lock().await;
        if let Some((fetched, versions)) = &*cache {
            if fetched.elapsed() < RELEASE_TTL {
                return Ok(versions.clone());
            }
        }
        let latest = self.fetch_release("latest").await?;
        let mut releases = self
            .fetch_json::<Vec<GithubRelease>>(&format!("{REPO_API}?per_page=100"))
            .await?;
        let latest_version = latest.version.clone();
        releases.retain(|r| r.tag_name != format!("v{latest_version}"));
        let mut output = vec![latest];
        output.extend(
            releases
                .into_iter()
                .filter_map(|r| release_info(r, self.platform, false).ok()),
        );
        output.sort_by(|a, b| {
            Version::parse(&b.version)
                .unwrap()
                .cmp(&Version::parse(&a.version).unwrap())
        });
        output.dedup_by(|a, b| a.version == b.version);
        *cache = Some((Instant::now(), output.clone()));
        Ok(output)
    }

    async fn fetch_release(&self, version: &str) -> Result<ReleaseVersion> {
        let url = if version == "latest" {
            format!("{REPO_API}/latest")
        } else {
            format!("{REPO_API}/tags/v{}", canonical_version(version)?)
        };
        let release = self.fetch_json::<GithubRelease>(&url).await?;
        let info = release_info(release, self.platform, version == "latest")?;
        ensure!(
            version == "latest" || info.version == version,
            "Unexpected upstream release version"
        );
        Ok(info)
    }

    async fn fetch_json<T: serde::de::DeserializeOwned>(&self, url: &str) -> Result<T> {
        let request = self.metadata.get(Url::parse(url)?)?;
        let bytes = request_bytes(request, MAX_API, FetchPhase::Metadata).await?;
        serde_json::from_slice(&bytes).context("Decode upstream release metadata")
    }

    pub async fn install(&self, version: &str) -> Result<InstalledVersion> {
        tokio::time::timeout(Duration::from_secs(180), self.install_inner(version))
            .await
            .context("Official frpc install timed out; retry when network is available")?
    }

    async fn install_inner(&self, version: &str) -> Result<InstalledVersion> {
        // Serialize downloads, but do not block existing-version reads while networking.
        let _install_guard = self.install_lock.lock().await;
        let version = if version == "latest" {
            version.to_owned()
        } else {
            canonical_version(version)?
        };
        if version != "latest" {
            let path = self.root.join(&version);
            let _guard = self.mutation.lock().await;
            if fs::symlink_metadata(&path).is_ok() {
                return self.validate_path(path, version).await.map(|r| r.installed);
            }
        }
        let info = self.fetch_release(&version).await?;
        let final_dir = self.root.join(&info.version);
        {
            let _guard = self.mutation.lock().await;
            if fs::symlink_metadata(&final_dir).is_ok() {
                return self
                    .validate_path(final_dir, info.version)
                    .await
                    .map(|r| r.installed);
            }
        }

        let url = Url::parse(&self.platform.url(&info.version))?;
        let bytes =
            request_bytes(self.client.get(url), info.asset_size, FetchPhase::Archive).await?;
        ensure!(
            bytes.len() as u64 == info.asset_size,
            "Upstream archive size mismatch"
        );
        verify_digest(&bytes, &info.sha256)?;

        let root = self.root.clone();
        let platform = self.platform;
        let selected = info.clone();
        let (stage, receipt) = tokio::task::spawn_blocking(move || {
            safe_dir(&root)?;
            let stage = Stage::new(&root)?;
            let (binary, license) = unpack(&bytes, &selected.version, platform)?;
            platform.verify_binary(&binary)?;
            let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
            let receipt = Receipt {
                installed: InstalledVersion {
                    version: selected.version,
                    installed_at: now,
                    sha256: selected.sha256,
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
            Ok::<_, anyhow::Error>((stage, receipt))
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
        let stage = tokio::spawn(async move {
            validate_native_version(&stage.path.join(platform.executable), &version).await?;
            Ok::<_, anyhow::Error>(stage)
        })
        .await??;
        let _guard = self.mutation.lock().await;
        ensure!(
            fs::symlink_metadata(&final_dir).is_err(),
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
        let version = if version == "latest" {
            self.installed_unlocked()
                .await?
                .first()
                .context("No installed frpc version yet")?
                .version
                .clone()
        } else {
            canonical_version(version)?
        };
        let path = self.root.join(&version);
        self.validate_path(path.clone(), version).await?;
        Ok(path.join(self.platform.executable))
    }

    /// Caller must prevent removing versions referenced by running/starting jobs or profiles.
    pub async fn remove(&self, version: &str) -> Result<()> {
        let _guard = self.mutation.lock().await;
        let version = canonical_version(version)?;
        let dir = self.root.join(&version);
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

fn release_info(
    release: GithubRelease,
    platform: Platform,
    latest: bool,
) -> Result<ReleaseVersion> {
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
    let mut candidates = release.assets.into_iter().filter(|a| a.name == name);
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
    let hash = asset
        .digest
        .as_deref()
        .and_then(|d| d.strip_prefix("sha256:"))
        .context("Upstream SHA-256 digest unavailable; refusing unverified release")?;
    ensure!(valid_digest(hash), "Invalid upstream SHA-256 digest");
    Ok(ReleaseVersion {
        version,
        published_at: release
            .published_at
            .context("Missing upstream publication timestamp")?,
        sha256: hash.into(),
        asset_size: asset.size,
        is_latest: latest,
    })
}

/// Never expose raw HTTP response bodies, redirect URLs (which may carry
/// temporary signed asset credentials) or low-level proxy/TLS error chains.
#[derive(Clone, Copy)]
enum FetchPhase {
    Metadata,
    Archive,
}
impl FetchPhase {
    fn label(self) -> &'static str {
        match self {
            Self::Metadata => "Official FRP release metadata",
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

fn http_failure(
    phase: FetchPhase,
    status: reqwest::StatusCode,
    headers: &reqwest::header::HeaderMap,
) -> anyhow::Error {
    let code = status.as_u16();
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

fn transient_status(status: reqwest::StatusCode, headers: &reqwest::header::HeaderMap) -> bool {
    !headers.contains_key(reqwest::header::RETRY_AFTER)
        && matches!(status.as_u16(), 408 | 500 | 502 | 503 | 504)
}

fn transient_transport(error: &reqwest::Error) -> bool {
    !error.is_redirect() && (error.is_timeout() || error.is_connect() || error.is_body())
}

fn transport_failure(phase: FetchPhase, error: &reqwest::Error) -> anyhow::Error {
    let reason = if error.is_redirect() {
        "unsafe or excessive upstream redirect rejected"
    } else if error.is_timeout() {
        "HTTPS request timed out; retry when the network is available"
    } else if error.is_connect() {
        "could not establish verified HTTPS connection; check DNS, proxy and network"
    } else if error.is_body() {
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

fn safe_dir(path: &Path) -> Result<()> {
    // This is a check, not a request to silently create or repair a missing entry.
    fs::symlink_metadata(path)
        .with_context(|| format!("Managed directory missing: {}", path.display()))?;
    crate::store::private_dir(path).context("Managed version directory is not private")
}

fn safe_read(path: &Path, max: u64) -> Result<Vec<u8>> {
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
    read_limited(file, max)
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
    let binary = safe_read(&dir.join(platform.executable), MAX_BINARY)?;
    verify_digest(&binary, &receipt.binary_sha256)?;
    platform.verify_binary(&binary)?;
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

fn unpack(bytes: &[u8], version: &str, platform: Platform) -> Result<(Vec<u8>, Vec<u8>)> {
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
        let mut archive = zip::ZipArchive::new(Cursor::new(bytes))?;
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
        let decoder = flate2::read::GzDecoder::new(Cursor::new(bytes));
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
        assert!(info.is_latest);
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
        assert_eq!(latest.sha256, receipt.sha256);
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
    #[ignore = "requires official GitHub release access and native execution"]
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
}
