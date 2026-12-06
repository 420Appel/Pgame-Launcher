//! 7-Zip integration: finding the bundled `7z.exe` and listing, testing and extracting archives via
//! the command line. Always an absolute path, no shell, no PATH, no stdin.

use crate::fsops::extended;
use crate::i18n::tr;
use serde::Serialize;
#[cfg(any(test, feature = "fixtures"))]
use std::collections::HashMap;
use std::ffi::OsString;
use std::io::Read;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
#[cfg(any(test, feature = "fixtures"))]
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
/// Fixed fake value so 7z never waits on a password prompt (B3).
const NO_PASSWORD: &str = "PGL-GEEN-WACHTWOORD";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum SevenZipSource {
    Setting,
    Bundled,
    Installed,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SevenZipInfo {
    pub exe: PathBuf,
    pub version: String,
    pub source: SevenZipSource,
}

/// Everything the finder needs from outside (testable without a real registry/disk).
pub struct LocatorEnv<'a> {
    pub setting: Option<&'a Path>,
    pub bundled_dirs: Vec<PathBuf>,
    pub registry: &'a dyn Fn() -> Vec<PathBuf>,
    pub program_dirs: Vec<PathBuf>,
    pub is_file: &'a dyn Fn(&Path) -> bool,
    /// Version of a `7z.exe` (banner); only used for Setting and Installed.
    pub version: &'a dyn Fn(&Path) -> Option<String>,
}

/// Older versions have the ZIP symlink path traversal CVEs; we extract untrusted archives.
const MIN_VERSION: (u32, u32) = (25, 0);

fn is_7z_exe(p: &Path) -> bool {
    p.file_name()
        .is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case("7z.exe"))
}

fn version_tuple(v: &str) -> Option<(u32, u32)> {
    let mut it = v.split('.');
    Some((
        it.next()?.parse().ok()?,
        it.next().unwrap_or("0").parse().ok()?,
    ))
}

/// Check absolute path, banner version and minimum version (not for bundled).
fn vet_external(env: &LocatorEnv, exe: &Path) -> Result<(), String> {
    if !exe.is_absolute() {
        return Err(tr(
            "sz.path_not_absolute",
            &[("path", &exe.display().to_string())],
        ));
    }
    let v = (env.version)(exe)
        .ok_or_else(|| tr("sz.no_version", &[("path", &exe.display().to_string())]))?;
    match version_tuple(&v) {
        Some(t) if t >= MIN_VERSION => Ok(()),
        _ => Err(tr(
            "sz.too_old",
            &[("version", &v), ("path", &exe.display().to_string())],
        )),
    }
}

pub fn locate_with(env: &LocatorEnv) -> Result<(PathBuf, SevenZipSource), String> {
    if let Some(s) = env.setting {
        if !is_7z_exe(s) {
            let stem = s
                .file_stem()
                .map(|n| n.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            return Err(if stem == "7za" || stem == "7zr" {
                tr("sz.no_rar", &[("path", &s.display().to_string())])
            } else {
                tr("sz.not_7z_exe", &[("path", &s.display().to_string())])
            });
        }
        if (env.is_file)(s) {
            vet_external(env, s)?;
            return Ok((s.to_path_buf(), SevenZipSource::Setting));
        }
        return Err(tr(
            "sz.setting_missing",
            &[("path", &s.display().to_string())],
        ));
    }
    for d in &env.bundled_dirs {
        let exe = d.join("7z.exe");
        if (env.is_file)(&exe) && (env.is_file)(&d.join("7z.dll")) {
            return Ok((exe, SevenZipSource::Bundled));
        }
    }
    // An unusable (too old, relative) installed 7-Zip must not block the next candidate; only if
    // there is none at all does the first error apply.
    let mut first_err: Option<String> = None;
    let candidates = (env.registry)()
        .into_iter()
        .map(|d| d.join("7z.exe"))
        .chain(
            env.program_dirs
                .iter()
                .map(|d| d.join("7-Zip").join("7z.exe")),
        );
    for exe in candidates {
        if (env.is_file)(&exe) {
            match vet_external(env, &exe) {
                Ok(()) => return Ok((exe, SevenZipSource::Installed)),
                Err(e) => {
                    first_err.get_or_insert(e);
                }
            }
        }
    }
    if let Some(e) = first_err {
        return Err(e);
    }
    Err(tr("sz.not_found", &[]))
}

/// Read `HKLM/HKCU\SOFTWARE\7-Zip` (`Path64`, `Path`) in both the 64- and 32-bit view.
fn registry_dirs() -> Vec<PathBuf> {
    use windows_sys::Win32::System::Registry::{
        HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RRF_SUBKEY_WOW6432KEY,
        RRF_SUBKEY_WOW6464KEY, RegGetValueW,
    };
    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }
    let sub = wide(r"SOFTWARE\7-Zip");
    let mut out: Vec<PathBuf> = Vec::new();
    for hive in [HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER] {
        for view in [RRF_SUBKEY_WOW6464KEY, RRF_SUBKEY_WOW6432KEY] {
            for name in ["Path64", "Path"] {
                let value = wide(name);
                let mut buf = vec![0u16; 1024];
                let mut bytes = (buf.len() * 2) as u32;
                // SAFETY: all pointers point to valid, nul-terminated buffers that outlive the
                // call; `bytes` is the buffer size in bytes.
                let rc = unsafe {
                    RegGetValueW(
                        hive,
                        sub.as_ptr(),
                        value.as_ptr(),
                        RRF_RT_REG_SZ | view,
                        std::ptr::null_mut(),
                        buf.as_mut_ptr().cast(),
                        &mut bytes,
                    )
                };
                if rc != 0 {
                    continue;
                }
                let chars = (bytes as usize / 2).min(buf.len());
                let s = String::from_utf16_lossy(&buf[..chars]);
                let s = s.trim_end_matches('\0').trim();
                if !s.is_empty() {
                    let pb = PathBuf::from(s);
                    if !out.contains(&pb) {
                        out.push(pb);
                    }
                }
            }
        }
    }
    out
}

pub fn locate(
    app_resource_dir: Option<&Path>,
    setting: Option<&Path>,
) -> Result<SevenZipInfo, String> {
    let mut bundled_dirs = Vec::new();
    if let Some(r) = app_resource_dir {
        bundled_dirs.push(r.join("7zip"));
    }
    if let Some(d) = std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(|p| p.to_path_buf()))
    {
        bundled_dirs.push(d.join("7zip"));
    }
    let program_dirs: Vec<PathBuf> = ["ProgramW6432", "ProgramFiles", "ProgramFiles(x86)"]
        .iter()
        .filter_map(std::env::var_os)
        .map(PathBuf::from)
        .collect();
    let is_file = |p: &Path| p.is_file();
    let cache: std::cell::RefCell<Option<(PathBuf, Option<String>)>> = Default::default();
    let version_of = |p: &Path| -> Option<String> {
        if let Some((cp, v)) = cache.borrow().as_ref()
            && cp == p
        {
            return v.clone();
        }
        let v = run_banner(p);
        *cache.borrow_mut() = Some((p.to_path_buf(), v.clone()));
        v
    };
    let env = LocatorEnv {
        setting,
        bundled_dirs,
        registry: &registry_dirs,
        program_dirs,
        is_file: &is_file,
        version: &version_of,
    };
    let (exe, source) = locate_with(&env)?;
    let version = version_of(&exe)
        .ok_or_else(|| tr("sz.no_version_rar", &[("path", &exe.display().to_string())]))?;
    Ok(SevenZipInfo {
        exe,
        version,
        source,
    })
}

/// Run `7z` without arguments (5 s time-out) and extract the version from the banner.
fn run_banner(exe: &Path) -> Option<String> {
    if !exe.is_absolute() {
        return None;
    }
    let mut child = Command::new(exe)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut v = Vec::new();
        let _ = stdout.read_to_end(&mut v);
        v
    });
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if start.elapsed() < Duration::from_secs(5) => {
                std::thread::sleep(Duration::from_millis(20));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break;
            }
        }
    }
    let bytes = reader.join().ok()?;
    parse_version_banner(&String::from_utf8_lossy(&bytes))
}

