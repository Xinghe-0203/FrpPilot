//! Application update discovery. Only the project's official published releases
//! are trusted. The returned hashes are expected download hashes, not a claim
//! that installer bytes have already been downloaded/verified by this process.

use crate::versions::{transient_status, transient_transport};
use anyhow::{Context, Result, bail, ensure};
use reqwest::{Client, StatusCode, Url, redirect};
use semver::Version;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    sync::OnceLock,
    time::{Duration, Instant},
};
use tokio::sync::Mutex;

const REPO: &str = "https://github.com/Xinghe-0203/FrpPilot";
const LATEST_API: &str = "https://api.github.com/repos/Xinghe-0203/FrpPilot/releases/latest";
const RECENT_API: &str = "https://api.github.com/repos/Xinghe-0203/FrpPilot/releases?per_page=20";
const MAX_RECENT_METADATA: u64 = 2 * 1024 * 1024;
const MAX_RECENT_RELEASES: usize = 20;
const MAX_METADATA: u64 = 512 * 1024;
const MAX_MANIFEST: u64 = 128 * 1024;
const MAX_INSTALLER: u64 = 1024 * 1024 * 1024;
const CACHE_TTL: Duration = Duration::from_secs(300);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpdateMode {
    Desktop,
    Web,
    Nas,
}

#[derive(Clone, Debug, Serialize)]
pub struct AppUpdate {
    pub current_version: String,
    /// Newest official stable release (independent of the current platform).
    pub latest_version: Option<String>,
    /// Exact newer compatible release offered for the current platform, if any.
    pub compatible_version: Option<String>,
    /// True if a newer stable release exists, even if this target has no
    /// downloadable installer. Only a non-null asset offers direct download.
    pub update_available: bool,
    pub release_url: Option<String>,
    pub published_at: Option<String>,
    pub asset: Option<UpdateAsset>,
    pub status: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct UpdateAsset {
    pub name: String,
    pub url: String,
    pub size: u64,
    pub sha256: String,
    pub checksums_url: Option<String>,
}

#[derive(Debug, Deserialize)]
struct Release {
    tag_name: String,
    html_url: String,
    draft: bool,
    prerelease: bool,
    published_at: Option<String>,
    assets: Vec<Asset>,
}

#[derive(Clone, Debug, Deserialize)]
struct Asset {
    name: String,
    size: u64,
    digest: Option<String>,
    browser_download_url: String,
}

type Cache = Vec<(UpdateMode, Instant, AppUpdate)>;
static CACHE: OnceLock<Mutex<Cache>> = OnceLock::new();

/// Query the official stable release using HTTPS. The service never installs
/// files or accepts user-provided asset URLs. Desktop handoff is separate.
pub async fn check(mode: UpdateMode) -> Result<AppUpdate> {
    tokio::time::timeout(Duration::from_secs(75), check_inner(mode))
        .await
        .context("Official GitHub update check timed out; retry when your network is available")?
}

async fn check_inner(mode: UpdateMode) -> Result<AppUpdate> {
    let mut cache = CACHE.get_or_init(|| Mutex::new(Vec::new())).lock().await;
    if let Some((_, _, result)) = cache
        .iter()
        .find(|(m, at, _)| *m == mode && at.elapsed() < CACHE_TTL)
    {
        return Ok(result.clone());
    }
    let client = Client::builder()
        .user_agent(concat!("frp-pilot/", env!("CARGO_PKG_VERSION")))
        .https_only(true)
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(20))
        .redirect(redirect::Policy::custom(|attempt| {
            if attempt.previous().len() >= 5 || !allowed_url(attempt.url()) {
                attempt.error("Unsafe application release redirect")
            } else {
                attempt.follow()
            }
        }))
        .build()?;
    // Only the dedicated redirect-disabled metadata client can attach the
    // optional CI authentication. Checksums and installers use the separate
    // unauthenticated release asset client above.
    let metadata_client =
        crate::versions::MetadataClient::new(Duration::from_secs(10), Duration::from_secs(20))?;
    let current = Version::parse(env!("CARGO_PKG_VERSION"))?;
    let request = metadata_client.get(Url::parse(LATEST_API)?)?;
    let metadata = fetch_bytes(request, MAX_METADATA, true).await?;
    let result = if let Some(metadata) = metadata {
        let release: Release =
            serde_json::from_slice(&metadata).context("Invalid official app release metadata")?;
        let expected = expected_asset(mode, std::env::consts::OS, std::env::consts::ARCH)?;
        let (mut result, mut candidate, mut manifest) =
            evaluate_release(&current, &release, expected.as_deref())?;
        let mut offered_version = result.latest_version.clone();
        // If the newest stable release truly lacks this platform asset, inspect
        // a bounded number of previous official releases. Never downgrade after
        // a failed checksum or malformed candidate: those errors fail closed.
        if candidate.is_none() && result.update_available {
            if let Some(target) = expected.as_deref() {
                let newest = stable_tag(&release.tag_name)?;
                let request = metadata_client.get(Url::parse(RECENT_API)?)?;
                let data = fetch_bytes(request, MAX_RECENT_METADATA, false)
                    .await?
                    .context("Official recent app release metadata unavailable")?;
                let releases: Vec<Release> = serde_json::from_slice(&data)
                    .context("Invalid recent official application release metadata")?;
                if let Some(compatible) = select_compatible(&current, &newest, target, &releases)? {
                    let (selected, selected_asset, selected_manifest) =
                        evaluate_release(&current, compatible, Some(target))?;
                    offered_version = selected.latest_version;
                    result.release_url = selected.release_url;
                    result.published_at = selected.published_at;
                    candidate = selected_asset;
                    manifest = selected_manifest;
                }
            }
        }
        if let Some(candidate) = candidate {
            let manifest_data = if let Some(manifest) = manifest {
                ensure!(
                    manifest.size > 0 && manifest.size <= MAX_MANIFEST,
                    "Official checksum manifest size invalid"
                );
                let bytes = fetch_bytes(
                    client.get(&manifest.browser_download_url),
                    MAX_MANIFEST,
                    false,
                )
                .await?
                .context("Official SHA256SUMS not found")?;
                Some((manifest, bytes))
            } else {
                None
            };
            if let Some(asset) = resolve_hash(candidate, manifest_data)? {
                result.status = "available".into();
                result.compatible_version = offered_version;
                result.asset = Some(asset);
            }
        }
        result
    } else {
        // The official project may exist without a published stable release.
        AppUpdate {
            current_version: current.to_string(),
            latest_version: None,
            compatible_version: None,
            update_available: false,
            release_url: None,
            published_at: None,
            asset: None,
            status: "no_release".into(),
        }
    };
    cache.retain(|(m, _, _)| *m != mode);
    cache.push((mode, Instant::now(), result.clone()));
    Ok(result)
}

