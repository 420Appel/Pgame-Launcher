use crate::model::LaunchTarget;
use crate::play::proc::{OwnedHandle, WinProbe, stamp_of_handle};
use crate::play::session::ProcStamp;
use std::path::{Path, PathBuf};

/// How a game must be started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LaunchPlan {
    Spawn { program: PathBuf, cwd: PathBuf },
    OpenWithDefault(PathBuf),
}

pub fn build_launch(target: &LaunchTarget) -> LaunchPlan {
    match target {
        LaunchTarget::Exe(exe) => LaunchPlan::Spawn {
            program: exe.clone(),
            cwd: exe.parent().map(Path::to_path_buf).unwrap_or_default(),
        },
        LaunchTarget::Html(html) => LaunchPlan::OpenWithDefault(html.clone()),
    }
}

fn to_io(e: tauri_plugin_opener::Error) -> std::io::Error {
    std::io::Error::other(e.to_string())
}

/// Starts a game detached from the launcher; does not wait for exit.
pub fn launch(plan: &LaunchPlan) -> std::io::Result<()> {
    match plan {
        LaunchPlan::Spawn { program, cwd } => {
            use std::os::windows::process::CommandExt;
            const DETACHED_PROCESS: u32 = 0x0000_0008;
            const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
            std::process::Command::new(program)
                .current_dir(cwd)
                .creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP)
                .spawn()
                .map(|_| ())
        }
        LaunchPlan::OpenWithDefault(path) => {
            tauri_plugin_opener::open_path(path, None::<&str>).map_err(to_io)
        }
    }
}

/// A started game that can be followed.
pub struct Spawned {
    pub probe: WinProbe,
    pub pids: Vec<ProcStamp>,
    pub elevated: bool,
}

/// Windows error 740 (`ERROR_ELEVATION_REQUIRED`): the exe asks for administrator rights.
pub fn is_elevation_required(e: &std::io::Error) -> bool {
    e.raw_os_error() == Some(740)
}

/// Starts a game and returns the tracking data. Exe: `Command` (detached, working folder = exe
/// folder) and straight into a new job without kill-on-close. On error 740 falls back to
/// `ShellExecuteExW("open")` (UAC prompt); if the user refuses, a Dutch error. Html: default
/// program, `None`.
pub fn launch_tracked(plan: &LaunchPlan) -> std::io::Result<Option<Spawned>> {
    match plan {
        LaunchPlan::OpenWithDefault(path) => {
            tauri_plugin_opener::open_path(path, None::<&str>).map_err(to_io)?;
            Ok(None)
        }
        LaunchPlan::Spawn { program, cwd } => spawn_tracked(program, cwd, &[]).map(Some),
    }
}

/// Note: child processes that start in the first milliseconds after `spawn`, before the assignment
/// to the job, can escape the job; the grace period plus the tracker's path snapshot catch that.
fn spawn_tracked(program: &Path, cwd: &Path, args: &[&str]) -> std::io::Result<Spawned> {
    use std::os::windows::io::AsRawHandle;
    use std::os::windows::process::CommandExt;
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    let child = match std::process::Command::new(program)
        .args(args)
        .current_dir(cwd)
        .creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP)
        .spawn()
    {
        Ok(c) => c,
        Err(e) if is_elevation_required(&e) => return spawn_elevated(program, cwd),
        Err(e) => return Err(e),
    };
    let handle = child.as_raw_handle().cast();
    let pids: Vec<ProcStamp> = stamp_of_handle(handle).into_iter().collect();
    let probe = WinProbe::with_job(handle).unwrap_or_else(WinProbe::without_job);
    // Dropping `Child` only closes our handle; the process keeps running.
    drop(child);
    Ok(Spawned {
        probe,
        pids,
        elevated: false,
    })
}

/// `ShellExecuteExW("open")` for an exe that asks for administrator rights. No job (the process
/// runs elevated); the tracker falls back to process identity and path.
fn spawn_elevated(program: &Path, cwd: &Path) -> std::io::Result<Spawned> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::GetLastError;
    use windows_sys::Win32::System::Com::{
        COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize,
    };
    use windows_sys::Win32::UI::Shell::{
        SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW,
    };
    const ERROR_CANCELLED: u32 = 1223;
    fn wide(p: &Path) -> Vec<u16> {
        p.as_os_str().encode_wide().chain(Some(0)).collect()
    }
    let verb: Vec<u16> = "open\0".encode_utf16().collect();
    let file = wide(program);
    let dir = wide(cwd);
    // SAFETY: zero-init struct; all pointers point to nul-terminated buffers that outlive the call.
    // SEE_MASK_FLAG_NO_UI is deliberately off so Windows shows the UAC prompt.
    let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
    info.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC;
    info.lpVerb = verb.as_ptr();
    info.lpFile = file.as_ptr();
    info.lpDirectory = dir.as_ptr();
    info.nShow = 1; // SW_SHOWNORMAL
    // ShellExecuteExW wants COM (STA) on the calling thread; an already existing different mode
    // (RPC_E_CHANGED_MODE) is fine. We only uninitialize again on S_OK/S_FALSE.
    // SAFETY: plain COM initialization of this thread, paired with CoUninitialize.
    let com_ok = unsafe { CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32) } >= 0;
    // SAFETY: `info` is fully filled in and valid for the duration of the call.
    let launched = unsafe { ShellExecuteExW(&mut info) };
    // SAFETY: reads the last error of this thread, before CoUninitialize can overwrite it.
    let code = unsafe { GetLastError() };
    if com_ok {
        // SAFETY: belongs to the successful CoInitializeEx above.
        unsafe { CoUninitialize() };
    }
    if launched == 0 {
        return Err(if code == ERROR_CANCELLED {
            std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                crate::i18n::tr("launch.elevation_denied", &[]),
            )
        } else {
            std::io::Error::from_raw_os_error(code as i32)
        });
    }
    let process = OwnedHandle::new(info.hProcess);
    let pids: Vec<ProcStamp> = process
        .as_ref()
        .and_then(|p| stamp_of_handle(p.raw()))
        .into_iter()
        .collect();
    let mut probe = WinProbe::without_job();
    if let Some(p) = process {
        probe = probe.with_process(p);
    }
    Ok(Spawned {
        probe,
        pids,
        elevated: true,
    })
}