/// `"7-Zip 26.06 (x64) : …"` -> `"26.06"`; `"7-Zip (a) …"` (7za) -> `None`.
pub fn parse_version_banner(stdout: &str) -> Option<String> {
    let line = stdout
        .lines()
        .find(|l| l.trim_start().starts_with("7-Zip"))?;
    let rest = line.trim_start().strip_prefix("7-Zip")?.trim_start();
    let tok = rest.split_whitespace().next()?;
    let ok = tok.chars().next().is_some_and(|c| c.is_ascii_digit())
        && tok.chars().all(|c| c.is_ascii_digit() || c == '.');
    ok.then(|| tok.to_string())
}

#[derive(Debug, Clone, PartialEq, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ListEntry {
    pub path: String,
    pub is_dir: bool,
    pub size: u64,
    pub encrypted: bool,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Listing {
    pub archive_type: Option<String>,
    pub entries: Vec<ListEntry>,
    pub unpacked_bytes: u64,
    pub any_encrypted: bool,
    pub multivolume: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", content = "detail", rename_all = "camelCase")]
pub enum ArchiveError {
    PasswordRequired,
    WrongPassword,
    Corrupt(String),
    MissingVolume(String),
    NotAnArchive,
    DiskFull,
    Cancelled,
    /// 7z is missing or does not start.
    Tool(String),
    Other(String),
}

pub trait Extractor: Send + Sync {
    fn list(&self, archive: &Path, password: Option<&str>) -> Result<Listing, ArchiveError>;
    fn test(
        &self,
        archive: &Path,
        password: Option<&str>,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(u8),
    ) -> Result<(), ArchiveError>;
    fn extract(
        &self,
        archive: &Path,
        dest: &Path,
        password: Option<&str>,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(u8),
    ) -> Result<(), ArchiveError>;
    /// Like `extract`, but existing files are overwritten (never deleted or renamed). The default
    /// falls back to `extract`; the real 7-Zip uses `-aoa`.
    fn extract_overwrite(
        &self,
        archive: &Path,
        dest: &Path,
        password: Option<&str>,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(u8),
    ) -> Result<(), ArchiveError> {
        self.extract(archive, dest, password, cancel, progress)
    }
    /// Cheap check whether `password` is right: `Ok(false)` on a wrong password. With an encrypted
    /// listing `list` decides, otherwise it only tests the smallest encrypted file.
    fn check_password(&self, archive: &Path, password: &str) -> Result<bool, ArchiveError>;
}

pub struct SevenZipCli {
    pub exe: PathBuf,
}

struct RunOutput {
    code: i32,
    stdout: String,
    all: String,
}

/// Splits text on `\r`, `\n` and `\x08` and reports progress from the complete pieces; the
/// incomplete tail stays in `pending`.
fn feed_progress(pending: &mut String, text: &str, last: &mut Option<u8>, cb: &mut dyn FnMut(u8)) {
    pending.push_str(text);
    let Some(cut) = pending.rfind(['\r', '\n', '\x08']) else {
        return;
    };
    let rest = pending.split_off(cut + 1);
    let done = std::mem::replace(pending, rest);
    for piece in done.split(['\r', '\n', '\x08']) {
        if let Some(n) = parse_progress(piece)
            && *last != Some(n)
        {
            *last = Some(n);
            cb(n);
        }
    }
}

/// Windows job with `KILL_ON_JOB_CLOSE`: closing the handle (also if the launcher itself is aborted
/// or crashes) makes Windows terminate the process in it. This way a leftover `7z.exe` never keeps
/// writing into a staging that already counts as incomplete.
struct JobGuard(windows_sys::Win32::Foundation::HANDLE);

// SAFETY: a job handle is a kernel handle without thread affinity.
unsafe impl Send for JobGuard {}

impl JobGuard {
    /// Puts `child` in a new job that kills the process as soon as the handle closes. `None` if
    /// that fails (then only `ChildGuard` remains).
    fn kill_on_close(child: &Child) -> Option<JobGuard> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
            SetInformationJobObject,
        };
        // SAFETY: an unnamed job without security attributes; the struct is zero-initialized and
        // large enough; `child` lives until after the call.
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return None;
            }
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let ok = SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                (&raw const info).cast(),
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            if ok == 0 || AssignProcessToJobObject(job, child.as_raw_handle().cast()) == 0 {
                CloseHandle(job);
                return None;
            }
            Some(JobGuard(job))
        }
    }
}

impl Drop for JobGuard {
    fn drop(&mut self) {
        // SAFETY: the handle is ours and is closed once here.
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(self.0);
        }
    }
}

struct ChildGuard {
    child: Child,
    done: bool,
    /// Only drop after `child`: the job kills a possibly still-living process.
    _job: Option<JobGuard>,
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if !self.done {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

fn run_7z(
    exe: &Path,
    args: Vec<OsString>,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(u8),
) -> Result<RunOutput, ArchiveError> {
    if !exe.is_absolute() {
        return Err(ArchiveError::Tool(tr(
            "sz.path_not_absolute",
            &[("path", &exe.display().to_string())],
        )));
    }
    if cancel.load(Ordering::SeqCst) {
        return Err(ArchiveError::Cancelled);
    }
    let mut cmd = Command::new(exe);
    for a in &args {
        if is_raw_pw_arg(a) {
            cmd.raw_arg(a);
        } else {
            cmd.arg(a);
        }
    }
    let spawned: Child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| {
            ArchiveError::Tool(tr(
                "sz.start_failed",
                &[
                    ("path", &exe.display().to_string()),
                    ("error", &e.to_string()),
                ],
            ))
        })?;
    // Kills the process on every early exit (also a panic in the progress callback).
    let job = JobGuard::kill_on_close(&spawned);
    if job.is_none() {
        eprintln!("7-Zip: job-object niet beschikbaar; alleen de gewone opruiming geldt");
    }
    let mut guard = ChildGuard {
        child: spawned,
        done: false,
        _job: job,
    };
    let child = &mut guard.child;
    let (tx, rx) = mpsc::channel::<(bool, Vec<u8>)>();
    let mut readers = Vec::new();
    if let Some(mut o) = child.stdout.take() {
        let tx = tx.clone();
        readers.push(std::thread::spawn(move || pump(&mut o, false, tx)));
    }
    if let Some(mut e) = child.stderr.take() {
        let tx = tx.clone();
        readers.push(std::thread::spawn(move || pump(&mut e, true, tx)));
    }
    drop(tx);

    let mut out_bytes: Vec<u8> = Vec::new();
    let mut all_bytes: Vec<u8> = Vec::new();
    let mut pending = String::new();
    let mut last = None;
    let mut cancelled = false;
    loop {
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok((is_err, bytes)) => {
                if !is_err {
                    out_bytes.extend_from_slice(&bytes);
                    feed_progress(
                        &mut pending,
                        &String::from_utf8_lossy(&bytes),
                        &mut last,
                        progress,
                    );
                }
                all_bytes.extend_from_slice(&bytes);
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
        if cancel.load(Ordering::SeqCst) {
            cancelled = true;
            let _ = child.kill();
            break;
        }
    }
    if cancelled {
        let _ = child.wait();
        guard.done = true;
        drop(rx);
        for r in readers {
            let _ = r.join();
        }
        return Err(ArchiveError::Cancelled);
    }
    feed_progress(&mut pending, "\n", &mut last, progress);
    let status = child
        .wait()
        .map_err(|e| ArchiveError::Tool(tr("sz.wait_failed", &[("error", &e.to_string())])))?;
    guard.done = true;
    for r in readers {
        let _ = r.join();
    }
    Ok(RunOutput {
        code: status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&out_bytes).into_owned(),
        all: String::from_utf8_lossy(&all_bytes).into_owned(),
    })
}

fn pump(r: &mut dyn Read, is_err: bool, tx: mpsc::Sender<(bool, Vec<u8>)>) {
    let mut buf = [0u8; 8192];
    loop {
        match r.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                if tx.send((is_err, buf[..n].to_vec())).is_err() {
                    break;
                }
            }
        }
    }
}