fn resolve_hash(
    candidate: Asset,
    manifest: Option<(Asset, Vec<u8>)>,
) -> Result<Option<UpdateAsset>> {
    let mut expected_hash = asset_digest(&candidate)?;
    let mut manifest_url = None;
    if let Some((manifest, bytes)) = manifest {
        ensure!(
            manifest.size > 0
                && manifest.size <= MAX_MANIFEST
                && bytes.len() as u64 == manifest.size,
            "Official checksum manifest size mismatch"
        );
        if let Some(hash) = asset_digest(&manifest)? {
            ensure!(
                hash == sha256(&bytes),
                "Official checksum manifest digest mismatch"
            );
        }
        let sums = parse_manifest(&bytes)?;
        let hash = sums
            .get(&candidate.name)
            .context("Expected installer absent from SHA256SUMS")?;
        if let Some(api_hash) = &expected_hash {
            ensure!(
                api_hash == hash,
                "GitHub installer digest disagrees with official SHA256SUMS"
            );
        }
        expected_hash = Some(hash.clone());
        manifest_url = Some(manifest.browser_download_url);
    }
    // No URL is offered without an expected official checksum.
    Ok(expected_hash.map(|sha256| UpdateAsset {
        name: candidate.name,
        url: candidate.browser_download_url,
        size: candidate.size,
        sha256,
        checksums_url: manifest_url,
    }))
}

fn expected_asset(mode: UpdateMode, os: &str, arch: &str) -> Result<Option<String>> {
    let arch = match arch {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        _ => bail!("Unsupported application release architecture"),
    };
    let name = match (mode, os) {
        // Stable fnOS FPK is intentionally not advertised until NAS acceptance
        // is incorporated into the official stable release workflow.
        (UpdateMode::Nas, "linux") => return Ok(None),
        (UpdateMode::Desktop, "windows") => format!("FRP-Pilot-windows-{arch}.exe"),
        (UpdateMode::Desktop, "linux") => format!("FRP-Pilot-linux-{arch}.deb"),
        (UpdateMode::Web, "linux") => format!("FRP-Pilot-web-linux-{arch}.tar.gz"),
        // Windows Web is not a supported separate distribution.
        (UpdateMode::Web, "windows") => return Ok(None),
        _ => bail!("Unsupported application release platform"),
    };
    Ok(Some(name))
}

fn allowed_url(url: &Url) -> bool {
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

/// Retry only known transient network failures, never authorization, rate limits,
/// malformed responses, unsafe redirects or checksum failures. The outer update
/// check has a total deadline across both metadata and manifest fetches.
async fn fetch_bytes(
    request: reqwest::RequestBuilder,
    limit: u64,
    allow_missing: bool,
) -> Result<Option<Vec<u8>>> {
    for attempt in 0..3 {
        let response = request
            .try_clone()
            .context("Uncloneable release request")?
            .send()
            .await;
        match response {
            Ok(response) => {
                ensure!(
                    allowed_url(response.url()),
                    "Unsafe application release response URL"
                );
                let status = response.status();
                if allow_missing && status == StatusCode::NOT_FOUND {
                    return Ok(None);
                }
                if attempt < 2 && transient_status(status, response.headers()) {
                    tokio::time::sleep(Duration::from_secs(1 << attempt)).await;
                    continue;
                }
                if status == StatusCode::TOO_MANY_REQUESTS
                    || status == StatusCode::FORBIDDEN
                        && response
                            .headers()
                            .get("x-ratelimit-remaining")
                            .is_some_and(|v| v == "0")
                {
                    bail!("GitHub public release API rate limit reached; retry later");
                }
                match read_response(response, limit).await {
                    Ok(bytes) => return Ok(Some(bytes)),
                    Err(error) => {
                        if let Some(cause) = error.downcast_ref::<reqwest::Error>() {
                            if attempt < 2 && transient_transport(cause) {
                                tokio::time::sleep(Duration::from_secs(1 << attempt)).await;
                                continue;
                            }
                            bail!("{}", network_failure(cause));
                        }
                        return Err(error);
                    }
                }
            }
            Err(error) if attempt < 2 && transient_transport(&error) => {
                tokio::time::sleep(Duration::from_secs(1 << attempt)).await;
            }
            Err(error) => bail!("{}", network_failure(&error)),
        }
    }
    bail!("Official GitHub update check failed after bounded retries")
}

fn network_failure(error: &reqwest::Error) -> &'static str {
    if error.is_redirect() {
        "Official GitHub release redirect was rejected"
    } else if error.is_timeout() {
        "Official GitHub HTTPS request timed out; retry when your network is available"
    } else if error.is_connect() {
        "Could not establish HTTPS connection to official GitHub; check DNS, proxy and network"
    } else if error.is_body() || error.is_decode() {
        "Official GitHub HTTPS response interrupted; retry when your network is available"
    } else {
        "Official GitHub HTTPS request failed"
    }
}

