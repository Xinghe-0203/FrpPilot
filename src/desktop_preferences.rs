//! Deliberately non-secret preferences for the Electron experiment, whose
//! ephemeral loopback origin cannot retain browser-local preferences.
use crate::{ApiError, ApiResult, App, app_updates::UpdateMode, guard, owned_task, store};
use axum::{Json, extract::State, http::{HeaderMap, StatusCode}};
use serde::{Deserialize, Serialize};
use std::{fs, io::Read, path::Path};

const MAX_BYTES: usize = 512;
const FILE: &str = "desktop-ui-preferences.json";
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Theme { #[default] System, Light, Dark }
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Effects { #[default] Auto, Reduced, Full }
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Preferences { theme: Theme, effects: Effects, metrics_interval_ms: u32 }
impl Default for Preferences {
    fn default() -> Self { Self {theme: Theme::System, effects: Effects::Auto, metrics_interval_ms: 10000} }
}
impl Preferences {
    fn validate(self) -> anyhow::Result<Self> {
        anyhow::ensure!([5000, 10000, 30000, 60000].contains(&self.metrics_interval_ms), "Unsupported metrics interval");
        Ok(self)
    }
}
fn read(root: &Path) -> anyhow::Result<Preferences> {
    let file = root.join(FILE);
    match fs::symlink_metadata(&file) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Preferences::default()),
        Err(e) => return Err(e.into()),
        Ok(meta) => anyhow::ensure!(meta.len() <= MAX_BYTES as u64, "Oversized preferences"),
    }
    store::check_private_file(&file)?;
    let mut bytes = Vec::with_capacity(MAX_BYTES);
    fs::File::open(file)?.take((MAX_BYTES + 1) as u64).read_to_end(&mut bytes)?;
    anyhow::ensure!(bytes.len() <= MAX_BYTES, "Oversized preferences");
    serde_json::from_slice::<Preferences>(&bytes)?.validate()
}
fn save(root: &Path, value: Preferences) -> anyhow::Result<()> {
    let value = value.validate()?;
    // Fixed private file; existing symlinks/wrong ACLs are rejected by the
    // store's established atomic write primitive.
    store::write_private_atomic(&root.join(FILE), &serde_json::to_vec(&value)?)
}
fn desktop_guard(a: &App, h: &HeaderMap, mutating: bool) -> ApiResult<()> {
    guard(a, h, mutating)?;
    if !a.desktop_ui_preferences || a.update_mode != UpdateMode::Desktop {
        return Err(ApiError(StatusCode::NOT_FOUND, "Desktop preferences are not enabled in this service mode".into()));
    }
    Ok(())
}
fn failure() -> ApiError {
    ApiError(StatusCode::INTERNAL_SERVER_ERROR, "Unable to access private desktop preferences".into())
}
pub async fn get(State(a): State<App>, h: HeaderMap) -> ApiResult<Json<Preferences>> {
    desktop_guard(&a, &h, false)?;
    // Serialize against the writer so a re-read cannot see a half-committed
    // or obsolete snapshot after a dispatched preference update.
    let _gate = a.mutation.read().await;
    desktop_guard(&a, &h, false)?;
    let root = a.root.clone();
    let value = tokio::task::spawn_blocking(move || read(&root)).await.map_err(|_| failure())?.map_err(|_| failure())?;
    desktop_guard(&a, &h, false)?;
    Ok(Json(value))
}
pub async fn put(State(a): State<App>, h: HeaderMap, Json(value): Json<Preferences>) -> ApiResult<Json<Preferences>> {
    desktop_guard(&a, &h, true)?;
    value.validate().map_err(|_| ApiError(StatusCode::BAD_REQUEST, "Unsupported desktop preferences".into()))?;
    owned_task(async move {
        let _gate = a.mutation.write().await;
        // A lock/logout can revoke this session while the write waits in the queue.
        // Recheck after taking the gate, immediately before dispatching the file write.
        desktop_guard(&a, &h, true)?;
        let root = a.root.clone();
        tokio::task::spawn_blocking(move || save(&root, value)).await.map_err(|_| failure())?.map_err(|_| failure())?;
        Ok(Json(value))
    }).await
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounded_typed_storage_and_recovery() {
        let dir=tempfile::tempdir().unwrap(); let root=dir.path().join("prefs");
        store::private_dir(&root).unwrap();
        assert_eq!(read(&root).unwrap(),Preferences::default());
        let expected=Preferences{theme:Theme::Dark,effects:Effects::Reduced,metrics_interval_ms:30000};
        save(&root,expected).unwrap(); assert_eq!(read(&root).unwrap(),expected);
        assert!(save(&root,Preferences {metrics_interval_ms:1,..expected}).is_err()); assert_eq!(read(&root).unwrap(),expected);
        assert!(serde_json::from_str::<Preferences>(r#"{"theme":"dark","effects":"reduced","metrics_interval_ms":30000,"token":"NOT_ALLOWED"}"#).is_err());
        store::write_private_atomic(&root.join(FILE), &[b'x';MAX_BYTES+1]).unwrap(); assert!(read(&root).is_err());
        save(&root,expected).unwrap(); assert_eq!(read(&root).unwrap(),expected);
    }
    #[cfg(unix)]
    #[test]
    fn refuses_symlink_file() {
        let dir=tempfile::tempdir().unwrap();let root=dir.path().join("prefs");store::private_dir(&root).unwrap();
        let target=dir.path().join("unrelated");fs::write(&target,b"preserve").unwrap();
        std::os::unix::fs::symlink(&target,root.join(FILE)).unwrap();
        assert!(read(&root).is_err());assert!(save(&root,Preferences::default()).is_err());assert_eq!(fs::read(target).unwrap(),b"preserve");
    }
}
