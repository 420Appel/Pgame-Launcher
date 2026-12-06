//! Process view: a job object WITHOUT kill-on-close (the game stays alive if the launcher stops)
//! plus a Toolhelp snapshot by path as a safety net (launchers that start another process).
//! All `unsafe` of the play-time tracking lives here and in `launch.rs`.
use super::session::ProcStamp;
use crate::fsops;
use std::path::{Path, PathBuf};
#[cfg(any(test, feature = "fixtures"))]
use std::sync::{Arc, Mutex};
use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOBOBJECT_BASIC_ACCOUNTING_INFORMATION,
    JOBOBJECT_BASIC_PROCESS_ID_LIST, JobObjectBasicAccountingInformation,
    JobObjectBasicProcessIdList, QueryInformationJobObject,
};
use windows_sys::Win32::System::Threading::{
    GetExitCodeProcess, GetProcessId, GetProcessTimes, OpenProcess,
    PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};

const STILL_ACTIVE: u32 = 259;

pub trait ProcessProbe: Send {
    /// Number of active processes in the job; `None` = no job.
    fn job_active(&self) -> Option<u32>;
    fn job_pids(&self) -> Vec<ProcStamp>;
    /// The subset of `stamps` that is still alive (same pid and start time).
    fn alive(&self, stamps: &[ProcStamp]) -> Vec<ProcStamp>;
    /// All processes whose exe is under `dir`.
    fn running_under(&self, dir: &Path) -> Vec<ProcStamp>;
    /// Like `running_under`, but without processes whose exe is under `except` (the
    /// MTool folder: MTool itself is not the game).
    fn running_under_except(&self, dir: &Path, except: Option<&Path>) -> Vec<ProcStamp> {
        let _ = except;
        self.running_under(dir)
    }
}

/// Owner of a kernel handle.
pub(crate) struct OwnedHandle(HANDLE);

// SAFETY: a kernel handle has no thread affinity.
unsafe impl Send for OwnedHandle {}

impl OwnedHandle {
    /// Takes over a (valid, non-null) handle.
    pub(crate) fn new(h: HANDLE) -> Option<OwnedHandle> {
        if h.is_null() || h == INVALID_HANDLE_VALUE {
            None
        } else {
            Some(OwnedHandle(h))
        }
    }
    pub(crate) fn raw(&self) -> HANDLE {
        self.0
    }
}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        // SAFETY: the handle is ours and is closed here exactly once.
        unsafe {
            CloseHandle(self.0);
        }
    }
}

fn ft(f: &FILETIME) -> u64 {
    (u64::from(f.dwHighDateTime) << 32) | u64::from(f.dwLowDateTime)
}

fn creation_time(h: HANDLE) -> Option<u64> {
    let zero = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let (mut c, mut e, mut k, mut u) = (zero, zero, zero, zero);
    // SAFETY: `h` is a valid process reference; the four FILETIMEs are own locals.
    let ok = unsafe { GetProcessTimes(h, &mut c, &mut e, &mut k, &mut u) };
    (ok != 0).then(|| ft(&c))
}

fn still_active(h: HANDLE) -> bool {
    let mut code = 0u32;
    // SAFETY: `h` is valid, `code` is an own local.
    unsafe { GetExitCodeProcess(h, &mut code) != 0 && code == STILL_ACTIVE }
}

fn open_query(pid: u32) -> Option<OwnedHandle> {
    // SAFETY: OpenProcess with read-only rights; a failure gives a null handle.
    OwnedHandle::new(unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) })
}

/// Pid + start time of a process that is already open (e.g. after `spawn` or `ShellExecuteExW`).
pub(crate) fn stamp_of_handle(h: HANDLE) -> Option<ProcStamp> {
    // SAFETY: `h` is a valid process reference from the caller.
    let pid = unsafe { GetProcessId(h) };
    if pid == 0 {
        return None;
    }
    Some(ProcStamp {
        pid,
        created: creation_time(h)?,
    })
}

fn image_path(h: HANDLE, buf: &mut [u16]) -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    let mut len = buf.len() as u32;
    // SAFETY: `buf` offers `len` u16s; `h` is valid.
    let ok = unsafe { QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut len) };
    (ok != 0).then(|| PathBuf::from(std::ffi::OsString::from_wide(&buf[..len as usize])))
}

/// Windows implementation. Closing the job handle on `Drop` kills nothing.
pub struct WinProbe {
    job: Option<OwnedHandle>,
    /// Process handle of a process started via `ShellExecuteExW` (elevation).
    process: Option<OwnedHandle>,
}

impl WinProbe {
    pub fn without_job() -> WinProbe {
        WinProbe {
            job: None,
            process: None,
        }
    }

    /// New job without limit flags (so no kill-on-close) and `process` in it. `None` if that
    /// fails, e.g. if the launcher itself is in a non-nestable job.
    pub(crate) fn with_job(process: HANDLE) -> Option<WinProbe> {
        // SAFETY: unnamed job without security attributes; `process` is valid during the call.
        let job =
            OwnedHandle::new(unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) })?;
        // SAFETY: both handles are valid.
        if unsafe { AssignProcessToJobObject(job.raw(), process) } == 0 {
            return None;
        }
        Some(WinProbe {
            job: Some(job),
            process: None,
        })
    }

    /// Keeps the process handle of an elevated-started process (for `alive`).
    pub(crate) fn with_process(mut self, process: OwnedHandle) -> WinProbe {
        self.process = Some(process);
        self
    }
}