async fn read_response(mut response: reqwest::Response, limit: u64) -> Result<Vec<u8>> {
    ensure!(
        allowed_url(response.url()),
        "Unsafe application release URL"
    );
    ensure!(
        response.status().is_success(),
        "Official GitHub release request returned HTTP {}",
        response.status()
    );
    if let Some(size) = response.content_length() {
        ensure!(size <= limit, "Application release response too large");
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(reqwest::Error::without_url)?
    {
        ensure!(
            bytes.len() as u64 + chunk.len() as u64 <= limit,
            "Application release response too large"
        );
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

fn stable_tag(tag: &str) -> Result<Version> {
    let raw = tag.strip_prefix('v').context("Unexpected release tag")?;
    let version = Version::parse(raw).context("Invalid stable release version")?;
    ensure!(
        version.pre.is_empty()
            && version.build.is_empty()
            && version.to_string() == raw
            && raw.len() <= 40,
        "Only canonical stable version tags are trusted"
    );
    Ok(version)
}

fn evaluate_release(
    current: &Version,
    release: &Release,
    target: Option<&str>,
) -> Result<(AppUpdate, Option<Asset>, Option<Asset>)> {
    ensure!(
        !release.draft && !release.prerelease,
        "GitHub returned a non-stable app release"
    );
    let version = stable_tag(&release.tag_name)?;
    let official_url = format!("{REPO}/releases/tag/{}", release.tag_name);
    ensure!(
        release.html_url == official_url,
        "Unexpected official application release location"
    );
    ensure!(
        release.published_at.as_ref().is_some_and(|s| !s.is_empty()),
        "Release not published"
    );
    let newer = version.cmp_precedence(current).is_gt();
    let result = AppUpdate {
        current_version: current.to_string(),
        latest_version: Some(version.to_string()),
        compatible_version: None,
        update_available: newer,
        release_url: Some(official_url),
        published_at: release.published_at.clone(),
        asset: None,
        status: if newer {
            "asset_unavailable"
        } else {
            "up_to_date"
        }
        .into(),
    };
    if !newer {
        return Ok((result, None, None));
    }
    let Some(target) = target else {
        return Ok((result, None, None));
    };
    let candidate = exact_asset(release, target)?;
    let manifest = exact_asset(release, "SHA256SUMS")?;
    if let Some(asset) = &candidate {
        ensure!(
            asset.size > 0 && asset.size <= MAX_INSTALLER,
            "Official installer size invalid"
        );
    }
    Ok((result, candidate, manifest))
}

/// Bounded earlier compatible release selection. A missing platform asset
/// (or missing manifest on an earlier release) is not integrity failure.
/// The highest qualifying earlier stable release is selected once; any malformed
/// candidate, digest or manifest is an error, never permission to try a downgrade.
fn select_compatible<'a>(
    current: &Version,
    newest: &Version,
    target: &str,
    releases: &'a [Release],
) -> Result<Option<&'a Release>> {
    ensure!(
        releases.len() <= MAX_RECENT_RELEASES,
        "Too many recent application releases"
    );
    let mut candidates = Vec::new();
    for release in releases {
        if release.draft || release.prerelease {
            continue;
        }
        let Ok(version) = stable_tag(&release.tag_name) else {
            continue;
        };
        if !version.cmp_precedence(current).is_gt() || !version.cmp_precedence(newest).is_lt() {
            continue;
        }
        if !release.assets.iter().any(|a| a.name == target)
            || !release.assets.iter().any(|a| a.name == "SHA256SUMS")
        {
            continue;
        }
        candidates.push((version, release));
    }
    candidates.sort_by(|a, b| b.0.cmp_precedence(&a.0));
    ensure!(
        !candidates.windows(2).any(|pair| pair[0].0 == pair[1].0),
        "Duplicate earlier compatible release tag"
    );
    // Evaluate canonical URL, publication state, asset identity and manifest
    // location before using the first result. Do not silently skip a bad candidate.
    if let Some((_, release)) = candidates.first() {
        let (_, candidate, manifest) = evaluate_release(current, release, Some(target))?;
        ensure!(
            candidate.is_some() && manifest.is_some(),
            "Earlier compatible release lacks official asset or manifest"
        );
        return Ok(Some(*release));
    }
    Ok(None)
}

fn exact_asset(release: &Release, name: &str) -> Result<Option<Asset>> {
    let mut found = release.assets.iter().filter(|asset| asset.name == name);
    let Some(asset) = found.next() else {
        return Ok(None);
    };
    ensure!(
        found.next().is_none(),
        "Duplicate official application release asset"
    );
    let expected = format!("{REPO}/releases/download/{}/{name}", release.tag_name);
    ensure!(
        asset.browser_download_url == expected,
        "Unexpected official asset download location"
    );
    ensure!(
        allowed_url(&Url::parse(&asset.browser_download_url)?),
        "Unsafe official asset URL"
    );
    Ok(Some(asset.clone()))
}

fn valid_hash(hash: &str) -> bool {
    hash.len() == 64
        && hash
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
}

fn sha256(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn asset_digest(asset: &Asset) -> Result<Option<String>> {
    let Some(digest) = asset.digest.as_deref() else {
        return Ok(None);
    };
    let hash = digest
        .strip_prefix("sha256:")
        .context("Unexpected GitHub release digest algorithm")?;
    ensure!(valid_hash(hash), "Invalid GitHub release SHA-256 digest");
    Ok(Some(hash.into()))
}

fn parse_manifest(bytes: &[u8]) -> Result<BTreeMap<String, String>> {
    ensure!(
        bytes.len() as u64 <= MAX_MANIFEST,
        "Checksum manifest too large"
    );
    let mut sums = BTreeMap::new();
    for line in std::str::from_utf8(bytes)?.lines() {
        if line.is_empty() {
            continue;
        }
        // GNU sha256sum emits two spaces (text file) or space+asterisk (binary file).
        let (hash, rest) = line
            .split_once(' ')
            .context("Malformed checksum manifest line")?;
        ensure!(valid_hash(hash), "Invalid checksum manifest hash");
        let file = rest
            .strip_prefix(' ')
            .or_else(|| rest.strip_prefix('*'))
            .context("Malformed checksum manifest filename")?;
        ensure!(
            !file.is_empty()
                && file != "."
                && file != ".."
                && file.len() <= 128
                && file
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.')),
            "Unexpected checksum manifest filename"
        );
        ensure!(
            sums.insert(file.into(), hash.into()).is_none(),
            "Duplicate checksum manifest entry"
        );
    }
    ensure!(!sums.is_empty(), "Empty checksum manifest");
    Ok(sums)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn interrupted_metadata_body_is_retryable_without_exposing_the_url() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                assert!(request.len() < 4096);
                request.push(socket.read_u8().await.unwrap());
            }
            socket
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 80\r\nConnection: close\r\n\r\npartial",
                )
                .await
                .unwrap();
            socket.shutdown().await.unwrap();
        });
        let mut res = Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap()
            .get(format!("http://{addr}/test-only"))
            .send()
            .await
            .unwrap();
        let failure = loop {
            match res.chunk().await {
                Ok(Some(_)) => continue,
                Ok(None) => panic!("incomplete body accepted"),
                Err(err) => break err.without_url(),
            }
        };
        server.await.unwrap();
        assert!(transient_transport(&failure));
        assert!(network_failure(&failure).contains("interrupted"));
    }

    fn fixture() -> Release {
        serde_json::from_value(serde_json::json!({
            "tag_name":"v1.2.3","html_url":format!("{REPO}/releases/tag/v1.2.3"),
            "draft":false,"prerelease":false,"published_at":"2026-01-01T00:00:00Z",
            "assets":[
                {"name":"FRP-Pilot-windows-x64.exe","size":1024,"digest":format!("sha256:{}", "a".repeat(64)),
                    "browser_download_url":format!("{REPO}/releases/download/v1.2.3/FRP-Pilot-windows-x64.exe")},
                {"name":"SHA256SUMS","size":512,"digest":null,
                    "browser_download_url":format!("{REPO}/releases/download/v1.2.3/SHA256SUMS")}
            ]
        })).unwrap()
    }

    fn release_at(version: &str, has_asset: bool, has_manifest: bool) -> Release {
        let mut release = fixture();
        release.tag_name = format!("v{version}");
        release.html_url = format!("{REPO}/releases/tag/{}", release.tag_name);
        release.assets.retain(|asset| {
            if asset.name == "SHA256SUMS" {
                has_manifest
            } else {
                has_asset
            }
        });
        for asset in &mut release.assets {
            asset.browser_download_url = format!(
                "{REPO}/releases/download/{}/{}",
                release.tag_name, asset.name
            );
        }
        release
    }

    #[test]
    fn selects_highest_earlier_newer_compatible_stable_without_integrity_downgrade() {
        let current = Version::parse("1.0.0").unwrap();
        let newest = Version::parse("1.5.0").unwrap();
        let target = "FRP-Pilot-windows-x64.exe";
        let mut prerelease = release_at("1.4.5", true, true);
        prerelease.prerelease = true;
        let releases = vec![
            release_at("1.1.0", true, true),
            release_at("1.4.0", false, true),
            release_at("1.3.5", true, false),
            release_at("1.3.0", true, true),
            release_at("1.0.0", true, true),
            release_at("1.6.0", true, true),
            prerelease,
        ];
        assert_eq!(
            select_compatible(&current, &newest, target, &releases)
                .unwrap()
                .unwrap()
                .tag_name,
            "v1.3.0"
        );
        let mut bad = release_at("1.4.0", true, true);
        bad.assets[0].browser_download_url = "https://evil.test/fake.exe".into();
        assert!(
            select_compatible(
                &current,
                &newest,
                target,
                &[bad, release_at("1.3.0", true, true)]
            )
            .is_err()
        );
        assert!(
            select_compatible(
                &current,
                &newest,
                target,
                &[
                    release_at("1.0.0", true, true),
                    release_at("1.4.0", false, true)
                ]
            )
            .unwrap()
            .is_none()
        );
        assert!(
            select_compatible(
                &current,
                &newest,
                target,
                &[
                    release_at("1.3.0", true, true),
                    release_at("1.3.0", true, true)
                ]
            )
            .is_err()
        );
    }

    #[test]
    fn architecture_and_distribution_match_packaging_contract() {
        assert_eq!(
            expected_asset(UpdateMode::Desktop, "windows", "x86_64")
                .unwrap()
                .as_deref(),
            Some("FRP-Pilot-windows-x64.exe")
        );
        assert_eq!(
            expected_asset(UpdateMode::Desktop, "windows", "aarch64")
                .unwrap()
                .as_deref(),
            Some("FRP-Pilot-windows-arm64.exe")
        );
        assert_eq!(
            expected_asset(UpdateMode::Desktop, "linux", "x86_64")
                .unwrap()
                .as_deref(),
            Some("FRP-Pilot-linux-x64.deb")
        );
        assert_eq!(
            expected_asset(UpdateMode::Desktop, "linux", "aarch64")
                .unwrap()
                .as_deref(),
            Some("FRP-Pilot-linux-arm64.deb")
        );
        assert_eq!(
            expected_asset(UpdateMode::Web, "linux", "aarch64")
                .unwrap()
                .as_deref(),
            Some("FRP-Pilot-web-linux-arm64.tar.gz")
        );
        assert!(
            expected_asset(UpdateMode::Nas, "linux", "x86_64")
                .unwrap()
                .is_none()
        );
        assert!(expected_asset(UpdateMode::Desktop, "windows", "x86").is_err());
    }

    #[test]
    fn newer_only_and_target_specific() {
        let release = fixture();
        let current = Version::parse("1.2.2").unwrap();
        let (result, candidate, manifest) =
            evaluate_release(&current, &release, Some("FRP-Pilot-windows-x64.exe")).unwrap();
        assert!(result.update_available);
        assert_eq!(result.status, "asset_unavailable"); // before digest validation
        assert_eq!(candidate.unwrap().name, "FRP-Pilot-windows-x64.exe");
        assert_eq!(manifest.unwrap().name, "SHA256SUMS");
        let (_, candidate, _) =
            evaluate_release(&current, &release, Some("FRP-Pilot-windows-arm64.exe")).unwrap();
        assert!(candidate.is_none());
        for version in ["1.2.3", "1.3.0"] {
            let (result, candidate, _) = evaluate_release(
                &Version::parse(version).unwrap(),
                &release,
                Some("FRP-Pilot-windows-x64.exe"),
            )
            .unwrap();
            assert!(!result.update_available);
            assert_eq!(result.status, "up_to_date");
            assert!(candidate.is_none());
        }
    }

    #[test]
    fn rejects_unofficial_duplicate_and_prerelease() {
        for tag in [
            "1.2.3",
            "v1.2.3-beta.1",
            "v1.2.3+foo",
            "v01.2.3",
            "../v1.2.3",
        ] {
            assert!(stable_tag(tag).is_err());
        }
        let current = Version::parse("1.2.2").unwrap();
        let mut release = fixture();
        release.assets[0].browser_download_url = "https://evil.test/exe".into();
        assert!(evaluate_release(&current, &release, Some("FRP-Pilot-windows-x64.exe")).is_err());
        let mut release = fixture();
        release.assets.push(release.assets[0].clone());
        assert!(evaluate_release(&current, &release, Some("FRP-Pilot-windows-x64.exe")).is_err());
        let mut release = fixture();
        release.prerelease = true;
        assert!(evaluate_release(&current, &release, Some("FRP-Pilot-windows-x64.exe")).is_err());
        let mut release = fixture();
        release.html_url = "https://github.com/other/repo/releases/tag/v1.2.3".into();
        assert!(evaluate_release(&current, &release, None).is_err());
    }

    #[test]
    fn strict_manifest_and_digests() {
        let h = "a".repeat(64);
        let bytes = format!("{h}  FRP-Pilot-windows-x64.exe\n{h} *FRP-Pilot-linux-arm64.deb\n");
        let parsed = parse_manifest(bytes.as_bytes()).unwrap();
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed.get("FRP-Pilot-windows-x64.exe"), Some(&h));
        for value in [
            format!("{h}  ../bad.exe\n"),
            format!("{h}  FRP-Pilot-windows-x64.exe\n{h}  FRP-Pilot-windows-x64.exe\n"),
            "wrong  name.exe\n".into(),
        ] {
            assert!(parse_manifest(value.as_bytes()).is_err());
        }
        let mut asset = fixture().assets.remove(0);
        assert_eq!(asset_digest(&asset).unwrap(), Some(h));
        asset.digest = Some("sha256:invalid".into());
        assert!(asset_digest(&asset).is_err());
    }

    #[test]
    fn exact_https_redirect_allowlist() {
        for url in [
            "http://github.com",
            "https://github.com.evil.test",
            "https://evil@github.com",
            "https://github.com:8443",
        ] {
            assert!(!allowed_url(&Url::parse(url).unwrap()));
        }
        assert!(allowed_url(
            &Url::parse("https://release-assets.githubusercontent.com/official").unwrap()
        ));
    }

    #[tokio::test]
    #[ignore = "requires official public GitHub HTTPS access"]
    async fn check_actual_public_release() {
        let mode = UpdateMode::Desktop;
        let result = check(mode).await.unwrap();
        eprintln!("Official update check status: {}", result.status);
        assert_eq!(result.current_version, env!("CARGO_PKG_VERSION"));
        assert!(matches!(
            result.status.as_str(),
            "available" | "up_to_date" | "asset_unavailable" | "no_release"
        ));
    }

    #[test]
    fn crosschecks_manifest_rejects_disagreement_and_missing_hash() {
        let release = fixture();
        let candidate = release.assets[0].clone();
        let mut manifest = release.assets[1].clone();
        let correct = format!("{}  {}\n", "a".repeat(64), candidate.name).into_bytes();
        manifest.size = correct.len() as u64;
        manifest.digest = Some(format!("sha256:{}", sha256(&correct)));
        let good = resolve_hash(candidate.clone(), Some((manifest.clone(), correct.clone())))
            .unwrap()
            .unwrap();
        assert_eq!(good.sha256, "a".repeat(64));
        assert!(good.checksums_url.is_some());
        let wrong = format!("{}  {}\n", "b".repeat(64), candidate.name).into_bytes();
        // Wrong downloaded manifest bytes relative to GitHub's own manifest digest.
        assert!(resolve_hash(candidate.clone(), Some((manifest.clone(), wrong.clone()))).is_err());
        // Valid manifest metadata, but conflicts with installer's GitHub digest.
        manifest.digest = Some(format!("sha256:{}", sha256(&wrong)));
        assert!(resolve_hash(candidate.clone(), Some((manifest, wrong))).is_err());
        let mut no_digest = candidate;
        no_digest.digest = None;
        assert!(resolve_hash(no_digest, None).unwrap().is_none());
    }
}

