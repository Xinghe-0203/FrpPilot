//! Native front-end to one embedded, fixed Task Scheduler registration script.
//! UAC only for task registration; the manager itself runs at LUA under same SID.
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::Deserialize;
use std::{
    io::Read,
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};
use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;
const SCRIPT: &str = include_str!("windows_boot_task.ps1");
const NORMAL_GUARD: &str = include_str!("windows_boot_guard.ps1");
// A timed-out COM/UAC operation may still have mutated the Scheduler. Block
// any new mutation in this launcher; query only until user reopens and reviews.
static MUTATION_UNCERTAIN: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
use std::sync::atomic::Ordering;
pub fn mutations_uncertain() -> bool {
    MUTATION_UNCERTAIN.load(Ordering::Acquire)
}

const LOOKUP_FAILED: &str = "计划任务存在性查询失败；无法确认安全启动模式";
const SCHEDULER_UNAVAILABLE: &str = "无法连接 Windows 任务计划程序，请检查系统服务状态";
const TASK_UNAVAILABLE: &str = "无法读取当前账户的开机任务，请检查任务计划程序及账户权限";
const TASK_FAILED: &str = "计划任务操作失败或存在冲突登记";

// Only the initial, read-only login checks are retried. In particular a slow
// helper, an ownership mismatch or a possibly committed mutation must never
// be replayed. A failed query is not evidence that there is no task.
pub fn startup_read<T>(
    mut read: impl FnMut() -> Result<T, &'static str>,
    mut pause: impl FnMut(Duration),
) -> Result<T, &'static str> {
    let started = Instant::now();
    for delay_ms in [350, 1200] {
        match read() {
            Err(LOOKUP_FAILED | SCHEDULER_UNAVAILABLE | TASK_UNAVAILABLE)
                if started.elapsed() < Duration::from_secs(4) =>
            {
                pause(Duration::from_millis(delay_ms));
            }
            result => return result,
        }
    }
    read()
}

fn phase_error(phase: &str) -> &'static str {
    match phase {
        "identity" => "请使用登记任务的 Windows 账户，以普通权限启动桌面程序",
        "paths" => "无法确认开机任务的安装位置，请核对系统安装目录和用户数据目录",
        "scheduler" => SCHEDULER_UNAVAILABLE,
        "lookup" => TASK_UNAVAILABLE,
        "ownership" => "开机任务的身份、权限或配置与预期不符，请检查原登记任务",
        "snapshot" => "无法核实操作后的任务状态，请刷新确认，避免重复登记",
        "mutation" => "计划任务操作未确认，请核对任务状态、账户凭据和系统任务历史记录",
        _ => TASK_FAILED,
    }
}

/// One short-lived request in the same verified directory as the interactive
/// manager's instance lock. The task's fixed command line never changes.
pub struct IdentityProbe {
    _request: std::fs::File,
    reply: PathBuf,
    nonce: String,
}

impl IdentityProbe {
    pub fn new(root: &Path) -> Result<Self, &'static str> {
        use std::{io::Write, os::windows::fs::OpenOptionsExt};
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_DELETE_ON_CLOSE;
        super::windows_privacy::check_boot_directory(root).map_err(|_| "无法验证服务目录归属")?;
        let nonce = format!("{:032x}", rand::random::<u128>());
        let mut request = std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .custom_flags(FILE_FLAG_DELETE_ON_CLOSE)
            .open(root.join("desktop-boot-check"))
            .map_err(|_| "无法创建验证请求，请确认没有其他验证正在运行")?;
        request
            .write_all(nonce.as_bytes())
            .and_then(|_| request.sync_all())
            .map_err(|_| "无法保存验证请求")?;
        Ok(Self {
            _request: request,
            reply: root.join("desktop-boot-reply"),
            nonce,
        })
    }

    pub fn answered(&self) -> bool {
        super::windows_privacy::read_private_file(&self.reply, 32)
            .is_ok_and(|reply| reply == self.nonce.as_bytes())
    }
}

