//! Current-user Windows Run registration. The generic autostart library's
//! Dynamic default may touch HKLM on an elevated process; even CurrentUser
//! disable removes HKLM first. This adapter never writes machine-wide state.
use windows_registry::{Key, Type, Value, CURRENT_USER, LOCAL_MACHINE};

const RUN: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Run";
const APPROVAL: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
const NOT_FOUND: i32 = 0x80070002_u32 as i32;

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
// Recognize only the known binary enabled record (missing means default).
fn approval(name: &str) -> Result<bool, &'static str> {
    let Some(value) = value(&CURRENT_USER, APPROVAL, name)? else {
        return Ok(true);
    };
    if value.ty() != Type::Bytes || value.len() != 12 {
        return Err("无法识别 Windows 启动审批状态");
    }
    Ok(approved_bytes(&value))
}

fn approved_bytes(bytes: &[u8]) -> bool {
    // Windows keeps a FILETIME in bytes 4..12 after a user changes this
    // setting. The timestamp is not part of the enabled/disabled flag.
    bytes.len() == 12 && u32::from_le_bytes(bytes[..4].try_into().unwrap()) == 2
}

pub fn enabled(name: &str) -> Result<bool, &'static str> {
    let command = command_line(&std::env::current_exe().map_err(|_| "无法读取程序安装路径")?)?;
    if !owned_run(name, &command)? {
        return Ok(false);
    }
    approval(name)
}

pub fn set(name: &str, desired: bool) -> Result<(), &'static str> {
    let command = command_line(&std::env::current_exe().map_err(|_| "无法读取程序安装路径")?)?;
    let original = owned_run(name, &command)?;
    if desired {
        if !approval(name)? {
            return Err("Windows 已禁用此启动项，请在系统启动应用设置中启用");
        }
        if original {
            return Ok(());
        }
        let key = CURRENT_USER
            .create(RUN)
            .map_err(|_| "无法创建当前用户启动登记")?;
        key.set_string(name, &command)
            .map_err(|_| "无法写入当前用户启动登记")?;
        if enabled(name).ok() == Some(true) {
            return Ok(());
        }
        // Restore only our own exact value, never another app's concurrent edit.
        if owned_run(name, &command).ok() == Some(true) {
            let _ = key.remove_value(name);
        }
        return Err("启动登记验证失败，已尝试还原");
    }
    if !original {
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
        assert!(!approved_bytes(&[3u8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]));
        assert!(approved_bytes(&[2u8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]));
        assert!(approved_bytes(&[2u8, 0, 0, 0, 1, 2, 3, 4, 5, 6, 7, 8]));
    }
}