/// Extensions that `open_document` opens with the default program (D18).
const OPENABLE_EXTS: [&str; 12] = [
    "pdf", "txt", "md", "rtf", "log", "nfo", "png", "jpg", "jpeg", "gif", "webp", "bmp",
];

/// Opens a document with the default program; refuses everything outside the whitelist (D18). The
/// caller validates the path (`attachments::resolve_open`).
pub fn open_document(path: &Path) -> std::io::Result<()> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    let has_colon = path
        .file_name()
        .is_some_and(|n| n.to_string_lossy().contains(':'));
    if has_colon || !OPENABLE_EXTS.contains(&ext.as_str()) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            crate::i18n::tr("launch.file_type_not_opened", &[]),
        ));
    }
    tauri_plugin_opener::open_path(path, None::<&str>).map_err(to_io)
}

/// Open a folder in Explorer.
pub fn open_folder(path: &Path) -> std::io::Result<()> {
    tauri_plugin_opener::open_path(path, None::<&str>).map_err(to_io)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exe_spawns_in_its_own_folder() {
        let exe = PathBuf::from(r"C:\lib\G\bin\G.exe");
        assert_eq!(
            build_launch(&LaunchTarget::Exe(exe.clone())),
            LaunchPlan::Spawn {
                program: exe,
                cwd: PathBuf::from(r"C:\lib\G\bin"),
            }
        );
    }

    #[test]
    fn html_opens_with_default_program() {
        let html = PathBuf::from(r"C:\lib\G\index.html");
        assert_eq!(
            build_launch(&LaunchTarget::Html(html.clone())),
            LaunchPlan::OpenWithDefault(html)
        );
    }

    #[test]
    fn elevation_error_detected() {
        assert!(is_elevation_required(&std::io::Error::from_raw_os_error(
            740
        )));
        assert!(!is_elevation_required(&std::io::Error::from_raw_os_error(
            5
        )));
    }

    #[test]
    fn open_document_refuses_non_whitelisted() {
        for p in ["x.exe", "x.html", "x.lnk", "x", "x.PS1", "a.pdf:evil.pdf"] {
            let e = open_document(Path::new(p)).unwrap_err();
            assert_eq!(e.kind(), std::io::ErrorKind::InvalidInput, "{p}");
        }
    }

    /// Real: starts `cmd.exe /c ping ...` and follows it via the job.
    #[test]
    #[ignore = "start een echt proces (cmd.exe/ping); draai met --ignored"]
    fn job_tracks_child_processes() {
        use crate::play::proc::ProcessProbe;
        let cmd = Path::new(r"C:\Windows\System32\cmd.exe");
        let sp = spawn_tracked(
            cmd,
            Path::new(r"C:\Windows\System32"),
            &["/c", "ping -n 4 127.0.0.1 >nul"],
        )
        .unwrap();
        assert!(!sp.elevated);
        assert!(sp.probe.job_active().unwrap() >= 1);
        // The job contains more than just cmd.exe (also the child `ping`).
        let start = std::time::Instant::now();
        while sp.probe.job_pids().len() < 2 {
            assert!(start.elapsed().as_secs() < 5, "job bevat alleen cmd");
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        let stamps = sp.pids.clone();
        assert_eq!(stamps.len(), 1);
        // Dropping the probe must not kill the process (no kill-on-close).
        drop(sp.probe);
        let other = WinProbe::without_job();
        assert_eq!(other.alive(&stamps), stamps);
        let start = std::time::Instant::now();
        while !other.alive(&stamps).is_empty() {
            assert!(start.elapsed().as_secs() < 15, "proces bleef bestaan");
            std::thread::sleep(std::time::Duration::from_millis(250));
        }
    }

    #[test]
    #[ignore = "start een echt proces (cmd.exe/ping); draai met --ignored"]
    fn job_goes_to_zero_after_exit() {
        use crate::play::proc::ProcessProbe;
        let sp = spawn_tracked(
            Path::new(r"C:\Windows\System32\cmd.exe"),
            Path::new(r"C:\Windows\System32"),
            &["/c", "ping -n 3 127.0.0.1 >nul"],
        )
        .unwrap();
        assert!(sp.probe.job_active().unwrap() >= 1);
        assert!(!sp.probe.job_pids().is_empty());
        let start = std::time::Instant::now();
        while sp.probe.job_active() != Some(0) {
            assert!(start.elapsed().as_secs() < 15, "job bleef actief");
            std::thread::sleep(std::time::Duration::from_millis(250));
        }
    }
}
