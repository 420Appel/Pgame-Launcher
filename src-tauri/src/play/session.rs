//! Session files: `<lib>\.launcher\sessions\<id>.json`. The file survives a crash of the
//! launcher, so `Tracker::recover` can still book the play time at the next start.
use crate::fsops;
use crate::import::valid_job_id;
use serde::{Deserialize, Serialize};
use std::io;
use std::path::{Path, PathBuf};

/// Process identity: pid alone is not enough (reuse), so together with the start time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProcStamp {
    pub pid: u32,
    /// FILETIME from `GetProcessTimes`.
    pub created: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionRecord {
    pub id: String,
    pub library: PathBuf,
    pub game_folder: String,
    pub version_folder: String,
    pub version_root: PathBuf,
    pub exe: Option<PathBuf>,
    pub started_at: i64,
    pub last_seen: i64,
    pub counted_secs: u64,
    pub pids: Vec<ProcStamp>,
    pub ended: bool,
    pub elevated: bool,
}

/// `<lib>\.launcher\sessions`
pub fn sessions_dir(lib: &Path) -> PathBuf {
    lib.join(".launcher").join("sessions")
}

/// Unique in `sessions_dir`; same format as `journal::new_run_id`.
pub fn new_session_id(lib: &Path, now: chrono::DateTime<chrono::Local>) -> String {
    let dir = sessions_dir(lib);
    let mut now = now;
    loop {
        let id = crate::journal::new_run_id(now);
        if !fsops::extended(&dir.join(format!("{id}.json"))).exists() {
            return id;
        }
        now += chrono::Duration::milliseconds(1);
    }
}

fn bad_id(id: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        crate::i18n::tr("track.invalid_id", &[("id", id)]),
    )
}

pub fn write_session(lib: &Path, r: &SessionRecord) -> io::Result<()> {
    if !valid_job_id(&r.id) {
        return Err(bad_id(&r.id));
    }
    let dir = sessions_dir(lib);
    std::fs::create_dir_all(fsops::extended(&dir))?;
    let json = serde_json::to_string_pretty(r).map_err(io::Error::other)?;
    fsops::write_atomic(&dir.join(format!("{}.json", r.id)), &json)
}

/// All `<id>.json` with a valid id; unreadable or broken files go in the second list and
/// are never deleted.
pub fn load_sessions(lib: &Path) -> io::Result<(Vec<SessionRecord>, Vec<PathBuf>)> {
    let dir = sessions_dir(lib);
    let rd = match std::fs::read_dir(fsops::extended(&dir)) {
        Ok(rd) => rd,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok((Vec::new(), Vec::new())),
        Err(e) => return Err(e),
    };
    let (mut ok, mut bad) = (Vec::new(), Vec::new());
    for entry in rd.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(id) = name.strip_suffix(".json") else {
            continue;
        };
        if !valid_job_id(id) {
            continue;
        }
        let path = dir.join(&name);
        let parsed = std::fs::read_to_string(fsops::extended(&path))
            .ok()
            .and_then(|s| serde_json::from_str::<SessionRecord>(&s).ok())
            .filter(|r| r.id == id);
        match parsed {
            Some(r) => ok.push(r),
            None => bad.push(path),
        }
    }
    ok.sort_by(|a, b| a.id.cmp(&b.id));
    bad.sort();
    Ok((ok, bad))
}

/// The ONLY delete exception of this module: only `<lib>\.launcher\sessions\<valid id>.json`.
/// `NotFound` counts as success.
pub fn remove_session(lib: &Path, id: &str) -> io::Result<()> {
    if !valid_job_id(id) {
        return Err(bad_id(id));
    }
    let path = sessions_dir(lib).join(format!("{id}.json"));
    match std::fs::remove_file(fsops::extended(&path)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

#[cfg(test)]
pub(crate) fn sample(id: &str, lib: &Path) -> SessionRecord {
    SessionRecord {
        id: id.into(),
        library: lib.to_path_buf(),
        game_folder: "Farm Dystopia".into(),
        version_folder: "v0.0.3".into(),
        version_root: lib.join("common").join("Farm Dystopia").join("v0.0.3"),
        exe: None,
        started_at: 1_000,
        last_seen: 1_000,
        counted_secs: 0,
        pids: vec![],
        ended: false,
        elevated: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "20261201-101500-00ab";

    #[test]
    fn session_file_round_trip_and_remove() {
        let t = tempfile::tempdir().unwrap();
        let lib = t.path();
        let mut r = sample(ID, lib);
        r.pids = vec![ProcStamp {
            pid: 7,
            created: 99,
        }];
        write_session(lib, &r).unwrap();
        let (ok, bad) = load_sessions(lib).unwrap();
        assert_eq!(ok, vec![r.clone()]);
        assert!(bad.is_empty());
        // The JSON format is camelCase.
        let raw = std::fs::read_to_string(sessions_dir(lib).join(format!("{ID}.json"))).unwrap();
        assert!(raw.contains("countedSecs") && raw.contains("gameFolder"));

        let dir = sessions_dir(lib);
        std::fs::write(dir.join("20261201-101500-00ac.json"), "{kapot").unwrap();
        std::fs::write(dir.join("..x.json"), "{}").unwrap();
        std::fs::write(dir.join("notes.txt"), "x").unwrap();
        let (ok, bad) = load_sessions(lib).unwrap();
        assert_eq!(ok.len(), 1);
        assert_eq!(bad, vec![dir.join("20261201-101500-00ac.json")]);
        assert!(dir.join("20261201-101500-00ac.json").exists());

        let err = remove_session(lib, "../../x").unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        remove_session(lib, ID).unwrap();
        assert!(!dir.join(format!("{ID}.json")).exists());
        remove_session(lib, ID).unwrap();
    }

    #[test]
    fn write_rejects_invalid_id() {
        let t = tempfile::tempdir().unwrap();
        let r = sample("..\\x", t.path());
        assert_eq!(
            write_session(t.path(), &r).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
    }

    #[test]
    fn new_ids_are_unique_and_valid() {
        let t = tempfile::tempdir().unwrap();
        let now = chrono::Local::now();
        let a = new_session_id(t.path(), now);
        assert!(valid_job_id(&a));
        write_session(t.path(), &sample(&a, t.path())).unwrap();
        let b = new_session_id(t.path(), now);
        assert_ne!(a, b);
        assert!(valid_job_id(&b));
    }
}