// ---- Verified, user-initiated application package download -----------------

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use rand::{RngCore, rngs::OsRng};
use std::{
    io::{self, SeekFrom},
    path::PathBuf,
    pin::Pin,
    sync::Arc,
    task::{Context as TaskContext, Poll},
};
use subtle::ConstantTimeEq;
use tokio::{
    io::{AsyncRead, AsyncSeekExt, AsyncWriteExt, ReadBuf},
    sync::{OwnedSemaphorePermit, Semaphore},
};

const DOWNLOAD_TTL: Duration = Duration::from_secs(300);
const PREPARE_LIMIT: Duration = Duration::from_secs(300);
const DISK_RESERVE: u64 = 64 * 1024 * 1024;

#[derive(Clone, Serialize)]
pub struct DownloadTicket {
    pub ticket: String,
    pub name: String,
    pub size: u64,
    pub sha256: String,
    pub expires_in_seconds: u64,
}

impl std::fmt::Debug for DownloadTicket {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DownloadTicket")
            .field("ticket", &"[redacted]")
            .field("name", &self.name)
            .field("size", &self.size)
            .field("sha256", &self.sha256)
            .field("expires_in_seconds", &self.expires_in_seconds)
            .finish()
    }
}

/// A verified, unnamed private file. Its global transfer permit is held until
/// the HTTP response body is finished or dropped, preventing unbounded stages.
pub struct VerifiedDownload {
    pub name: String,
    pub size: u64,
    pub sha256: String,
    file: tokio::fs::File,
    _permit: OwnedSemaphorePermit,
}

