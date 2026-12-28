//! Current-user Windows Run registration. The generic autostart library's
//! Dynamic default may touch HKLM on an elevated process; even CurrentUser
//! disable removes HKLM first. This adapter never writes machine-wide state.
use windows_registry::{Key, Type, Value, CURRENT_USER, LOCAL_MACHINE};

const RUN: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Run";
const APPROVAL: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
const NOT_FOUND: i32 = 0x80070002_u32 as i32;
const UNKNOWN_APPROVAL: &str = "无法识别 Windows 启动审批状态，请在系统的「应用 → 启动」中核对";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LoginStatus {
    pub registered: bool,
    pub blocked_by_windows: bool,
}

impl LoginStatus {
    pub fn enabled(self) -> bool {
        self.registered && !self.blocked_by_windows
    }
}

fn command_line(path: &std::path::Path) -> Result<String, &'static str> {
    let path = path.to_str().ok_or("无法读取程序安装路径")?;
    if path.is_empty() || path.contains(['\0', '"']) {
        return Err("程序安装路径无效");
    }
    Ok(format!("\"{path}\" --tray-only"))
}

fn value(key: &Key, subkey: &str, name: &str) -> Result<Option<Value>, &'static str> {
    match key.open(subkey).and_then(|key| key.get_value(name)) {
        Ok(value) => Ok(Some(value)),
        Err(e) if e.code().0 == NOT_FOUND => Ok(None),
        Err(_) => Err("无法读取系统启动登记"),
    }
}

fn owned_run(name: &str, command: &str) -> Result<bool, &'static str> {
    // Prior elevated Dynamic registration must be handled by its administrator;
    // this per-user app does not silently remove or shadow that entry.
    if value(&LOCAL_MACHINE, RUN, name)?.is_some() {
        return Err("存在全系统启动登记，请先由管理员检查");
    }
    let Some(current) = value(&CURRENT_USER, RUN, name)? else {
        return Ok(false);
    };
    if current.ty() != Type::String || String::try_from(current).ok().as_deref() != Some(command) {
        return Err("存在其他启动登记，请先手动核对");
    }
    Ok(true)
}

// Explorer's StartupApproved state is OS-managed. Do not override it; an
// existing disabled record requires re-enabling through system settings.
// It can outlive a Run entry across upgrades or uninstall/reinstall.
fn approval(name: &str) -> Result<bool, &'static str> {
    let Some(value) = value(&CURRENT_USER, APPROVAL, name)? else {
        return Ok(true);
    };
    if value.ty() != Type::Bytes {
        return Err(UNKNOWN_APPROVAL);
    }
    approved_bytes(&value)
}

fn approved_bytes(bytes: &[u8]) -> Result<bool, &'static str> {
    // Explorer's binary layout is undocumented. Recognize known pairs,
    // ignore the FILETIME and never guess from a new record's low bit.
    if bytes.len() != 12 {
        return Err(UNKNOWN_APPROVAL);
    }
    match u32::from_le_bytes(bytes[..4].try_into().unwrap()) {
        2 | 6 | 8 => Ok(true),
        3 | 7 | 9 => Ok(false),
        _ => Err(UNKNOWN_APPROVAL),
    }
}

pub fn status(name: &str) -> Result<LoginStatus, &'static str> {
    let command = command_line(&std::env::current_exe().map_err(|_| "无法读取程序安装路径")?)?;
    Ok(LoginStatus {
        registered: owned_run(name, &command)?,
        blocked_by_windows: !approval(name)?,
    })
}

pub fn enabled(name: &str) -> Result<bool, &'static str> {
    Ok(status(name)?.enabled())
}

// Only the explicit Settings action may restore a disabled entry. The same
// Run value name makes the existing OS choice visible in Startup Apps again.
// Internal rollback and unattended checks still require effective startup.
pub fn register(name: &str, allow_pending: bool) -> Result<LoginStatus, &'static str> {
    let before = status(name)?;
    if before.blocked_by_windows && !allow_pending {
        return Err("Windows 已禁用此启动项，请在系统启动应用设置中启用");
    }
    if before.registered {
        return Ok(before);
    }
    let command = command_line(&std::env::current_exe().map_err(|_| "无法读取程序安装路径")?)?;
    let key = CURRENT_USER
        .create(RUN)
        .map_err(|_| "无法创建当前用户启动登记")?;
    key.set_string(name, &command)
        .map_err(|_| "无法写入当前用户启动登记")?;
    let after = status(name);
    if after.is_ok_and(|state| state.registered && (allow_pending || state.enabled())) {
        return after;
    }
    // Restore only our own exact value, never another app's concurrent edit.
    if owned_run(name, &command).ok() == Some(true) {
        let _ = key.remove_value(name);
    }
    Err(after.err().unwrap_or("启动登记验证失败，已尝试还原"))
}

