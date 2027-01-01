//! Windows only. An ordinary download, export or external URL can never reach
//! this path. Only the authenticated manager may supply a verified installer.
use super::*;
use crate::windows_privacy;
use serde::Deserialize;
use std::io::{Seek, SeekFrom};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    ticket: String,
    version: String,
}

fn stable_version(value: &str) -> Option<[u64; 3]> {
    if value.len() > 40 {
        return None;
    }
    let mut parts = value.split('.');
    let mut version = [0u64; 3];
    for slot in &mut version {
        let part = parts.next()?;
        *slot = part.parse().ok()?;
        if slot.to_string() != part {
            return None;
        }
    }
    parts.next().is_none().then_some(version)
}

impl Request {
    pub fn parse(value: serde_json::Value) -> Result<Self, &'static str> {
        let req: Self = serde_json::from_value(value).map_err(|_| "更新请求参数无效")?;
        let newer = stable_version(&req.version)
            .zip(stable_version(env!("CARGO_PKG_VERSION")))
            .is_some_and(|(candidate, current)| candidate > current);
        if !newer
            || req.ticket.len() != 43
            || !req
                .ticket
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        {
            return Err("无法确认更新票据或目标版本，请重新检查更新");
        }
        Ok(req)
    }

    pub fn url(&self, origin: &Origin) -> Result<Url, &'static str> {
        let url = Url::parse(&format!(
            "{}{}{}",
            origin.ascii_serialization(),
            Kind::Installer.endpoint(),
            self.ticket
        ))
        .map_err(|_| "无法定位本地更新服务")?;
        request_url(&url, origin)
            .filter(|(actual, kind)| *kind == Kind::Installer && *actual == url)
            .map(|(url, _)| url)
            .ok_or("更新地址无效")
    }

    fn release(&self, headers: &header::HeaderMap) -> Option<(&'static str, u64, String)> {
        // Version and digest are retained by the daemon from the official
        // release/manifest check, never obtained from a browser-supplied path.
        let (name, size, digest) = metadata(headers, Kind::Installer)?;
        if single_header(headers, "x-frp-pilot-version")? != self.version
            || name != installer_name()?
        {
            return None;
        }
        Some((name, size, digest?))
    }

    pub fn start(
        &self,
        origin: &Origin,
        cookie: header::HeaderValue,
        root: &Path,
        still_owned: impl FnOnce() -> bool,
    ) -> Result<(), &'static str> {
        self.start_with(origin, cookie, root, still_owned, open_installer)
    }

    fn start_with(
        &self,
        origin: &Origin,
        cookie: header::HeaderValue,
        root: &Path,
        still_owned: impl FnOnce() -> bool,
        open: impl FnOnce(&Path) -> Result<(), &'static str>,
    ) -> Result<(), &'static str> {
        let response = fetch(&self.url(origin)?, origin, Kind::Installer, cookie)?;
        let (name, size, digest) = self
            .release(response.headers())
            .ok_or("安装包版本、平台或校验信息不匹配，请重新检查更新")?;
        let path = publish(response, Kind::Installer, root, name, size, Some(&digest))?;
        handoff(root, &path, size, &digest, still_owned, open)
    }
}

#[cfg(test)]
mod tests;

fn installer_name() -> Option<&'static str> {
    match std::env::consts::ARCH {
        "x86_64" => Some("FRP-Pilot-windows-x64.exe"),
        "aarch64" => Some("FRP-Pilot-windows-arm64.exe"),
        _ => None,
    }
}

/// NSIS installers use a 32-bit bootstrap executable, even on ARM64 and
/// x64. The exact platform payload is bound by its release filename and SHA.
fn executable(file: &mut fs::File, size: u64) -> std::io::Result<bool> {
    let mut dos = [0; 64];
    file.read_exact(&mut dos)?;
    let offset = u32::from_le_bytes(dos[60..64].try_into().unwrap()) as u64;
    if &dos[..2] != b"MZ" || offset < 64 || offset + 24 > size {
        return Ok(false);
    }
    file.seek(SeekFrom::Start(offset))?;
    let mut pe = [0; 24];
    file.read_exact(&mut pe)?;
    let machine = u16::from_le_bytes([pe[4], pe[5]]);
    let flags = u16::from_le_bytes([pe[22], pe[23]]);
    Ok(&pe[..4] == b"PE\0\0"
        && matches!(machine, 0x014c | 0x8664 | 0xaa64)
        && flags & (0x0002 | 0x2000) == 0x0002)
}

fn handoff(
    root: &Path,
    path: &Path,
    size: u64,
    digest: &str,
    still_owned: impl FnOnce() -> bool,
    open: impl FnOnce(&Path) -> Result<(), &'static str>,
) -> Result<(), &'static str> {
    if installer_name().is_none() || path.file_name().and_then(|s| s.to_str()) != installer_name() {
        return Err("不支持此安装包");
    }
    let mut lock = windows_privacy::lock_installer(root, path)
        .map_err(|_| "无法锁定私有安装包，请检查文件权限和占用")?;
    if !executable(&mut lock.file, size).unwrap_or(false) {
        return Err("此文件不是有效的 Windows 安装包");
    }
    lock.file.rewind().map_err(|_| "无法重新读取安装包")?;
    let mut hash = Sha256::new();
    let count = std::io::copy(&mut Read::by_ref(&mut lock.file).take(size + 1), &mut hash)
        .map_err(|_| "无法重新校验安装包")?;
    if count != size || format!("{:x}", hash.finalize()) != digest {
        return Err("安装包内容已改变，已拒绝执行");
    }
    if !still_owned() {
        return Err("更新期间本机服务或管理页面发生变化，请重新检查更新");
    }
    // Keep the file handle and all directory reservations open through UAC.
    open(path)
}

const INSTALL_ARGS: &str = "/UPDATE /P /R";

fn open_installer(path: &Path) -> Result<(), &'static str> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::{
        Foundation::{CloseHandle, ERROR_CANCELLED, WAIT_TIMEOUT},
        System::{
            Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED},
            Threading::WaitForSingleObject,
        },
        UI::Shell::{
            ShellExecuteExW, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
        },
    };
    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            unsafe { CoUninitialize() }
        }
    }
    if unsafe { CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32) } < 0 {
        return Err("无法初始化 Windows 更新授权组件");
    }
    let _com = Apartment;
    let verb: Vec<_> = "runas".encode_utf16().chain([0]).collect();
    let file: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    let params: Vec<_> = INSTALL_ARGS.encode_utf16().chain([0]).collect();
    let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
    info.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC;
    info.lpVerb = verb.as_ptr();
    info.lpFile = file.as_ptr();
    info.lpParameters = params.as_ptr();
    info.nShow = 1;
    if unsafe { ShellExecuteExW(&mut info) } == 0 {
        return Err(
            if std::io::Error::last_os_error().raw_os_error() == Some(ERROR_CANCELLED as i32) {
                "已取消 Windows 安装授权，当前程序继续运行"
            } else {
                "Windows 无法启动已校验的安装包，当前程序继续运行"
            },
        );
    }
    if info.hProcess.is_null() {
        return Err("无法确认安装器是否启动，请检查 Windows 安装窗口，避免重复操作");
    }
    // Keep the old app alive on immediate loader failure. Never wait for the
    // complete installer: its maintenance step needs the desktop to exit.
    let state = unsafe { WaitForSingleObject(info.hProcess, 200) };
    unsafe { CloseHandle(info.hProcess) };
    if state != WAIT_TIMEOUT {
        return Err("安装器未持续运行，请检查系统提示和安装日志");
    }
    Ok(())
}