impl Drop for IdentityProbe {
    fn drop(&mut self) {
        if self.answered() {
            let _ = std::fs::remove_file(&self.reply);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initial_lookup_retries_only_transient_scheduler_queries() {
        let mut outcomes = [Err(LOOKUP_FAILED), Err(SCHEDULER_UNAVAILABLE), Ok(true)].into_iter();
        let mut pauses = Vec::new();
        let result = startup_read(
            || outcomes.next().expect("excessive retries"),
            |duration| pauses.push(duration.as_millis()),
        );
        assert_eq!(result, Ok(true));
        assert_eq!(pauses, [350, 1200]);
        let mut attempts = 0;
        let failed = startup_read(
            || {
                attempts += 1;
                Err::<bool, _>(TASK_UNAVAILABLE)
            },
            |_| (),
        );
        assert_eq!(failed, Err(TASK_UNAVAILABLE));
        assert_eq!(attempts, 3);
        for phase in [
            "identity",
            "ownership",
            "paths",
            "snapshot",
            "mutation",
            "unknown",
        ] {
            assert_eq!(
                startup_read(
                    || Err::<bool, _>(phase_error(phase)),
                    |_| panic!("unexpected retry")
                ),
                Err(phase_error(phase)),
            );
        }
        assert_eq!(phase_error("user text"), TASK_FAILED);
    }

    #[test]
    fn verify_command_fits_and_only_fresh_acknowledgements_count() {
        let root = std::env::temp_dir().join(format!("pilot-probe-{}", rand::random::<u64>()));
        super::super::windows_privacy::create_directory(&root).unwrap();
        super::super::windows_privacy::own_fixture(&root, true).unwrap();
        let check = root.join("desktop-boot-check");
        let reply = root.join("desktop-boot-reply");
        let exe = Path::new(r"C:\Program Files\FRP Pilot\frp-pilot.exe");
        let long_path = root.join("a".repeat(160));
        assert!(command(Operation::Verify, exe, &long_path, "").is_ok());
        {
            let probe = IdentityProbe::new(&root).unwrap();
            super::super::windows_privacy::own_fixture(&check, false).unwrap();
            assert!(IdentityProbe::new(&root).is_err());
            assert!(!probe.answered());
            std::fs::write(&reply, "0".repeat(32)).unwrap();
            super::super::windows_privacy::own_fixture(&reply, false).unwrap();
            assert!(!probe.answered());
            let nonce = super::super::windows_privacy::read_private_file(&check, 32).unwrap();
            std::fs::write(&reply, nonce).unwrap();
            assert!(probe.answered());
        }
        assert!(!check.exists() && !reply.exists());
        std::fs::remove_dir(root).unwrap();
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Operation {
    Status,
    Register,
    Start,
    Verify,
    Disable,
    Enable,
    Remove,
}
impl Operation {
    fn name(self) -> &'static str {
        match self {
            Self::Status => "Status",
            Self::Register => "Register",
            Self::Start => "Start",
            Self::Verify => "Verify",
            Self::Disable => "Disable",
            Self::Enable => "Enable",
            Self::Remove => "Remove",
        }
    }
}
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Snapshot {
    pub state: String,
    pub enabled: bool,
    pub created: bool,
    pub result: i64,
    pub instances: u32,
}
impl Snapshot {
    pub fn missing(&self) -> bool {
        self.state == "missing"
    }
    pub fn active(&self) -> bool {
        self.instances != 0 || matches!(self.state.as_str(), "running" | "queued")
    }
}
fn quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}
fn command(
    operation: Operation,
    executable: &Path,
    dir: &Path,
    test_id: &str,
) -> Result<String, &'static str> {
    let sid =
        super::windows_privacy::current_sid_string().map_err(|_| "无法验证 Windows 用户身份")?;
    let exe = executable.to_str().ok_or("程序路径无效")?;
    let dir = dir.to_str().ok_or("用户数据目录无效")?;
    // Leave headroom for long profile paths in the UTF-16 encoded command.
    let script_body = SCRIPT
        .lines()
        .map(str::trim_start)
        .filter(|line| !line.starts_with('#'))
        .collect::<Vec<_>>()
        .join("\n");
    let script = format!("$script:FrpPhase='preflight'; try {{ & {{\n{script_body}\n}} -Operation {} -ExecutablePath {} -DataDir {} -ExpectedSid {} -TestId {}; exit 0 }} catch {{ Write-Output ('FRP_TASK_ERROR '+$script:FrpPhase+' '+[string]$_.Exception.HResult); exit 1 }}",
        quote(operation.name()), quote(exe), quote(dir), quote(&sid), quote(test_id));
    let bytes: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let encoded = STANDARD.encode(bytes);
    if encoded.len() > 28_000 {
        return Err("计划任务参数过长，请使用较短安装路径");
    }
    Ok(encoded)
}

fn powershell() -> Result<PathBuf, &'static str> {
    let mut path = vec![0u16; 32768];
    let size = unsafe { GetSystemDirectoryW(path.as_mut_ptr(), path.len() as u32) } as usize;
    if size == 0 || size >= path.len() {
        return Err("无法定位 Windows 系统 PowerShell");
    }
    let path = String::from_utf16(&path[..size]).map_err(|_| "Windows 系统路径无效")?;
    Ok(PathBuf::from(path)
        .join("WindowsPowerShell")
        .join("v1.0")
        .join("powershell.exe"))
}

