//! Portable profile-only backups: no sessions, password database, runtime state,
//! downloaded executables, or private admin listeners. Never overwrite existing
//! profiles; every imported profile receives a new UUID and starts disabled.
use crate::{
    config,
    store::{Profile, ProfileInput, Store},
};
use anyhow::{Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use toml::{Value, map::Map};

pub const MAX_BACKUP_BYTES: usize = 16 * 1024 * 1024;
const MAX_PROFILES: usize = 128;
const SCHEMA: u32 = 1;

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Backup {
    pub schema_version: u32,
    pub redacted: bool,
    pub profiles: Vec<ProfileInput>,
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DuplicatePolicy {
    Reject,
    Rename,
    Skip,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImportRequest {
    pub backup: Backup,
    pub dry_run: bool,
    pub duplicates: DuplicatePolicy,
    // Older API clients can still perform a single direct import.
    pub preview_revision: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct Imported {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub name: String,
}

#[derive(Debug, Serialize)]
pub struct Skipped {
    pub name: String,
    pub reason: &'static str,
}

#[derive(Debug, Serialize)]
pub struct ImportResult {
    pub dry_run: bool,
    pub preview_revision: String,
    pub imported: Vec<Imported>,
    pub skipped: Vec<Skipped>,
    pub warnings: Vec<&'static str>,
}

fn input(p: Profile) -> ProfileInput {
    ProfileInput {
        name: p.name,
        enabled: p.enabled,
        auto_start: p.auto_start,
        version: p.version,
        config_toml: p.config_toml,
    }
}

fn enforce_size(backup: &Backup) -> Result<()> {
    if backup.schema_version != SCHEMA {
        bail!("Unsupported backup schema version");
    }
    if backup.profiles.len() > MAX_PROFILES {
        bail!("Backup contains too many profiles");
    }
    if serde_json::to_vec(backup)
        .map_err(|_| anyhow!("Unable to serialize backup"))?
        .len()
        > MAX_BACKUP_BYTES
    {
        bail!("Backup exceeds 16 MiB");
    }
    Ok(())
}

/// Redacted exports are intentionally lossy reusable templates, rather than a
/// denylist-based promise that arbitrary user-defined strings contain no secrets.
/// Do not keep names, hostnames, credentials, private URLs, metadata or comments.
/// Preserve only allowlisted numeric settings, booleans, and literal known enums.
fn redact_template(p: &mut ProfileInput, index: usize) -> Result<()> {
    let original = config::validate(&p.config_toml)?;
    let mut root = Map::new();
    root.insert("serverAddr".into(), Value::String("example.invalid".into()));
    if let Some(port) = original.get("serverPort").and_then(Value::as_integer) {
        root.insert("serverPort".into(), Value::Integer(port));
    }
    let mut transport = Map::new();
    if let Some(protocol) = original
        .get("transport")
        .and_then(|v| v.get("protocol"))
        .and_then(Value::as_str)
    {
        if ["tcp", "kcp", "quic", "websocket", "wss"].contains(&protocol) {
            transport.insert("protocol".into(), Value::String(protocol.into()));
        }
    }
    let mut tls = Map::new();
    if let Some(original_tls) = original.get("transport").and_then(|v| v.get("tls")) {
        for key in ["enable", "useSystemCa"] {
            if let Some(value) = original_tls.get(key).and_then(Value::as_bool) {
                tls.insert(key.into(), Value::Boolean(value));
            }
        }
    }
    if !tls.is_empty() {
        transport.insert("tls".into(), Value::Table(tls));
    }
    if !transport.is_empty() {
        root.insert("transport".into(), Value::Table(transport));
    }

    for (entries_key, prefix) in [("proxies", "proxy"), ("visitors", "visitor")] {
        if let Some(entries) = original.get(entries_key).and_then(Value::as_array) {
            let mut clean = Vec::with_capacity(entries.len());
            for (n, entry) in entries.iter().enumerate() {
                let mut t = Map::new();
                t.insert("name".into(), Value::String(format!("{prefix}-{}", n + 1)));
                let kind = entry
                    .get("type")
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow!("Invalid backup template type"))?;
                // The original was validated, so these are known FRP enums.
                t.insert("type".into(), Value::String(kind.into()));
                if entries_key == "proxies" {
                    t.insert("localIP".into(), Value::String("127.0.0.1".into()));
                    for key in ["localPort", "remotePort"] {
                        if let Some(port) = entry.get(key).and_then(Value::as_integer) {
                            t.insert(key.into(), Value::Integer(port));
                        }
                    }
                    if matches!(kind, "http" | "https" | "tcpmux") {
                        t.insert(
                            "customDomains".into(),
                            Value::Array(vec![Value::String("service.example.invalid".into())]),
                        );
                    }
                    if matches!(kind, "stcp" | "sudp" | "xtcp") {
                        t.insert("secretKey".into(), Value::String("".into()));
                    }
                } else {
                    t.insert("bindAddr".into(), Value::String("127.0.0.1".into()));
                    t.insert(
                        "serverName".into(),
                        Value::String("proxy-replace-me".into()),
                    );
                    t.insert("secretKey".into(), Value::String("".into()));
                    if let Some(port) = entry.get("bindPort").and_then(Value::as_integer) {
                        t.insert("bindPort".into(), Value::Integer(port));
                    }
                }
                let mut tr = Map::new();
                if let Some(original_tr) = entry.get("transport") {
                    for key in ["useEncryption", "useCompression"] {
                        if let Some(value) = original_tr.get(key).and_then(Value::as_bool) {
                            tr.insert(key.into(), Value::Boolean(value));
                        }
                    }
                }
                if !tr.is_empty() {
                    t.insert("transport".into(), Value::Table(tr));
                }
                clean.push(Value::Table(t));
            }
            root.insert(entries_key.into(), Value::Array(clean));
        }
    }
    p.name = format!("Template {}", index + 1);
    p.enabled = false;
    p.auto_start = false;
    p.config_toml = toml::to_string(&Value::Table(root))
        .map_err(|_| anyhow!("Unable to serialize redacted configuration template"))?;
    p.validate()?;
    Ok(())
}

pub async fn export(store: &Store, redacted: bool) -> Result<Backup> {
    let profiles = store.list().await;
    tokio::task::spawn_blocking(move || -> Result<Backup> {
        let mut profiles: Vec<_> = profiles.into_iter().map(input).collect();
        if redacted {
            for (n, p) in profiles.iter_mut().enumerate() {
                redact_template(p, n)?;
            }
        }
        let backup = Backup {
            schema_version: SCHEMA,
            redacted,
            profiles,
        };
        enforce_size(&backup)?;
        Ok(backup)
    })
    .await
    .map_err(|_| anyhow!("Backup export task failed"))?
}

fn normalized(name: &str) -> String {
    name.trim().to_lowercase()
}
fn rename_unique(name: &str, used: &HashSet<String>) -> String {
    for n in 2.. {
        let suffix = format!(" (import {n})");
        let mut base = name.trim().to_owned();
        while base.len() + suffix.len() > 128 {
            base.pop();
        }
        let candidate = format!("{}{suffix}", base.trim_end());
        if !used.contains(&normalized(&candidate)) {
            return candidate;
        }
    }
    unreachable!("finite input cannot exhaust all names")
}

fn preview(existing: &[Profile], req: ImportRequest) -> Result<(Vec<ProfileInput>, ImportResult)> {
    enforce_size(&req.backup)?;
    // Fail closed before considering skip policy: malformed entries aren't silently
    // ignored simply because their name already exists.
    for p in &req.backup.profiles {
        p.validate()?;
    }
    let mut used: HashSet<_> = existing.iter().map(|p| normalized(&p.name)).collect();
    let mut inputs = Vec::new();
    let mut skipped = Vec::new();
    for mut p in req.backup.profiles {
        p.name = p.name.trim().to_owned();
        if used.contains(&normalized(&p.name)) {
            match req.duplicates {
                DuplicatePolicy::Reject => bail!("Duplicate profile name: {}", p.name),
                DuplicatePolicy::Rename => p.name = rename_unique(&p.name, &used),
                DuplicatePolicy::Skip => {
                    skipped.push(Skipped {
                        name: p.name,
                        reason: "duplicate_name",
                    });
                    continue;
                }
            }
        }
        // A backup may preserve desired state for reference, never executable intent.
        p.enabled = false;
        p.auto_start = false;
        p.validate()?;
        used.insert(normalized(&p.name));
        inputs.push(p);
    }
    if existing.len() + inputs.len() > MAX_PROFILES {
        bail!("Import would exceed profile limit");
    }
    // Simulate the exact stored JSON shape (UUIDs always 36 ASCII bytes) so the
    // dry run also checks the same byte limit as the store transaction.
    let mut combined = existing.to_vec();
    for p in &inputs {
        combined.push(Profile {
            id: "00000000-0000-0000-0000-000000000000".into(),
            name: p.name.clone(),
            enabled: false,
            auto_start: false,
            version: p.version.clone(),
            config_toml: p.config_toml.clone(),
        });
    }
    if serde_json::to_vec(&combined)
        .map_err(|_| anyhow!("Unable to size imported profiles"))?
        .len()
        > MAX_BACKUP_BYTES
    {
        bail!("Import would exceed profile storage limit");
    }
    let mut warnings = vec![
        "Imported profiles have new IDs and are disabled; review configuration and install matching versions before enabling.",
    ];
    if req.backup.redacted {
        warnings.push("Redacted backup is a template only; original endpoint, names and credentials cannot be recovered.");
    }
    // Bind confirmation to exactly the effective profiles and skips shown in
    // the preview. A concurrently created name can change rename/skip results.
    let mut digest = Sha256::new();
    serde_json::to_writer(&mut digest, &(&inputs, &skipped, req.backup.redacted))
        .map_err(|_| anyhow!("Unable to fingerprint import preview"))?;
    let preview_revision = hex::encode(digest.finalize());
    if req
        .preview_revision
        .as_ref()
        .is_some_and(|expected| expected != &preview_revision)
    {
        bail!("备份内容或重复名称处理结果已变化，请重新预演。未写入任何配置。");
    }
    let imported = inputs
        .iter()
        .map(|p| Imported {
            id: None,
            name: p.name.clone(),
        })
        .collect();
    Ok((
        inputs,
        ImportResult {
            dry_run: req.dry_run,
            preview_revision,
            imported,
            skipped,
            warnings,
        },
    ))
}

/// Caller holds the application mutation lock across this call. The Store batch
/// performs a single atomic durable replacement; no sequential partial import.
pub async fn import(store: &Store, req: ImportRequest) -> Result<ImportResult> {
    let existing = store.list().await;
    let (inputs, mut result) = tokio::task::spawn_blocking(move || preview(&existing, req))
        .await
        .map_err(|_| anyhow!("Backup validation task failed"))??;
    if !result.dry_run && !inputs.is_empty() {
        let profiles = store.create_batch(inputs).await?;
        result.imported = profiles
            .into_iter()
            .map(|p| Imported {
                id: Some(p.id),
                name: p.name,
            })
            .collect();
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn profile(name: &str) -> ProfileInput {
        ProfileInput {
            name: name.into(),
            enabled: true,
            auto_start: true,
            version: "0.72.1".into(),
            config_toml: r#"
serverAddr = "private.example.com"
serverPort = 7000
auth.token = "my-very-private-token"
metadatas.custom = "unknown-private-value"
transport.protocol = "tcp"
transport.tls.enable = true
transport.proxyURL = "http://private-user:private-password@localhost:8080"
[[proxies]]
name = "private-service"
type = "tcp"
localPort = 8081
remotePort = 9000
transport.useEncryption = true
transport.useCompression = true
"#
            .into(),
        }
    }
    fn request(backup: Backup, dry_run: bool, duplicates: DuplicatePolicy) -> ImportRequest {
        ImportRequest {
            backup,
            dry_run,
            duplicates,
            preview_revision: None,
        }
    }
    #[tokio::test]
    async fn changed_import_plan_requires_new_confirmation() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Store::open(tmp.path().join("store")).unwrap();
        let full = Backup {
            schema_version: 1,
            redacted: false,
            profiles: vec![profile("office")],
        };
        let preview = import(&store, request(full.clone(), true, DuplicatePolicy::Rename))
            .await
            .unwrap();
        let mut edit = full.clone();
        edit.profiles[0].version = "0.72.0".into();
        let confirm = |backup, policy| ImportRequest {
            preview_revision: Some(preview.preview_revision.clone()),
            ..request(backup, false, policy)
        };
        assert!(
            import(&store, confirm(edit, DuplicatePolicy::Rename))
                .await
                .is_err()
        );
        assert!(store.list().await.is_empty());
        import(&store, confirm(full.clone(), DuplicatePolicy::Rename))
            .await
            .unwrap();
        for policy in [DuplicatePolicy::Rename, DuplicatePolicy::Skip] {
            let err = import(&store, confirm(full.clone(), policy))
                .await
                .unwrap_err();
            assert!(err.to_string().contains("重新预演"));
        }
        assert_eq!(store.list().await.len(), 1);
    }
    #[tokio::test]
    async fn export_and_safe_roundtrip() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Store::open(tmp.path().join("store")).unwrap();
        let original = store.create(profile("Private Profile")).await.unwrap();
        let full = export(&store, false).await.unwrap();
        assert!(
            serde_json::to_string(&full)
                .unwrap()
                .contains("my-very-private-token")
        );
        let redacted = export(&store, true).await.unwrap();
        let raw = serde_json::to_string(&redacted).unwrap();
        for secret in [
            "my-very-private-token",
            "private.example.com",
            "private-password",
            "private-service",
            "private-user",
            "Private Profile",
            "unknown-private-value",
        ] {
            assert!(!raw.contains(secret));
        }
        assert!(raw.contains("example.invalid"));
        assert_eq!(redacted.profiles[0].version, "0.72.1");
        assert!(!redacted.profiles[0].enabled);
        assert!(
            redacted.profiles[0]
                .config_toml
                .contains("useCompression = true")
        );
        let preview_result = import(&store, request(full.clone(), true, DuplicatePolicy::Rename))
            .await
            .unwrap();
        assert!(preview_result.imported[0].id.is_none());
        assert_eq!(
            preview_result.imported[0].name,
            "Private Profile (import 2)"
        );
        assert_eq!(store.list().await.len(), 1);
        let applied = import(&store, request(full, false, DuplicatePolicy::Rename))
            .await
            .unwrap();
        let imported = store
            .get(applied.imported[0].id.as_ref().unwrap())
            .await
            .unwrap();
        assert_ne!(imported.id, original.id);
        assert!(!imported.enabled && !imported.auto_start);
        assert_eq!(imported.config_toml, original.config_toml);
        assert_eq!(
            Store::open(tmp.path().join("store"))
                .unwrap()
                .list()
                .await
                .len(),
            2
        );
    }
    #[tokio::test]
    async fn duplicate_skip_and_invalid_import_are_atomic() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Store::open(tmp.path().join("store")).unwrap();
        store.create(profile("one")).await.unwrap();
        let backup = Backup {
            schema_version: 1,
            redacted: false,
            profiles: vec![profile("two"), profile("ONE")],
        };
        assert!(
            import(
                &store,
                request(backup.clone(), false, DuplicatePolicy::Reject)
            )
            .await
            .is_err()
        );
        assert_eq!(store.list().await.len(), 1);
        let skip = import(&store, request(backup, false, DuplicatePolicy::Skip))
            .await
            .unwrap();
        assert_eq!(skip.skipped.len(), 1);
        assert_eq!(skip.imported.len(), 1);
        assert_eq!(store.list().await.len(), 2);
        let mut invalid = profile("bad");
        invalid.config_toml = "invalid = ]".into();
        let backup = Backup {
            schema_version: 1,
            redacted: false,
            profiles: vec![profile("three"), invalid],
        };
        assert!(
            import(&store, request(backup, false, DuplicatePolicy::Rename))
                .await
                .is_err()
        );
        assert_eq!(store.list().await.len(), 2);
        let unknown = Backup {
            schema_version: 2,
            redacted: false,
            profiles: vec![],
        };
        assert!(
            import(&store, request(unknown, true, DuplicatePolicy::Reject))
                .await
                .is_err()
        );
    }
    #[test]
    fn oversized_profile_set_and_internal_duplicates_detected_in_preview() {
        let profiles = (0..MAX_PROFILES)
            .map(|i| profile(&format!("profile {i}")))
            .collect::<Vec<_>>();
        let backup = Backup {
            schema_version: 1,
            redacted: false,
            profiles,
        };
        let existing = vec![Profile {
            id: "00000000-0000-0000-0000-000000000000".into(),
            name: "existing".into(),
            enabled: false,
            auto_start: false,
            version: "latest".into(),
            config_toml: "serverAddr='example.invalid'".into(),
        }];
        assert!(preview(&existing, request(backup, true, DuplicatePolicy::Rename)).is_err());
        let duplicate = Backup {
            schema_version: 1,
            redacted: false,
            profiles: vec![profile("Duplicate"), profile("duplicate")],
        };
        assert!(
            preview(
                &[],
                request(duplicate.clone(), true, DuplicatePolicy::Reject)
            )
            .is_err()
        );
        let (_, renamed) = preview(&[], request(duplicate, true, DuplicatePolicy::Rename)).unwrap();
        assert_eq!(renamed.imported[1].name, "duplicate (import 2)");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn storage_commit_failure_keeps_original_in_memory_and_does_not_overwrite_symlink() {
        use std::{fs, os::unix::fs::symlink};
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("store");
        let store = Store::open(path.clone()).unwrap();
        store.create(profile("original")).await.unwrap();
        let db = path.join("profiles.json");
        let original_data = fs::read(&db).unwrap();
        fs::remove_file(&db).unwrap();
        let sentinel = tmp.path().join("sentinel");
        fs::write(&sentinel, b"do not change").unwrap();
        symlink(&sentinel, &db).unwrap();
        let backup = Backup {
            schema_version: 1,
            redacted: false,
            profiles: vec![profile("one"), profile("two")],
        };
        assert!(
            import(&store, request(backup, false, DuplicatePolicy::Reject))
                .await
                .is_err()
        );
        assert_eq!(store.list().await.len(), 1);
        assert_eq!(fs::read(&sentinel).unwrap(), b"do not change");
        fs::remove_file(&db).unwrap();
        crate::store::write_private_atomic(&db, &original_data).unwrap();
        assert_eq!(Store::open(path).unwrap().list().await.len(), 1);
    }

    #[test]
    fn dedup_long_unicode_names_and_strict_schema() {
        let name = "测".repeat(42);
        let candidate = rename_unique(&name, &HashSet::from([normalized(&name)]));
        assert!(candidate.len() <= 128);
        assert!(candidate.ends_with(" (import 2)"));
        assert!(
            serde_json::from_str::<Backup>(
                r#"{"schema_version":1,"redacted":false,"profiles":[],"session":"not accepted"}"#
            )
            .is_err()
        );
    }
}
