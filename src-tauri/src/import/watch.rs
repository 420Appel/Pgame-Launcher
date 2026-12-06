//! Inbox watcher: reports archive sets only once they are fully downloaded (stable and not locked).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io;
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use super::queue::{PartStamp, Queue};
use crate::fsops::extended;
use crate::organizer::archives::{is_main_volume, split_archive_name};

pub const POLL_SECS: u64 = 5;
pub const STABLE_SECS: i64 = 10;

pub trait FileProbe {
    /// Files directly in `dir`.
    fn list(&self, dir: &Path) -> io::Result<Vec<PathBuf>>;
    /// (size, mtime in seconds).
    fn stat(&self, p: &Path) -> io::Result<(u64, i64)>;
    /// Can the file be opened exclusively (so no longer in use by the downloader)?
    fn exclusive_ok(&self, p: &Path) -> bool;
}

pub struct RealProbe;

impl FileProbe for RealProbe {
    fn list(&self, dir: &Path) -> io::Result<Vec<PathBuf>> {
        let mut out = Vec::new();
        for e in std::fs::read_dir(extended(dir))? {
            let e = e?;
            if e.file_type()?.is_file() {
                // Back to the path without verbatim prefix, so stamps stay equal.
                out.push(dir.join(e.file_name()));
            }
        }
        Ok(out)
    }

    fn stat(&self, p: &Path) -> io::Result<(u64, i64)> {
        let m = std::fs::metadata(extended(p))?;
        let mtime = m
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        Ok((m.len(), mtime))
    }

    fn exclusive_ok(&self, p: &Path) -> bool {
        std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(extended(p))
            .is_ok()
    }
}

const PARTIAL_EXTS: [&str; 10] = [
    ".crdownload",
    ".part",
    ".tmp",
    ".download",
    ".partial",
    ".opdownload",
    ".!ut",
    ".aria2",
    ".filepart",
    ".bc!",
];

/// Temporary download files of browsers and downloaders.
pub fn is_partial_download(name: &str) -> bool {
    let l = name.to_lowercase();
    PARTIAL_EXTS.iter().any(|s| l.ends_with(s))
}

/// Stem (lowercase) of the archive that a partial file is downloading,
/// e.g. `B.part2.rar.crdownload` -> `b`.
pub(crate) fn partial_stem(name: &str) -> Option<String> {
    partial_stem_raw(name).map(|s| s.to_lowercase())
}

/// Like [`partial_stem`], but with the case of the file name.
pub(crate) fn partial_stem_raw(name: &str) -> Option<String> {
    let l = name.to_lowercase();
    let ext = PARTIAL_EXTS.iter().find(|s| l.ends_with(**s))?;
    let base = name.get(..name.len() - ext.len())?;
    split_archive_name(base).map(|(stem, _)| stem)
}

fn contiguous(mut nums: Vec<u64>, start: u64) -> bool {
    nums.sort_unstable();
    nums.iter().enumerate().all(|(i, n)| *n == start + i as u64)
}

fn tail_number(chain: &str, prefix_len: usize, suffix_len: usize) -> Option<u64> {
    let digits = chain.get(prefix_len..chain.len().checked_sub(suffix_len)?)?;
    digits.parse().ok()
}

/// Contiguous volume numbering from the first volume (`.partN`, `.rNN`, `.zNN`, `.NNN`).
pub(crate) fn volumes_contiguous(chains: &[String]) -> bool {
    let (mut part, mut r, mut z, mut num) = (vec![], vec![], vec![], vec![]);
    for c in chains {
        let l = c.to_ascii_lowercase();
        if l.starts_with(".part") && l.ends_with(".rar") {
            part.extend(tail_number(&l, 5, 4));
        } else if l.starts_with(".7z.") || l.starts_with(".zip.") {
            num.extend(tail_number(&l, l.len().saturating_sub(3), 0));
        } else if l.len() == 4 && l.starts_with(".r") {
            r.extend(tail_number(&l, 2, 0));
        } else if l.len() == 4 && l.starts_with(".z") {
            z.extend(tail_number(&l, 2, 0));
        }
    }
    contiguous(part, 1) && contiguous(r, 0) && contiguous(z, 1) && contiguous(num, 1)
}

