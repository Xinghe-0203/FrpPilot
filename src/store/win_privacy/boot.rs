//! A Task Scheduler batch logon can supply an elevated primary token even
//! when registration requested LUA. The bootstrapper never opens the profile.
//! Only the verified, same-user, medium-integrity child may run the service.
use super::*;
use std::{ffi::OsString, mem::size_of, os::windows::ffi::OsStringExt};
use windows_sys::Win32::{
    Foundation::{GENERIC_ALL, GENERIC_WRITE, WAIT_OBJECT_0},
    Security::{
        Authorization::ConvertStringSidToSidW, CreateRestrictedToken, CreateWellKnownSid,
        DISABLE_MAX_PRIVILEGE, LUA_TOKEN, SECURITY_MAX_SID_SIZE, SID_AND_ATTRIBUTES,
        SetTokenInformation, TOKEN_ADJUST_DEFAULT, TOKEN_ASSIGN_PRIMARY, TOKEN_DUPLICATE,
        TOKEN_MANDATORY_LABEL, TOKEN_OWNER, TokenIntegrityLevel, TokenOwner, TokenSessionId,
        WELL_KNOWN_SID_TYPE, WinMediumLabelSid,
    },
    Storage::FileSystem::{
        DELETE, FILE_APPEND_DATA, FILE_ATTRIBUTE_REPARSE_POINT, FILE_DELETE_CHILD,
        FILE_WRITE_ATTRIBUTES, FILE_WRITE_DATA, FILE_WRITE_EA, WRITE_OWNER,
    },
    System::{
        JobObjects::{
            CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
            SetInformationJobObject,
        },
        Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ, RegGetValueW},
        StationsAndDesktops::{
            CloseDesktop, CloseWindowStation, CreateDesktopW, CreateWindowStationW,
            GetProcessWindowStation, GetThreadDesktop, HDESK, HWINSTA, SetProcessWindowStation,
            SetThreadDesktop,
        },
        SystemServices::SE_GROUP_INTEGRITY,
        Threading::{
            CREATE_NO_WINDOW, CreateProcessAsUserW, DeleteProcThreadAttributeList,
            EXTENDED_STARTUPINFO_PRESENT, GetCurrentThreadId, GetExitCodeProcess, INFINITE,
            InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST,
            PROC_THREAD_ATTRIBUTE_JOB_LIST, PROCESS_INFORMATION, STARTUPINFOEXW,
            UpdateProcThreadAttribute, WaitForSingleObject,
        },
    },
    UI::WindowsAndMessaging::CWF_CREATE_ONLY,
};