impl AsyncRead for VerifiedDownload {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.file).poll_read(cx, buf)
    }
}

struct Pending {
    ticket: String,
    session_hash: [u8; 32],
    mode: UpdateMode,
    version: String,
    expires: Instant,
    download: VerifiedDownload,
}

impl Pending {
    fn view(&self) -> DownloadTicket {
        DownloadTicket {
            ticket: self.ticket.clone(),
            name: self.download.name.clone(),
            size: self.download.size,
            sha256: self.download.sha256.clone(),
            expires_in_seconds: self
                .expires
                .saturating_duration_since(Instant::now())
                .as_secs(),
        }
    }
}

#[derive(Clone)]
pub struct UpdateDownloads {
    root: PathBuf,
    active: Arc<Semaphore>,
    pending: Arc<Mutex<Option<Pending>>>,
}

impl UpdateDownloads {
    pub fn new(root: PathBuf) -> Result<Self> {
        crate::store::private_dir(&root).context("Prepare private application update workspace")?;
        Ok(Self {
            root,
            active: Arc::new(Semaphore::new(1)),
            pending: Arc::new(Mutex::new(None)),
        })
    }

    /// Session binding is the authenticated server-derived session secret
    /// (never user-supplied). Store only its hash; no cookies/CSRF value are logged.
    /// The version is the displayed stable update version, never a user URL/path.
    pub async fn prepare(
        &self,
        mode: UpdateMode,
        version: &str,
        session_binding: &str,
    ) -> Result<DownloadTicket> {
        tokio::time::timeout(
            PREPARE_LIMIT,
            self.prepare_inner(mode, version, session_binding),
        )
        .await
        .context("Application package preparation timed out; retry when network is available")?
    }

