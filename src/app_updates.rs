//! Application update discovery. Only the project's official published releases
//! are trusted. The returned hashes are expected download hashes, not a claim
//! that installer bytes have already been downloaded/verified by this process.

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
    pub latest_version: Option<String>,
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

/// Query the official stable release using HTTPS. No downloaded executable is
/// ever launched or installed, and no asset URL is accepted from callers.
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
    let current = Version::parse(env!("CARGO_PKG_VERSION"))?;
    let request = client
        .get(LATEST_API)
        .header("Accept", "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28");
    let metadata = fetch_bytes(request, MAX_METADATA, true).await?;
    let result = if let Some(metadata) = metadata {
        let release: Release =
            serde_json::from_slice(&metadata).context("Invalid official app release metadata")?;
        let expected = expected_asset(mode, std::env::consts::OS, std::env::consts::ARCH)?;
        let (mut result, candidate, manifest) =
            evaluate_release(&current, &release, expected.as_deref())?;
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
                result.asset = Some(asset);
            }
        }
        result
    } else {
        // The official project may exist without a published stable release.
        AppUpdate {
            current_version: current.to_string(),
            latest_version: None,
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
                if matches!(status.as_u16(), 502 | 503 | 504) && attempt < 2 {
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
                            if attempt < 2 && transient(cause) {
                                tokio::time::sleep(Duration::from_secs(1 << attempt)).await;
                                continue;
                            }
                            bail!("{}", network_failure(cause));
                        }
                        return Err(error);
                    }
                }
            }
            Err(error) if attempt < 2 && transient(&error) => {
                tokio::time::sleep(Duration::from_secs(1 << attempt)).await;
            }
            Err(error) => bail!("{}", network_failure(&error)),
        }
    }
    bail!("Official GitHub update check failed after bounded retries")
}

fn transient(error: &reqwest::Error) -> bool {
    !error.is_redirect() && (error.is_connect() || error.is_timeout() || error.is_body())
}

fn network_failure(error: &reqwest::Error) -> &'static str {
    if error.is_redirect() {
        "Official GitHub release redirect was rejected"
    } else if error.is_timeout() {
        "Official GitHub HTTPS request timed out; retry when your network is available"
    } else if error.is_connect() {
        "Could not establish HTTPS connection to official GitHub; check DNS, proxy and network"
    } else if error.is_body() {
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
