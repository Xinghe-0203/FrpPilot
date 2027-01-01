//! Small, durable private profile store. Writes are transactional and never expose
//! partially serialized configurations. A profile's UUID is manager-owned.
use crate::config;
use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
use uuid::Uuid;

const MAX_PROFILES: usize = 128;
const MAX_DB_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Clone, Deserialize, Serialize)]
pub struct Profile {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub auto_start: bool,
    pub version: String,
    pub config_toml: String,
}
/// Lightweight, credential-free listing for frequent dashboard polls.
/// The runtime-only retry policy is cached when the stored config changes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ProfileSummary {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub auto_start: bool,
    pub version: String,
    pub server_addr: Option<String>,
    pub server_port: u16,
    pub protocol: String,
    pub proxy_count: usize,
    pub proxy_types: Vec<String>,
    pub auth_method: String,
    pub revision: String,
    #[serde(skip_serializing)]
    config_hash: [u8; 32],
    #[serde(skip_serializing)]
    pub login_fail_exit: bool,
}
impl ProfileSummary {
    fn from_profile(profile: &Profile, previous: Option<&ProfileSummary>) -> Result<Self> {
        let mut meta = if let Some(previous) = previous {
            previous.clone()
        } else {
            let config = config::validate(&profile.config_toml)?;
            let address = config
                .get("serverAddr")
                .and_then(toml::Value::as_str)
                .filter(|s| {
                    // Never echo malformed URL credentials or arbitrary raw
                    // serverAddr text into the lightweight summary. IPv6 is
                    // allowed only after an actual IP parse.
                    s.trim_matches(['[', ']'])
                        .parse::<std::net::IpAddr>()
                        .is_ok()
                        || s.bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
                })
                .map(str::to_owned);
            let protocol = config
                .get("transport")
                .and_then(|v| v.get("protocol"))
                .and_then(toml::Value::as_str)
                .unwrap_or("tcp");
            let auth = config
                .get("auth")
                .and_then(|v| v.get("method"))
                .and_then(toml::Value::as_str)
                .unwrap_or("token");
            let proxies = config.get("proxies").and_then(toml::Value::as_array);
            let mut proxy_types: Vec<_> = proxies
                .into_iter()
                .flatten()
                .filter_map(|p| p.get("type").and_then(toml::Value::as_str))
                .filter(|t| {
                    [
                        "tcp", "udp", "http", "https", "tcpmux", "stcp", "sudp", "xtcp",
                    ]
                    .contains(t)
                })
                .map(str::to_owned)
                .collect();
            proxy_types.sort();
            proxy_types.dedup();
            Self {
                id: String::new(),
                name: String::new(),
                enabled: false,
                auto_start: false,
                version: String::new(),
                server_addr: address,
                server_port: config
                    .get("serverPort")
                    .and_then(toml::Value::as_integer)
                    .unwrap_or(7000) as u16,
                protocol: if ["tcp", "kcp", "quic", "websocket", "wss"].contains(&protocol) {
                    protocol.into()
                } else {
                    "unknown".into()
                },
                auth_method: if ["token", "oidc"].contains(&auth) {
                    auth.into()
                } else {
                    "unknown".into()
                },
                proxy_count: proxies.map_or(0, Vec::len),
                proxy_types,
                revision: String::new(),
                config_hash: Sha256::digest(profile.config_toml.as_bytes()).into(),
                login_fail_exit: config
                    .get("loginFailExit")
                    .and_then(toml::Value::as_bool)
                    .unwrap_or(true),
            }
        };
        meta.id = profile.id.clone();
        meta.name = profile.name.clone();
        meta.enabled = profile.enabled;
        meta.auto_start = profile.auto_start;
        meta.version = profile.version.clone();
        meta.revision = profile.revision_with_hash(&meta.config_hash);
        Ok(meta)
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ProfileInput {
    pub name: String,
    pub enabled: bool,
    pub auto_start: bool,
    pub version: String,
    pub config_toml: String,
}

impl Profile {
    /// Content-bound optimistic concurrency token, stable across reloads and
    /// independent of runtime state. Stored TOML bytes include comments/order.
    pub fn revision(&self) -> String {
        let digest: [u8; 32] = Sha256::digest(self.config_toml.as_bytes()).into();
        self.revision_with_hash(&digest)
    }
    fn revision_with_hash(&self, config_hash: &[u8; 32]) -> String {
        let mut digest = Sha256::new();
        digest.update(b"frp-pilot-profile-revision-v1");
        for value in [&self.id, &self.name, &self.version] {
            digest.update((value.len() as u64).to_be_bytes());
            digest.update(value.as_bytes());
        }
        digest.update([u8::from(self.enabled), u8::from(self.auto_start)]);
        digest.update(config_hash);
        hex::encode(digest.finalize())
    }
    pub(crate) fn input(&self) -> ProfileInput {
        ProfileInput {
            name: self.name.clone(),
            enabled: self.enabled,
            auto_start: self.auto_start,
            version: self.version.clone(),
            config_toml: self.config_toml.clone(),
        }
    }
}
impl ProfileInput {
    pub fn validate(&self) -> Result<()> {
        if self.name.trim().is_empty()
            || self.name.len() > 128
            || self.name.chars().any(char::is_control)
        {
            bail!("profile name must be 1–128 characters without control characters");
        }
        if self.version != "latest" {
            let parts: Vec<&str> = self.version.split('.').collect();
            if parts.len() != 3
                || parts.iter().any(|p| {
                    p.is_empty()
                        || p.len() > 6
                        || !p.bytes().all(|b| b.is_ascii_digit())
                        || (p.len() > 1 && p.starts_with('0'))
                })
            {
                bail!("FRP version must be latest or a stable numeric version such as 0.72.1");
            }
        }
        if self.auto_start && !self.enabled {
            bail!("disabled profile cannot start automatically");
        }
        config::validate(&self.config_toml)?;
        Ok(())
    }
    fn into_profile(self, id: String) -> Profile {
        Profile {
            id,
            name: self.name.trim().into(),
            enabled: self.enabled,
            auto_start: self.auto_start,
            version: self.version,
            config_toml: self.config_toml,
        }
    }
}

pub fn validate_id(id: &str) -> Result<()> {
    if Uuid::parse_str(id)
        .map(|u| u.to_string() == id)
        .unwrap_or(false)
    {
        Ok(())
    } else {
        bail!("invalid profile ID")
    }
}

/// Prepare a manager-owned directory. Existing insecure directories are rejected,
/// never chmodded or ACL-rewritten. New directories are private at creation.
/// The caller must supply an app-owned root under a trusted parent.
pub fn private_dir(path: &Path) -> Result<()> {
    #[cfg(not(windows))]
    {
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder
            .create(path)
            .context("create private data directory")?;
    }
    #[cfg(windows)]
    win_privacy::create_private_dir(path)?;
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_dir() || meta.file_type().is_symlink() {
        bail!("data path is not a regular directory");
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            bail!("managed directory must not be a Windows reparse point");
        }
        win_privacy::check_path(path, true)?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o077 != 0 {
            bail!(
                "managed directory must be owned by the current service user and mode 0700; will not chmod existing directories"
            );
        }
    }
    Ok(())
}
pub fn check_regular(path: &Path) -> Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_file() || meta.file_type().is_symlink() {
        bail!("not a regular managed file");
    }
    #[cfg(windows)]
    {
        use std::os::windows::{fs::MetadataExt, io::AsRawHandle};
        use windows_sys::Win32::Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_REPARSE_POINT, GetFileInformationByHandle,
        };
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            bail!("managed file must not be a Windows reparse point");
        }
        let file = fs::File::open(path)?;
        let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        if unsafe { GetFileInformationByHandle(file.as_raw_handle() as _, &mut info) } == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        if info.nNumberOfLinks != 1 {
            bail!("hardlinked managed file is not permitted");
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.nlink() != 1 {
            bail!("hardlinked managed file is not permitted");
        }
    }
    Ok(())
}
pub fn check_private_file(path: &Path) -> Result<()> {
    check_regular(path)?;
    #[cfg(windows)]
    win_privacy::check_path(path, false)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = fs::symlink_metadata(path)?;
        if meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o077 != 0 {
            bail!("managed file must be owned by service user and mode 0600");
        }
    }
    Ok(())
}
/// The optional scheduled desktop daemon must remain in the same ordinary
/// account as the interactive desktop, even if Task Scheduler ignores LUA.
#[cfg(windows)]
pub fn desktop_background_preflight(
    restricted_child: bool,
) -> Result<Option<i32>, (i32, &'static str)> {
    win_privacy::boot::preflight(restricted_child)
}
#[cfg(windows)]
pub fn windows_profile_directory() -> Result<PathBuf> {
    win_privacy::profile_directory()
}
#[cfg(windows)]
pub fn verify_desktop_background_owner(root: &Path) -> Result<()> {
    private_dir(root)?;
    win_privacy::check_current_owner(root, true)
}
#[cfg(windows)]
pub fn verify_desktop_descriptor_owner(path: &Path) -> Result<()> {
    check_private_file(path)?;
    win_privacy::check_current_owner(path, false)
}