    async fn prepare_inner(
        &self,
        mode: UpdateMode,
        version: &str,
        session_binding: &str,
    ) -> Result<DownloadTicket> {
        ensure!(version.len() <= 40, "Unexpected application update version");
        let version = stable_tag(&format!("v{version}"))?.to_string();
        let session_hash = session_digest(session_binding)?;
        let permit = {
            let mut state = self.pending.lock().await;
            if state.as_ref().is_some_and(|p| p.expires <= Instant::now()) {
                state.take();
            }
            if let Some(p) = state.as_ref() {
                if bool::from(p.session_hash.ct_eq(&session_hash)) {
                    if p.mode == mode && p.version == version {
                        // Refreshing the UI after a completed preparation returns
                        // the same unexpired ticket, without redownloading.
                        return Ok(p.view());
                    }
                    // The same authenticated session explicitly selected a
                    // different version; discard its previous private stage.
                    state.take();
                } else {
                    bail!(
                        "Another authenticated session has an update package awaiting download; retry after it expires"
                    );
                }
            }
            self.active.clone().try_acquire_owned().map_err(|_| {
                anyhow::anyhow!("An application update download is already in progress")
            })?
        };

        let update = check(mode).await?;
        ensure!(
            update.update_available
                && update.status == "available"
                && update.compatible_version.as_deref() == Some(version.as_str()),
            "No matching newer verified official application release is available; check updates again"
        );
        let asset = update
            .asset
            .context("No verified official installer for this platform")?;
        validate_download_asset(mode, &version, &asset)?;

        crate::store::private_dir(&self.root)?;
        let free = fs2::available_space(&self.root).map_err(|_| {
            anyhow::anyhow!("Could not determine free space for application update")
        })?;
        ensure!(
            free >= asset.size.saturating_add(DISK_RESERVE),
            "Not enough free space to safely prepare application update package"
        );

        let download = download_verified(&self.root, asset, permit).await?;
        Ok(self.issue(mode, version, session_hash, download).await)
    }

    async fn issue(
        &self,
        mode: UpdateMode,
        version: String,
        session_hash: [u8; 32],
        download: VerifiedDownload,
    ) -> DownloadTicket {
        let mut random = [0u8; 32];
        OsRng.fill_bytes(&mut random);
        let ticket = URL_SAFE_NO_PAD.encode(random);
        let pending = Pending {
            ticket: ticket.clone(),
            session_hash,
            mode,
            version,
            expires: Instant::now() + DOWNLOAD_TTL,
            download,
        };
        let view = pending.view();
        *self.pending.lock().await = Some(pending);
        let weak = Arc::downgrade(&self.pending);
        // Expire unused packages, releasing disk and the transfer permit even
        // if the browser never opens the download link.
        tokio::spawn(async move {
            tokio::time::sleep(DOWNLOAD_TTL).await;
            if let Some(state) = weak.upgrade() {
                let mut state = state.lock().await;
                if state
                    .as_ref()
                    .is_some_and(|p| p.ticket == ticket && p.expires <= Instant::now())
                {
                    state.take();
                }
            }
        });
        view
    }

    /// Called during service shutdown. Streaming responses retain their own
    /// unnamed file handle until body drop; unused tickets are cleared now.
    pub async fn discard_pending(&self) {
        self.pending.lock().await.take();
    }

    #[cfg(test)]
    pub(crate) async fn issue_test_package(
        &self,
        binding: &str,
        bytes: &[u8],
    ) -> Result<DownloadTicket> {
        // Direct synthetic bytes only in the test binary. Production routes
        // always fetch and validate official release metadata and the manifest.
        let permit = self.active.clone().try_acquire_owned()?;
        let mut writer = VerifiedWriter::new(&self.root, bytes.len() as u64)?;
        let checksum = sha256(bytes);
        writer.write(bytes).await?;
        let file = writer.finish(&checksum).await?;
        let mode = UpdateMode::Desktop;
        let name = expected_asset(mode, std::env::consts::OS, std::env::consts::ARCH)?
            .context("Unsupported test platform")?;
        let download = VerifiedDownload {
            name,
            size: bytes.len() as u64,
            sha256: checksum,
            file,
            _permit: permit,
        };
        Ok(self
            .issue(mode, "999.0.0".into(), session_digest(binding)?, download)
            .await)
    }

    /// One-use ticket for the original authenticated session. HEAD requests
    /// must be rejected by the HTTP route before calling this method.
    pub async fn take(&self, ticket: &str, session_binding: &str) -> Result<(String, VerifiedDownload)> {
        ensure!(
            ticket.len() == 43
                && ticket
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_')),
            "Invalid or expired application update download ticket"
        );
        let hash = session_digest(session_binding)?;
        let mut state = self.pending.lock().await;
        if state.as_ref().is_some_and(|p| p.expires <= Instant::now()) {
            state.take();
        }
        let valid = state.as_ref().is_some_and(|p| {
            bool::from(p.ticket.as_bytes().ct_eq(ticket.as_bytes()))
                && bool::from(p.session_hash.ct_eq(&hash))
        });
        ensure!(
            valid,
            "Invalid or expired application update download ticket"
        );
        // Version is the exact compatible stable release re-checked during
        // preparation. Never infer it from a URL, filename or client header.
        let pending = state.take().context("Application update package unavailable")?;
        Ok((pending.version, pending.download))
    }
}

