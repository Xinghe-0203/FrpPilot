//! Desktop download-directory Windows ACL adapter. Same explicit owner/DACL
//! policy as the new application's daemon store. This never weakens or fixes
//! an existing ACL; insecure existing directories cause download rejection.
use anyhow::{bail, Context, Result};
use std::path::Path;
use std::{
    ffi::c_void,
    os::windows::ffi::OsStrExt,
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::{
        CloseHandle, LocalFree, ERROR_INSUFFICIENT_BUFFER, GENERIC_READ, HANDLE,
        INVALID_HANDLE_VALUE,
    },
    Security::{
        AclSizeInformation,
        Authorization::{
            ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
            GetSecurityInfo, SDDL_REVISION_1, SE_FILE_OBJECT,
        },
        EqualSid, GetAce, GetAclInformation, GetTokenInformation, IsValidAcl, IsValidSid,
        IsWellKnownSid, TokenUser, WinBuiltinAdministratorsSid, WinCreatorOwnerSid,
        WinLocalSystemSid, ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, ACL_SIZE_INFORMATION,
        DACL_SECURITY_INFORMATION, INHERIT_ONLY_ACE, OWNER_SECURITY_INFORMATION,
        PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER,
    },
    Storage::FileSystem::{
        CreateDirectoryW, CreateFileW, GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE,
        FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING, READ_CONTROL,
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
impl CurrentSid {
    fn new() -> Result<Self> {
        let mut raw = null_mut();
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut raw) } == 0 {
            return Err(last_error());
        }
        let token = Handle(raw);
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
fn private_descriptor(directory: bool) -> Result<LocalAllocation> {
    let sid = CurrentSid::new()?.string()?;
    let flags = if directory { "OICI" } else { "" };
    new_descriptor(&format!(
        "D:P(A;{flags};FA;;;SY)(A;{flags};FA;;;BA)(A;{flags};FA;;;{sid})"
    ))
}
pub(crate) fn create_directory(path: &Path) -> Result<()> {
    let descriptor = private_descriptor(true)?;
    create_with_descriptor(path, &descriptor)?;
    check_directory(path)
}
fn create_with_descriptor(path: &Path, descriptor: &LocalAllocation) -> Result<()> {
    let attributes = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor.0,
        bInheritHandle: 0,
    };
    if unsafe { CreateDirectoryW(wide(path).as_ptr(), &attributes) } == 0 {
        return Err(last_error());
    }
    Ok(())
}
fn open_security(path: &Path, directory: bool, access: u32) -> Result<Handle> {
    open_with_sharing(
        path,
        directory,
        access,
        FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
    )
}
fn open_with_sharing(path: &Path, directory: bool, access: u32, sharing: u32) -> Result<Handle> {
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
            sharing,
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
fn check_handle(handle: &Handle, directory: bool, strict_owner: bool) -> Result<()> {
    let current = CurrentSid::new()?;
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
    if !current.trusted(owner) || (strict_owner && unsafe { EqualSid(current.sid(), owner) } == 0) {
        bail!("Windows managed storage owner is not the service user, SYSTEM or Administrators");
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
                if !current.trusted(sid) && !creator_inherit {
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
pub(crate) fn check_directory(path: &Path) -> Result<()> {
    use std::os::windows::fs::MetadataExt;
    let meta = std::fs::symlink_metadata(path)?;
    if !meta.is_dir() || meta.file_type().is_symlink() || meta.file_attributes() & 0x400 != 0 {
        bail!("not a regular Windows directory");
    }
    let handle = open_security(path, true, READ_CONTROL)?;
    check_handle(&handle, true, false)
}

pub(crate) fn check_boot_directory(path: &Path) -> Result<()> {
    use std::os::windows::fs::MetadataExt;
    let meta = std::fs::symlink_metadata(path)?;
    if !meta.is_dir() || meta.file_type().is_symlink() || meta.file_attributes() & 0x400 != 0 {
        bail!("not a regular Windows boot directory");
    }
    let handle = open_security(path, true, READ_CONTROL)?;
    check_handle(&handle, true, true)
}

/// Deny rename/delete of the managed directories, and writes, renames and
/// deletion of the exact executable while it is rehashed and passed to Windows.
pub(crate) struct InstallerLock {
    _directories: Vec<Handle>,
    pub file: std::fs::File,
}

pub(crate) fn lock_installer(root: &Path, path: &Path) -> Result<InstallerLock> {
    use std::os::windows::io::FromRawHandle;
    let downloads = root.join("downloads");
    let transfer = path.parent().context("missing transfer directory")?;
    if !root.is_absolute() || transfer.parent() != Some(downloads.as_path()) {
        bail!("unexpected managed transfer directory");
    }
    let mut directories = Vec::new();
    for dir in [root, downloads.as_path(), transfer] {
        let handle = open_with_sharing(
            dir,
            true,
            READ_CONTROL | GENERIC_READ,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
        )?;
        let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        if unsafe { GetFileInformationByHandle(handle.0, &mut info) } == 0
            || info.dwFileAttributes & (0x10 | 0x400) != 0x10
        {
            bail!("unsafe installer directory");
        }
        check_handle(&handle, true, false)?;
        directories.push(handle);
    }
    let raw = open_with_sharing(path, false, READ_CONTROL | GENERIC_READ, FILE_SHARE_READ)?;
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    if unsafe { GetFileInformationByHandle(raw.0, &mut info) } == 0
        || info.dwFileAttributes & (0x10 | 0x400) != 0
        || info.nNumberOfLinks != 1
    {
        bail!("unsafe installer file");
    }
    check_handle(&raw, false, false)?;
    let handle = raw.0;
    std::mem::forget(raw);
    Ok(InstallerLock {
        _directories: directories,
        file: unsafe { std::fs::File::from_raw_handle(handle) },
    })
}

pub(crate) fn read_private_file(path: &Path, limit: u64) -> Result<Vec<u8>> {
    use std::{io::Read, os::windows::io::FromRawHandle};
    let raw = open_security(path, false, READ_CONTROL | GENERIC_READ)?;
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    if unsafe { GetFileInformationByHandle(raw.0, &mut info) } == 0 {
        return Err(last_error());
    }
    // FILE_ATTRIBUTE_DIRECTORY | REPARSE_POINT; disallow hardlinks.
    if info.dwFileAttributes & (0x10 | 0x400) != 0 || info.nNumberOfLinks != 1 {
        bail!("not a private regular single-link file");
    }
    check_handle(&raw, false, true)?;
    let handle = raw.0;
    std::mem::forget(raw);
    let file = unsafe { std::fs::File::from_raw_handle(handle) };
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        bail!("private file exceeds size limit");
    }
    Ok(bytes)
}

pub(crate) fn current_sid_string() -> Result<String> {
    CurrentSid::new()?.string()
}

// Elevated build runners can assign a new file to Administrators by
// default. Model the ordinary account's ownership on test fixtures only.
#[cfg(test)]
pub(crate) fn own_fixture(path: &Path, directory: bool) -> Result<()> {
    use windows_sys::Win32::{
        Security::Authorization::SetSecurityInfo, Storage::FileSystem::WRITE_OWNER,
    };
    let current = CurrentSid::new()?;
    let handle = open_security(path, directory, WRITE_OWNER)?;
    win_result(unsafe {
        SetSecurityInfo(
            handle.0,
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION,
            current.sid(),
            null_mut(),
            null_mut(),
            null_mut(),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_explicit_everyone_acl_on_download_child() {
        let root = std::env::temp_dir().join(format!("pilot-acl-{}", rand::random::<u64>()));
        create_directory(&root).unwrap();
        let safe = root.join("safe");
        create_directory(&safe).unwrap();
        assert!(check_directory(&safe).is_ok());
        let unsafe_dir = root.join("unsafe");
        let sid = CurrentSid::new().unwrap().string().unwrap();
        let broad = new_descriptor(&format!(
            "D:P(A;OICI;FA;;;WD)(A;OICI;FA;;;{sid})(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)"
        ))
        .unwrap();
        create_with_descriptor(&unsafe_dir, &broad).unwrap();
        assert!(check_directory(&unsafe_dir).is_err());
        // A failed create must not overwrite/fix the existing unsafe ACL.
        assert!(create_directory(&unsafe_dir).is_err());
        assert!(check_directory(&unsafe_dir).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }
}