pub fn write_private_atomic(path: &Path, content: &[u8]) -> Result<()> {
    let parent = path.parent().ok_or_else(|| anyhow!("file has no parent"))?;
    private_dir(parent)?;
    match fs::symlink_metadata(path) {
        Ok(_) => check_private_file(path)?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        temp.as_file()
            .set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    #[cfg(windows)]
    win_privacy::secure_new_file(temp.path())?;
    temp.write_all(content)?;
    temp.as_file().sync_all()?;
    temp.persist(path).map_err(|e| e.error)?;
    // The atomic replacement is already committed. On filesystems implementing
    // directory fsync, also flush the directory entry. A post-commit failure must
    // not cause the in-memory state to diverge from the replacement on disk.
    #[cfg(unix)]
    {
        let _ = fs::File::open(parent).and_then(|d| d.sync_all());
    }
    Ok(())
}

/// Windows private storage check; no shell commands or interactive elevation.
/// Administrators and SYSTEM are inherently privileged on Windows and remain
/// allowed alongside the current process token's user SID.
#[cfg(windows)]
mod win_privacy {
    pub(super) mod boot;
    use super::*;
    use std::{
        ffi::c_void,
        os::windows::ffi::OsStrExt,
        ptr::{null, null_mut},
    };
    use windows_sys::Win32::{
        Foundation::{
            CloseHandle, ERROR_ALREADY_EXISTS, ERROR_FILE_EXISTS, ERROR_INSUFFICIENT_BUFFER,
            HANDLE, INVALID_HANDLE_VALUE, LocalFree,
        },
        Security::{
            ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, ACL_SIZE_INFORMATION, AclSizeInformation,
            Authorization::{
                ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
                GetSecurityInfo, SDDL_REVISION_1, SE_FILE_OBJECT, SetSecurityInfo,
            },
            DACL_SECURITY_INFORMATION, EqualSid, GetAce, GetAclInformation,
            GetSecurityDescriptorDacl, GetTokenInformation, INHERIT_ONLY_ACE, IsValidAcl,
            IsValidSid, IsWellKnownSid, OWNER_SECURITY_INFORMATION,
            PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES,
            TOKEN_QUERY, TOKEN_USER, TokenUser, WinBuiltinAdministratorsSid, WinCreatorOwnerSid,
            WinLocalSystemSid,
        },
        Storage::FileSystem::{
            CreateDirectoryW, CreateFileW, FILE_FLAG_BACKUP_SEMANTICS,
            FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
            OPEN_EXISTING, READ_CONTROL, WRITE_DAC,
        },
        System::Threading::{GetCurrentProcess, OpenProcessToken},
    };
    struct Handle(HANDLE);
    impl Drop for Handle {
        fn drop(&mut self) {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
    struct LocalAllocation(*mut c_void);
    impl Drop for LocalAllocation {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    LocalFree(self.0);
                }
            }
        }
    }
    fn last_error() -> anyhow::Error {
        std::io::Error::last_os_error().into()
    }
    fn wide(path: &Path) -> Vec<u16> {
        path.as_os_str().encode_wide().chain([0]).collect()
    }
    fn wide_str(s: &str) -> Vec<u16> {
        s.encode_utf16().chain([0]).collect()
    }
    fn win_result(rc: u32) -> Result<()> {
        if rc == 0 {
            Ok(())
        } else {
            Err(std::io::Error::from_raw_os_error(rc as i32).into())
        }
    }
    struct CurrentSid {
        buf: Vec<usize>,
    }
    fn process_token(access: u32) -> Result<Handle> {
        let mut raw = null_mut();
        if unsafe { OpenProcessToken(GetCurrentProcess(), access, &mut raw) } == 0 {
            return Err(last_error());
        }
        Ok(Handle(raw))
    }
    // Read the current token's profile without loading Explorer's known-folder
    // APIs in a non-interactive worker. Do not trust USERPROFILE for this guard.
    pub(super) fn profile_directory() -> Result<PathBuf> {
        use std::{ffi::OsString, os::windows::ffi::OsStringExt};
        use windows_sys::Win32::UI::Shell::GetUserProfileDirectoryW;
        let token = process_token(TOKEN_QUERY)?;
        let mut buf = vec![0u16; 32768];
        let mut size = buf.len() as u32;
        if unsafe { GetUserProfileDirectoryW(token.0, buf.as_mut_ptr(), &mut size) } == 0 {
            return Err(last_error());
        }
        let end = buf
            .iter()
            .position(|&v| v == 0)
            .context("unterminated Windows profile path")?;
        let path = PathBuf::from(OsString::from_wide(&buf[..end]));
        if !path.is_absolute() {
            bail!("invalid Windows profile directory");
        }
        Ok(path)
    }
    impl CurrentSid {
        fn new() -> Result<Self> {
            Self::from_token(&process_token(TOKEN_QUERY)?)
        }
        fn from_token(token: &Handle) -> Result<Self> {
            let mut required = 0u32;
            if unsafe { GetTokenInformation(token.0, TokenUser, null_mut(), 0, &mut required) } != 0
                || std::io::Error::last_os_error().raw_os_error()
                    != Some(ERROR_INSUFFICIENT_BUFFER as i32)
                || required < std::mem::size_of::<TOKEN_USER>() as u32
                || required > 64 * 1024
            {
                bail!("unable to retrieve current Windows user SID");
            }
            let mut buf = vec![0usize; (required as usize).div_ceil(std::mem::size_of::<usize>())];
            if unsafe {
                GetTokenInformation(
                    token.0,
                    TokenUser,
                    buf.as_mut_ptr().cast(),
                    required,
                    &mut required,
                )
            } == 0
            {
                return Err(last_error());
            }
            let current = Self { buf };
            if unsafe { IsValidSid(current.sid()) } == 0 {
                bail!("invalid current Windows user SID");
            }
            Ok(current)
        }
        fn sid(&self) -> PSID {
            unsafe { (*(self.buf.as_ptr() as *const TOKEN_USER)).User.Sid }
        }
        fn string(&self) -> Result<String> {
            let mut raw = null_mut();
            if unsafe { ConvertSidToStringSidW(self.sid(), &mut raw) } == 0 {
                return Err(last_error());
            }
            let _allocation = LocalAllocation(raw.cast());
            // SID text is a short Windows-generated, NUL-terminated identifier.
            let mut n = 0;
            while n < 256 && unsafe { *raw.add(n) } != 0 {
                n += 1;
            }
            if n == 256 {
                bail!("invalid Windows SID text");
            }
            String::from_utf16(unsafe { std::slice::from_raw_parts(raw, n) })
                .context("invalid Windows SID text")
        }
        fn trusted(&self, sid: PSID) -> bool {
            !sid.is_null()
                && unsafe {
                    IsValidSid(sid) != 0
                        && (EqualSid(sid, self.sid()) != 0
                            || IsWellKnownSid(sid, WinLocalSystemSid) != 0
                            || IsWellKnownSid(sid, WinBuiltinAdministratorsSid) != 0)
                }
        }
    }
    fn new_descriptor(sddl: &str) -> Result<LocalAllocation> {
        let mut raw: PSECURITY_DESCRIPTOR = null_mut();
        if unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                wide_str(sddl).as_ptr(),
                SDDL_REVISION_1,
                &mut raw,
                null_mut(),
            )
        } == 0
        {
            return Err(last_error());
        }
        Ok(LocalAllocation(raw))
    }

    fn background_elevation_allowed(elevated: bool, kind: i32) -> bool {
        use windows_sys::Win32::Security::{TokenElevationTypeDefault, TokenElevationTypeLimited};
        !elevated && (kind == TokenElevationTypeDefault || kind == TokenElevationTypeLimited)
    }

    fn background_admin_group_allowed(attributes: u32) -> bool {
        use windows_sys::Win32::System::SystemServices::{
            SE_GROUP_ENABLED, SE_GROUP_USE_FOR_DENY_ONLY,
        };
        attributes & SE_GROUP_USE_FOR_DENY_ONLY as u32 != 0
            && attributes & SE_GROUP_ENABLED as u32 == 0
    }

    #[cfg(test)]
    mod background_token_tests {
        use super::*;
        use windows_sys::Win32::Security::{
            TokenElevationTypeDefault, TokenElevationTypeFull, TokenElevationTypeLimited,
        };
        use windows_sys::Win32::System::SystemServices::{
            SE_GROUP_ENABLED, SE_GROUP_USE_FOR_DENY_ONLY,
        };

        #[test]
        fn accepts_standard_and_filtered_admin_tokens_only() {
            assert!(background_elevation_allowed(
                false,
                TokenElevationTypeDefault
            ));
            assert!(background_elevation_allowed(
                false,
                TokenElevationTypeLimited
            ));
            assert!(!background_elevation_allowed(false, TokenElevationTypeFull));
            assert!(!background_elevation_allowed(
                true,
                TokenElevationTypeDefault
            ));
            assert!(!background_elevation_allowed(
                true,
                TokenElevationTypeLimited
            ));
            assert!(!background_elevation_allowed(false, 0));
            assert!(background_admin_group_allowed(
                SE_GROUP_USE_FOR_DENY_ONLY as u32
            ));
            assert!(!background_admin_group_allowed(SE_GROUP_ENABLED as u32));
            assert!(!background_admin_group_allowed(0));
            assert!(!background_admin_group_allowed(
                (SE_GROUP_ENABLED | SE_GROUP_USE_FOR_DENY_ONLY) as u32
            ));
        }
    }

    #[derive(Debug, Eq, PartialEq)]
    enum TokenRefusal {
        Account,
        Elevated,
        Integrity,
        Query,
    }
    impl From<anyhow::Error> for TokenRefusal {
        fn from(_: anyhow::Error) -> Self {
            Self::Query
        }
    }
    fn elevation_type(token: &Handle) -> Result<i32, TokenRefusal> {
        let mut kind = 0i32;
        let mut returned = 0u32;
        if unsafe {
            GetTokenInformation(
                token.0,
                windows_sys::Win32::Security::TokenElevationType,
                (&mut kind as *mut i32).cast(),
                std::mem::size_of::<i32>() as u32,
                &mut returned,
            )
        } == 0
            || returned != std::mem::size_of::<i32>() as u32
        {
            return Err(TokenRefusal::Query);
        }
        Ok(kind)
    }
    fn verify_background_token(token: &Handle) -> Result<(), TokenRefusal> {
        use windows_sys::Win32::Security::{
            GetSidSubAuthority, GetSidSubAuthorityCount, SID_AND_ATTRIBUTES, TOKEN_ELEVATION,
            TOKEN_GROUPS, TOKEN_MANDATORY_LABEL, TokenElevation, TokenElevationTypeFull,
            TokenGroups, TokenIntegrityLevel, WinAccountAdministratorSid, WinLocalServiceSid,
            WinNetworkServiceSid,
        };
        let current = CurrentSid::from_token(token)?;
        let sid_string = current.string()?;
        if unsafe {
            IsWellKnownSid(current.sid(), WinLocalSystemSid) != 0
                || IsWellKnownSid(current.sid(), WinLocalServiceSid) != 0
                || IsWellKnownSid(current.sid(), WinNetworkServiceSid) != 0
                || IsWellKnownSid(current.sid(), WinAccountAdministratorSid) != 0
        } || !sid_string.strip_prefix("S-1-5-21-").is_some_and(|tail| {
            let components: Vec<_> = tail.split('-').collect();
            components.len() == 4
                && components
                    .iter()
                    .all(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()))
                && !matches!(components[3], "500" | "501" | "503" | "504")
        }) {
            return Err(TokenRefusal::Account);
        }
        let mut elevation: TOKEN_ELEVATION = unsafe { std::mem::zeroed() };
        let mut returned = 0u32;
        if unsafe {
            GetTokenInformation(
                token.0,
                TokenElevation,
                (&mut elevation as *mut TOKEN_ELEVATION).cast(),
                std::mem::size_of::<TOKEN_ELEVATION>() as u32,
                &mut returned,
            )
        } == 0
            || returned != std::mem::size_of::<TOKEN_ELEVATION>() as u32
        {
            return Err(TokenRefusal::Query);
        }
        if elevation.TokenIsElevated != 0 {
            return Err(TokenRefusal::Elevated);
        }
        // A normal administrator desktop runs with UAC's filtered, limited
        // token. Accept that same unelevated identity for background startup;
        // the linked full token is never requested or used.
        // https://learn.microsoft.com/windows/win32/api/winnt/ne-winnt-token_elevation_type
        let kind = elevation_type(token)?;
        if !background_elevation_allowed(elevation.TokenIsElevated != 0, kind) {
            return Err(if kind == TokenElevationTypeFull {
                TokenRefusal::Elevated
            } else {
                TokenRefusal::Query
            });
        }
        // Administrators membership is safe only when Windows marks it
        // deny-only: such a SID cannot grant access or be re-enabled.
        // https://learn.microsoft.com/windows/win32/secauthz/sid-attributes-in-an-access-token
        let mut groups_len = 0u32;
        if unsafe { GetTokenInformation(token.0, TokenGroups, null_mut(), 0, &mut groups_len) } != 0
            || std::io::Error::last_os_error().raw_os_error()
                != Some(ERROR_INSUFFICIENT_BUFFER as i32)
            || groups_len < std::mem::size_of::<TOKEN_GROUPS>() as u32
            || groups_len > 1024 * 1024
        {
            return Err(TokenRefusal::Query);
        }
        let mut groups = vec![0usize; (groups_len as usize).div_ceil(std::mem::size_of::<usize>())];
        if unsafe {
            GetTokenInformation(
                token.0,
                TokenGroups,
                groups.as_mut_ptr().cast(),
                groups_len,
                &mut groups_len,
            )
        } == 0
        {
            return Err(TokenRefusal::Query);
        }
        let header = groups.as_ptr().cast::<TOKEN_GROUPS>();
        let count = unsafe { (*header).GroupCount } as usize;
        let first = std::mem::offset_of!(TOKEN_GROUPS, Groups);
        if count > 4096
            || first
                .checked_add(count.saturating_mul(std::mem::size_of::<SID_AND_ATTRIBUTES>()))
                .is_none_or(|end| end > groups_len as usize)
        {
            return Err(TokenRefusal::Query);
        }
        let start = groups.as_ptr() as usize;
        let end = start + groups_len as usize;
        for i in 0..count {
            let entry = unsafe {
                &*groups
                    .as_ptr()
                    .cast::<u8>()
                    .add(first + i * std::mem::size_of::<SID_AND_ATTRIBUTES>())
                    .cast::<SID_AND_ATTRIBUTES>()
            };
            let address = entry.Sid as usize;
            if address < start || address.checked_add(8).is_none_or(|n| n > end) {
                return Err(TokenRefusal::Query);
            }
            let sub_count = unsafe { *entry.Sid.cast::<u8>().add(1) } as usize;
            if address
                .checked_add(8 + sub_count * 4)
                .is_none_or(|n| n > end)
                || unsafe { IsValidSid(entry.Sid) } == 0
            {
                return Err(TokenRefusal::Query);
            }
            if unsafe { IsWellKnownSid(entry.Sid, WinBuiltinAdministratorsSid) } != 0
                && !background_admin_group_allowed(entry.Attributes)
            {
                return Err(TokenRefusal::Elevated);
            }
        }
        let mut needed = 0u32;
        if unsafe { GetTokenInformation(token.0, TokenIntegrityLevel, null_mut(), 0, &mut needed) }
            != 0
            || std::io::Error::last_os_error().raw_os_error()
                != Some(ERROR_INSUFFICIENT_BUFFER as i32)
            || needed < std::mem::size_of::<TOKEN_MANDATORY_LABEL>() as u32
            || needed > 64 * 1024
        {
            return Err(TokenRefusal::Query);
        }
        let mut buffer = vec![0usize; (needed as usize).div_ceil(std::mem::size_of::<usize>())];
        if unsafe {
            GetTokenInformation(
                token.0,
                TokenIntegrityLevel,
                buffer.as_mut_ptr().cast(),
                needed,
                &mut needed,
            )
        } == 0
        {
            return Err(TokenRefusal::Query);
        }
        let label = unsafe { &*buffer.as_ptr().cast::<TOKEN_MANDATORY_LABEL>() };
        let sid = label.Label.Sid;
        if sid.is_null() || unsafe { IsValidSid(sid) } == 0 {
            return Err(TokenRefusal::Query);
        }
        let count = unsafe { GetSidSubAuthorityCount(sid) };
        if count.is_null() || unsafe { *count } == 0 {
            return Err(TokenRefusal::Query);
        }
        let rid = unsafe { GetSidSubAuthority(sid, u32::from(*count) - 1) };
        if rid.is_null() || unsafe { *rid } != 0x2000 {
            return Err(TokenRefusal::Integrity);
        }
        Ok(())
    }
    pub(super) fn check_current_owner(path: &Path, directory: bool) -> Result<()> {
        let handle = open_security(path, directory, READ_CONTROL)?;
        let current = CurrentSid::new()?;
        let mut owner: PSID = null_mut();
        let mut descriptor: PSECURITY_DESCRIPTOR = null_mut();
        let result = unsafe {
            GetSecurityInfo(
                handle.0,
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION,
                &mut owner,
                null_mut(),
                null_mut(),
                null_mut(),
                &mut descriptor,
            )
        };
        let _allocation = LocalAllocation(descriptor);
        win_result(result)?;
        if owner.is_null()
            || unsafe { IsValidSid(owner) == 0 || EqualSid(owner, current.sid()) == 0 }
        {
            bail!("background desktop storage owner differs from the current Windows account");
        }
        Ok(())
    }

    fn private_descriptor(directory: bool) -> Result<LocalAllocation> {
        let sid = CurrentSid::new()?.string()?;
        let flags = if directory { "OICI" } else { "" };
        new_descriptor(&format!(
            "D:P(A;{flags};FA;;;SY)(A;{flags};FA;;;BA)(A;{flags};FA;;;{sid})"
        ))
    }
    pub(super) fn create_private_dir(path: &Path) -> Result<()> {
        match fs::symlink_metadata(path) {
            Ok(_) => return Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        if let Some(parent) = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty() && !p.exists())
        {
            create_private_dir(parent)?;
        }
        let descriptor = private_descriptor(true)?;
        let attributes = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor.0,
            bInheritHandle: 0,
        };
        if unsafe { CreateDirectoryW(wide(path).as_ptr(), &attributes) } == 0 {
            let e = std::io::Error::last_os_error();
            if !matches!(e.raw_os_error(),Some(x) if x==ERROR_ALREADY_EXISTS as i32||x==ERROR_FILE_EXISTS as i32)
            {
                return Err(e).context("create private Windows data directory");
            }
        }
        Ok(())
    }
    fn open_security(path: &Path, directory: bool, access: u32) -> Result<Handle> {
        let flags = FILE_FLAG_OPEN_REPARSE_POINT
            | if directory {
                FILE_FLAG_BACKUP_SEMANTICS
            } else {
                0
            };
        let raw = unsafe {
            CreateFileW(
                wide(path).as_ptr(),
                access,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                null(),
                OPEN_EXISTING,
                flags,
                null_mut(),
            )
        };
        if raw == INVALID_HANDLE_VALUE {
            return Err(last_error());
        }
        Ok(Handle(raw))
    }
    fn check_handle(handle: &Handle, directory: bool) -> Result<()> {
        let current = CurrentSid::new()?;
        check_acl(handle, directory, u32::MAX, |sid| current.trusted(sid))
    }
    fn check_acl(
        handle: &Handle,
        directory: bool,
        access_mask: u32,
        trusted: impl Fn(PSID) -> bool,
    ) -> Result<()> {
        let mut owner: PSID = null_mut();
        let mut acl: *mut ACL = null_mut();
        let mut descriptor: PSECURITY_DESCRIPTOR = null_mut();
        let result = unsafe {
            GetSecurityInfo(
                handle.0,
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                &mut owner,
                null_mut(),
                &mut acl,
                null_mut(),
                &mut descriptor,
            )
        };
        let _allocation = LocalAllocation(descriptor);
        win_result(result).context("read Windows storage owner and DACL")?;
        if !trusted(owner) {
            bail!(
                "Windows managed storage owner is not the service user, SYSTEM or Administrators"
            );
        }
        // NULL or absent DACL permits unrestricted access. Check actual ACL, not
        // just whether the descriptor has a DACL-present flag.
        if acl.is_null() || unsafe { IsValidAcl(acl) } == 0 {
            bail!("Windows managed storage lacks a valid restrictive DACL");
        }
        let mut info: ACL_SIZE_INFORMATION = unsafe { std::mem::zeroed() };
        if unsafe {
            GetAclInformation(
                acl,
                (&mut info as *mut ACL_SIZE_INFORMATION).cast(),
                std::mem::size_of_val(&info) as u32,
                AclSizeInformation,
            )
        } == 0
        {
            return Err(last_error());
        }
        for index in 0..info.AceCount {
            let mut raw = null_mut();
            if unsafe { GetAce(acl, index, &mut raw) } == 0 || raw.is_null() {
                return Err(last_error());
            }
            let header = unsafe { &*raw.cast::<ACE_HEADER>() };
            match header.AceType {
                0 => {
                    // ACCESS_ALLOWED_ACE_TYPE
                    let sid_offset = std::mem::offset_of!(ACCESS_ALLOWED_ACE, SidStart);
                    // A SID has an 8-byte header followed by 32-bit subauthorities.
                    // Validate its full extent before passing it to native SID APIs.
                    if (header.AceSize as usize) < sid_offset + 8 {
                        bail!("malformed allow ACE");
                    }
                    let sid_raw = unsafe { raw.cast::<u8>().add(sid_offset) };
                    let count = unsafe { *sid_raw.add(1) } as usize;
                    if sid_offset + 8 + count * 4 > header.AceSize as usize {
                        bail!("malformed allow ACE SID");
                    }
                    let sid = sid_raw.cast();
                    let creator_inherit = directory
                        && (header.AceFlags as u32 & INHERIT_ONLY_ACE != 0)
                        && unsafe {
                            IsValidSid(sid) != 0 && IsWellKnownSid(sid, WinCreatorOwnerSid) != 0
                        };
                    // Even inherited access on future files is forbidden for
                    // broad principals; CREATOR OWNER inherit-only is safe here.
                    let mask = unsafe { (*raw.cast::<ACCESS_ALLOWED_ACE>()).Mask };
                    if (mask & access_mask != 0 || access_mask == u32::MAX)
                        && !trusted(sid)
                        && !creator_inherit
                    {
                        bail!(
                            "Windows managed storage grants access to an untrusted SID; choose a private directory"
                        );
                    }
                }
                1 => {} // ACCESS_DENIED_ACE_TYPE does not grant access
                _ => bail!("unsupported Windows storage ACL entry; use a simple private DACL"),
            }
        }
        Ok(())
    }
    pub(super) fn check_path(path: &Path, directory: bool) -> Result<()> {
        let handle = open_security(path, directory, READ_CONTROL)?;
        check_handle(&handle, directory)
    }
    fn apply_descriptor(handle: &Handle, descriptor: &LocalAllocation) -> Result<()> {
        let mut present = 0;
        let mut defaulted = 0;
        let mut acl = null_mut();
        if unsafe {
            GetSecurityDescriptorDacl(descriptor.0, &mut present, &mut acl, &mut defaulted)
        } == 0
            || present == 0
            || acl.is_null()
        {
            bail!("unable to construct private Windows DACL");
        }
        win_result(unsafe {
            SetSecurityInfo(
                handle.0,
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                null_mut(),
                null_mut(),
                acl,
                null(),
            )
        })
        .context("secure newly created Windows file")
    }
    /// Only call for a brand-new file created by the current manager, before any
    /// content is written; never use this to silently rewrite existing ACLs.
    pub(super) fn secure_new_file(path: &Path) -> Result<()> {
        let handle = open_security(path, false, READ_CONTROL | WRITE_DAC)?;
        let descriptor = private_descriptor(false)?;
        apply_descriptor(&handle, &descriptor)?;
        check_handle(&handle, false)
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        #[test]
        fn token_profile_matches_the_windows_home_folder() {
            let profile = profile_directory().unwrap();
            let dirs = directories::BaseDirs::new().unwrap();
            assert_eq!(
                fs::canonicalize(profile).unwrap(),
                fs::canonicalize(dirs.home_dir()).unwrap()
            );
        }
        #[test]
        fn new_private_files_reject_broad_dacl() {
            let temp = tempfile::tempdir().unwrap();
            let dir = temp.path().join("private");
            private_dir(&dir).unwrap();
            let file = dir.join("settings");
            write_private_atomic(&file, b"test secret").unwrap();
            check_private_file(&file).unwrap();
            let handle = open_security(&file, false, READ_CONTROL | WRITE_DAC).unwrap();
            let broad = new_descriptor("D:P(A;;FA;;;WD)").unwrap();
            apply_descriptor(&handle, &broad).unwrap();
            assert!(check_private_file(&file).is_err());
            // Restore test fixture ACL for clean temporary directory teardown.
            apply_descriptor(&handle, &private_descriptor(false).unwrap()).unwrap();
            assert!(check_private_file(&file).is_ok());
        }
        #[test]
        fn existing_directory_with_broad_ace_rejected_not_repaired() {
            let temp = tempfile::tempdir().unwrap();
            let dir = temp.path().join("broad");
            private_dir(&dir).unwrap();
            let handle = open_security(&dir, true, READ_CONTROL | WRITE_DAC).unwrap();
            apply_descriptor(&handle, &new_descriptor("D:P(A;OICI;FA;;;WD)").unwrap()).unwrap();
            assert!(private_dir(&dir).is_err());
            assert!(check_handle(&handle, true).is_err());
            apply_descriptor(&handle, &private_descriptor(true).unwrap()).unwrap();
            assert!(private_dir(&dir).is_ok());
        }
    }
}