type Seen = (PathBuf, String, u64, i64, bool);

/// Why a group in the inbox is not reported yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub enum HeldReason {
    /// Still downloading, or the file is still in use.
    Downloading,
    /// A part of the set is missing.
    MissingVolume,
}

/// A group in the inbox that is (not yet) ready.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HeldGroup {
    /// Name of the set (stem, lowercase).
    pub name: String,
    pub reason: HeldReason,
}

#[derive(Default)]
pub struct InboxWatcher {
    /// path -> (size, mtime, unchanged since when)
    seen: HashMap<PathBuf, (u64, i64, i64)>,
    /// Groups that were not ready at the last `poll`.
    held: Vec<HeldGroup>,
}

impl InboxWatcher {
    /// What the last `poll` held back (still downloading or with a missing part).
    pub fn held(&self) -> &[HeldGroup] {
        &self.held
    }

    pub fn poll(
        &mut self,
        inbox: &Path,
        now: i64,
        probe: &dyn FileProbe,
        q: &Queue,
    ) -> Vec<Vec<PartStamp>> {
        self.held.clear();
        let Ok(files) = probe.list(inbox) else {
            self.seen.clear();
            return Vec::new();
        };
        // stem (lowercase) -> (path, chain, size, mtime, time-stable)
        let mut groups: BTreeMap<String, Vec<Seen>> = BTreeMap::new();
        let mut present: HashSet<PathBuf> = HashSet::new();
        let mut downloading: HashSet<String> = HashSet::new();
        for p in files {
            let Some(name) = p.file_name().map(|n| n.to_string_lossy().into_owned()) else {
                continue;
            };
            if is_partial_download(&name) {
                downloading.extend(partial_stem(&name));
                continue;
            }
            let Some((stem, chain)) = split_archive_name(&name) else {
                continue;
            };
            let Ok((size, mtime)) = probe.stat(&p) else {
                continue;
            };
            present.insert(p.clone());
            let entry = self.seen.entry(p.clone()).or_insert((size, mtime, now));
            if entry.0 != size || entry.1 != mtime {
                *entry = (size, mtime, now);
            }
            let stable = now - entry.2 >= STABLE_SECS && size > 0;
            groups
                .entry(stem.to_lowercase())
                .or_default()
                .push((p, chain, size, mtime, stable));
        }
        self.seen.retain(|k, _| present.contains(k));

        let mut ready = Vec::new();
        for (stem, mut parts) in groups {
            let mut hold = |reason| {
                self.held.push(HeldGroup {
                    name: stem.clone(),
                    reason,
                });
            };
            if downloading.contains(&stem) || !parts.iter().all(|p| p.4) {
                hold(HeldReason::Downloading);
                continue;
            }
            let chains: Vec<String> = parts.iter().map(|p| p.1.clone()).collect();
            if !parts.iter().any(|p| is_main_volume(&p.1)) || !volumes_contiguous(&chains) {
                hold(HeldReason::MissingVolume);
                continue;
            }
            parts.sort_by_key(|p| (!is_main_volume(&p.1), p.1.to_lowercase(), p.0.clone()));
            let stamps: Vec<PartStamp> = parts
                .iter()
                .map(|(path, _, size, mtime, _)| PartStamp {
                    path: path.clone(),
                    size: *size,
                    mtime: *mtime,
                })
                .collect();
            // Only for a new set do the (locking) exclusive-open test.
            if q.knows(&stamps) {
                continue;
            }
            if !parts.iter().all(|p| probe.exclusive_ok(&p.0)) {
                hold(HeldReason::Downloading);
                continue;
            }
            ready.push(stamps);
        }
        // Only a partial file (not yet any real part) also counts as "busy".
        let mut only_partial: Vec<String> = downloading
            .into_iter()
            .filter(|s| !self.held.iter().any(|h| &h.name == s))
            .collect();
        only_partial.sort();
        self.held
            .extend(only_partial.into_iter().map(|name| HeldGroup {
                name,
                reason: HeldReason::Downloading,
            }));
        ready
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[derive(Default)]
    struct Fake {
        files: RefCell<BTreeMap<PathBuf, (u64, i64)>>,
        locked: RefCell<HashSet<PathBuf>>,
        opens: std::cell::Cell<u32>,
    }
    impl Fake {
        fn set(&self, name: &str, size: u64) {
            self.files.borrow_mut().insert(
                Path::new("C:\\inbox").join(name),
                (size, 1000 + size as i64),
            );
        }
    }
    impl FileProbe for Fake {
        fn list(&self, _: &Path) -> io::Result<Vec<PathBuf>> {
            Ok(self.files.borrow().keys().cloned().collect())
        }
        fn stat(&self, p: &Path) -> io::Result<(u64, i64)> {
            self.files
                .borrow()
                .get(p)
                .copied()
                .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))
        }
        fn exclusive_ok(&self, p: &Path) -> bool {
            self.opens.set(self.opens.get() + 1);
            !self.locked.borrow().contains(p)
        }
    }

    fn poll(w: &mut InboxWatcher, f: &Fake, now: i64) -> Vec<Vec<PartStamp>> {
        w.poll(Path::new("C:\\inbox"), now, f, &Queue::default())
    }
    fn names(sets: &[Vec<PartStamp>]) -> Vec<Vec<String>> {
        sets.iter()
            .map(|s| {
                s.iter()
                    .map(|p| p.path.file_name().unwrap().to_string_lossy().into_owned())
                    .collect()
            })
            .collect()
    }

    #[test]
    fn watcher_waits_until_stable() {
        let f = Fake::default();
        let mut w = InboxWatcher::default();
        f.set("A.zip", 100);
        assert!(poll(&mut w, &f, 0).is_empty());
        assert!(poll(&mut w, &f, 5).is_empty());
        assert_eq!(names(&poll(&mut w, &f, 10)), vec![vec!["A.zip"]]);
        f.set("A.zip", 200);
        assert!(poll(&mut w, &f, 12).is_empty());
        assert!(poll(&mut w, &f, 20).is_empty());
        assert_eq!(names(&poll(&mut w, &f, 22)), vec![vec!["A.zip"]]);
    }

    #[test]
    fn exclusive_lock_blocks() {
        let f = Fake::default();
        let mut w = InboxWatcher::default();
        f.set("A.zip", 100);
        f.locked
            .borrow_mut()
            .insert(Path::new("C:\\inbox\\A.zip").into());
        poll(&mut w, &f, 0);
        assert!(poll(&mut w, &f, 30).is_empty());
        f.locked.borrow_mut().clear();
        assert_eq!(poll(&mut w, &f, 31).len(), 1);
    }

    #[test]
    fn multipart_waits_for_all_parts() {
        let f = Fake::default();
        let mut w = InboxWatcher::default();
        f.set("B.part1.rar", 100);
        f.set("B.part2.rar", 50);
        poll(&mut w, &f, 0);
        f.set("B.part2.rar", 60);
        assert!(poll(&mut w, &f, 10).is_empty());
        let r = poll(&mut w, &f, 20);
        assert_eq!(names(&r), vec![vec!["B.part1.rar", "B.part2.rar"]]);

        let f = Fake::default();
        let mut w = InboxWatcher::default();
        f.set("C.part2.rar", 50);
        poll(&mut w, &f, 0);
        assert!(poll(&mut w, &f, 60).is_empty());
    }

    #[test]
    fn partial_downloads_ignored() {
        let f = Fake::default();
        let mut w = InboxWatcher::default();
        for n in ["A.zip.crdownload", "B.part", "C.tmp", "D.part1.rar"] {
            f.set(n, 10);
        }
        poll(&mut w, &f, 0);
        assert_eq!(names(&poll(&mut w, &f, 20)), vec![vec!["D.part1.rar"]]);
        assert!(is_partial_download("X.ZIP.CRDOWNLOAD"));
        assert!(!is_partial_download("D.part1.rar"));
    }

    #[test]
    fn known_not_requeued() {
        let f = Fake::default();
        let mut w = InboxWatcher::default();
        f.set("A.zip", 100);
        poll(&mut w, &f, 0);
        let sets = poll(&mut w, &f, 10);
        let mut q = Queue::default();
        q.enqueue(sets[0].clone(), false, "20261130-142501-7f3a".into(), 10);
        assert!(w.poll(Path::new("C:\\inbox"), 20, &f, &q).is_empty());
    }

    #[test]
    fn parallel_download_holds_group() {
        let f = Fake::default();
        let mut w = InboxWatcher::default();
        f.set("B.part1.rar", 100);
        f.set("B.part2.rar.crdownload", 50);
        poll(&mut w, &f, 0);
        assert!(poll(&mut w, &f, 60).is_empty());
        f.files
            .borrow_mut()
            .remove(Path::new("C:\\inbox\\B.part2.rar.crdownload"));
        f.set("B.part2.rar", 50);
        poll(&mut w, &f, 61);
        assert_eq!(poll(&mut w, &f, 80).len(), 1);
    }

    #[test]
    fn gaps_in_volume_numbers_wait() {
        let f = Fake::default();
        let mut w = InboxWatcher::default();
        f.set("B.part1.rar", 100);
        f.set("B.part3.rar", 100);
        f.set("C.rar", 10);
        f.set("C.r00", 10);
        f.set("C.r02", 10);
        f.set("D.7z.001", 10);
        f.set("D.7z.003", 10);
        f.set("E.zip", 10);
        f.set("E.z02", 10);
        poll(&mut w, &f, 0);
        assert!(poll(&mut w, &f, 60).is_empty());
        f.set("B.part2.rar", 100);
        f.set("C.r01", 10);
        f.set("D.7z.002", 10);
        f.set("E.z01", 10);
        poll(&mut w, &f, 61);
        assert_eq!(poll(&mut w, &f, 80).len(), 4);
    }

    #[test]
    fn exclusive_probe_only_for_new_sets() {
        let f = Fake::default();
        let mut w = InboxWatcher::default();
        f.set("A.zip", 100);
        poll(&mut w, &f, 0);
        let sets = poll(&mut w, &f, 10);
        assert_eq!(f.opens.get(), 1);
        let mut q = Queue::default();
        q.enqueue(sets[0].clone(), false, "20261130-142501-7f3a".into(), 10);
        w.poll(Path::new("C:\\inbox"), 20, &f, &q);
        w.poll(Path::new("C:\\inbox"), 30, &f, &q);
        assert_eq!(f.opens.get(), 1);
    }

    #[test]
    fn held_groups_are_reported() {
        let f = Fake::default();
        let mut w = InboxWatcher::default();
        f.set("A.zip", 100);
        f.set("C.part2.rar", 50);
        f.set("D.zip.crdownload", 5);
        poll(&mut w, &f, 0);
        // Not yet stable: everything waits for the download.
        assert_eq!(w.held().len(), 3);
        assert!(w.held().iter().all(|h| h.reason == HeldReason::Downloading));
        // Stable: A is ready, C lacks part 1, D remains a download.
        let ready = poll(&mut w, &f, 20);
        assert_eq!(ready.len(), 1);
        let held: Vec<(String, HeldReason)> = w
            .held()
            .iter()
            .map(|h| (h.name.clone(), h.reason))
            .collect();
        assert_eq!(
            held,
            vec![
                ("c".to_string(), HeldReason::MissingVolume),
                ("d".to_string(), HeldReason::Downloading)
            ]
        );
    }
}