fn session_digest(binding: &str) -> Result<[u8; 32]> {
    ensure!(
        !binding.is_empty() && binding.len() <= 256,
        "Authentication session unavailable"
    );
    Ok(Sha256::digest(binding.as_bytes()).into())
}

fn validate_download_asset(mode: UpdateMode, version: &str, asset: &UpdateAsset) -> Result<()> {
    let expected = expected_asset(mode, std::env::consts::OS, std::env::consts::ARCH)?
        .context("No official stable installer for this platform")?;
    let official = format!("{REPO}/releases/download/v{version}/{expected}");
    ensure!(
        asset.name == expected && asset.url == official && allowed_url(&Url::parse(&asset.url)?),
        "Unexpected application update asset"
    );
    ensure!(
        asset.size > 0 && asset.size <= MAX_INSTALLER && valid_hash(&asset.sha256),
        "Invalid official application update checksum or size"
    );
    let manifest = format!("{REPO}/releases/download/v{version}/SHA256SUMS");
    ensure!(
        asset.checksums_url.as_deref() == Some(manifest.as_str()),
        "Official SHA256SUMS unavailable; refusing managed package download"
    );
    Ok(())
}

/// Bounded incremental hash and secure disk writer. A mismatched, truncated,
/// overlong, or interrupted download is never published as a ticket.
struct VerifiedWriter {
    file: tokio::fs::File,
    expected_size: u64,
    written: u64,
    hash: Sha256,
}

impl VerifiedWriter {
    fn new(root: &std::path::Path, expected_size: u64) -> Result<Self> {
        ensure!(
            expected_size > 0 && expected_size <= MAX_INSTALLER,
            "Invalid application update package size"
        );
        let temp = tempfile::NamedTempFile::new_in(root)
            .map_err(|_| anyhow::anyhow!("Could not create private application update file"))?;
        crate::store::check_private_file(temp.path())
            .context("Application update temporary file is not private")?;
        // tempfile guarantees the path is removed while the same open file
        // handle remains usable. A process crash cannot leave a named installer
        // to be mistaken for a committed/verified download.
        let file = tokio::fs::File::from_std(temp.into_file());
        Ok(Self {
            file,
            expected_size,
            written: 0,
            hash: Sha256::new(),
        })
    }

    async fn write(&mut self, bytes: &[u8]) -> Result<()> {
        let next = self
            .written
            .checked_add(bytes.len() as u64)
            .context("Application update package length overflow")?;
        ensure!(
            next <= self.expected_size,
            "Official application package exceeds expected size"
        );
        self.file
            .write_all(bytes)
            .await
            .map_err(|_| anyhow::anyhow!("Could not write private application update file"))?;
        self.hash.update(bytes);
        self.written = next;
        Ok(())
    }

    async fn finish(mut self, hash: &str) -> Result<tokio::fs::File> {
        ensure!(
            self.written == self.expected_size,
            "Official application update package size mismatch"
        );
        let actual = format!("{:x}", self.hash.finalize());
        ensure!(
            valid_hash(hash) && actual == hash,
            "Official application update package SHA-256 mismatch"
        );
        self.file.flush().await?;
        self.file.sync_all().await?;
        self.file.seek(SeekFrom::Start(0)).await?;
        Ok(self.file)
    }
}

async fn download_verified(
    root: &std::path::Path,
    asset: UpdateAsset,
    permit: OwnedSemaphorePermit,
) -> Result<VerifiedDownload> {
    let url = Url::parse(&asset.url)?;
    ensure!(allowed_url(&url), "Unsafe official application package URL");
    let client = Client::builder()
        .user_agent(concat!("frp-pilot/", env!("CARGO_PKG_VERSION")))
        .https_only(true)
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(210))
        .redirect(redirect::Policy::custom(|attempt| {
            if attempt.previous().len() >= 5 || !allowed_url(attempt.url()) {
                attempt.error("Unsafe application release redirect")
            } else {
                attempt.follow()
            }
        }))
        .build()
        .map_err(|_| {
            anyhow::anyhow!("Could not initialize verified application updater HTTPS client")
        })?;

    // Retry only a transient connection/gateway failure before writing any
    // bytes; a partial or integrity-invalid response is discarded for retry
    // by the user rather than resumed or silently accepted.
    let mut response = None;
    for attempt in 0..3 {
        match client.get(url.clone()).send().await {
            Ok(res) => {
                ensure!(
                    allowed_url(res.url()),
                    "Unsafe application package response location"
                );
                let status = res.status().as_u16();
                if attempt < 2 && transient_status(res.status(), res.headers()) {
                    tokio::time::sleep(Duration::from_secs(1 << attempt)).await;
                    continue;
                }
                ensure!(
                    res.status().is_success(),
                    "Official application package download returned HTTP {status}"
                );
                response = Some(res);
                break;
            }
            Err(error) if attempt < 2 && transient_transport(&error) => {
                tokio::time::sleep(Duration::from_secs(1 << attempt)).await
            }
            Err(error) => bail!("{}", network_failure(&error)),
        }
    }
    let mut response =
        response.context("Official application package download did not return an asset")?;
    ensure!(
        response.content_length().is_none_or(|n| n == asset.size),
        "Official application package content length mismatch"
    );

    let mut writer = VerifiedWriter::new(root, asset.size)?;
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|e| anyhow::anyhow!("{}", network_failure(&e)))?
    {
        writer.write(&chunk).await?;
    }
    let file = writer.finish(&asset.sha256).await?;
    Ok(VerifiedDownload {
        name: asset.name,
        size: asset.size,
        sha256: asset.sha256,
        file,
        _permit: permit,
    })
}

#[cfg(test)]
mod verified_download_tests {
    use super::*;
    use tokio::io::AsyncReadExt;