type Failure = (i32, &'static str);
const ELEVATED: Failure = (42, "elevated-token");
const QUERY: Failure = (44, "token-query-failed");

fn session_id(token: &Handle) -> Result<u32> {
    let mut id = 0u32;
    let mut returned = 0;
    if unsafe {
        GetTokenInformation(
            token.0,
            TokenSessionId,
            (&mut id as *mut u32).cast(),
            size_of::<u32>() as u32,
            &mut returned,
        )
    } == 0
        || returned != size_of::<u32>() as u32
    {
        return Err(last_error());
    }
    Ok(id)
}

fn may_relaunch(refusal: TokenRefusal, child: bool, session: u32) -> Result<(), Failure> {
    match refusal {
        TokenRefusal::Account => Err((41, "unsupported-account")),
        TokenRefusal::Elevated if !child && session == 0 => Ok(()),
        TokenRefusal::Elevated => Err(ELEVATED),
        TokenRefusal::Integrity => Err((43, "non-medium-integrity")),
        TokenRefusal::Query => Err(QUERY),
    }
}

/// None means this process passed the original guard. Some is the exit
/// code of the child and must be returned directly to Task Scheduler.
pub(in crate::store) fn preflight(child: bool) -> Result<Option<i32>, Failure> {
    let token = process_token(TOKEN_QUERY).map_err(|_| QUERY)?;
    let Err(refusal) = verify_background_token(&token) else {
        return Ok(None);
    };
    may_relaunch(refusal, child, session_id(&token).map_err(|_| QUERY)?)?;
    let (exe, command) = installed_command(&token).map_err(|_| ELEVATED)?;
    let limited = reduced_token(&token).map_err(|_| (48, "token-restriction-failed"))?;
    let mut desktop = PrivateDesktop::new(&limited).map_err(|_| (50, "private-desktop-failed"))?;
    run_child(&limited, &exe, &command, &mut desktop.path)
        .map(Some)
        .map_err(|_| (49, "restricted-child-launch-failed"))
}

// Resolve the same two machine registry paths as boot-enrollment.ps1.
// In particular, neither %ProgramFiles% nor %LOCALAPPDATA% identifies a
// trusted installation. The data path is compared as text, never opened.
fn machine_path(key: &str, name: &str, flags: u32) -> Result<PathBuf> {
    let mut buffer = vec![0u16; 32768];
    let mut bytes = (buffer.len() * size_of::<u16>()) as u32;
    win_result(unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            wide_str(key).as_ptr(),
            wide_str(name).as_ptr(),
            flags,
            null_mut(),
            buffer.as_mut_ptr().cast(),
            &mut bytes,
        )
    })?;
    let words = bytes as usize / size_of::<u16>();
    if words < 2 || words > buffer.len() || buffer[words - 1] != 0 {
        bail!("invalid registry path");
    }
    Ok(OsString::from_wide(&buffer[..words - 1]).into())
}

fn command_for(
    program_files: &Path,
    profile: &Path,
    current_exe: &Path,
    args: &[OsString],
) -> Result<(PathBuf, String)> {
    use std::path::{Component, Prefix};
    for base in [program_files, profile] {
        let mut parts = base.components();
        if !matches!(parts.next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_)))
            || parts.next() != Some(Component::RootDir)
            || !parts.all(|part| matches!(part, Component::Normal(_)))
            || base
                .to_str()
                .is_none_or(|s| s.contains(['"', '\r', '\n', '\0']))
        {
            bail!("invalid machine path");
        }
    }
    let exe = program_files.join(r"FRP Pilot\frp-pilot.exe");
    let data = profile.join(r"AppData\Local\io.frppilot.desktop\service");
    if !current_exe
        .as_os_str()
        .eq_ignore_ascii_case(exe.as_os_str())
        || args.len() != 5
        || args[0] != "--desktop-background"
        || args[1] != "--bind"
        || args[2] != "127.0.0.1:0"
        || args[3] != "--data-dir"
        || !args[4].eq_ignore_ascii_case(data.as_os_str())
    {
        bail!("not the installed background action");
    }
    // Only the fixed strings above are used. Never forward a raw command
    // line to the new process or invoke a shell.
    let command = format!(
        "\"{}\" --desktop-background --bind 127.0.0.1:0 --data-dir \"{}\" --desktop-background-child",
        exe.display(),
        data.display()
    );
    Ok((exe, command))
}