pub fn set(name: &str, desired: bool) -> Result<(), &'static str> {
    if desired {
        return register(name, false).map(|_| ());
    }
    let command = command_line(&std::env::current_exe().map_err(|_| "无法读取程序安装路径")?)?;
    if !owned_run(name, &command)? {
        return Ok(());
    }
    // Remove only the exact owned HKCU value; do not touch StartupApproved
    // or HKLM so Windows' independent user choice remains intact.
    let key = CURRENT_USER
        .options()
        .write()
        .open(RUN)
        .map_err(|_| "无法访问当前用户启动登记")?;
    key.remove_value(name)
        .map_err(|_| "无法移除当前用户启动登记")?;
    if owned_run(name, &command).ok() == Some(false) {
        return Ok(());
    }
    // Avoid overwriting any concurrent replacement.
    if matches!(value(&CURRENT_USER, RUN, name), Ok(None)) {
        let _ = key.set_string(name, &command);
    }
    Err("启动登记移除验证失败，已尝试还原")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn quoted_current_user_command_and_approval() {
        assert_eq!(
            command_line(std::path::Path::new(
                r"C:\Users\Test User\FRP Pilot\frp-pilot-desktop.exe"
            ))
            .unwrap(),
            r#""C:\Users\Test User\FRP Pilot\frp-pilot-desktop.exe" --tray-only"#
        );
        for flag in [2, 3, 6, 7, 8, 9] {
            let bytes = [flag, 0, 0, 0, 1, 2, 3, 4, 5, 6, 7, 8];
            assert_eq!(approved_bytes(&bytes), Ok(flag % 2 == 0));
        }
        assert!(approved_bytes(&[2, 0, 0, 0]).is_err());
        assert!(approved_bytes(&[0xff; 12]).is_err());
    }

    #[test]
    fn restore_disabled_run_in_private_hive() {
        use std::{os::windows::ffi::OsStrExt, process::Command};
        use windows_sys::Win32::System::Registry::{
            RegLoadAppKeyW, RegOverridePredefKey, KEY_ALL_ACCESS, REG_PROCESS_APPKEY,
        };
        // Predefined key overrides are process-wide. Keep them out of sibling
        // tests and never exercise the real Startup Apps or Run keys.
        const CHILD: &str = "FRP_PILOT_PRIVATE_REGISTRY_TEST";
        if std::env::var_os(CHILD).is_none() {
            let result = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "windows_startup::tests::restore_disabled_run_in_private_hive",
                ])
                .env(CHILD, "1")
                .status()
                .unwrap();
            assert!(result.success());
            return;
        }
        let marker = format!("frp-pilot-{:032x}", rand::random::<u128>());
        let path = std::env::temp_dir().join(format!("{marker}.dat"));
        let file: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
        let mut root = std::ptr::null_mut();
        // SAFETY: The fresh process-private hive returns an owned handle.
        let code = unsafe {
            RegLoadAppKeyW(
                file.as_ptr(),
                &mut root,
                KEY_ALL_ACCESS,
                REG_PROCESS_APPKEY,
                0,
            )
        };
        assert_eq!(code, 0);
        let root = unsafe { Key::from_raw(root) };
        for (key, scope) in [(CURRENT_USER, "user"), (LOCAL_MACHINE, "machine")] {
            let mapped = root.create(scope).unwrap();
            mapped.create(&marker).unwrap();
            let code = unsafe { RegOverridePredefKey(key.as_raw(), mapped.as_raw()) };
            assert_eq!(code, 0);
            assert!(key.open(&marker).is_ok());
        }

        let name = "FRP Pilot";
        let approval = root.create(format!(r"user\{APPROVAL}")).unwrap();
        let blocked = [3, 0, 0, 0, 1, 2, 3, 4, 5, 6, 7, 8];
        approval.set_bytes(name, Type::Bytes, &blocked).unwrap();
        assert!(!status(name).unwrap().registered);
        assert!(set(name, true).is_err());
        assert!(!status(name).unwrap().registered);
        let pending = register(name, true).unwrap();
        assert!(pending.registered && pending.blocked_by_windows && !pending.enabled());
        assert_eq!(&*approval.get_value(name).unwrap(), &blocked);
        let run = root.open(format!(r"user\{RUN}")).unwrap();
        assert_eq!(
            run.get_string(name).unwrap(),
            command_line(&std::env::current_exe().unwrap()).unwrap()
        );
        // Simulate Windows Settings approval in the private hive only.
        let allowed = [2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        approval.set_bytes(name, Type::Bytes, &allowed).unwrap();
        assert!(enabled(name).unwrap());
        set(name, false).unwrap();
        assert!(!status(name).unwrap().registered);
        assert_eq!(&*approval.get_value(name).unwrap(), &allowed);
        for key in [CURRENT_USER, LOCAL_MACHINE] {
            let code = unsafe { RegOverridePredefKey(key.as_raw(), std::ptr::null_mut()) };
            assert_eq!(code, 0);
        }
        drop((run, approval, root));
        for extension in ["dat", "dat.LOG1", "dat.LOG2"] {
            let _ = std::fs::remove_file(path.with_extension(extension));
        }
    }
}
