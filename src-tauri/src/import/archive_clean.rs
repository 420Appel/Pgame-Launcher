//! Archive overview and optional cleanup. Deletes only under `<lib>\archive`, with a
//! journal line (`intent`) before every removal, and only archives whose linked
//! version is still complete in `common\` (unless forced manually).

use chrono::NaiveDate;
use serde::Serialize;
use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use super::import_dir;
use crate::fsops::{extended, is_within, write_atomic};
use crate::i18n::tr;
use crate::journal::Journal;
use crate::library::version_root;
use crate::manifest::{GameManifest, ManifestVersion, launch_from_manifest, read_manifest};
use crate::model::LaunchTarget;
use crate::naming::{compare_versions, parse_name, title_key};
use crate::organizer::archives::group_archive_files;
use crate::scan::pick_launch_target;

/// Folder with replaced versions per date: `archive\<date>\_replaced\<Game>\<version>`.
pub(crate) const REPLACED_DIR: &str = "_replaced";
/// Older (Dutch) name; only still recognised, never created or migrated again.
pub(crate) const LEGACY_REPLACED_DIR: &str = "_vervangen";
const DATE_FMT: &str = "%Y-%m-%d";

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum ArchiveLink {
    Version {
        game: String,
        folder: String,
        complete: bool,
        reason: Option<String>,
    },
    NotFound,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ArchiveEntry {
    pub id: String,
    pub parts: Vec<PathBuf>,
    pub date: String,
    pub age_days: i64,
    pub size_bytes: u64,
    pub replaced_version: bool,
    pub link: ArchiveLink,
    pub keep_until: Option<String>,
    pub days_left: Option<i64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CleanReport {
    pub deleted: Vec<String>,
    pub kept: Vec<(String, String)>,
    pub errors: Vec<(String, String)>,
    pub freed_bytes: u64,
}

#[derive(Serialize)]
struct DeletionLine<'a> {
    at: i64,
    id: &'a str,
    file: String,
    size: u64,
    mode: &'a str,
    version: Option<String>,
    step: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

fn archive_root(lib: &Path) -> PathBuf {
    lib.join("archive")
}

fn keep_file(lib: &Path) -> PathBuf {
    import_dir(lib).join("archive-keep.json")
}

fn deletions_file(lib: &Path) -> PathBuf {
    import_dir(lib).join("deletions.jsonl")
}

fn read_keep(lib: &Path) -> HashMap<String, String> {
    fs::read_to_string(extended(&keep_file(lib)))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

fn parse_date(s: &str) -> Option<NaiveDate> {
    if s.len() != 10 {
        return None;
    }
    NaiveDate::parse_from_str(s, DATE_FMT).ok()
}

/// Strips a `\?\` prefix so paths in the UI and comparisons stay clean.
fn plain(p: &Path) -> PathBuf {
    let s = p.to_string_lossy();
    match s.strip_prefix(r"\\?\") {
        Some(r) if !r.starts_with("UNC\\") => PathBuf::from(r),
        _ => p.to_path_buf(),
    }
}

fn same_path(a: &Path, b: &Path) -> bool {
    is_within(a, b) && is_within(b, a)
}

/// Real folder: not a symlink, not a junction/reparse point.
fn is_real_dir(p: &Path) -> bool {
    use std::os::windows::fs::MetadataExt;
    fs::symlink_metadata(extended(p)).is_ok_and(|m| {
        m.is_dir() && !m.file_type().is_symlink() && m.file_attributes() & 0x400 == 0
    })
}

fn norm_id(s: &str) -> String {
    s.replace('/', "\\").to_lowercase()
}

fn file_count(dir: &Path) -> u64 {
    let Ok(rd) = fs::read_dir(extended(dir)) else {
        return 0;
    };
    let mut n = 0;
    for e in rd.flatten() {
        match e.file_type() {
            Ok(t) if t.is_dir() => n += file_count(&e.path()),
            Ok(_) => n += 1,
            Err(_) => {}
        }
    }
    n
}

fn dir_size(dir: &Path) -> u64 {
    let Ok(rd) = fs::read_dir(extended(dir)) else {
        return 0;
    };
    let mut n = 0;
    for e in rd.flatten() {
        match e.file_type() {
            Ok(t) if t.is_dir() => n += dir_size(&e.path()),
            Ok(_) => n += e.metadata().map(|m| m.len()).unwrap_or(0),
            Err(_) => {}
        }
    }
    n
}

struct Game {
    dir_name: String,
    manifest: GameManifest,
}

fn load_games(lib: &Path) -> Vec<Game> {
    let common = lib.join("common");
    let Ok(rd) = fs::read_dir(extended(&common)) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for e in rd.flatten() {
        if !e.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            continue;
        }
        let dir_name = e.file_name().to_string_lossy().into_owned();
        if dir_name.starts_with('.') {
            continue;
        }
        if let Ok(Some(manifest)) = read_manifest(&extended(&e.path())) {
            out.push(Game { dir_name, manifest });
        }
    }
    out
}

/// `None` = complete, otherwise the reason.
fn incompleteness(lib: &Path, game: &Game, v: &ManifestVersion) -> Option<String> {
    let dir = lib.join("common").join(&game.dir_name).join(&v.folder);
    if !extended(&dir).is_dir() {
        return Some(tr("clean.version_folder_missing", &[]));
    }
    let target = match &v.launch {
        Some(l) => Some(launch_from_manifest(&dir, l)),
        None => version_root(&dir).and_then(|root| pick_launch_target(&root, v.engine).target),
    };
    let exists = target.is_some_and(|t| match t {
        LaunchTarget::Exe(p) | LaunchTarget::Html(p) => extended(&p).is_file(),
    });
    if !exists {
        return Some(tr("clean.exe_missing", &[]));
    }
    if let Some(expected) = v.file_count {
        let now = file_count(&dir);
        if now < expected {
            return Some(tr(
                "clean.fewer_files",
                &[
                    ("now", &now.to_string()),
                    ("expected", &expected.to_string()),
                ],
            ));
        }
    }
    None
}

fn version_link(lib: &Path, game: &Game, v: &ManifestVersion) -> ArchiveLink {
    let reason = incompleteness(lib, game, v);
    ArchiveLink::Version {
        game: game.dir_name.clone(),
        folder: v.folder.clone(),
        complete: reason.is_none(),
        reason,
    }
}

fn link_for(lib: &Path, games: &[Game], id: &str, stem: &str) -> ArchiveLink {
    let want = format!("archive\\{}", norm_id(id));
    for g in games {
        for v in &g.manifest.versions {
            if v.source_archive
                .as_deref()
                .is_some_and(|s| norm_id(s) == want)
            {
                return version_link(lib, g, v);
            }
        }
    }
    let parsed = parse_name(stem);
    let key = title_key(&parsed.title);
    if !key.is_empty() {
        for g in games {
            if title_key(&g.manifest.title) != key && title_key(&g.dir_name) != key {
                continue;
            }
            let vs = &g.manifest.versions;
            let found = match &parsed.version {
                Some(pv) => vs.iter().find(|v| {
                    v.version
                        .as_deref()
                        .is_some_and(|x| compare_versions(x, pv).is_eq())
                }),
                None if vs.len() == 1 && vs[0].version.is_none() => vs.first(),
                None => None,
            };
            if let Some(v) = found {
                return version_link(lib, g, v);
            }
        }
    }
    ArchiveLink::NotFound
}

fn not_found_reason() -> String {
    tr("clean.no_version", &[])
}

type ListResult = (Vec<ArchiveEntry>, Vec<(String, String)>);

fn list_internal(lib: &Path, today: NaiveDate, auto: Option<u32>) -> io::Result<ListResult> {
    let auto = auto.map(|d| d.max(1));
    let root = archive_root(lib);
    let rd = match fs::read_dir(extended(&root)) {
        Ok(rd) => rd,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok((Vec::new(), Vec::new())),
        Err(e) => return Err(e),
    };
    if !is_real_dir(&root) {
        return Ok((Vec::new(), Vec::new()));
    }
    let games = load_games(lib);
    let keep = read_keep(lib);
    let mut out = Vec::new();
    let mut errors: Vec<(String, String)> = Vec::new();
    let mut dates: Vec<(String, NaiveDate, PathBuf)> = Vec::new();
    for e in rd.flatten() {
        if !is_real_dir(&e.path()) {
            continue;
        }
        let name = e.file_name().to_string_lossy().into_owned();
        if let Some(d) = parse_date(&name) {
            dates.push((name, d, e.path()));
        }
    }
    dates.sort();
    for (name, date, dir) in dates {
        let age_days = (today - date).num_days();
        let mk = |id: String, parts: Vec<PathBuf>, size: u64, replaced: bool, link: ArchiveLink| {
            let keep_until = keep.get(&id).cloned();
            let days_left = match (auto, replaced, &link) {
                (Some(days), false, ArchiveLink::Version { complete: true, .. }) => {
                    let mut expiry = date + chrono::Duration::days(days as i64);
                    if let Some(k) = keep_until.as_deref().and_then(parse_date) {
                        expiry = expiry.max(k);
                    }
                    Some((expiry - today).num_days().max(0))
                }
                _ => None,
            };
            ArchiveEntry {
                id,
                parts,
                date: name.clone(),
                age_days,
                size_bytes: size,
                replaced_version: replaced,
                link,
                keep_until,
                days_left,
            }
        };
        let mut dir_out: Vec<ArchiveEntry> = Vec::new();
        let scanned: io::Result<()> = (|| {
            for set in group_archive_files(&dir)? {
                let Some((main, _)) = set.parts.first() else {
                    continue;
                };
                let main_name = main
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let id = format!("{name}\\{main_name}");
                let mut link = link_for(lib, &games, &id, &set.stem);
                if link == ArchiveLink::NotFound {
                    // A different part name can also appear in `source_archive`.
                    for (p, _) in set.parts.iter().skip(1) {
                        let n = p.file_name().unwrap_or_default().to_string_lossy();
                        let l = link_for(lib, &games, &format!("{name}\\{n}"), "");
                        if l != ArchiveLink::NotFound {
                            link = l;
                            break;
                        }
                    }
                }
                let parts: Vec<PathBuf> = set.parts.iter().map(|(p, _)| plain(p)).collect();
                let size = parts
                    .iter()
                    .map(|p| fs::metadata(extended(p)).map(|m| m.len()).unwrap_or(0))
                    .sum();
                dir_out.push(mk(id, parts, size, false, link));
            }
            for rname in [REPLACED_DIR, LEGACY_REPLACED_DIR] {
                let repl = dir.join(rname);
                if !is_real_dir(&repl) {
                    continue;
                }
                if let Ok(gd) = fs::read_dir(extended(&repl)) {
                    for g in gd.flatten() {
                        if !is_real_dir(&g.path()) {
                            continue;
                        }
                        let gname = g.file_name().to_string_lossy().into_owned();
                        let Ok(vd) = fs::read_dir(extended(&g.path())) else {
                            continue;
                        };
                        for v in vd.flatten() {
                            if !is_real_dir(&v.path()) {
                                continue;
                            }
                            let vname = v.file_name().to_string_lossy().into_owned();
                            let id = format!("{name}\\{rname}\\{gname}\\{vname}");
                            let size = dir_size(&v.path());
                            dir_out.push(mk(
                                id,
                                vec![plain(&v.path())],
                                size,
                                true,
                                ArchiveLink::NotFound,
                            ));
                        }
                    }
                }
            }
            Ok(())
        })();
        match scanned {
            Ok(()) => out.extend(dir_out),
            Err(e) => errors.push((name.clone(), e.to_string())),
        }
    }
    Ok((out, errors))
}

pub fn list_archive(
    lib: &Path,
    today: NaiveDate,
    auto: Option<u32>,
) -> io::Result<Vec<ArchiveEntry>> {
    list_internal(lib, today, auto).map(|(e, _)| e)
}

pub(crate) fn open_log(lib: &Path) -> io::Result<Journal> {
    let dir = import_dir(lib);
    let path = deletions_file(lib);
    if extended(&path).exists() {
        Journal::open_append(&path)
    } else {
        Journal::create(&dir, "deletions")
    }
}

fn version_label(e: &ArchiveEntry) -> Option<String> {
    match &e.link {
        ArchiveLink::Version { game, folder, .. } => Some(format!("{game}\\{folder}")),
        ArchiveLink::NotFound => None,
    }
}

/// Current reason why this archive may not be deleted without confirmation (`None` = allowed).
/// Reloads only the manifest of the linked game.
fn current_reason(lib: &Path, e: &ArchiveEntry) -> Option<String> {
    if e.replaced_version {
        return Some(tr("clean.replaced_version", &[]));
    }
    let ArchiveLink::Version { game, folder, .. } = &e.link else {
        return Some(not_found_reason());
    };
    let gdir = lib.join("common").join(game);
    let Ok(Some(manifest)) = read_manifest(&extended(&gdir)) else {
        return Some(tr("clean.version_folder_missing", &[]));
    };
    let g = Game {
        dir_name: game.clone(),
        manifest,
    };
    match g.manifest.versions.iter().find(|v| v.folder == *folder) {
        Some(v) => incompleteness(lib, &g, v),
        None => Some(tr("clean.version_folder_missing", &[])),
    }
}

fn forget_keep(lib: &Path, ids: &[String]) {
    let mut keep = read_keep(lib);
    let before = keep.len();
    keep.retain(|k, _| !ids.iter().any(|i| norm_id(i) == norm_id(k)));
    if keep.len() != before
        && let Ok(json) = serde_json::to_string_pretty(&keep)
    {
        let _ = write_atomic(&keep_file(lib), &json);
    }
}

type Hook<'a> = &'a dyn Fn(&Path) -> io::Result<()>;

/// Deletes all parts of one entry; logs `intent` (synced) before and `done`/`failed` after each removal.
fn delete_entry(
    lib: &Path,
    log: &mut Journal,
    e: &ArchiveEntry,
    mode: &str,
    now: i64,
    hook: Hook,
) -> Result<u64, String> {
    let root = archive_root(lib);
    // Check all parts before anything is deleted: real paths, inside the real archive.
    let canon_root = fs::canonicalize(extended(&root)).map_err(|er| er.to_string())?;
    for part in &e.parts {
        let ok = is_within(part, &root)
            && !same_path(part, &root)
            && fs::symlink_metadata(extended(part)).is_ok_and(|m| {
                use std::os::windows::fs::MetadataExt;
                !m.file_type().is_symlink() && m.file_attributes() & 0x400 == 0
            })
            && part
                .parent()
                .and_then(|pp| fs::canonicalize(extended(pp)).ok())
                .is_some_and(|cp| is_within(&cp, &canon_root));
        if !ok {
            return Err(tr("clean.path_outside", &[]));
        }
    }
    let mut freed = 0;
    for part in &e.parts {
        let size = if e.replaced_version {
            e.size_bytes
        } else {
            fs::metadata(extended(part)).map(|m| m.len()).unwrap_or(0)
        };
        let line = |step, error| DeletionLine {
            at: now,
            id: &e.id,
            file: part.to_string_lossy().into_owned(),
            size,
            mode,
            version: version_label(e),
            step,
            error,
        };
        log.append_value(&line("intent", None))
            .map_err(|er| tr("clean.journal_write_failed", &[("error", &er.to_string())]))?;
        let res = hook(part).and_then(|_| {
            if e.replaced_version {
                fs::remove_dir_all(extended(part))
            } else {
                fs::remove_file(extended(part))
            }
        });
        match res {
            Ok(()) => {
                let _ = log.append_value(&line("done", None));
                freed += size;
            }
            Err(er) => {
                let _ = log.append_value(&line("failed", Some(er.to_string())));
                return Err(er.to_string());
            }
        }
    }
    // Clean up empty date/replaced folders; a failure (not empty) is fine.
    if let Some(first) = e.parts.first() {
        let mut cur = first.parent();
        while let Some(d) = cur {
            if same_path(d, &root) || !is_within(d, &root) {
                break;
            }
            if fs::remove_dir(extended(d)).is_err() {
                break;
            }
            cur = d.parent();
        }
    }
    Ok(freed)
}

pub fn auto_clean(lib: &Path, today: NaiveDate, days: u32, now: i64) -> io::Result<CleanReport> {
    auto_clean_with(lib, today, days, now, &|_| Ok(()))
}

pub(crate) fn auto_clean_with(
    lib: &Path,
    today: NaiveDate,
    days: u32,
    now: i64,
    hook: Hook,
) -> io::Result<CleanReport> {
    let days = days.max(1);
    let mut rep = CleanReport::default();
    let (entries, errs) = list_internal(lib, today, Some(days))?;
    rep.errors.extend(errs);
    let mut log: Option<Journal> = None;
    for e in &entries {
        if e.days_left != Some(0) {
            if e.age_days >= days as i64 {
                let why = if e.replaced_version {
                    tr("clean.replaced_never_auto", &[])
                } else if let Some(k) = e
                    .keep_until
                    .as_deref()
                    .filter(|k| parse_date(k).is_some_and(|k| k > today))
                {
                    tr("clean.keep_until", &[("date", k)])
                } else {
                    match &e.link {
                        ArchiveLink::Version {
                            reason: Some(r), ..
                        } => r.clone(),
                        _ => not_found_reason(),
                    }
                };
                rep.kept.push((e.id.clone(), why));
            }
            continue;
        }
        // Re-check completeness right before deleting.
        if let Some(r) = current_reason(lib, e) {
            rep.kept.push((
                e.id.clone(),
                tr("clean.no_longer_complete", &[("reason", &r)]),
            ));
            continue;
        }
        if log.is_none() {
            log = Some(open_log(lib)?);
        }
        match delete_entry(lib, log.as_mut().unwrap(), e, "auto", now, hook) {
            Ok(n) => {
                rep.deleted.push(e.id.clone());
                rep.freed_bytes += n;
            }
            Err(er) => rep.errors.push((e.id.clone(), er)),
        }
    }
    forget_keep(lib, &rep.deleted);
    Ok(rep)
}

pub fn delete_now(
    lib: &Path,
    ids: &[String],
    force: bool,
    today: NaiveDate,
    now: i64,
) -> io::Result<CleanReport> {
    delete_now_with(lib, ids, force, today, now, &|_| Ok(()))
}

pub(crate) fn delete_now_with(
    lib: &Path,
    ids: &[String],
    force: bool,
    today: NaiveDate,
    now: i64,
    hook: Hook,
) -> io::Result<CleanReport> {
    let mut rep = CleanReport::default();
    let (entries, errs) = list_internal(lib, today, None)?;
    rep.errors.extend(errs);
    let mut log: Option<Journal> = None;
    for id in ids {
        let Some(e) = entries.iter().find(|e| norm_id(&e.id) == norm_id(id)) else {
            rep.errors
                .push((id.clone(), tr("clean.unknown_archive", &[])));
            continue;
        };
        let reason = current_reason(lib, e);
        let mode = match (&reason, force) {
            (Some(r), false) => {
                rep.kept
                    .push((e.id.clone(), tr("clean.confirm_needed", &[("reason", r)])));
                continue;
            }
            (Some(_), true) => "force",
            (None, _) => "manual",
        };
        if log.is_none() {
            log = Some(open_log(lib)?);
        }
        match delete_entry(lib, log.as_mut().unwrap(), e, mode, now, hook) {
            Ok(n) => {
                rep.deleted.push(e.id.clone());
                rep.freed_bytes += n;
            }
            Err(er) => rep.errors.push((e.id.clone(), er)),
        }
    }
    forget_keep(lib, &rep.deleted);
    Ok(rep)
}

pub fn keep_longer(lib: &Path, id: &str, extra_days: u32, today: NaiveDate) -> io::Result<String> {
    let (entries, _) = list_internal(lib, today, None)?;
    let e = entries
        .iter()
        .find(|e| norm_id(&e.id) == norm_id(id))
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, tr("clean.unknown_archive", &[])))?;
    let base = e
        .keep_until
        .as_deref()
        .and_then(parse_date)
        .map_or(today, |k| k.max(today));
    let new = (base + chrono::Duration::days(extra_days as i64))
        .format(DATE_FMT)
        .to_string();
    let mut keep = read_keep(lib);
    keep.retain(|k, _| entries.iter().any(|x| norm_id(&x.id) == norm_id(k)));
    keep.insert(e.id.clone(), new.clone());
    let json = serde_json::to_string_pretty(&keep).map_err(io::Error::other)?;
    fs::create_dir_all(extended(&import_dir(lib)))?;
    write_atomic(&keep_file(lib), &json)?;
    Ok(new)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::journal::read_jsonl;
    use crate::test_support::make_tree;

    fn d(s: &str) -> NaiveDate {
        NaiveDate::parse_from_str(s, DATE_FMT).unwrap()
    }
    const TODAY: &str = "2026-12-01";

    /// Game `common\<name>\<folder>\<name>.exe` + game.json with one version.
    fn add_game(
        lib: &Path,
        name: &str,
        folder: &str,
        version: Option<&str>,
        src: Option<&str>,
        fc: Option<u64>,
    ) {
        let gdir = lib.join("common").join(name);
        make_tree(
            &gdir,
            &[
                &format!("{folder}/{name}.exe"),
                &format!("{folder}/data.bin"),
            ],
        );
        let m = serde_json::json!({
            "schema": 1, "id": format!("id-{name}"), "title": name,
            "addedAt": 1,
            "versions": [{
                "folder": folder, "version": version, "label": null, "engine": "unknown",
                "addedAt": 1, "sourceArchive": src, "fileCount": fc
            }]
        });
        fs::write(gdir.join("game.json"), m.to_string()).unwrap();
    }

    fn make_archive(lib: &Path, rel: &str) {
        let p = lib.join("archive").join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, b"12345").unwrap();
    }

    fn lines(lib: &Path) -> Vec<serde_json::Value> {
        read_jsonl(&deletions_file(lib))
            .map(|(v, _)| v)
            .unwrap_or_default()
    }

    fn three(lib: &Path) {
        add_game(
            lib,
            "A",
            "1",
            Some("1.0"),
            Some("archive\\2026-09-01\\A.zip"),
            None,
        );
        make_archive(lib, "2026-09-01\\A.zip");
        add_game(
            lib,
            "B",
            "1",
            Some("1.0"),
            Some("archive\\2026-09-01\\B.zip"),
            None,
        );
        fs::remove_file(lib.join("common/B/1/B.exe")).unwrap();
        make_archive(lib, "2026-09-01\\B.zip");
        make_archive(lib, "2026-09-01\\C.zip");
    }

    #[test]
    fn auto_clean_off_by_default() {
        assert!(!crate::settings::Settings::default().auto_delete_archives);
        let t = tempfile::tempdir().unwrap();
        three(t.path());
        let l = list_archive(t.path(), d(TODAY), None).unwrap();
        assert_eq!(l.len(), 3);
        assert!(l.iter().all(|e| e.days_left.is_none()));
    }

    #[test]
    fn auto_clean_only_complete_versions() {
        let t = tempfile::tempdir().unwrap();
        three(t.path());
        let r = auto_clean(t.path(), d(TODAY), 30, 100).unwrap();
        assert_eq!(r.deleted, vec!["2026-09-01\\A.zip"]);
        assert!(!t.path().join("archive/2026-09-01/A.zip").exists());
        assert!(t.path().join("archive/2026-09-01/B.zip").exists());
        assert!(t.path().join("archive/2026-09-01/C.zip").exists());
        assert!(
            r.kept
                .iter()
                .any(|(i, w)| i.ends_with("B.zip") && w == "Start-exe ontbreekt")
        );
        assert!(
            r.kept
                .iter()
                .any(|(i, w)| i.ends_with("C.zip") && w == "Geen bijbehorende versie gevonden")
        );
        assert_eq!(r.freed_bytes, 5);
    }

    #[test]
    fn young_archive_kept() {
        let t = tempfile::tempdir().unwrap();
        add_game(
            t.path(),
            "A",
            "1",
            None,
            Some("archive\\2026-11-21\\A.zip"),
            None,
        );
        make_archive(t.path(), "2026-11-21\\A.zip");
        let l = list_archive(t.path(), d(TODAY), Some(30)).unwrap();
        assert_eq!(l[0].days_left, Some(20));
        let r = auto_clean(t.path(), d(TODAY), 30, 1).unwrap();
        assert!(r.deleted.is_empty());
        assert!(t.path().join("archive/2026-11-21/A.zip").exists());
    }

    #[test]
    fn file_count_check() {
        let t = tempfile::tempdir().unwrap();
        add_game(
            t.path(),
            "A",
            "1",
            None,
            Some("ARCHIVE\\2026-09-01\\a.zip"),
            Some(3),
        );
        make_archive(t.path(), "2026-09-01\\A.zip");
        fs::remove_file(t.path().join("common/A/1/data.bin")).unwrap();
        let l = list_archive(t.path(), d(TODAY), Some(30)).unwrap();
        match &l[0].link {
            ArchiveLink::Version {
                complete, reason, ..
            } => {
                assert!(!complete);
                assert!(reason.as_deref().unwrap().starts_with("Minder bestanden"));
            }
            x => panic!("{x:?}"),
        }
        assert_eq!(l[0].days_left, None);
    }

    #[test]
    fn name_fallback_link() {
        let t = tempfile::tempdir().unwrap();
        add_game(t.path(), "Mamatomo", "Mamatomo", None, None, None);
        make_archive(t.path(), "2026-11-30\\Mamatomo.zip");
        let l = list_archive(t.path(), d(TODAY), None).unwrap();
        assert!(matches!(
            &l[0].link,
            ArchiveLink::Version { complete: true, game, .. } if game == "Mamatomo"
        ));
    }

    #[test]
    fn multipart_deleted_together() {
        let t = tempfile::tempdir().unwrap();
        add_game(
            t.path(),
            "Big",
            "1",
            None,
            Some("archive\\2026-09-01\\Big.part1.rar"),
            None,
        );
        make_archive(t.path(), "2026-09-01\\Big.part1.rar");
        make_archive(t.path(), "2026-09-01\\Big.part2.rar");
        let l = list_archive(t.path(), d(TODAY), None).unwrap();
        assert_eq!(l.len(), 1);
        assert_eq!(l[0].size_bytes, 10);
        let r = delete_now(t.path(), std::slice::from_ref(&l[0].id), false, d(TODAY), 5).unwrap();
        assert_eq!(r.deleted.len(), 1, "{r:?}");
        assert!(!t.path().join("archive/2026-09-01").exists());
    }

    #[test]
    fn deletion_is_journaled_first() {
        let t = tempfile::tempdir().unwrap();
        add_game(
            t.path(),
            "Big",
            "1",
            None,
            Some("archive\\2026-09-01\\Big.part1.rar"),
            None,
        );
        make_archive(t.path(), "2026-09-01\\Big.part1.rar");
        make_archive(t.path(), "2026-09-01\\Big.part2.rar");
        let ids = vec!["2026-09-01\\Big.part1.rar".to_string()];
        let r = delete_now_with(t.path(), &ids, false, d(TODAY), 5, &|_| {
            Err(io::Error::other("boem"))
        })
        .unwrap();
        assert_eq!(r.errors.len(), 1);
        assert!(t.path().join("archive/2026-09-01/Big.part1.rar").exists());
        let ls = lines(t.path());
        assert_eq!(ls[0]["step"], "intent");
        assert_eq!(ls[1]["step"], "failed");
        assert!(ls.iter().all(|l| l["step"] != "done"));
        let r = delete_now(t.path(), &ids, false, d(TODAY), 6).unwrap();
        assert_eq!(r.deleted.len(), 1);
        let steps: Vec<String> = lines(t.path())
            .iter()
            .skip(2)
            .map(|l| l["step"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(steps, ["intent", "done", "intent", "done"]);
        assert_eq!(lines(t.path())[2]["mode"], "manual");
    }

    #[test]
    fn keep_longer_postpones() {
        let t = tempfile::tempdir().unwrap();
        three(t.path());
        let id = "2026-09-01\\A.zip";
        let n = keep_longer(t.path(), id, 30, d(TODAY)).unwrap();
        assert_eq!(n, "2026-12-31");
        let l = list_archive(t.path(), d(TODAY), Some(30)).unwrap();
        let a = l.iter().find(|e| e.id == id).unwrap();
        assert_eq!(a.keep_until.as_deref(), Some("2026-12-31"));
        assert_eq!(a.days_left, Some(30));
        let r = auto_clean(t.path(), d(TODAY), 30, 1).unwrap();
        assert!(r.deleted.is_empty());
        assert!(t.path().join("archive/2026-09-01/A.zip").exists());
    }

    #[test]
    fn replaced_versions_listed_under_both_names() {
        let t = tempfile::tempdir().unwrap();
        make_tree(
            &t.path().join("archive/2026-09-02/_replaced/A"),
            &["1/x.exe", "1/y.bin"],
        );
        make_tree(
            &t.path().join("archive/2026-09-02/_vervangen/B"),
            &["2/x.exe", "2/y.bin"],
        );
        let l = list_archive(t.path(), d(TODAY), None).unwrap();
        let mut ids: Vec<_> = l
            .iter()
            .filter(|e| e.replaced_version)
            .map(|e| e.id.clone())
            .collect();
        ids.sort();
        assert_eq!(
            ids,
            [r"2026-09-02\_replaced\A\1", r"2026-09-02\_vervangen\B\2"]
        );
    }

    #[test]
    fn replaced_never_auto() {
        let t = tempfile::tempdir().unwrap();
        make_tree(
            &t.path().join("archive/2026-09-02/_vervangen/TameIt2"),
            &["0.13.0.239/x.exe", "0.13.0.239/y.bin"],
        );
        let id = "2026-09-02\\_vervangen\\TameIt2\\0.13.0.239".to_string();
        let r = auto_clean(t.path(), d(TODAY), 30, 1).unwrap();
        assert!(r.deleted.is_empty());
        assert!(r.kept.iter().any(|(i, _)| *i == id));
        let r = delete_now(t.path(), std::slice::from_ref(&id), false, d(TODAY), 2).unwrap();
        assert!(r.kept[0].1.starts_with("Bevestiging nodig"));
        let dir = t
            .path()
            .join("archive/2026-09-02/_vervangen/TameIt2/0.13.0.239");
        assert!(dir.exists());
        let r = delete_now(t.path(), &[id], true, d(TODAY), 3).unwrap();
        assert_eq!(r.deleted.len(), 1, "{r:?}");
        assert!(!dir.exists());
        assert!(lines(t.path()).iter().all(|l| l["mode"] == "force"));
        assert!(t.path().join("archive").exists());
    }

    #[test]
    fn delete_now_requires_force_when_unlinked() {
        let t = tempfile::tempdir().unwrap();
        three(t.path());
        let ids = vec!["2026-09-01\\C.zip".to_string()];
        let r = delete_now(t.path(), &ids, false, d(TODAY), 1).unwrap();
        assert!(r.kept[0].1.starts_with("Bevestiging nodig"));
        assert!(t.path().join("archive/2026-09-01/C.zip").exists());
        let r = delete_now(t.path(), &ids, true, d(TODAY), 2).unwrap();
        assert_eq!(r.deleted.len(), 1);
        assert!(!t.path().join("archive/2026-09-01/C.zip").exists());
    }

    #[test]
    fn junctioned_replaced_dir_not_followed() {
        let t = tempfile::tempdir().unwrap();
        three(t.path());
        make_tree(t.path(), &["common/Real/1/x.exe", "common/Real/1/y.bin"]);
        let dated = t.path().join("archive/2026-09-05");
        fs::create_dir_all(&dated).unwrap();
        let link = dated.join("_vervangen");
        let target = t.path().join("common");
        let ok = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&target)
            .output()
            .is_ok_and(|o| o.status.success());
        if !ok && std::os::windows::fs::symlink_dir(&target, &link).is_err() {
            eprintln!("link aanmaken niet toegestaan; test overgeslagen");
            return;
        }
        let l = list_archive(t.path(), d(TODAY), None).unwrap();
        assert!(l.iter().all(|e| !e.replaced_version), "{l:?}");
        let id = "2026-09-05\\_vervangen\\Real\\1".to_string();
        let r = delete_now(t.path(), &[id], true, d(TODAY), 1).unwrap();
        assert!(r.deleted.is_empty());
        assert!(t.path().join("common/Real/1/x.exe").exists());
    }

    #[test]
    fn zero_days_treated_as_one() {
        let t = tempfile::tempdir().unwrap();
        add_game(
            t.path(),
            "A",
            "1",
            None,
            Some("archive\\2026-12-01\\A.zip"),
            None,
        );
        make_archive(t.path(), "2026-12-01\\A.zip");
        let l = list_archive(t.path(), d(TODAY), Some(0)).unwrap();
        assert_eq!(l[0].days_left, Some(1));
        let r = auto_clean(t.path(), d(TODAY), 0, 1).unwrap();
        assert!(r.deleted.is_empty());
        assert!(t.path().join("archive/2026-12-01/A.zip").exists());
    }

    #[test]
    fn keep_file_pruned() {
        let t = tempfile::tempdir().unwrap();
        three(t.path());
        fs::create_dir_all(import_dir(t.path())).unwrap();
        fs::write(
            keep_file(t.path()),
            r#"{"2020-01-01\\gone.zip":"2030-01-01"}"#,
        )
        .unwrap();
        keep_longer(t.path(), "2026-09-01\\A.zip", 5, d(TODAY)).unwrap();
        let k = read_keep(t.path());
        assert_eq!(k.len(), 1);
    }

    #[test]
    fn unknown_id_refused() {
        let t = tempfile::tempdir().unwrap();
        three(t.path());
        make_tree(t.path(), &["common/TameIt2/x.exe"]);
        let r = delete_now(t.path(), &["..\\common\\TameIt2".into()], true, d(TODAY), 1).unwrap();
        assert_eq!(r.errors.len(), 1);
        assert!(r.deleted.is_empty());
        assert!(t.path().join("common/TameIt2/x.exe").exists());
    }
}