fn machine_paths(token: &Handle) -> Result<(PathBuf, PathBuf)> {
    let sid = CurrentSid::from_token(token)?.string()?;
    let program_files = machine_path(
        r"SOFTWARE\Microsoft\Windows\CurrentVersion",
        "ProgramFilesDir",
        RRF_RT_REG_SZ,
    )?;
    let profile = machine_path(
        &format!(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\ProfileList\{sid}"),
        "ProfileImagePath",
        RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ,
    )?;
    Ok((program_files, profile))
}

fn installed_command(token: &Handle) -> Result<(PathBuf, String)> {
    let (program_files, profile) = machine_paths(token)?;
    let (exe, command) = command_for(
        &program_files,
        &profile,
        &std::env::current_exe()?,
        &std::env::args_os().skip(1).collect::<Vec<_>>(),
    )?;
    verify_install_paths(&[
        (program_files.as_path(), true),
        (exe.parent().context("invalid machine directory")?, true),
        (exe.as_path(), false),
    ])?;
    Ok((exe, command))
}

// Same owner/write policy as the installer. User-readable is expected,
// user-writable or redirected machine paths are never relaunched.
fn verify_install_paths(paths: &[(&Path, bool)]) -> Result<()> {
    use std::os::windows::fs::MetadataExt;
    let mut installer = null_mut();
    if unsafe {
        ConvertStringSidToSidW(
            windows_sys::core::w!("S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464"),
            &mut installer,
        )
    } == 0
    {
        return Err(last_error());
    }
    let _installer = LocalAllocation(installer);
    let writes = GENERIC_WRITE
        | GENERIC_ALL
        | DELETE
        | WRITE_DAC
        | WRITE_OWNER
        | FILE_WRITE_DATA
        | FILE_APPEND_DATA
        | FILE_WRITE_EA
        | FILE_WRITE_ATTRIBUTES
        | FILE_DELETE_CHILD;
    for &(path, directory) in paths {
        let meta = fs::symlink_metadata(path)?;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 || meta.is_dir() != directory
        {
            bail!("untrusted installation path");
        }
        let file = open_security(path, directory, READ_CONTROL)?;
        check_acl(&file, directory, writes, |sid| {
            !sid.is_null()
                && unsafe {
                    IsValidSid(sid) != 0
                        && (EqualSid(sid, installer) != 0
                            || IsWellKnownSid(sid, WinLocalSystemSid) != 0
                            || IsWellKnownSid(sid, WinBuiltinAdministratorsSid) != 0)
                }
        })?;
    }
    Ok(())
}

type SidStorage = [u32; SECURITY_MAX_SID_SIZE as usize / size_of::<u32>()];

fn known_sid(kind: WELL_KNOWN_SID_TYPE, storage: &mut SidStorage) -> Result<PSID> {
    let mut bytes = SECURITY_MAX_SID_SIZE;
    let sid = storage.as_mut_ptr().cast();
    if unsafe { CreateWellKnownSid(kind, null_mut(), sid, &mut bytes) } == 0 {
        return Err(last_error());
    }
    Ok(sid)
}

fn reduced_token(original: &Handle) -> Result<Handle> {
    // CreateRestrictedToken returns a handle with the same access rights
    // as its input. Ask for these rights only on the restricted launch path.
    let source =
        process_token(TOKEN_QUERY | TOKEN_DUPLICATE | TOKEN_ASSIGN_PRIMARY | TOKEN_ADJUST_DEFAULT)?;
    let mut admin = SidStorage::default();
    let deny = SID_AND_ATTRIBUTES {
        Sid: known_sid(WinBuiltinAdministratorsSid, &mut admin)?,
        Attributes: 0,
    };
    let mut raw = null_mut();
    if unsafe {
        CreateRestrictedToken(
            source.0,
            LUA_TOKEN | DISABLE_MAX_PRIVILEGE,
            1,
            &deny,
            0,
            null(),
            0,
            null(),
            &mut raw,
        )
    } == 0
    {
        return Err(last_error());
    }
    let limited = Handle(raw);
    let user = CurrentSid::from_token(original)?;
    let other = CurrentSid::from_token(&limited)?;
    if unsafe { EqualSid(user.sid(), other.sid()) } == 0
        || session_id(original)? != session_id(&limited)?
    {
        bail!("restricted token changed user or session");
    }
    // New data files must be owned by this account, not Administrators.
    let owner = TOKEN_OWNER { Owner: user.sid() };
    if unsafe {
        SetTokenInformation(
            limited.0,
            TokenOwner,
            (&owner as *const TOKEN_OWNER).cast(),
            size_of::<TOKEN_OWNER>() as u32,
        )
    } == 0
    {
        return Err(last_error());
    }
    #[repr(C)]
    struct MediumLabel {
        label: TOKEN_MANDATORY_LABEL,
        sid: SidStorage,
    }
    let mut medium: MediumLabel = unsafe { std::mem::zeroed() };
    medium.label.Label.Sid = known_sid(WinMediumLabelSid, &mut medium.sid)?;
    medium.label.Label.Attributes = SE_GROUP_INTEGRITY as u32;
    if unsafe {
        SetTokenInformation(
            limited.0,
            TokenIntegrityLevel,
            (&medium as *const MediumLabel).cast(),
            size_of::<MediumLabel>() as u32,
        )
    } == 0
    {
        return Err(last_error());
    }
    // The LUA_TOKEN flag alone does not prove elevation was cleared.
    // Reuse the exact strict check before creation and in child main().
    #[cfg(test)]
    eprintln!(
        "Elevation type before restriction {:?}, after {:?}",
        elevation_type(original),
        elevation_type(&limited)
    );
    verify_background_token(&limited).map_err(|e| anyhow!("restricted token rejected: {e:?}"))?;
    Ok(limited)
}

struct Attributes(LPPROC_THREAD_ATTRIBUTE_LIST);
impl Drop for Attributes {
    fn drop(&mut self) {
        unsafe { DeleteProcThreadAttributeList(self.0) }
    }
}

struct Station(HWINSTA);
impl Drop for Station {
    fn drop(&mut self) {
        unsafe { CloseWindowStation(self.0) };
    }
}

struct Desktop(HDESK);
impl Drop for Desktop {
    fn drop(&mut self) {
        unsafe { CloseDesktop(self.0) };
    }
}

// Both handles are borrowed, so never close them. SetProcessWindowStation
// affects the process, not just the calling thread. Only use this in the
// single-threaded bootstrap before creating the runtime or any windows.
struct OriginalDesktop {
    station: HWINSTA,
    desktop: HDESK,
    restored: bool,
}

impl OriginalDesktop {
    fn enter(station: &Station) -> Result<Self> {
        let old = unsafe { GetProcessWindowStation() };
        let desktop = unsafe { GetThreadDesktop(GetCurrentThreadId()) };
        if old.is_null() || desktop.is_null() || unsafe { SetProcessWindowStation(station.0) } == 0
        {
            return Err(last_error());
        }
        Ok(Self {
            station: old,
            desktop,
            restored: false,
        })
    }

    fn restore(&mut self) -> Result<()> {
        if !self.restored {
            // A thread desktop must belong to its process's current station.
            if unsafe { SetProcessWindowStation(self.station) } == 0
                || unsafe { SetThreadDesktop(self.desktop) } == 0
            {
                return Err(last_error());
            }
            self.restored = true;
        }
        Ok(())
    }
}

impl Drop for OriginalDesktop {
    fn drop(&mut self) {
        let _ = self.restore();
    }
}

// A null STARTUPINFO.lpDesktop makes CreateProcessAsUserW inherit the
// scheduler's desktop. A restricted token may have no access, and USER32
// can then fail initialization (0xC0000142) before child main() runs.
// https://learn.microsoft.com/windows/win32/api/processthreadsapi/nf-processthreadsapi-createprocessasuserw
// Use two private, noninteractive objects for this single launch only. Keep
// their handles alive for the entire job, closing the desktop first.
struct PrivateDesktop {
    _desktop: Desktop,
    _station: Station,
    path: Vec<u16>,
}

impl PrivateDesktop {
    fn new(token: &Handle) -> Result<Self> {
        if session_id(token)? != 0 {
            bail!("only a Session 0 task may create the boot desktop");
        }
        Self::create(token)
    }

    fn create(token: &Handle) -> Result<Self> {
        let user = CurrentSid::from_token(token)?.string()?;
        // A DACL alone is insufficient. An object created by a high-integrity
        // launcher may otherwise be unwritable by its medium-integrity child.
        // No existing station, desktop or application ACL is changed.
        let descriptor =
            new_descriptor(&format!("D:P(A;;GA;;;SY)(A;;GA;;;{user})S:(ML;;NW;;;ME)"))?;
        let security = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor.0,
            bInheritHandle: 0,
        };
        let name = format!("FrpPilot-{}", uuid::Uuid::new_v4().simple());
        let raw = unsafe {
            CreateWindowStationW(
                wide_str(&name).as_ptr(),
                CWF_CREATE_ONLY,
                GENERIC_ALL,
                &security,
            )
        };
        if raw.is_null() {
            return Err(last_error().context("create boot station"));
        }
        let station = Station(raw);
        let mut original = OriginalDesktop::enter(&station)?;
        let raw = unsafe {
            CreateDesktopW(
                windows_sys::core::w!("Default"),
                null(),
                null(),
                0,
                GENERIC_ALL,
                &security,
            )
        };
        let desktop = if raw.is_null() {
            Err(last_error().context("create boot desktop"))
        } else {
            Ok(Desktop(raw))
        };
        original.restore()?;
        Ok(Self {
            _desktop: desktop?,
            _station: station,
            path: wide_str(&format!(r"{name}\Default")),
        })
    }
}