fn os(s: &str) -> OsString {
    OsString::from(s)
}

/// Is this password allowed on the command line (see `pw_arg`)?
pub fn password_valid(password: &str) -> bool {
    !password.chars().any(|c| c == '"' || c.is_control())
}

/// `-p<password>` as one argument. Empty or absent gives the fake value. A `"` or a control
/// character could disturb 7-Zip's command line (argument injection) and is refused.
fn pw_arg(password: Option<&str>) -> Result<OsString, ArchiveError> {
    let pw = match password {
        None | Some("") => NO_PASSWORD,
        Some(p) => p,
    };
    if !password_valid(pw) {
        return Err(ArchiveError::Other(tr("sz.password_char", &[])));
    }
    // Deliberately with surrounding quotes: `run_7z` passes this argument as `raw_arg`, because
    // 7-Zip does no backslash processing (Rust's MSVC quoting would double `\` before `"`). Safe
    // because `"` and control characters were already refused above.
    Ok(os(&format!("\"-p{pw}\"")))
}

/// Is this the already quoted password argument made by `pw_arg`?
fn is_raw_pw_arg(a: &OsString) -> bool {
    let s = a.to_string_lossy();
    s.starts_with("\"-p") && s.ends_with('"') && s.len() >= 5
}

fn password_given(password: Option<&str>) -> bool {
    password.is_some_and(|p| !p.is_empty())
}

fn path_arg(prefix: &str, p: &Path) -> OsString {
    let mut a = os(prefix);
    a.push(extended(p).as_os_str());
    a
}

impl SevenZipCli {
    fn run_extract(
        &self,
        mode: &str,
        archive: &Path,
        dest: &Path,
        password: Option<&str>,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(u8),
    ) -> Result<(), ArchiveError> {
        let args = vec![
            os("x"),
            os("-sccUTF-8"),
            os("-y"),
            os(mode),
            os("-bsp1"),
            os("-bb0"),
            os("-bso1"),
            os("-bse1"),
            pw_arg(password)?,
            path_arg("-o", dest),
            os("--"),
            extended(archive).into_os_string(),
        ];
        let out = run_7z(&self.exe, args, cancel, progress)?;
        classify(out.code, &out.all, password_given(password))
    }
}

impl Extractor for SevenZipCli {
    fn list(&self, archive: &Path, password: Option<&str>) -> Result<Listing, ArchiveError> {
        let args = vec![
            os("l"),
            os("-slt"),
            os("-sccUTF-8"),
            os("-y"),
            pw_arg(password)?,
            os("--"),
            extended(archive).into_os_string(),
        ];
        let out = run_7z(&self.exe, args, &AtomicBool::new(false), &mut |_| {})?;
        classify(out.code, &out.all, password_given(password))?;
        Ok(parse_slt(&out.stdout))
    }

    fn test(
        &self,
        archive: &Path,
        password: Option<&str>,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(u8),
    ) -> Result<(), ArchiveError> {
        let args = vec![
            os("t"),
            os("-sccUTF-8"),
            os("-y"),
            os("-bsp1"),
            os("-bb0"),
            os("-bso1"),
            os("-bse1"),
            pw_arg(password)?,
            os("--"),
            extended(archive).into_os_string(),
        ];
        let out = run_7z(&self.exe, args, cancel, progress)?;
        classify(out.code, &out.all, password_given(password))
    }

    fn extract(
        &self,
        archive: &Path,
        dest: &Path,
        password: Option<&str>,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(u8),
    ) -> Result<(), ArchiveError> {
        self.run_extract("-aou", archive, dest, password, cancel, progress)
    }

    fn extract_overwrite(
        &self,
        archive: &Path,
        dest: &Path,
        password: Option<&str>,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(u8),
    ) -> Result<(), ArchiveError> {
        self.run_extract("-aoa", archive, dest, password, cancel, progress)
    }

    fn check_password(&self, archive: &Path, password: &str) -> Result<bool, ArchiveError> {
        let listing = match self.list(archive, Some(password)) {
            Ok(l) => l,
            Err(ArchiveError::WrongPassword | ArchiveError::PasswordRequired) => return Ok(false),
            Err(e) => return Err(e),
        };
        let Some(entry) = smallest_encrypted_entry(&listing) else {
            // Nothing encrypted, or only empty files: there is nothing to check.
            return Ok(true);
        };
        // `-spd` turns wildcards off: the name is searched literally (`*`/`?` in a file name). `--`
        // prevents a name with `-` from counting as a switch; names with `@` (list file) are
        // already excluded.
        let args = vec![
            os("t"),
            os("-sccUTF-8"),
            os("-y"),
            os("-spd"),
            os("-bb0"),
            os("-bso1"),
            os("-bse1"),
            pw_arg(Some(password))?,
            os("--"),
            extended(archive).into_os_string(),
            os(&entry),
        ];
        let out = run_7z(&self.exe, args, &AtomicBool::new(false), &mut |_| {})?;
        match classify(out.code, &out.all, true) {
            Ok(()) => Ok(true),
            Err(ArchiveError::WrongPassword | ArchiveError::PasswordRequired) => Ok(false),
            Err(e) => Err(e),
        }
    }
}

/// The smallest encrypted file with content (name without `@` prefix), to be able to check a
/// password cheaply.
fn smallest_encrypted_entry(l: &Listing) -> Option<String> {
    l.entries
        .iter()
        .filter(|e| e.encrypted && !e.is_dir && e.size > 0 && !e.path.starts_with('@'))
        .min_by_key(|e| e.size)
        .map(|e| e.path.clone())
}

/// Progress from a piece of output. The piece is split on `\r`/`\n`/`\x08`; per part only a `NN%`
/// directly after the leading whitespace counts (not a `100%` in a file name). The last part with
/// progress wins.
pub fn parse_progress(chunk: &str) -> Option<u8> {
    chunk
        .split(['\r', '\n', '\x08'])
        .filter_map(|piece| {
            let t = piece.trim_start();
            let digits = t.bytes().take_while(u8::is_ascii_digit).count();
            if digits == 0 || digits > 3 || t.as_bytes().get(digits) != Some(&b'%') {
                return None;
            }
            t[..digits].parse::<u32>().ok().map(|n| n.min(100) as u8)
        })
        .next_back()
}

fn flush_entry(cur: &mut Option<(ListEntry, bool)>, l: &mut Listing) {
    if let Some((mut e, dir)) = cur.take() {
        e.is_dir = dir;
        if !e.is_dir {
            l.unpacked_bytes += e.size;
        }
        if e.encrypted {
            l.any_encrypted = true;
        }
        l.entries.push(e);
    }
}

pub fn parse_slt(stdout: &str) -> Listing {
    let mut l = Listing::default();
    let mut in_items = false;
    // (entry, is-folder according to Folder/Attributes)
    let mut cur: Option<(ListEntry, bool)> = None;
    for raw in stdout.lines() {
        let line = raw.trim_end_matches('\r');
        if !in_items {
            if line.starts_with("----------") {
                in_items = true;
            } else if let Some(v) = line.strip_prefix("Type = ") {
                // A split 7z has two header blocks: first `Type = Split` (the parts), then the real
                // type. The last type wins; `Split` does count as multi-part.
                let t = v.trim();
                if t == "Split" {
                    l.multivolume = true;
                }
                l.archive_type = Some(t.to_string());
            } else if line.trim() == "Multivolume = +" {
                l.multivolume = true;
            } else if let Some(n) = line.strip_prefix("Volumes = ")
                && n.trim().parse::<u32>().is_ok_and(|n| n > 1)
            {
                l.multivolume = true;
            }
            continue;
        }
        if line.trim().is_empty() {
            flush_entry(&mut cur, &mut l);
            continue;
        }
        let Some((k, v)) = line.split_once(" = ") else {
            continue;
        };
        match k {
            "Path" => {
                flush_entry(&mut cur, &mut l);
                cur = Some((
                    ListEntry {
                        path: v.to_string(),
                        ..Default::default()
                    },
                    false,
                ));
            }
            "Size" => {
                if let Some((e, _)) = cur.as_mut() {
                    e.size = v.trim().parse().unwrap_or(0);
                }
            }
            "Folder" => {
                if let Some((_, d)) = cur.as_mut() {
                    *d = v.trim() == "+";
                }
            }
            "Attributes" => {
                if let Some((_, d)) = cur.as_mut()
                    && v.contains('D')
                {
                    *d = true;
                }
            }
            "Encrypted" => {
                if let Some((e, _)) = cur.as_mut() {
                    e.encrypted = v.trim() == "+";
                }
            }
            _ => {}
        }
    }
    flush_entry(&mut cur, &mut l);
    l
}