/// Query the exact normal current-SID boot task without applying constraints
/// that are relevant only when a task actually exists (S4U user/path checks).
/// This is the same read-only lookup as the embedded installer guard.
pub fn normal_task_exists() -> Result<bool, &'static str> {
    let bytes: Vec<u8> = NORMAL_GUARD
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    let encoded = STANDARD.encode(bytes);
    let mut child = Command::new(powershell()?)
        .args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-EncodedCommand",
            &encoded,
        ])
        .creation_flags(0x08000000)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| "无法查询系统计划任务")?;
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                return match status.code() {
                    Some(0) => Ok(false),
                    Some(2) => Ok(true),
                    _ => {
                        eprintln!(
                            "Task Scheduler normal lookup failed: exit={:?}",
                            status.code()
                        );
                        Err(LOOKUP_FAILED)
                    }
                }
            }
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(100)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("计划任务存在性查询超时");
            }
        }
    }
}

fn direct(encoded: &str, mutating: bool) -> Result<Snapshot, &'static str> {
    let result = direct_inner(encoded, mutating);
    // A helper can commit before failing its final ownership/snapshot check.
    // Any unsuccessful mutating response is ambiguous, not only a timeout.
    if mutating && result.is_err() {
        MUTATION_UNCERTAIN.store(true, Ordering::Release);
    }
    result
}

fn direct_inner(encoded: &str, mutating: bool) -> Result<Snapshot, &'static str> {
    let mut child = Command::new(powershell()?)
        .args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-EncodedCommand",
            encoded,
        ])
        .creation_flags(0x08000000)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| "无法启动系统任务管理工具")?;
    let deadline = Instant::now() + Duration::from_secs(25);
    let exited = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(100)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                if mutating {
                    MUTATION_UNCERTAIN.store(true, Ordering::Release);
                }
                return Err("计划任务操作超时，请重新检查状态");
            }
        }
    };
    let mut bytes = Vec::new();
    child
        .stdout
        .take()
        .ok_or("计划任务响应缺失")?
        .take(4097)
        .read_to_end(&mut bytes)
        .map_err(|_| "计划任务响应无效")?;
    if bytes.len() > 4096 {
        return Err("计划任务响应无效");
    }
    if !exited.success() {
        // Only known static phase and numeric HRESULT, never raw exception,
        // command line, user path or script output.
        let mut diagnostic = TASK_FAILED;
        for line in String::from_utf8_lossy(&bytes).lines().take(8) {
            let mut fields = line.split_whitespace();
            match fields.next() {
                Some("FRP_TASK_ERROR") => {
                    if let (Some(phase), Some(code)) = (fields.next(), fields.next()) {
                        if matches!(
                            phase,
                            "preflight"
                                | "identity"
                                | "paths"
                                | "scheduler"
                                | "lookup"
                                | "ownership"
                                | "mutation"
                                | "snapshot"
                        ) && code.parse::<i32>().is_ok()
                            && fields.next().is_none()
                        {
                            eprintln!(
                                "Task Scheduler operation failed: phase={phase}, HRESULT={code}"
                            );
                            diagnostic = phase_error(phase);
                        }
                    }
                }
                Some("FRP_TASK_IDENTITY") => {
                    if let (Some(matched), Some(ordinary), Some(rid500)) =
                        (fields.next(), fields.next(), fields.next())
                    {
                        if matches!(matched, "match=true" | "match=false")
                            && matches!(ordinary, "ordinary=true" | "ordinary=false")
                            && matches!(rid500, "rid500=true" | "rid500=false")
                            && fields.next().is_none()
                        {
                            eprintln!("Task Scheduler identity: {matched} {ordinary} {rid500}");
                        }
                    }
                }
                _ => {}
            }
        }
        return Err(diagnostic);
    }
    let state: Snapshot = serde_json::from_slice(&bytes).map_err(|_| "计划任务响应无效")?;
    if !matches!(
        state.state.as_str(),
        "missing" | "disabled" | "ready" | "running" | "queued"
    ) {
        return Err("计划任务状态未知");
    }
    Ok(state)
}

pub fn call(
    operation: Operation,
    exe: &Path,
    dir: &Path,
    test_id: &str,
    _allow_elevation: bool,
) -> Result<Snapshot, &'static str> {
    if operation != Operation::Status && MUTATION_UNCERTAIN.load(Ordering::Acquire) {
        return Err("上一次任务操作状态不确定，请先重新打开程序并核对");
    }
    let encoded = command(operation, exe, dir, test_id)?;
    // No encoded command or caller-controlled path is elevated. The dedicated
    // user can operate the task only through its assigned scheduler DACL.
    direct(&encoded, operation != Operation::Status)
}