#[derive(Clone)]
pub struct Store {
    path: PathBuf,
    // Only blocking writer tasks acquire this gate. Readers clone a single
    // immutable snapshot pointer; no filesystem I/O occurs under their lock.
    writer: Arc<Mutex<()>>,
    snapshot: Arc<Mutex<Arc<Snapshot>>>,
}
pub(crate) struct Snapshot {
    pub(crate) revision: Uuid,
    profiles: BTreeMap<String, Profile>,
    pub(crate) summaries: BTreeMap<String, ProfileSummary>,
}
impl Store {
    pub fn open(root: PathBuf) -> Result<Self> {
        private_dir(&root)?;
        let path = root.join("profiles.json");
        let mut profiles = BTreeMap::new();
        match fs::symlink_metadata(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
            Ok(_) => {
                check_private_file(&path)?;
                let file = fs::File::open(&path)?;
                let mut data = Vec::new();
                file.take(MAX_DB_BYTES + 1).read_to_end(&mut data)?;
                if data.len() as u64 > MAX_DB_BYTES {
                    bail!("profile database exceeds storage limit");
                }
                let records: Vec<Profile> = serde_json::from_slice(&data)
                    .map_err(|_| anyhow!("profile database invalid; not overwriting"))?;
                if records.len() > MAX_PROFILES {
                    bail!("too many stored profiles");
                }
                for profile in records {
                    validate_id(&profile.id)?;
                    profile.input().validate()?;
                    if profiles.insert(profile.id.clone(), profile).is_some() {
                        bail!("duplicate stored profile ID");
                    }
                }
            }
        }
        let mut summaries = BTreeMap::new();
        for (id, profile) in &profiles {
            summaries.insert(id.clone(), ProfileSummary::from_profile(profile, None)?);
        }
        Ok(Self {
            path,
            writer: Arc::new(Mutex::new(())),
            snapshot: Arc::new(Mutex::new(Arc::new(Snapshot {
                revision: Uuid::new_v4(),
                profiles,
                summaries,
            }))),
        })
    }
    pub(crate) fn snapshot(&self) -> Arc<Snapshot> {
        self.snapshot
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
    pub async fn list_summaries(&self) -> Vec<ProfileSummary> {
        self.snapshot().summaries.values().cloned().collect()
    }
    pub async fn list(&self) -> Vec<Profile> {
        self.snapshot().profiles.values().cloned().collect()
    }
    pub async fn get(&self, id: &str) -> Result<Profile> {
        validate_id(id)?;
        self.snapshot()
            .profiles
            .get(id)
            .cloned()
            .ok_or_else(|| anyhow!("profile not found"))
    }
    async fn transaction<T: Send + 'static>(
        &self,
        mutate: impl FnOnce(&mut BTreeMap<String, Profile>) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let s = self.clone();
        tokio::task::spawn_blocking(move || {
            let _writer = s.writer.lock().unwrap_or_else(|e| e.into_inner());
            let current = s.snapshot();
            let mut next = current.profiles.clone();
            let result = mutate(&mut next)?;
            if next.len() > MAX_PROFILES {
                bail!("profile limit reached");
            }
            let records: Vec<_> = next.values().collect();
            let data = serde_json::to_vec(&records)
                .map_err(|_| anyhow!("unable to serialize profiles"))?;
            if data.len() as u64 > MAX_DB_BYTES {
                bail!("profile storage limit reached");
            }
            // Build the prospective summary snapshot before committing any
            // bytes. Only a changed/new TOML needs validation/parsing; all
            // unchanged profiles reuse the previously derived retry policy.
            let mut summaries = BTreeMap::new();
            for (id, profile) in &next {
                let cached = match (current.profiles.get(id), current.summaries.get(id)) {
                    (Some(old), Some(meta)) if old.config_toml == profile.config_toml => Some(meta),
                    _ => None,
                };
                summaries.insert(id.clone(), ProfileSummary::from_profile(profile, cached)?);
            }
            write_private_atomic(&s.path, &data).context("save private profiles")?;
            // Publish private profiles and derived metadata together, only
            // after the durable rename succeeds. Old readers keep their Arc.
            let snapshot = Arc::new(Snapshot {
                revision: Uuid::new_v4(),
                profiles: next,
                summaries,
            });
            let old = std::mem::replace(
                &mut *s.snapshot.lock().unwrap_or_else(|e| e.into_inner()),
                snapshot,
            );
            // Drop the potentially large old snapshot outside the lock.
            drop(old);
            Ok(result)
        })
        .await
        .context("profile storage task failed")?
    }
    pub async fn create(&self, input: ProfileInput) -> Result<Profile> {
        input.validate()?;
        self.transaction(move |profiles| {
            let mut id = Uuid::new_v4().to_string();
            while profiles.contains_key(&id) {
                id = Uuid::new_v4().to_string();
            }
            let p = input.into_profile(id.clone());
            profiles.insert(id, p.clone());
            Ok(p)
        })
        .await
    }
    /// Validate all inputs and commit them in a single durable store transaction.
    /// Import callers supply disabled profiles so restored configs cannot start
    /// unexpectedly; this method independently enforces that invariant.
    pub async fn create_batch(&self, inputs: Vec<ProfileInput>) -> Result<Vec<Profile>> {
        if inputs.len() > MAX_PROFILES {
            bail!("profile limit reached");
        }
        for input in &inputs {
            input.validate()?;
            if input.enabled || input.auto_start {
                bail!("batch imports must be disabled");
            }
        }
        self.transaction(move |profiles| {
            if profiles.len() + inputs.len() > MAX_PROFILES {
                bail!("profile limit reached");
            }
            // The API's preview runs under the application mutation lock, but
            // cancellation may leave a store transaction in flight. Re-check
            // conflicts inside this transaction instead of silently importing
            // a duplicate selected against an outdated snapshot.
            let mut used: std::collections::HashSet<String> = profiles
                .values()
                .map(|p| p.name.trim().to_lowercase())
                .collect();
            for input in &inputs {
                if !used.insert(input.name.trim().to_lowercase()) {
                    bail!("profile name changed after import preview; preview again");
                }
            }
            let mut created = Vec::with_capacity(inputs.len());
            for input in inputs {
                let mut id = Uuid::new_v4().to_string();
                while profiles.contains_key(&id) {
                    id = Uuid::new_v4().to_string();
                }
                let profile = input.into_profile(id.clone());
                profiles.insert(id, profile.clone());
                created.push(profile);
            }
            Ok(created)
        })
        .await
    }
    pub async fn update(&self, id: &str, input: ProfileInput) -> Result<Profile> {
        validate_id(id)?;
        input.validate()?;
        let id = id.to_owned();
        self.transaction(move |profiles| {
            if !profiles.contains_key(&id) {
                bail!("profile not found");
            }
            let p = input.into_profile(id.clone());
            profiles.insert(id, p.clone());
            Ok(p)
        })
        .await
    }
    pub async fn delete(&self, id: &str) -> Result<()> {
        validate_id(id)?;
        let id = id.to_owned();
        self.transaction(move |profiles| {
            profiles
                .remove(&id)
                .ok_or_else(|| anyhow!("profile not found"))?;
            Ok(())
        })
        .await
    }
    pub async fn clone_profile(&self, id: &str) -> Result<Profile> {
        let p = self.get(id).await?;
        let mut input = p.input();
        // A clone is safely disabled until reviewed; duplicate remote proxy names
        // or ports would otherwise conflict with the still-running source.
        input.name = format!("{} (copy)", input.name.chars().take(36).collect::<String>());
        while input.name.len() > 128 {
            input.name.pop();
        }
        input.enabled = false;
        input.auto_start = false;
        self.create(input).await
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn input() -> ProfileInput {
        ProfileInput {
            name: "test".into(),
            enabled: true,
            auto_start: false,
            version: "latest".into(),
            config_toml: "serverAddr='localhost'\n".into(),
        }
    }
    #[tokio::test]
    async fn durable_crud_and_clone() {
        let d = tempfile::tempdir().unwrap();
        let s = Store::open(d.path().join("store")).unwrap();
        let a = s.create(input()).await.unwrap();
        let c = s.clone_profile(&a.id).await.unwrap();
        assert_ne!(a.id, c.id);
        assert!(!c.enabled);
        let mut update = input();
        update.name = "new".into();
        s.update(&a.id, update).await.unwrap();
        let s = Store::open(d.path().join("store")).unwrap();
        assert_eq!(s.get(&a.id).await.unwrap().name, "new");
        s.delete(&a.id).await.unwrap();
        assert!(s.get(&a.id).await.is_err());
        assert_eq!(
            Store::open(d.path().join("store"))
                .unwrap()
                .list()
                .await
                .len(),
            1
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(d.path().join("store").join("profiles.json"))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
        }
    }
    #[tokio::test]
    async fn cached_revision_matches_content_and_persists() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("store");
        let s = Store::open(root.clone()).unwrap();
        let mut input = ProfileInput {
            name: "original".into(),
            enabled: false,
            auto_start: false,
            version: "latest".into(),
            config_toml: "serverAddr='localhost'".into(),
        };
        let p = s.create(input.clone()).await.unwrap();
        let initial = p.revision();
        assert_eq!(s.list_summaries().await[0].revision, initial);
        input.name = "renamed".into();
        let renamed = s.update(&p.id, input.clone()).await.unwrap();
        assert_ne!(renamed.revision(), initial);
        assert_eq!(s.list_summaries().await[0].revision, renamed.revision());
        input.config_toml.push_str("\n# changed comment");
        let changed = s.update(&p.id, input).await.unwrap();
        assert_ne!(changed.revision(), renamed.revision());
        assert_eq!(s.list_summaries().await[0].revision, changed.revision());
        let reopened = Store::open(root).unwrap();
        assert_eq!(
            reopened.list_summaries().await[0].revision,
            changed.revision()
        );
    }
    #[tokio::test]
    async fn summary_never_echoes_malformed_address_credentials() {
        let d = tempfile::tempdir().unwrap();
        let s = Store::open(d.path().join("store")).unwrap();
        for (address, expected) in [
            ("user:PRIVATE_MALFORMED_ADDRESS_SECRET", None),
            ("example.org", Some("example.org")),
            ("[2001:db8::42]", Some("[2001:db8::42]")),
            ("127.0.0.1", Some("127.0.0.1")),
        ] {
            let p = s
                .create(ProfileInput {
                    name: "fixture".into(),
                    enabled: false,
                    auto_start: false,
                    version: "latest".into(),
                    config_toml: format!("serverAddr='{address}'"),
                })
                .await
                .unwrap();
            let summaries = s.list_summaries().await;
            assert_eq!(
                summaries
                    .iter()
                    .find(|m| m.id == p.id)
                    .unwrap()
                    .server_addr
                    .as_deref(),
                expected
            );
            assert!(
                !serde_json::to_string(&summaries)
                    .unwrap()
                    .contains("PRIVATE_MALFORMED_ADDRESS_SECRET")
            );
        }
    }
    #[tokio::test]
    async fn large_store_summary_is_small_secret_free_and_durable() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("store");
        let s = Store::open(root.clone()).unwrap();
        // Exercise the complete profile limit with >8 MiB of private TOMLs.
        let private_marker = "TOKEN_MUST_NOT_APPEAR_IN_SUMMARIES";
        let padding = "x".repeat(65 * 1024);
        let inputs: Vec<_> = (0..MAX_PROFILES)
            .map(|i| ProfileInput {
                name: format!("profile-{i}"),
                enabled: false,
                auto_start: false,
                version: "0.72.1".into(),
                config_toml: format!(
                    "serverAddr='localhost'\nloginFailExit={}\n[auth]\ntoken='{}'\n# {}\n",
                    i % 2 == 0,
                    private_marker,
                    padding,
                ),
            })
            .collect();
        let created = s.create_batch(inputs).await.unwrap();
        assert_eq!(created.len(), MAX_PROFILES);
        let summaries = s.list_summaries().await;
        assert_eq!(summaries.len(), MAX_PROFILES);
        assert!(fs::metadata(root.join("profiles.json")).unwrap().len() > 8 * 1024 * 1024);
        let bytes = serde_json::to_string(&summaries).unwrap();
        assert!(bytes.len() < 64 * 1024);
        assert!(!bytes.contains(private_marker));
        assert!(!bytes.contains("config_toml"));
        assert!(!bytes.contains("login_fail_exit"));
        for (i, p) in created.iter().enumerate() {
            let meta = summaries.iter().find(|m| m.id == p.id).unwrap();
            assert_eq!(meta.login_fail_exit, i % 2 == 0);
            assert_eq!(meta.name, p.name);
            assert_eq!(meta.version, p.version);
            assert_eq!(meta.server_addr.as_deref(), Some("localhost"));
            assert_eq!(meta.server_port, 7000);
            assert_eq!(meta.protocol, "tcp");
            assert_eq!(meta.auth_method, "token");
            assert_eq!(meta.proxy_count, 0);
            assert!(meta.proxy_types.is_empty());
        }