fn first_error_line(output: &str) -> String {
    output
        .lines()
        .map(str::trim)
        .find(|l| l.starts_with("ERROR:"))
        .or_else(|| output.lines().map(str::trim).find(|l| !l.is_empty()))
        .unwrap_or("")
        .to_string()
}

/// Beginnings of known 7-Zip messages. Only lines that begin like this (after an optional
/// `ERROR:`/`WARNING:` prefix, truncated before ` : <file name>`) count, so a file name like "Wrong
/// Password Edition.exe" can never pretend to be an error kind.
const MESSAGE_STARTS: [&str; 13] = [
    "can not open",
    "cannot open",
    "open error",
    "data error",
    "crc failed",
    "headers error",
    "unexpected end of archive",
    "there are some data after the end",
    "missing volume",
    "unavailable data",
    "there is not enough space",
    "not enough space",
    "is not archive",
];

/// Ends in `.ext` (1-5 letters/digits): a file name, not a sentence.
fn looks_like_file(seg: &str) -> bool {
    seg.rsplit_once('.').is_some_and(|(_, ext)| {
        (1..=5).contains(&ext.len()) && ext.chars().all(|c| c.is_ascii_alphanumeric())
    })
}

/// (original line, lowercase message) for every recognized message line.
fn message_lines(output: &str) -> Vec<(String, String)> {
    output
        .lines()
        .filter_map(|raw| {
            let t = raw.trim();
            let body = ["ERROR:", "WARNING:"]
                .iter()
                .find_map(|p| t.strip_prefix(p))
                .unwrap_or(t)
                .trim();
            // 7-Zip writes "ERROR: <message> : <name>" and "ERROR: <name> : <message>".
            body.split(" : ")
                .map(|seg| seg.trim().to_lowercase())
                .find(|seg| {
                    MESSAGE_STARTS.iter().any(|s| seg.starts_with(s)) && !looks_like_file(seg)
                })
                .map(|msg| (t.to_string(), msg))
        })
        .collect()
}

pub fn classify(exit_code: i32, output: &str, password_given: bool) -> Result<(), ArchiveError> {
    if exit_code == 0 {
        return Ok(());
    }
    let msgs = message_lines(output);
    let has = |n: &str| msgs.iter().any(|(_, m)| m.contains(n));
    let line_containing = |n: &str| {
        msgs.iter()
            .find(|(_, m)| m.contains(n))
            .map(|(l, _)| l.clone())
            .unwrap_or_default()
    };
    if has("wrong password") || has("can not open encrypted archive") {
        return Err(if password_given {
            ArchiveError::WrongPassword
        } else {
            ArchiveError::PasswordRequired
        });
    }
    for n in ["missing volume", "unavailable data"] {
        if has(n) {
            return Err(ArchiveError::MissingVolume(line_containing(n)));
        }
    }
    if has("not enough space") {
        return Err(ArchiveError::DiskFull);
    }
    // 7-Zip 26.06 reports "Cannot open the file as [7z] archive"; older versions "Can not open
    // ...".
    if has("can not open the file as archive")
        || has("cannot open the file as")
        || has("can not open the file as")
        || has("is not archive")
    {
        return Err(ArchiveError::NotAnArchive);
    }
    for n in [
        "crc failed",
        "data error",
        "headers error",
        "unexpected end of archive",
        "there are some data after the end",
    ] {
        if has(n) {
            return Err(ArchiveError::Corrupt(first_error_line(output)));
        }
    }
    if exit_code == 255 {
        return Err(ArchiveError::Cancelled);
    }
    if exit_code == 1 {
        return Ok(());
    }
    Err(ArchiveError::Other(tr(
        "sz.exit_code",
        &[
            ("code", &exit_code.to_string()),
            ("detail", &first_error_line(output)),
        ],
    )))
}

// ---------------------------------------------------------------------------------------------
// Fake for tests and fixtures

#[cfg(any(test, feature = "fixtures"))]
#[derive(Debug, Clone)]
pub struct FakeArchive {
    /// Relative path with `/` and content.
    pub files: Vec<(String, Vec<u8>)>,
    pub password: Option<String>,
    /// Error on `test()`.
    pub fail: Option<ArchiveError>,
    pub list_fail: Option<ArchiveError>,
    /// With `true` (default) the listing is also encrypted (`-mhe`): without a password `list`
    /// fails. With `false` `list` succeeds with `any_encrypted`, but `test`/`extract` ask for a
    /// password.
    pub header_encrypted: bool,
    /// With `false` `test`/`extract` never report 100% (like the real 7-Zip with small archives).
    pub final_100: bool,
}

#[cfg(any(test, feature = "fixtures"))]
impl Default for FakeArchive {
    fn default() -> Self {
        Self {
            files: Vec::new(),
            password: None,
            fail: None,
            list_fail: None,
            header_encrypted: true,
            final_100: true,
        }
    }
}

#[cfg(any(test, feature = "fixtures"))]
#[derive(Default)]
pub struct FakeExtractor {
    /// Key: file name of the main volume, lowercase.
    pub archives: HashMap<String, FakeArchive>,
    pub calls: Mutex<Vec<String>>,
}

#[cfg(any(test, feature = "fixtures"))]
impl FakeExtractor {
    fn lookup(
        &self,
        verb: &str,
        archive: &Path,
        password: Option<&str>,
    ) -> Result<&FakeArchive, ArchiveError> {
        let is_list = verb == "list";
        let name = archive
            .file_name()
            .map(|n| n.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        self.calls.lock().unwrap().push(format!("{verb} {name}"));
        let a = self.archives.get(&name).ok_or(ArchiveError::NotAnArchive)?;
        if let Some(pw) = &a.password
            && (!is_list || a.header_encrypted)
        {
            match password {
                None => return Err(ArchiveError::PasswordRequired),
                Some(p) if p != pw => return Err(ArchiveError::WrongPassword),
                _ => {}
            }
        }
        Ok(a)
    }
}

#[cfg(any(test, feature = "fixtures"))]
impl Extractor for FakeExtractor {
    fn list(&self, archive: &Path, password: Option<&str>) -> Result<Listing, ArchiveError> {
        let a = self.lookup("list", archive, password)?;
        if let Some(e) = &a.list_fail {
            return Err(e.clone());
        }
        let mut l = Listing {
            any_encrypted: a.password.is_some(),
            ..Default::default()
        };
        let mut dirs: Vec<String> = Vec::new();
        for (rel, data) in &a.files {
            let parts: Vec<&str> = rel.split('/').collect();
            for i in 1..parts.len() {
                let d = parts[..i].join("/");
                if !dirs.contains(&d) {
                    dirs.push(d.clone());
                    l.entries.push(ListEntry {
                        path: d,
                        is_dir: true,
                        size: 0,
                        encrypted: false,
                    });
                }
            }
            l.entries.push(ListEntry {
                path: rel.clone(),
                is_dir: false,
                size: data.len() as u64,
                encrypted: a.password.is_some(),
            });
            l.unpacked_bytes += data.len() as u64;
        }
        Ok(l)
    }