impl ProcessProbe for WinProbe {
    fn job_active(&self) -> Option<u32> {
        let job = self.job.as_ref()?;
        // SAFETY: zero-init struct of the right size.
        let mut info: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: `job` is valid; `info` is an own local with exactly the given size.
        let ok = unsafe {
            QueryInformationJobObject(
                job.raw(),
                JobObjectBasicAccountingInformation,
                (&raw mut info).cast(),
                std::mem::size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
                std::ptr::null_mut(),
            )
        };
        (ok != 0).then_some(info.ActiveProcesses)
    }

    fn job_pids(&self) -> Vec<ProcStamp> {
        let Some(job) = self.job.as_ref() else {
            return Vec::new();
        };
        // Header (two u32) + up to 256 pids; usize buffer for correct alignment.
        let mut buf = [0usize; 258];
        // SAFETY: `buf` is large and aligned enough for the list structure; `job` is valid.
        let ok = unsafe {
            QueryInformationJobObject(
                job.raw(),
                JobObjectBasicProcessIdList,
                buf.as_mut_ptr().cast(),
                std::mem::size_of_val(&buf) as u32,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Vec::new();
        }
        let list = buf.as_ptr().cast::<JOBOBJECT_BASIC_PROCESS_ID_LIST>();
        // SAFETY: the system filled the structure; we read at most `n` (≤ 256) ids.
        let (n, ids) = unsafe {
            let n = ((*list).NumberOfProcessIdsInList as usize).min(256);
            (n, (&raw const (*list).ProcessIdList).cast::<usize>())
        };
        (0..n)
            .filter_map(|i| {
                // SAFETY: i < n ≤ 256, within `buf`.
                let pid = unsafe { *ids.add(i) } as u32;
                let h = open_query(pid)?;
                Some(ProcStamp {
                    pid,
                    created: creation_time(h.raw())?,
                })
            })
            .collect()
    }

    fn alive(&self, stamps: &[ProcStamp]) -> Vec<ProcStamp> {
        stamps
            .iter()
            .filter(|s| {
                if let Some(h) = open_query(s.pid) {
                    return still_active(h.raw()) && creation_time(h.raw()) == Some(s.created);
                }
                // Own handle (elevated process that we cannot open).
                match &self.process {
                    Some(p) => stamp_of_handle(p.raw()) == Some(**s) && still_active(p.raw()),
                    None => false,
                }
            })
            .copied()
            .collect()
    }

    fn running_under(&self, dir: &Path) -> Vec<ProcStamp> {
        self.running_under_except(dir, None)
    }

    fn running_under_except(&self, dir: &Path, except: Option<&Path>) -> Vec<ProcStamp> {
        // SAFETY: the snapshot handle is immediately put into an OwnedHandle.
        let Some(snap) =
            OwnedHandle::new(unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) })
        else {
            return Vec::new();
        };
        let mut out = Vec::new();
        let mut path_buf = vec![0u16; 32_768]; // one buffer per snapshot
        // SAFETY: zero-init struct with `dwSize` set, as the API requires.
        let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        // SAFETY: `snap` and `entry` are valid.
        let mut more = unsafe { Process32FirstW(snap.raw(), &mut entry) } != 0;
        while more {
            let pid = entry.th32ProcessID;
            if pid != 0
                && let Some(h) = open_query(pid)
                && let Some(img) = image_path(h.raw(), &mut path_buf)
                && fsops::is_within(&img, dir)
                && !except.is_some_and(|x| fsops::is_within(&img, x))
                && let Some(created) = creation_time(h.raw())
            {
                out.push(ProcStamp { pid, created });
            }
            // SAFETY: same.
            more = unsafe { Process32NextW(snap.raw(), &mut entry) } != 0;
        }
        out
    }
}

/// Test double: the test drives the shared state.
#[cfg(any(test, feature = "fixtures"))]
#[derive(Clone, Default)]
pub struct FakeProbe {
    pub job: Arc<Mutex<Option<u32>>>,
    pub alive: Arc<Mutex<Vec<ProcStamp>>>,
    pub under: Arc<Mutex<Vec<ProcStamp>>>,
    /// Known exe paths per process, only for `running_under_except`.
    pub paths: Arc<Mutex<Vec<(ProcStamp, PathBuf)>>>,
}

#[cfg(any(test, feature = "fixtures"))]
impl ProcessProbe for FakeProbe {
    fn job_active(&self) -> Option<u32> {
        *self.job.lock().unwrap()
    }
    fn job_pids(&self) -> Vec<ProcStamp> {
        match *self.job.lock().unwrap() {
            Some(n) if n > 0 => self.alive.lock().unwrap().clone(),
            _ => Vec::new(),
        }
    }
    fn alive(&self, stamps: &[ProcStamp]) -> Vec<ProcStamp> {
        let a = self.alive.lock().unwrap();
        stamps.iter().filter(|s| a.contains(s)).copied().collect()
    }
    fn running_under(&self, _dir: &Path) -> Vec<ProcStamp> {
        self.under.lock().unwrap().clone()
    }
    fn running_under_except(&self, dir: &Path, except: Option<&Path>) -> Vec<ProcStamp> {
        let paths = self.paths.lock().unwrap();
        self.running_under(dir)
            .into_iter()
            .filter(|s| {
                !except.is_some_and(|x| {
                    paths
                        .iter()
                        .any(|(p, path)| p == s && crate::fsops::is_within(path, x))
                })
            })
            .collect()
    }
}