/// Launch only the installed, byte-for-byte bundled enrollment utility.
/// Windows owns both UAC and credential collection; no password crosses the UI.
pub fn enroll(exe: &Path) -> Result<(), &'static str> {
    if MUTATION_UNCERTAIN.load(Ordering::Acquire) {
        return Err("上一次系统登记尚未确认结束，请重新打开程序并核对计划任务");
    }
    use std::os::windows::{ffi::OsStrExt, fs::OpenOptionsExt};
    use windows_sys::Win32::{
        Foundation::CloseHandle,
        System::Threading::{GetExitCodeProcess, WaitForSingleObject},
        UI::Shell::{
            ShellExecuteExW, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
        },
    };
    // Resolve the machine install root from HKLM, never the caller's mutable
    // ProgramFiles environment variable. A development/user-writable copy
    // cannot turn this bridge into an elevated script launcher.
    let program_files = windows_registry::LOCAL_MACHINE
        .open(r"SOFTWARE\Microsoft\Windows\CurrentVersion")
        .and_then(|key| key.get_string("ProgramFilesDir"))
        .map_err(|_| "无法定位受保护的系统安装目录")?;
    let expected_exe = PathBuf::from(program_files)
        .join("FRP Pilot")
        .join("frp-pilot.exe");
    if std::fs::canonicalize(exe).ok() != std::fs::canonicalize(&expected_exe).ok()
        || !expected_exe.is_file()
    {
        return Err("登录前开机启动需要使用安装到 Program Files 的完整安装包");
    }
    let script = exe
        .parent()
        .ok_or("程序安装目录无效")?
        .join("boot-enrollment.ps1");
    let expected = include_bytes!("../boot-enrollment.ps1");
    // Deny write/delete sharing until the helper exits, so the verified
    // script cannot be replaced between verification and the UAC launch.
    let mut script_lock = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(&script)
        .map_err(|_| "系统登记工具缺失或正在更新")?;
    let mut actual = Vec::new();
    (&mut script_lock)
        .take(128 * 1024)
        .read_to_end(&mut actual)
        .map_err(|_| "无法验证系统登记工具")?;
    if actual.as_slice() != expected.as_slice() {
        return Err("请先安装新版完整安装包：系统登记工具缺失或版本不匹配");
    }
    let script_text = script.to_str().ok_or("系统登记工具路径无效")?;
    if script_text.contains(['"', '\r', '\n']) {
        return Err("系统登记工具路径无效");
    }
    let sid =
        super::windows_privacy::current_sid_string().map_err(|_| "无法确认当前 Windows 用户")?;
    if !sid
        .bytes()
        .all(|b| b.is_ascii_digit() || b == b'S' || b == b'-')
    {
        return Err("当前用户标识无效");
    }
    let parameters=format!("-NoLogo -NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File \"{script_text}\" -OwnerSid {sid}");
    let wide = |s: &std::ffi::OsStr| s.encode_wide().chain([0]).collect::<Vec<u16>>();
    let file = wide(powershell()?.as_os_str());
    let params = wide(std::ffi::OsStr::new(&parameters));
    let verb = wide(std::ffi::OsStr::new("runas"));
    use windows_sys::Win32::System::Com::{
        CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED,
    };
    struct ComApartment;
    impl Drop for ComApartment {
        fn drop(&mut self) {
            unsafe {
                CoUninitialize();
            }
        }
    }
    if unsafe { CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32) } < 0 {
        return Err("无法初始化 Windows 系统授权组件");
    }
    let _apartment = ComApartment;
    let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
    info.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC;
    info.lpVerb = verb.as_ptr();
    info.lpFile = file.as_ptr();
    info.lpParameters = params.as_ptr();
    info.nShow = 0; // SW_HIDE: UAC and Get-Credential remain system-owned dialogs.
    if unsafe { ShellExecuteExW(&mut info) } == 0 {
        return Err("管理员授权已取消或系统无法启动登记工具");
    }
    if info.hProcess.is_null() {
        MUTATION_UNCERTAIN.store(true, Ordering::Release);
        return Err("系统登记工具未返回状态");
    }
    let result = unsafe { WaitForSingleObject(info.hProcess, 150_000) };
    let mut exit = 1;
    let success =
        result == 0 && unsafe { GetExitCodeProcess(info.hProcess, &mut exit) } != 0 && exit == 0;
    unsafe {
        CloseHandle(info.hProcess);
    }
    if result != 0 {
        // The elevated Windows credential dialog may still be open. Do not
        // issue another registration or force-kill an administrator's helper.
        MUTATION_UNCERTAIN.store(true, Ordering::Release);
        return Err("系统登记仍未结束，请完成或取消 Windows 凭据框后重新打开程序核对");
    }
    if success {
        Ok(())
    } else {
        MUTATION_UNCERTAIN.store(true, Ordering::Release);
        Err("开机任务登记未完成：请核对 Windows 密码、批处理登录权限及安装位置")
    }
}