    fn test(
        &self,
        archive: &Path,
        password: Option<&str>,
        _cancel: &AtomicBool,
        progress: &mut dyn FnMut(u8),
    ) -> Result<(), ArchiveError> {
        let a = self.lookup("test", archive, password)?;
        progress(0);
        if let Some(e) = &a.fail {
            return Err(e.clone());
        }
        if a.final_100 {
            progress(100);
        }
        Ok(())
    }

    fn check_password(&self, archive: &Path, password: &str) -> Result<bool, ArchiveError> {
        match self.lookup("check", archive, Some(password)) {
            Ok(_) => Ok(true),
            Err(ArchiveError::WrongPassword | ArchiveError::PasswordRequired) => Ok(false),
            Err(e) => Err(e),
        }
    }

    fn extract(
        &self,
        archive: &Path,
        dest: &Path,
        password: Option<&str>,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(u8),
    ) -> Result<(), ArchiveError> {
        let a = self.lookup("extract", archive, password)?;
        progress(0);
        let n = a.files.len();
        for (i, (rel, data)) in a.files.iter().enumerate() {
            if cancel.load(Ordering::SeqCst) {
                return Err(ArchiveError::Cancelled);
            }
            let target = rel
                .split('/')
                .fold(dest.to_path_buf(), |acc, part| acc.join(part));
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent).map_err(|e| ArchiveError::Other(e.to_string()))?;
            }
            std::fs::write(&target, data).map_err(|e| ArchiveError::Other(e.to_string()))?;
            if i + 1 < n {
                progress((((i + 1) * 100) / n) as u8);
            }
        }
        if cancel.load(Ordering::SeqCst) {
            return Err(ArchiveError::Cancelled);
        }
        if a.final_100 {
            progress(100);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    fn p(s: &str) -> PathBuf {
        PathBuf::from(s)
    }

    fn env_with<'a>(
        setting: Option<&'a Path>,
        reg: &'a dyn Fn() -> Vec<PathBuf>,
        is_file: &'a dyn Fn(&Path) -> bool,
    ) -> LocatorEnv<'a> {
        LocatorEnv {
            setting,
            bundled_dirs: vec![p(r"C:\res\7zip"), p(r"C:\app\7zip")],
            registry: reg,
            program_dirs: vec![p(r"C:\Program Files")],
            is_file,
            version: &|_| Some("26.06".to_string()),
        }
    }

    #[test]
    fn locator_order() {
        let reg = || vec![p(r"C:\Reg\7-Zip")];
        let all = |x: &Path| {
            [
                r"C:\x\7z.exe",
                r"C:\res\7zip\7z.exe",
                r"C:\res\7zip\7z.dll",
                r"C:\Reg\7-Zip\7z.exe",
                r"C:\Program Files\7-Zip\7z.exe",
            ]
            .iter()
            .any(|f| x == Path::new(f))
        };
        let setting = p(r"C:\x\7z.exe");
        let env = env_with(Some(&setting), &reg, &all);
        assert_eq!(
            locate_with(&env).unwrap(),
            (setting.clone(), SevenZipSource::Setting)
        );
        let env = env_with(None, &reg, &all);
        assert_eq!(
            locate_with(&env).unwrap(),
            (p(r"C:\res\7zip\7z.exe"), SevenZipSource::Bundled)
        );
        let no_dll = |x: &Path| x != Path::new(r"C:\res\7zip\7z.dll") && all(x);
        let env = env_with(None, &reg, &no_dll);
        assert_eq!(
            locate_with(&env).unwrap(),
            (p(r"C:\Reg\7-Zip\7z.exe"), SevenZipSource::Installed)
        );
        let only_pf = |x: &Path| x == Path::new(r"C:\Program Files\7-Zip\7z.exe");
        let env = env_with(None, &reg, &only_pf);
        assert_eq!(
            locate_with(&env).unwrap(),
            (
                p(r"C:\Program Files\7-Zip\7z.exe"),
                SevenZipSource::Installed
            )
        );
        let none = |_: &Path| false;
        let env = env_with(None, &reg, &none);
        assert!(
            locate_with(&env)
                .unwrap_err()
                .contains("7-Zip niet gevonden")
        );
    }

    #[test]
    fn locator_setting_missing_is_error() {
        let reg = Vec::new;
        let bundled = |x: &Path| x.starts_with(r"C:\res\7zip");
        let setting = p(r"C:\weg\7z.exe");
        let env = env_with(Some(&setting), &reg, &bundled);
        let err = locate_with(&env).unwrap_err();
        assert!(err.contains(r"C:\weg\7z.exe"), "{err}");
    }

    #[test]
    fn locator_refuses_7za() {
        let reg = Vec::new;
        let yes = |_: &Path| true;
        let setting = p(r"C:\x\7za.exe");
        let env = env_with(Some(&setting), &reg, &yes);
        assert!(locate_with(&env).unwrap_err().contains("RAR"));
        let setting = p(r"C:\x\7ZR.EXE");
        let env = env_with(Some(&setting), &reg, &yes);
        assert!(locate_with(&env).unwrap_err().contains("RAR"));
        let setting = p(r"C:\x\notepad.exe");
        let env = env_with(Some(&setting), &reg, &yes);
        let err = locate_with(&env).unwrap_err();
        assert!(err.contains("geen 7z.exe") && !err.contains("RAR"), "{err}");
    }

    #[test]
    fn version_banner() {
        assert_eq!(
            parse_version_banner(
                "\n7-Zip 26.06 (x64) : Copyright (c) 1999-2026 Igor Pavlov : 2026-11-02\n"
            ),
            Some("26.06".to_string())
        );
        assert_eq!(
            parse_version_banner("7-Zip (a) 26.06 (x64) : Copyright (c) 1999-2026 Igor Pavlov"),
            None
        );
        assert_eq!(parse_version_banner(""), None);
    }

    #[test]
    fn parse_slt_7z() {
        let text = "\r\n7-Zip 26.06 (x64) : Copyright (c) 1999-2026 Igor Pavlov : 2026-11-06\r\n\r\n\
Scanning the drive for archives:\r\n1 file, 194 bytes (1 KiB)\r\n\r\nListing archive: x.7z\r\n\r\n--\r\n\
Path = x.7z\r\nType = 7z\r\nPhysical Size = 194\r\nHeaders Size = 184\r\nMethod = LZMA2:12\r\nSolid = +\r\nBlocks = 1\r\n\r\n\
----------\r\n\
Path = Game v1\r\nSize = 0\r\nPacked Size = 0\r\nAttributes = D\r\nCRC = \r\nEncrypted = -\r\nMethod = \r\n\r\n\
Path = Game v1\\Game.exe\r\nSize = 1000\r\nPacked Size = 10\r\nAttributes = A\r\nEncrypted = -\r\n\r\n\
Path = Game v1\\佐谷 [1]\\a.txt\r\nSize = 5\r\nPacked Size = \r\nAttributes = A\r\nEncrypted = -\r\n\r\n";
        let l = parse_slt(text);
        assert_eq!(l.archive_type.as_deref(), Some("7z"));
        assert_eq!(l.entries.len(), 3);
        assert_eq!(l.entries.iter().filter(|e| e.is_dir).count(), 1);
        assert_eq!(l.unpacked_bytes, 1005);
        assert_eq!(l.entries[2].path, "Game v1\\佐谷 [1]\\a.txt");
        assert!(!l.any_encrypted && !l.multivolume);
    }

    #[test]
    fn parse_slt_rar_encrypted_multivolume() {
        let text = "Listing archive: a.part1.rar\n\n--\nPath = a.part1.rar\nType = Rar5\nMultivolume = +\nVolumes = 2\n\n----------\n\
Path = a.exe\nFolder = -\nSize = 10\nEncrypted = +\n\n\
Path = d\nFolder = +\nSize = 0\nEncrypted = -\n\n";
        let l = parse_slt(text);
        assert_eq!(l.archive_type.as_deref(), Some("Rar5"));
        assert!(l.any_encrypted && l.multivolume);
        assert_eq!(l.entries.len(), 2);
        assert!(l.entries[0].encrypted && !l.entries[0].is_dir);
        assert!(l.entries[1].is_dir);
        assert_eq!(l.unpacked_bytes, 10);
    }

    #[test]
    fn parse_progress_chunks() {
        assert_eq!(
            parse_progress("  0%\x08\x08\x08\x08    \x08\x08\x08\x08 12% 3 - Game\\Game.exe"),
            Some(12)
        );
        assert_eq!(parse_progress("100%"), Some(100));
        assert_eq!(parse_progress("Everything is Ok"), None);
        assert_eq!(parse_progress("Size: 100% fun"), None);
        assert_eq!(parse_progress("12% 3 - Game 100% Uncut.exe"), Some(12));
    }

    #[test]
    fn password_arg_validation() {
        assert_eq!(
            pw_arg(None).unwrap(),
            OsString::from("\"-pPGL-GEEN-WACHTWOORD\"")
        );
        assert_eq!(
            pw_arg(Some("")).unwrap(),
            OsString::from("\"-pPGL-GEEN-WACHTWOORD\"")
        );
        assert!(!password_given(Some("")));
        assert_eq!(
            pw_arg(Some("a b\\")).unwrap(),
            OsString::from("\"-pa b\\\"")
        );
        assert!(is_raw_pw_arg(&pw_arg(Some("a b\\")).unwrap()));
        for bad in ["a\"b", "a\"", "x\ny", "x\0y", "tab\t"] {
            match pw_arg(Some(bad)) {
                Err(ArchiveError::Other(m)) => assert!(m.contains("niet-ondersteund teken")),
                o => panic!("{bad:?}: {o:?}"),
            }
        }
        // refused before a process starts
        let cli = SevenZipCli {
            exe: PathBuf::from(r"C:\bestaat\niet\7z.exe"),
        };
        assert!(matches!(
            cli.list(Path::new("x.7z"), Some("a\"b -o")),
            Err(ArchiveError::Other(_))
        ));
    }

    #[test]
    fn locator_min_version_and_absolute() {
        let reg = Vec::new;
        let yes = |_: &Path| true;
        let setting = p(r"C:\x\7z.exe");
        let mut env = env_with(Some(&setting), &reg, &yes);
        let old = |_: &Path| Some("24.09".to_string());
        env.version = &old;
        let err = locate_with(&env).unwrap_err();
        assert!(err.contains("te oud"), "{err}");
        let none = |_: &Path| None;
        env.version = &none;
        assert!(locate_with(&env).unwrap_err().contains("Geen bruikbare"));
        let ok = |_: &Path| Some("25.00".to_string());
        env.version = &ok;
        assert!(locate_with(&env).is_ok());
        // Installed (program folder) is also checked
        let pf = |x: &Path| x == Path::new(r"C:\Program Files\7-Zip\7z.exe");
        let mut env = env_with(None, &reg, &pf);
        env.version = &old;
        assert!(locate_with(&env).unwrap_err().contains("te oud"));
        // Bundled is not rejected by the version check
        let bundled = |x: &Path| x.starts_with(r"C:\res\7zip");
        let mut env = env_with(None, &reg, &bundled);
        env.version = &old;
        assert_eq!(locate_with(&env).unwrap().1, SevenZipSource::Bundled);
        // a too-old registry 7z does not block Program Files
        let old_reg = || vec![p(r"C:\Reg\7-Zip")];
        let both = |x: &Path| {
            x == Path::new(r"C:\Reg\7-Zip\7z.exe")
                || x == Path::new(r"C:\Program Files\7-Zip\7z.exe")
        };
        let by_path = |x: &Path| {
            if x.starts_with(r"C:\Reg") {
                Some("9.20".to_string())
            } else {
                Some("26.06".to_string())
            }
        };
        let mut env = env_with(None, &old_reg, &both);
        env.version = &by_path;
        assert_eq!(
            locate_with(&env).unwrap(),
            (
                p(r"C:\Program Files\7-Zip\7z.exe"),
                SevenZipSource::Installed
            )
        );
        // relative path
        let rel = p(r"7zip\7z.exe");
        let env = env_with(Some(&rel), &reg, &yes);
        assert!(locate_with(&env).unwrap_err().contains("absoluut"));
        // registry with relative folder
        let relreg = || vec![p(r"relatief\7-Zip")];
        let env = env_with(None, &relreg, &yes);
        let _ = env; // bundled wins here; only test the registry branch:
        let nobundle = |x: &Path| x.starts_with("relatief");
        let env = env_with(None, &relreg, &nobundle);
        assert!(locate_with(&env).unwrap_err().contains("absoluut"));
    }

    #[test]
    fn classify_ignores_file_names() {
        use ArchiveError::*;
        // file name contains an error phrase: does not count
        match classify(2, "ERROR: CRC Failed : Wrong Password Edition.exe", false) {
            Err(Corrupt(m)) => assert!(m.contains("CRC")),
            o => panic!("{o:?}"),
        }
        assert!(matches!(
            classify(2, "ERROR: Wrong Password Edition.7z\nSomething odd", false),
            Err(Other(_))
        ));
        assert!(matches!(
            classify(2, "Extracting archive: Missing volume.7z\nERROR: x", false),
            Err(Other(_))
        ));
    }

    #[test]
    fn fake_header_not_encrypted_and_no_final_100() {
        let a = FakeArchive {
            password: Some("p".into()),
            header_encrypted: false,
            final_100: false,
            files: vec![("a.txt".into(), vec![1])],
            ..Default::default()
        };
        let f = fake_one("x.7z", a);
        let x = Path::new("x.7z");
        let l = f.list(x, None).unwrap();
        assert!(l.any_encrypted);
        let no = AtomicBool::new(false);
        assert_eq!(
            f.test(x, None, &no, &mut |_| {}),
            Err(ArchiveError::PasswordRequired)
        );
        let mut seen = Vec::new();
        f.test(x, Some("p"), &no, &mut |n| seen.push(n)).unwrap();
        assert_eq!(seen, vec![0]);
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            f.extract(x, dir.path(), None, &no, &mut |_| {}),
            Err(ArchiveError::PasswordRequired)
        );
    }

    #[test]
    fn child_guard_kills_on_panic() {
        // A panic in the progress callback must not leave a 7z process behind.
        // (Only test the guard itself.) `ping` directly, without a cmd layer: the kill then hits
        // the whole process, and it stops by itself after ~30 s anyway.
        let child = Command::new("ping")
            .args(["-n", "30", "127.0.0.1"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .unwrap();
        let pid = child.id();
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _g = ChildGuard {
                child,
                done: false,
                _job: None,
            };
            panic!("callback");
        }));
        assert!(r.is_err());
        let out = Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/NH"])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .unwrap();
        assert!(!String::from_utf8_lossy(&out.stdout).contains(&pid.to_string()));
    }

    #[test]
    fn job_object_kills_process_when_closed() {
        // Closing the job handle (like a crash of the launcher) terminates the process, even
        // without `ChildGuard`.
        let mut child = Command::new("ping")
            .args(["-n", "30", "127.0.0.1"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .unwrap();
        let job = JobGuard::kill_on_close(&child).expect("job aanmaken");
        assert!(child.try_wait().unwrap().is_none(), "ping draait nog");
        drop(job);
        let start = Instant::now();
        let mut ended = false;
        while start.elapsed() < Duration::from_secs(10) {
            if child.try_wait().unwrap().is_some() {
                ended = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        if !ended {
            let _ = child.kill();
        }
        assert!(ended, "proces had door de job moeten sterven");
    }

    #[test]
    fn classify_outputs() {
        use ArchiveError::*;
        let enc = "ERROR: x.7z\nCan not open encrypted archive. Wrong password?";
        assert_eq!(classify(2, enc, false), Err(PasswordRequired));
        assert_eq!(classify(2, enc, true), Err(WrongPassword));
        assert_eq!(
            classify(
                2,
                "ERROR: Data Error in encrypted file. Wrong password? : a.txt",
                false
            ),
            Err(PasswordRequired)
        );
        assert!(matches!(
            classify(2, "ERROR: Missing volume : x.part2.rar", true),
            Err(MissingVolume(_))
        ));
        assert_eq!(
            classify(2, "ERROR: x.zip\nCan not open the file as archive", false),
            Err(NotAnArchive)
        );
        assert_eq!(
            classify(
                2,
                "ERROR: x.zip\nCannot open the file as [zip] archive",
                false
            ),
            Err(NotAnArchive)
        );
        match classify(2, "ERROR: CRC Failed : Game.exe", false) {
            Err(Corrupt(m)) => assert!(m.contains("CRC")),
            o => panic!("{o:?}"),
        }
        assert!(matches!(
            classify(2, "Unexpected end of archive", false),
            Err(Corrupt(_))
        ));
        assert_eq!(
            classify(2, "There is not enough space on the disk", false),
            Err(DiskFull)
        );
        assert_eq!(classify(1, "WARNING: foo", false), Ok(()));
        assert_eq!(classify(0, "", false), Ok(()));
        assert_eq!(classify(255, "", false), Err(Cancelled));
        assert!(matches!(
            classify(7, "Command Line Error", false),
            Err(Other(_))
        ));
    }

    fn fake_one(name: &str, a: FakeArchive) -> FakeExtractor {
        let mut f = FakeExtractor::default();
        f.archives.insert(name.to_string(), a);
        f
    }

    #[test]
    fn fake_extract_writes_tree() {
        let a = FakeArchive {
            files: vec![(
                "Gladiator_Who_Fucks-0.9-pc/game/saves/1-1-LT1.save".to_string(),
                b"data".to_vec(),
            )],
            ..Default::default()
        };
        let f = fake_one("gladiator who fucks v0.9.rar", a);
        let dir = tempfile::tempdir().unwrap();
        let mut seen = Vec::new();
        f.extract(
            Path::new(r"C:\inbox\Gladiator Who Fucks v0.9.rar"),
            dir.path(),
            None,
            &AtomicBool::new(false),
            &mut |n| seen.push(n),
        )
        .unwrap();
        let got = std::fs::read(
            dir.path()
                .join("Gladiator_Who_Fucks-0.9-pc/game/saves/1-1-LT1.save"),
        )
        .unwrap();
        assert_eq!(got, b"data");
        assert_eq!(seen.last(), Some(&100));
        assert_eq!(
            *f.calls.lock().unwrap(),
            vec!["extract gladiator who fucks v0.9.rar".to_string()]
        );
    }

    #[test]
    fn fake_password() {
        let a = FakeArchive {
            password: Some("geheim".into()),
            files: vec![("a.txt".into(), vec![1])],
            ..Default::default()
        };
        let f = fake_one("x.7z", a);
        let x = Path::new("x.7z");
        assert_eq!(f.list(x, None), Err(ArchiveError::PasswordRequired));
        assert_eq!(f.list(x, Some("fout")), Err(ArchiveError::WrongPassword));
        assert!(f.list(x, Some("geheim")).is_ok());
        assert_eq!(
            f.list(Path::new("nope.7z"), None),
            Err(ArchiveError::NotAnArchive)
        );
    }

    #[test]
    fn fake_cancel() {
        let a = FakeArchive {
            files: vec![("a.txt".into(), vec![1])],
            ..Default::default()
        };
        let f = fake_one("x.7z", a);
        let dir = tempfile::tempdir().unwrap();
        let cancel = AtomicBool::new(true);
        assert_eq!(
            f.extract(Path::new("x.7z"), dir.path(), None, &cancel, &mut |_| {}),
            Err(ArchiveError::Cancelled)
        );
        assert!(!dir.path().join("a.txt").exists());
        cancel.store(false, Ordering::SeqCst);
    }
}

/// Real 7-Zip; run with `cargo test sevenzip -- --ignored`.
#[cfg(test)]
mod real_tests {
    use super::*;
    use std::fs;

    fn seven() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("resources")
            .join("7zip")
            .join("7z.exe")
    }

    /// `7z a` in `cwd`; panic on error.
    fn add(cwd: &Path, args: &[&str]) {
        let st = Command::new(seven())
            .arg("a")
            .arg("-sccUTF-8")
            .arg("-y")
            .args(args)
            .current_dir(cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .status()
            .unwrap();
        assert!(st.success(), "7z a {args:?} faalde: {st}");
    }

    /// Like `add`, with the password literally (raw) and surrounded by quotes, as 7-Zip reads it
    /// itself (no backslash processing).
    fn add_pw_raw(cwd: &Path, pw: &str, args: &[&str]) {
        let st = Command::new(seven())
            .arg("a")
            .arg("-sccUTF-8")
            .arg("-y")
            .raw_arg(format!("\"-p{pw}\""))
            .args(args)
            .current_dir(cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .status()
            .unwrap();
        assert!(st.success(), "7z a met raw wachtwoord faalde: {st}");
    }

    fn crc32(data: &[u8]) -> u32 {
        let mut c = 0xFFFF_FFFFu32;
        for &b in data {
            c ^= b as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 {
                    (c >> 1) ^ 0xEDB8_8320
                } else {
                    c >> 1
                };
            }
        }
        !c
    }

    /// Minimal zip file with stored (uncompressed) items and literal names.
    fn zip_stored(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut central = Vec::new();
        for (name, data) in entries {
            let off = out.len() as u32;
            let crc = crc32(data);
            let n = name.as_bytes();
            out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
            out.extend_from_slice(&[20, 0, 0, 0, 0, 0, 0, 0, 0, 0]); // ver, flags, method, time, date
            out.extend_from_slice(&crc.to_le_bytes());
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(n.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(n);
            out.extend_from_slice(data);
            central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
            central.extend_from_slice(&[20, 0, 20, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
            central.extend_from_slice(&crc.to_le_bytes());
            central.extend_from_slice(&(data.len() as u32).to_le_bytes());
            central.extend_from_slice(&(data.len() as u32).to_le_bytes());
            central.extend_from_slice(&(n.len() as u16).to_le_bytes());
            central.extend_from_slice(&[0; 12]); // extra, comment, disk, int attr
            central.extend_from_slice(&0u32.to_le_bytes()); // ext attr
            central.extend_from_slice(&off.to_le_bytes());
            central.extend_from_slice(n);
        }
        let cd_off = out.len() as u32;
        out.extend_from_slice(&central);
        out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        out.extend_from_slice(&[0, 0, 0, 0]);
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&(central.len() as u32).to_le_bytes());
        out.extend_from_slice(&cd_off.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    fn real_cli() -> SevenZipCli {
        SevenZipCli { exe: seven() }
    }

    #[test]
    #[ignore]
    fn real_password_with_spaces_and_trailing_backslash() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let plain = root.join("plain");
        fs::create_dir_all(&plain).unwrap();
        fs::write(plain.join("s.txt"), b"geheim").unwrap();
        let pw = "pas woord met spaties\\";
        let arc = root.join("pw.7z");
        // Archive with the literal password (raw), as 7-Zip reads it itself.
        add_pw_raw(&plain, pw, &[&arc.to_string_lossy(), "-mhe=on", "s.txt"]);
        let cli = real_cli();
        let no = AtomicBool::new(false);
        assert!(cli.list(&arc, Some(pw)).is_ok());
        assert_eq!(
            cli.list(&arc, Some("pas woord met spaties")),
            Err(ArchiveError::WrongPassword)
        );
        cli.test(&arc, Some(pw), &no, &mut |_| {}).unwrap();
        let out = root.join("uit");
        cli.extract(&arc, &out, Some(pw), &no, &mut |_| {}).unwrap();
        assert_eq!(fs::read(out.join("s.txt")).unwrap(), b"geheim");
        // an argument injection attempt is refused and writes nothing
        let evil = root.join("evil-out");
        let r = cli.extract(
            &arc,
            &root.join("x"),
            Some(&format!("a\" -o{}", evil.display())),
            &no,
            &mut |_| {},
        );
        assert!(matches!(r, Err(ArchiveError::Other(_))));
        assert!(!evil.exists());
    }

    #[test]
    #[ignore]
    fn real_zip_path_traversal_stays_inside_dest() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let zip = root.join("evil.zip");
        let data = zip_stored(&[
            ("ok.txt", b"ok"),
            ("..\\up1.txt", b"x"),
            ("../up2.txt", b"x"),
            ("..\\..\\up3.txt", b"x"),
            ("C:\\abs1.txt", b"x"),
            ("/abs2.txt", b"x"),
            ("\\abs3.txt", b"x"),
            ("sub\\..\\..\\up4.txt", b"x"),
        ]);
        fs::write(&zip, data).unwrap();
        let dest = root.join("a").join("b").join("dest");
        fs::create_dir_all(&dest).unwrap();
        let cli = real_cli();
        let no = AtomicBool::new(false);
        let r = cli.extract(&zip, &dest, None, &no, &mut |_| {});
        eprintln!("traversal extract -> {r:?}");
        assert_eq!(fs::read(dest.join("ok.txt")).unwrap(), b"ok");
        // Everything that exists outside `dest` must be the archive itself.
        fn walk(d: &Path, out: &mut Vec<PathBuf>) {
            for e in fs::read_dir(d).unwrap() {
                let p = e.unwrap().path();
                if p.is_dir() {
                    walk(&p, out);
                }
                out.push(p);
            }
        }
        let mut all = Vec::new();
        walk(root, &mut all);
        for f in &all {
            if f.is_file() && !f.starts_with(&dest) {
                assert_eq!(f, &zip, "bestand buiten de uitvoermap: {}", f.display());
            }
        }
        // and `C:\abs1.txt`/`\abs3.txt` did not end up at the drive root
        assert!(!Path::new(r"C:\abs1.txt").exists());
        assert!(!Path::new(r"C:\abs3.txt").exists());
        assert!(!Path::new(r"C:\abs2.txt").exists());
    }

    #[test]
    #[ignore]
    fn real_seven_zip_round_trip() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let src = root.join("src");
        // (a) Japanese name + path > 260 characters
        let deep: PathBuf = (0..6).fold(PathBuf::from("佐谷"), |p, i| {
            p.join(format!("{i}-{}", "d".repeat(50)))
        });
        fs::create_dir_all(extended(&src.join(&deep))).unwrap();
        fs::write(extended(&src.join(&deep).join("Game.exe")), b"exe-inhoud").unwrap();
        fs::write(extended(&src.join("佐谷").join("Game.exe")), b"kort").unwrap();
        assert!(
            src.join(&deep)
                .join("Game.exe")
                .to_string_lossy()
                .chars()
                .count()
                > 260
        );
        let zip = root.join("Spel [1] ~x~.zip");
        add(&src, &[&zip.to_string_lossy(), "佐谷"]);

        // locator via locate_with with the bundled folder
        let bundled = seven().parent().unwrap().to_path_buf();
        let reg = Vec::new;
        let is_file = |p: &Path| p.is_file();
        let env = LocatorEnv {
            setting: None,
            bundled_dirs: vec![bundled],
            registry: &reg,
            program_dirs: vec![],
            is_file: &is_file,
            version: &run_banner,
        };
        let (exe, source) = locate_with(&env).unwrap();
        assert_eq!(source, SevenZipSource::Bundled);
        assert_eq!(run_banner(&exe).as_deref(), Some("26.06"));
        let info = locate(None, Some(&exe)).unwrap();
        assert_eq!(info.version, "26.06");
        let cli = SevenZipCli { exe };
        let no = AtomicBool::new(false);

        let l = cli.list(&zip, None).unwrap();
        assert!(l.entries.iter().any(|e| e.path.contains("佐谷")));
        assert!(
            l.entries
                .iter()
                .any(|e| e.path.chars().count() > 260 - 100 && e.path.ends_with("Game.exe"))
        );
        cli.test(&zip, None, &no, &mut |_| {}).unwrap();
        let out = root.join("uit");
        let mut seen = Vec::new();
        cli.extract(&zip, &out, None, &no, &mut |n| seen.push(n))
            .unwrap();
        // For small archives 7-Zip only reports 0% (no 100% before "Everything is Ok").
        assert!(seen.iter().all(|n| *n <= 100), "{seen:?}");
        assert_eq!(
            fs::read(extended(&out.join("佐谷").join("Game.exe"))).unwrap(),
            b"kort"
        );
        assert_eq!(
            fs::read(extended(&out.join(&deep).join("Game.exe"))).unwrap(),
            b"exe-inhoud"
        );

        // (b) encrypted
        let plain = root.join("plain");
        fs::create_dir_all(&plain).unwrap();
        fs::write(plain.join("geheim.txt"), b"top secret").unwrap();
        let sec = root.join("Geheim.7z");
        add(
            &plain,
            &[&sec.to_string_lossy(), "-pgeheim", "-mhe=on", "geheim.txt"],
        );
        assert_eq!(cli.list(&sec, None), Err(ArchiveError::PasswordRequired));
        assert_eq!(
            cli.list(&sec, Some("fout")),
            Err(ArchiveError::WrongPassword)
        );
        assert!(cli.list(&sec, Some("geheim")).is_ok());
        assert_eq!(
            cli.test(&sec, None, &no, &mut |_| {}),
            Err(ArchiveError::PasswordRequired)
        );
        cli.test(&sec, Some("geheim"), &no, &mut |_| {}).unwrap();

        // (c) split
        let big = root.join("bigsrc");
        fs::create_dir_all(&big).unwrap();
        let blob: Vec<u8> = (0..20_000u32)
            .map(|i| (i.wrapping_mul(2654435761) >> 13) as u8)
            .collect();
        fs::write(big.join("blob.bin"), &blob).unwrap();
        let vol = root.join("Groot.7z");
        add(&big, &[&vol.to_string_lossy(), "-v1k", "-mx0", "blob.bin"]);
        let first = root.join("Groot.7z.001");
        assert!(first.exists() && root.join("Groot.7z.002").exists());
        let l = cli.list(&first, None).unwrap();
        assert!(l.multivolume, "{l:?}");
        let out2 = root.join("uit2");
        cli.extract(&first, &out2, None, &no, &mut |_| {}).unwrap();
        assert_eq!(fs::read(out2.join("blob.bin")).unwrap(), blob);
        // Missing part: 7-Zip 26.06 gives "Cannot open the file as [7z] archive" + "Unexpected end
        // of archive" (exit 2), so NotAnArchive; indistinguishable from a truncated archive.
        fs::remove_file(root.join("Groot.7z.002")).unwrap();
        let r = cli.test(&first, None, &no, &mut |_| {});
        assert!(
            matches!(
                r,
                Err(ArchiveError::MissingVolume(_)
                    | ArchiveError::Corrupt(_)
                    | ArchiveError::NotAnArchive)
            ),
            "{r:?}"
        );

        // (d) truncated
        let mut bytes = fs::read(&zip).unwrap();
        bytes.truncate(bytes.len() - 100);
        let cut = root.join("kapot.zip");
        fs::write(&cut, bytes).unwrap();
        let r = cli.test(&cut, None, &no, &mut |_| {});
        assert!(
            matches!(
                r,
                Err(ArchiveError::Corrupt(_)) | Err(ArchiveError::NotAnArchive)
            ),
            "{r:?}"
        );
        assert!(cli.list(&cut, None).is_err());

        // cancel after the first progress tick on a large archive
        let huge = root.join("huge");
        fs::create_dir_all(&huge).unwrap();
        fs::write(huge.join("zero.bin"), vec![0u8; 150 * 1024 * 1024]).unwrap();
        let har = root.join("huge.7z");
        add(&huge, &[&har.to_string_lossy(), "-mx0", "zero.bin"]);
        let cancel = AtomicBool::new(false);
        let r = cli.extract(&har, &root.join("uit3"), None, &cancel, &mut |_| {
            cancel.store(true, Ordering::SeqCst);
        });
        assert_eq!(r, Err(ArchiveError::Cancelled));
    }
}