fn run_child(token: &Handle, exe: &Path, command: &str, desktop: &mut [u16]) -> Result<i32> {
    if desktop.last() != Some(&0) {
        bail!("invalid desktop name");
    }
    // Assign at creation, so even an abrupt Task Scheduler stop cannot
    // leave a child between CreateProcess and AssignProcessToJobObject.
    let raw = unsafe { CreateJobObjectW(null(), null()) };
    if raw.is_null() {
        return Err(last_error());
    }
    let job = Handle(raw);
    let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    if unsafe {
        SetInformationJobObject(
            job.0,
            JobObjectExtendedLimitInformation,
            (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
    } == 0
    {
        return Err(last_error());
    }
    let mut bytes = 0;
    unsafe { InitializeProcThreadAttributeList(null_mut(), 1, 0, &mut bytes) };
    if bytes == 0 || bytes > 65536 {
        bail!("invalid launch attributes");
    }
    let mut buffer = vec![0usize; bytes.div_ceil(size_of::<usize>())];
    let list = buffer.as_mut_ptr().cast();
    if unsafe { InitializeProcThreadAttributeList(list, 1, 0, &mut bytes) } == 0 {
        return Err(last_error());
    }
    let attrs = Attributes(list);
    if unsafe {
        UpdateProcThreadAttribute(
            attrs.0,
            0,
            PROC_THREAD_ATTRIBUTE_JOB_LIST as usize,
            (&job.0 as *const HANDLE).cast(),
            size_of::<HANDLE>(),
            null_mut(),
            null(),
        )
    } == 0
    {
        return Err(last_error());
    }
    let mut startup: STARTUPINFOEXW = unsafe { std::mem::zeroed() };
    startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
    startup.StartupInfo.lpDesktop = desktop.as_mut_ptr();
    startup.lpAttributeList = attrs.0;
    let mut process: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
    let mut command = wide_str(command);
    if unsafe {
        CreateProcessAsUserW(
            token.0,
            wide(exe).as_ptr(),
            command.as_mut_ptr(),
            null(),
            null(),
            0,
            CREATE_NO_WINDOW | EXTENDED_STARTUPINFO_PRESENT,
            null(),
            wide(exe.parent().context("invalid executable path")?).as_ptr(),
            &startup.StartupInfo,
            &mut process,
        )
    } == 0
    {
        return Err(last_error());
    }
    let child = Handle(process.hProcess);
    drop(Handle(process.hThread));
    drop(attrs);
    let mut exit = 0;
    if unsafe { WaitForSingleObject(child.0, INFINITE) } != WAIT_OBJECT_0
        || unsafe { GetExitCodeProcess(child.0, &mut exit) } == 0
    {
        return Err(last_error());
    }
    Ok(exit as i32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::System::StationsAndDesktops::{GetUserObjectInformationW, UOI_NAME};

    fn object_name(handle: HANDLE) -> String {
        let mut name = [0u16; 512];
        let mut bytes = 0;
        assert_ne!(
            unsafe {
                GetUserObjectInformationW(
                    handle,
                    UOI_NAME,
                    name.as_mut_ptr().cast(),
                    size_of::<[u16; 512]>() as u32,
                    &mut bytes,
                )
            },
            0
        );
        let end = name.iter().position(|v| *v == 0).unwrap();
        String::from_utf16(&name[..end]).unwrap()
    }

    fn desktop_name() -> String {
        let station = object_name(unsafe { GetProcessWindowStation() });
        let desktop = object_name(unsafe { GetThreadDesktop(GetCurrentThreadId()) });
        format!(r"{station}\{desktop}")
    }

    #[test]
    fn private_desktop_selection_restores_broker_and_preserves_child_security() {
        // Station selection is process-global. Keep the test runner and
        // unrelated tests on their original desktop.
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                &format!(
                    "{}::desktop_worker",
                    module_path!().split_once("::").unwrap().1
                ),
                "--ignored",
                "--nocapture",
            ])
            .status()
            .unwrap();
        assert!(status.success());
    }

    #[test]
    #[ignore = "only run in an isolated bootstrap process"]
    fn desktop_worker() {
        if !std::env::args_os().any(|s| s == "--exact") {
            return;
        }
        let original = process_token(TOKEN_QUERY).unwrap();
        if matches!(
            verify_background_token(&original),
            Err(TokenRefusal::Account)
        ) {
            return;
        }
        let before = desktop_name();
        let limited = reduced_token(&original).unwrap();
        if session_id(&limited).unwrap() != 0 {
            assert!(PrivateDesktop::new(&limited).is_err());
        }
        // Exercise the exact creation code in the worker, including in a
        // dedicated CI test process outside of the scheduler's Session 0.
        let mut private = match PrivateDesktop::create(&limited) {
            Ok(value) => value,
            // Only administrators may specify a station name. The normal
            // desktop is deliberately not used as a fallback. An elevated
            // CI worker must exercise the full path below.
            // https://learn.microsoft.com/windows/win32/api/winuser/nf-winuser-createwindowstationw
            Err(e)
                if verify_background_token(&original).is_ok()
                    && e.to_string() == "create boot station"
                    && e.downcast_ref::<std::io::Error>()
                        .and_then(std::io::Error::raw_os_error)
                        == Some(windows_sys::Win32::Foundation::ERROR_ACCESS_DENIED as i32) =>
            {
                assert_eq!(desktop_name(), before);
                eprintln!("Named private station correctly refused for an ordinary user");
                return;
            }
            Err(e) => panic!("private station creation failed: {e:?}"),
        };
        assert_eq!(desktop_name(), before);
        let name = String::from_utf16(&private.path[..private.path.len() - 1]).unwrap();
        assert!(name.starts_with("FrpPilot-") && name.ends_with(r"\Default"));
        let exe = std::env::current_exe().unwrap();
        let command = format!(
            "\"{}\" --exact {}::restricted_child_probe --ignored --nocapture",
            exe.display(),
            module_path!().split_once("::").unwrap().1
        );
        assert_eq!(
            run_child(&limited, &exe, &command, &mut private.path).unwrap(),
            27
        );
        drop(private);
        assert_eq!(desktop_name(), before);
    }

    #[test]
    #[ignore = "read-only check of this Windows account and host installation ACLs"]
    fn installed_path_readonly_diagnostic() {
        let (program_files, profile) = machine_paths(&process_token(TOKEN_QUERY).unwrap()).unwrap();
        assert_eq!(
            program_files.as_os_str(),
            std::env::var_os("ProgramFiles").unwrap()
        );
        assert_eq!(
            profile.as_os_str(),
            std::env::var_os("USERPROFILE").unwrap()
        );
        let dir = program_files.join("FRP Pilot");
        let exe = dir.join("frp-pilot.exe");
        let mut paths = vec![(program_files.as_path(), true)];
        if dir.try_exists().unwrap() {
            paths.push((dir.as_path(), true));
        }
        if exe.try_exists().unwrap() {
            paths.push((exe.as_path(), false));
        }
        verify_install_paths(&paths).unwrap();
        eprintln!(
            "Checked machine installation ACLs: {} of 3 paths present",
            paths.len()
        );
    }

    #[test]
    fn only_initial_session_zero_elevation_may_retry() {
        assert!(may_relaunch(TokenRefusal::Elevated, false, 0).is_ok());
        assert_eq!(may_relaunch(TokenRefusal::Elevated, true, 0), Err(ELEVATED));
        assert_eq!(
            may_relaunch(TokenRefusal::Elevated, false, 1),
            Err(ELEVATED)
        );
        for refusal in [
            TokenRefusal::Account,
            TokenRefusal::Integrity,
            TokenRefusal::Query,
        ] {
            assert!(may_relaunch(refusal, false, 0).is_err());
        }
    }

    #[test]
    fn only_install_action_for_the_exact_profile_can_relaunch() {
        let program_files = Path::new(r"C:\Program Files");
        let profile = Path::new(r"C:\Users\用户 姓名");
        let exe = program_files.join(r"FRP Pilot\frp-pilot.exe");
        let mut args = vec![
            OsString::from("--desktop-background"),
            "--bind".into(),
            "127.0.0.1:0".into(),
            "--data-dir".into(),
            profile
                .join(r"AppData\Local\io.frppilot.desktop\service")
                .into(),
        ];
        let launch =
            |path: &Path, args: &[OsString]| command_for(program_files, profile, path, args);
        let (_, command) = launch(&exe, &args).unwrap();
        assert_eq!(
            command,
            r#""C:\Program Files\FRP Pilot\frp-pilot.exe" --desktop-background --bind 127.0.0.1:0 --data-dir "C:\Users\用户 姓名\AppData\Local\io.frppilot.desktop\service" --desktop-background-child"#
        );
        assert!(launch(Path::new(r"C:\Users\user\frp-pilot.exe"), &args).is_err());
        assert!(launch(&exe, &args[..4]).is_err());
        args.push("--desktop-background-child".into());
        assert!(launch(&exe, &args).is_err());
        args.pop();
        args[4] = r"C:\Users\Different\AppData\Local\io.frppilot.desktop\service".into();
        assert!(launch(&exe, &args).is_err());
        args[4] = r#"C:\data" --allow-remote"#.into();
        assert!(launch(&exe, &args).is_err());
    }

    // Isolated Windows API integration: restrict only our own test token,
    // then run this test binary in a job. No GUI, scheduled task or install.
    #[test]
    fn restricted_child_preserves_identity_and_exit_status() {
        let original = process_token(TOKEN_QUERY).unwrap();
        if matches!(
            verify_background_token(&original),
            Err(TokenRefusal::Account)
        ) {
            // Windows CI sometimes runs as SYSTEM or the built-in Administrator.
            assert_eq!(preflight(false).unwrap_err().0, 41);
            return;
        }
        let limited = reduced_token(&original).unwrap();
        assert_eq!(verify_background_token(&limited), Ok(()));
        let exe = std::env::current_exe().unwrap();
        let command = format!(
            "\"{}\" --exact {}::restricted_child_probe --ignored",
            exe.display(),
            module_path!().split_once("::").unwrap().1,
        );
        assert_eq!(run_child(&limited, &exe, &command, &mut [0]).unwrap(), 27);
    }

    #[test]
    #[ignore = "invoked as a restricted child of the test above"]
    fn restricted_child_probe() {
        use windows_sys::Win32::System::JobObjects::IsProcessInJob;
        if !std::env::args_os().any(|s| s == "--exact") {
            return;
        }
        let mut in_job = 0;
        assert_ne!(
            unsafe { IsProcessInJob(GetCurrentProcess(), null_mut(), &mut in_job) },
            0
        );
        assert_ne!(in_job, 0);
        assert_eq!(preflight(true), Ok(None));
        if std::env::args_os().any(|s| s == "--nocapture") {
            let name = desktop_name();
            assert!(name.starts_with("FrpPilot-") && name.ends_with(r"\Default"));
        }
        std::process::exit(27);
    }
}