    fn manager() -> (tempfile::TempDir, UpdateDownloads) {
        let temp = tempfile::tempdir().unwrap();
        let manager = UpdateDownloads::new(temp.path().join("updates")).unwrap();
        (temp, manager)
    }

    async fn fixture(manager: &UpdateDownloads, bytes: &[u8]) -> VerifiedDownload {
        let permit = manager.active.clone().try_acquire_owned().unwrap();
        let mut writer = VerifiedWriter::new(&manager.root, bytes.len() as u64).unwrap();
        for chunk in bytes.chunks(3) {
            writer.write(chunk).await.unwrap();
        }
        let checksum = sha256(bytes);
        let file = writer.finish(&checksum).await.unwrap();
        VerifiedDownload {
            name: "FRP-Pilot-test-fixture.exe".into(),
            size: bytes.len() as u64,
            sha256: checksum,
            file,
            _permit: permit,
        }
    }

    #[tokio::test]
    async fn verifies_actual_package_bytes_and_discards_invalid_size_hash() {
        let (_temp, manager) = manager();
        let bytes = b"synthetic verified package bytes; not an executable";
        let mut download = fixture(&manager, bytes).await;
        let mut observed = Vec::new();
        download.read_to_end(&mut observed).await.unwrap();
        assert_eq!(observed, bytes);
        assert!(manager.active.clone().try_acquire_owned().is_err());
        drop(download);
        assert!(manager.active.clone().try_acquire_owned().is_ok());

        let mut wrong_hash = VerifiedWriter::new(&manager.root, 3).unwrap();
        wrong_hash.write(b"abc").await.unwrap();
        assert!(wrong_hash.finish(&sha256(b"xyz")).await.is_err());
        let mut truncated = VerifiedWriter::new(&manager.root, 3).unwrap();
        truncated.write(b"ab").await.unwrap();
        assert!(truncated.finish(&sha256(b"abc")).await.is_err());
        let mut oversized = VerifiedWriter::new(&manager.root, 3).unwrap();
        assert!(oversized.write(b"abcd").await.is_err());
        drop(oversized);
        assert_eq!(std::fs::read_dir(&manager.root).unwrap().count(), 0);
    }

    #[tokio::test]
    async fn ticket_is_session_bound_one_use_and_holds_transfer_permit() {
        let (_temp, manager) = manager();
        let data = b"same session only";
        let download = fixture(&manager, data).await;
        let ticket = manager
            .issue(
                UpdateMode::Desktop,
                "9.9.9".into(),
                session_digest("session-a").unwrap(),
                download,
            )
            .await;
        assert_eq!(ticket.ticket.len(), 43);
        assert!(!ticket.ticket.contains("session-a"));
        assert!(!format!("{ticket:?}").contains(&ticket.ticket));
        // Same session repeating preparation receives the same ready ticket.
        let existing = manager
            .prepare(UpdateMode::Desktop, "9.9.9", "session-a")
            .await
            .unwrap();
        assert_eq!(existing.ticket, ticket.ticket);
        assert!(
            manager
                .prepare(UpdateMode::Desktop, "9.9.9", "session-b")
                .await
                .is_err()
        );
        assert!(manager.take(&ticket.ticket, "session-b").await.is_err());
        assert!(manager.take("bad-ticket", "session-a").await.is_err());
        let (version, mut download) = manager.take(&ticket.ticket, "session-a").await.unwrap();
        assert_eq!(version, "9.9.9");
        assert!(manager.take(&ticket.ticket, "session-a").await.is_err());
        assert!(manager.active.clone().try_acquire_owned().is_err());
        let mut received = Vec::new();
        download.read_to_end(&mut received).await.unwrap();
        assert_eq!(received, data);
        drop(download);
        assert!(manager.active.clone().try_acquire_owned().is_ok());
    }

    #[tokio::test]
    async fn expired_ticket_releases_private_package() {
        let (_temp, manager) = manager();
        let download = fixture(&manager, b"expires").await;
        let ticket = manager
            .issue(
                UpdateMode::Desktop,
                "9.9.9".into(),
                session_digest("same").unwrap(),
                download,
            )
            .await;
        manager.pending.lock().await.as_mut().unwrap().expires =
            Instant::now() - Duration::from_millis(1);
        assert!(manager.take(&ticket.ticket, "same").await.is_err());
        assert!(manager.pending.lock().await.is_none());
        assert!(manager.active.clone().try_acquire_owned().is_ok());
        assert_eq!(std::fs::read_dir(&manager.root).unwrap().count(), 0);
    }

    #[test]
    fn requires_exact_matching_official_asset_and_published_manifest() {
        let mode = UpdateMode::Desktop;
        let name = expected_asset(mode, std::env::consts::OS, std::env::consts::ARCH)
            .unwrap()
            .unwrap();
        let asset = UpdateAsset {
            name: name.clone(),
            url: format!("{REPO}/releases/download/v1.2.3/{name}"),
            size: 99,
            sha256: sha256(b"fixture"),
            checksums_url: Some(format!("{REPO}/releases/download/v1.2.3/SHA256SUMS")),
        };
        assert!(validate_download_asset(mode, "1.2.3", &asset).is_ok());
        let mut wrong = asset.clone();
        wrong.checksums_url = None;
        assert!(validate_download_asset(mode, "1.2.3", &wrong).is_err());
        let mut wrong = asset.clone();
        wrong.url = "https://evil.test/file".into();
        assert!(validate_download_asset(mode, "1.2.3", &wrong).is_err());
        let mut wrong = asset;
        wrong.name = "../file".into();
        assert!(validate_download_asset(mode, "1.2.3", &wrong).is_err());
    }

    #[tokio::test]
    #[ignore = "requires actual official public GitHub release check"]
    async fn actual_no_release_rejects_verified_download() {
        let (_temp, manager) = manager();
        let result = check(UpdateMode::Desktop).await.unwrap();
        if result.status != "no_release" {
            eprintln!("Official release now exists; no-release behavior no longer applicable");
            return;
        }
        let error = manager
            .prepare(UpdateMode::Desktop, "999.0.0", "session-a")
            .await
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("No matching newer verified official")
        );
        assert!(manager.pending.lock().await.is_none());
        assert!(manager.active.clone().try_acquire_owned().is_ok());
    }
}