        let mut changed = created[0].input();
        changed.enabled = true;
        changed.auto_start = true;
        changed.name = "renamed".into();
        changed.config_toml = "serverAddr='127.0.0.1'\nserverPort=7100\nloginFailExit=false\ntransport.protocol='quic'\nauth.method='token'\nauth.token='PRIVATE_NEW_TOKEN'\n[[proxies]]\nname='tcp'\ntype='tcp'\nlocalPort=1234\nremotePort=4321".into();
        s.update(&created[0].id, changed).await.unwrap();
        let summaries = s.list_summaries().await;
        let updated = summaries.iter().find(|m| m.id == created[0].id).unwrap();
        assert_eq!(updated.name, "renamed");
        assert!(updated.enabled && updated.auto_start && !updated.login_fail_exit);
        assert_eq!(updated.server_addr.as_deref(), Some("127.0.0.1"));
        assert_eq!(updated.server_port, 7100);
        assert_eq!(updated.protocol, "quic");
        assert_eq!(updated.proxy_count, 1);
        assert_eq!(updated.proxy_types, vec!["tcp"]);
        assert!(
            !serde_json::to_string(&summaries)
                .unwrap()
                .contains("PRIVATE_NEW_TOKEN")
        );

        // Update failure must leave the previously published snapshot intact.
        let mut invalid = created[0].input();
        invalid.config_toml = "invalid!!!".into();
        assert!(s.update(&created[0].id, invalid).await.is_err());
        assert_eq!(s.list_summaries().await, summaries);
        s.delete(&created[1].id).await.unwrap();
        let cloned = s.clone_profile(&created[0].id).await.unwrap();
        let latest = s.list_summaries().await;
        assert!(!latest.iter().any(|m| m.id == created[1].id));
        let clone = latest.iter().find(|m| m.id == cloned.id).unwrap();
        assert!(!clone.enabled && !clone.auto_start && !clone.login_fail_exit);
        assert_eq!(Store::open(root).unwrap().list_summaries().await, latest);
    }

    #[tokio::test]
    async fn full_profile_reads_do_not_wait_for_blocking_writer() {
        let d = tempfile::tempdir().unwrap();
        let s = Store::open(d.path().join("store")).unwrap();
        let initial = s.create(input()).await.unwrap();
        let id = initial.id.clone();
        let writer = s.clone();
        let change_id = id.clone();
        let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let task = tokio::spawn(async move {
            writer
                .transaction(move |p| {
                    p.get_mut(&change_id).unwrap().name = "new-name".into();
                    entered_tx.send(()).unwrap();
                    release_rx
                        .recv_timeout(std::time::Duration::from_secs(3))
                        .unwrap();
                    Ok(())
                })
                .await
                .unwrap();
        });
        entered_rx.await.unwrap();
        let now = std::time::Instant::now();
        // The old implementation blocked here on the writer's std mutex.
        // Both views must remain old until durable commit completes.
        assert_eq!(s.get(&id).await.unwrap().name, initial.name);
        assert_eq!(s.list().await[0].name, initial.name);
        assert_eq!(s.list_summaries().await[0].name, initial.name);
        assert!(now.elapsed() < std::time::Duration::from_secs(1));
        release_tx.send(()).unwrap();
        task.await.unwrap();
        assert_eq!(s.get(&id).await.unwrap().name, "new-name");
        assert_eq!(s.list_summaries().await[0].name, "new-name");
    }

    #[cfg(unix)]
    #[test]
    fn unsafe_existing_dir_not_chmodded() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("shared");
        fs::create_dir(&path).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(private_dir(&path).is_err());
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o755
        );
    }
    #[tokio::test]
    async fn invalid_update_does_not_modify_storage() {
        let d = tempfile::tempdir().unwrap();
        let s = Store::open(d.path().join("store")).unwrap();
        let a = s.create(input()).await.unwrap();
        let mut bad = input();
        bad.version = "../evil".into();
        assert!(s.update(&a.id, bad).await.is_err());
        assert_eq!(s.get(&a.id).await.unwrap().version, "latest");
        assert!(s.delete("../profiles.json").await.is_err());
    }
}
