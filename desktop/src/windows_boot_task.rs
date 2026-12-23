//! Native front-end to one embedded, fixed Task Scheduler registration script.
//! UAC only for task registration; the manager itself runs at LUA under same SID.
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::Deserialize;
use std::{
    io::Read,
    os::windows::{ffi::OsStrExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, WAIT_OBJECT_0},
    System::{
        SystemInformation::GetSystemDirectoryW,
        Threading::{GetExitCodeProcess, WaitForSingleObject},
    },
    UI::{
        Shell::{ShellExecuteExW, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW},
        WindowsAndMessaging::SW_HIDE,
    },
};
const SCRIPT: &str = include_str!("windows_boot_task.ps1");
const NORMAL_GUARD: &str = include_str!("windows_boot_guard.ps1");
// A timed-out COM/UAC operation may still have mutated the Scheduler. Block
// any new mutation in this launcher; query only until user reopens and reviews.
static MUTATION_UNCERTAIN: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
use std::sync::atomic::Ordering;
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Operation {
    Status,
    Register,
    Start,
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
    let script = format!("$script:FrpPhase='preflight'; try {{ & {{\n{SCRIPT}\n}} -Operation {} -ExecutablePath {} -DataDir {} -ExpectedSid {} -TestId {}; exit 0 }} catch {{ Write-Output ('FRP_TASK_ERROR '+$script:FrpPhase+' '+[string]$_.Exception.HResult); exit 1 }}",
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
                        Err("计划任务存在性查询失败；无法确认安全启动模式")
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
        return Err("计划任务操作失败或存在冲突登记");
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

fn elevated(encoded: &str) -> Result<(), &'static str> {
    let exe: Vec<u16> = powershell()?.as_os_str().encode_wide().chain([0]).collect();
    let verb: Vec<u16> = "runas".encode_utf16().chain([0]).collect();
    let args: Vec<u16> = format!("-NoLogo -NoProfile -NonInteractive -EncodedCommand {encoded}")
        .encode_utf16()
        .chain([0])
        .collect();
    // Process handle observes actual exit; UAC cancel and other-user admin are
    // failures. No arbitrary path/operation or password forwarded.
    let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
    info.fMask = SEE_MASK_NOCLOSEPROCESS;
    info.lpVerb = verb.as_ptr();
    info.lpFile = exe.as_ptr();
    info.lpParameters = args.as_ptr();
    info.nShow = SW_HIDE;
    if unsafe { ShellExecuteExW(&mut info) } == 0 || info.hProcess.is_null() {
        return Err("管理员授权取消或系统计划任务操作失败");
    }
    let waited = unsafe { WaitForSingleObject(info.hProcess, 120000) };
    let mut code = 1;
    let ok = waited == WAIT_OBJECT_0
        && unsafe { GetExitCodeProcess(info.hProcess, &mut code) } != 0
        && code == 0;
    unsafe {
        CloseHandle(info.hProcess);
    }
    if waited != WAIT_OBJECT_0 {
        MUTATION_UNCERTAIN.store(true, Ordering::Release);
    }
    if !ok {
        return Err("管理员操作未确认成功，请重新检查计划任务状态");
    }
    Ok(())
}

pub fn call(
    operation: Operation,
    exe: &Path,
    dir: &Path,
    test_id: &str,
    allow_elevation: bool,
) -> Result<Snapshot, &'static str> {
    if operation != Operation::Status && MUTATION_UNCERTAIN.load(Ordering::Acquire) {
        return Err("上一次任务操作状态不确定，请先重新打开程序并核对");
    }
    let encoded = command(operation, exe, dir, test_id)?;
    // Ordinary task query/start/stop control stays unprivileged. Only explicit
    // registration/removal/settings actions may request same-user UAC.
    match direct(&encoded, operation != Operation::Status) {
        Ok(state) => Ok(state),
        Err(_error)
            if allow_elevation
                && !MUTATION_UNCERTAIN.load(Ordering::Acquire)
                && matches!(
                    operation,
                    Operation::Register
                        | Operation::Disable
                        | Operation::Enable
                        | Operation::Remove
                ) =>
        {
            elevated(&encoded)?;
            let mut state = direct(&command(Operation::Status, exe, dir, test_id)?, false)?;
            state.created = operation == Operation::Register && !state.missing();
            Ok(state)
        }
        Err(error) => Err(error),
    }
}
