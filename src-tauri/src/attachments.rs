//! Attachments (manuals, walkthroughs, images): per game (`common\<Game>\_attachments`) and loose
//! (`<lib>\_attachments`), linking by name and opening safely. Never delete or overwrite. The older
//! name `_bijlagen` is still recognized (read/open); new writes go to `_attachments`, and a lone
//! `_bijlagen` is renamed first.

use std::collections::HashSet;
use std::fs;
use std::io;
use std::os::windows::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};

use serde::Serialize;

use crate::foldernames::unique_file_name;
use crate::fsops::{copy_new_file, extended, is_within, safe_rename};
use crate::i18n::tr;

pub const ATTACH_DIR: &str = "_attachments";
/// Older (Dutch) name; only still read, never created again.
pub const LEGACY_ATTACH_DIR: &str = "_bijlagen";
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
const MAX_DEPTH: usize = 3;
const MAX_LISTED: usize = 500;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum AttachmentKind {
    Pdf,
    Text,
    Image,
    Other,
}

fn ext_of(name: &str) -> String {
    Path::new(name)
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default()
}

pub fn kind_of(name: &str) -> AttachmentKind {
    match ext_of(name).as_str() {
        "pdf" => AttachmentKind::Pdf,
        "txt" | "md" | "rtf" | "log" | "nfo" => AttachmentKind::Text,
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" => AttachmentKind::Image,
        _ => AttachmentKind::Other,
    }
}

pub fn openable(kind: AttachmentKind) -> bool {
    kind != AttachmentKind::Other
}

fn is_doc(kind: AttachmentKind) -> bool {
    matches!(kind, AttachmentKind::Pdf | AttachmentKind::Text)
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Attachment {
    pub name: String,
    /// Relative to the `_attachments` folder, with `\`.
    pub rel: String,
    pub path: PathBuf,
    pub kind: AttachmentKind,
    pub size: u64,
    pub modified: i64,
}

pub fn pool_dir(lib: &Path) -> PathBuf {
    lib.join(ATTACH_DIR)
}

pub fn game_attach_dir(game_dir: &Path) -> PathBuf {
    game_dir.join(ATTACH_DIR)
}

/// Is this an attachments folder name (new or old, case-insensitive)?
pub fn is_attach_dir_name(name: &str) -> bool {
    name.eq_ignore_ascii_case(ATTACH_DIR) || name.eq_ignore_ascii_case(LEGACY_ATTACH_DIR)
}

/// The old `_bijlagen` folder next to an `_attachments` folder.
fn legacy_sibling(dir: &Path) -> Option<PathBuf> {
    let name = dir.file_name()?.to_string_lossy();
    if !name.eq_ignore_ascii_case(ATTACH_DIR) {
        return None;
    }
    Some(dir.parent()?.join(LEGACY_ATTACH_DIR))
}

/// `dir` (the `_attachments` folder) followed by the old `_bijlagen` folder next to it; existence
/// is not guaranteed.
pub fn attach_dirs(dir: &Path) -> Vec<PathBuf> {
    let mut v = vec![dir.to_path_buf()];
    v.extend(legacy_sibling(dir));
    v
}

/// If only an old `_bijlagen` sits next to `dir`, rename it (without overwriting) to `dir`. If both
/// exist, or the old folder is a link, nothing happens. Never deletes anything. The caller has
/// already checked that `dir` lies under the library without links.
pub(crate) fn migrate_legacy(dir: &Path) {
    let Some(legacy) = legacy_sibling(dir) else {
        return;
    };
    if fs::symlink_metadata(extended(dir)).is_ok() {
        return;
    }
    let real_dir = fs::symlink_metadata(extended(&legacy))
        .is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink() && !is_reparse(&m));
    if real_dir {
        let _ = safe_rename(&legacy, dir);
    }
}

pub(crate) fn is_reparse(m: &fs::Metadata) -> bool {
    m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

/// Absolute path without `.`/`..` and without a component ending in `.` or a space.
fn path_shape_ok(p: &Path) -> bool {
    p.is_absolute()
        && p.components().all(|c| match c {
            Component::ParentDir | Component::CurDir => false,
            Component::Normal(n) => {
                let s = n.to_string_lossy();
                !s.ends_with('.') && !s.ends_with(' ')
            }
            _ => true,
        })
}

/// Every component of `p` under `base` must exactly match (case-insensitively) a real directory
/// entry, so no 8.3 short name pointing at a different long name.
fn real_names_ok(p: &Path, base: &Path) -> bool {
    let mut cur = Some(p);
    while let Some(c) = cur {
        if same(c, base) {
            return true;
        }
        let (Some(parent), Some(name)) = (c.parent(), c.file_name()) else {
            return false;
        };
        let want = name.to_string_lossy().to_lowercase();
        let found = fs::read_dir(extended(parent)).is_ok_and(|rd| {
            rd.flatten()
                .any(|e| e.file_name().to_string_lossy().to_lowercase() == want)
        });
        // A part that does not exist yet cannot be a short name.
        let missing =
            fs::symlink_metadata(extended(c)).is_err_and(|e| e.kind() == io::ErrorKind::NotFound);
        if !found && !missing {
            return false;
        }
        cur = Some(parent);
    }
    false
}

/// `game_dir` must be in `<lib>\common` (not `common` itself), with a clean, real name.
pub(crate) fn game_dir_ok(lib: &Path, game_dir: &Path) -> bool {
    let common = lib.join("common");
    path_shape_ok(game_dir)
        && is_within(game_dir, &common)
        && !same(game_dir, &common)
        && real_names_ok(game_dir, lib)
        && ancestors_clean_dir(game_dir, lib)
}

/// Like `ancestors_clean`, but for a folder (the folder itself counts too) if it already exists.
pub(crate) fn ancestors_clean_dir(dir: &Path, anchor: &Path) -> bool {
    let mut cur = Some(dir);
    while let Some(d) = cur {
        if same(d, anchor) {
            return true;
        }
        match fs::symlink_metadata(extended(d)) {
            Ok(m) if !(m.file_type().is_symlink() || is_reparse(&m)) => {}
            Ok(_) => return false,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(_) => return false,
        }
        cur = d.parent();
    }
    false
}

/// Regular file, not a folder, not a symlink/junction.
fn regular_meta(p: &Path) -> Option<fs::Metadata> {
    let m = fs::symlink_metadata(extended(p)).ok()?;
    (m.is_file() && !m.file_type().is_symlink() && !is_reparse(&m)).then_some(m)
}

fn mtime(m: &fs::Metadata) -> i64 {
    m.modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn attachment_of(path: PathBuf, rel: String, name: String, m: &fs::Metadata) -> Attachment {
    Attachment {
        kind: kind_of(&name),
        name,
        rel,
        path,
        size: m.len(),
        modified: mtime(m),
    }
}

fn walk(base: &Path, rel_prefix: &str, level: usize, out: &mut Vec<Attachment>) -> io::Result<()> {
    for e in fs::read_dir(extended(base))? {
        if out.len() >= MAX_LISTED {
            return Ok(());
        }
        let Ok(e) = e else { continue };
        let Ok(m) = fs::symlink_metadata(e.path()) else {
            continue;
        };
        if m.file_type().is_symlink() || is_reparse(&m) {
            continue;
        }
        let name = e.file_name().to_string_lossy().into_owned();
        let rel = if rel_prefix.is_empty() {
            name.clone()
        } else {
            format!("{rel_prefix}\\{name}")
        };
        let path = base.join(&name);
        if m.is_file() {
            out.push(attachment_of(path, rel, name, &m));
        } else if m.is_dir() && level < MAX_DEPTH {
            // Unreadable subfolder: skip it, do not let the whole list fail.
            let _ = walk(&path, &rel, level + 1, out);
        }
    }
    Ok(())
}

/// Recursive up to depth 3, max 500, no reparse points; a missing folder yields an empty list.
pub fn list_dir(dir: &Path) -> io::Result<Vec<Attachment>> {
    let mut out = Vec::new();
    match walk(dir, "", 1, &mut out) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    }
    out.sort_by_key(|a| a.rel.to_lowercase());
    Ok(out)
}

/// List from `_attachments` and the old `_bijlagen`; duplicate names (per `rel`) count once.
pub fn list_merged(dir: &Path) -> io::Result<Vec<Attachment>> {
    let mut out = list_dir(dir)?;
    if let Some(legacy) = legacy_sibling(dir) {
        let mut seen: HashSet<String> = out.iter().map(|a| a.rel.to_lowercase()).collect();
        for a in list_dir(&legacy)? {
            if seen.insert(a.rel.to_lowercase()) {
                out.push(a);
            }
        }
        out.sort_by_key(|a| a.rel.to_lowercase());
    }
    Ok(out)
}

fn top_level(dir: &Path, accept: impl Fn(AttachmentKind) -> bool) -> Vec<Attachment> {
    let Ok(rd) = fs::read_dir(extended(dir)) else {
        return Vec::new();
    };
    let mut out: Vec<Attachment> = rd
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            if !accept(kind_of(&name)) {
                return None;
            }
            let path = dir.join(&name);
            let m = regular_meta(&path)?;
            Some(attachment_of(path, name.clone(), name, &m))
        })
        .collect();
    out.sort_by_key(|a| a.name.to_lowercase());
    out
}

/// Top level of the game root, Pdf/Text only.
pub fn in_game_docs(version_root: &Path) -> Vec<Attachment> {
    const NOISE: [&str; 3] = ["log.txt", "traceback.txt", "errors.txt"];
    top_level(version_root, is_doc)
        .into_iter()
        .filter(|a| {
            let n = a.name.to_lowercase();
            !NOISE.contains(&n.as_str()) && !n.ends_with(".log")
        })
        .collect()
}

/// Only files directly in `dir` of kind Pdf/Text (D19), sorted.
pub fn collect_from_folder(dir: &Path) -> io::Result<Vec<PathBuf>> {
    fs::read_dir(extended(dir))?;
    Ok(top_level(dir, is_doc).into_iter().map(|a| a.path).collect())
}

// ---------- Linking by name ----------

#[derive(Debug, Clone, PartialEq)]
pub struct GameKey {
    pub game_id: i64,
    pub folder: String,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkSuggestion {
    pub game_id: i64,
    pub title: String,
    pub score: u32,
    pub sure: bool,
}

pub const STOPWORDS: &[&str] = &[
    "guide",
    "walkthrough",
    "wt",
    "gids",
    "handleiding",
    "manual",
    "cheat",
    "cheats",
    "faq",
    "tips",
    "the",
    "a",
    "an",
    "of",
    "and",
    "en",
    "de",
    "het",
    "een",
    "van",
    "pdf",
    "txt",
    "eng",
    "english",
    "full",
    "complete",
    "map",
    "maps",
    "v",
    "ver",
    "version",
    "final",
    "pc",
    "win",
    "windows",
    "readme",
];

fn is_version_token(t: &str) -> bool {
    if t.chars().all(|c| c.is_ascii_digit()) {
        return true;
    }
    t.strip_prefix('v')
        .is_some_and(|r| !r.is_empty() && r.chars().all(|c| c.is_ascii_digit()))
}

pub fn tokens(s: &str) -> Vec<String> {
    let lower = s.to_lowercase();
    let mut out: Vec<String> = Vec::new();
    for t in lower.split(|c: char| !c.is_alphanumeric()) {
        if t.chars().count() < 2 || STOPWORDS.contains(&t) || is_version_token(t) {
            continue;
        }
        if !out.iter().any(|o| o == t) {
            out.push(t.to_string());
        }
    }
    out
}

fn stem_of(file_name: &str) -> String {
    Path::new(file_name)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| file_name.to_string())
}

pub fn suggest(file_name: &str, games: &[GameKey]) -> Vec<LinkSuggestion> {
    let f = tokens(&stem_of(file_name));
    if f.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for g in games {
        let mut t = tokens(&g.title);
        for x in tokens(&g.folder) {
            if !t.contains(&x) {
                t.push(x);
            }
        }
        if t.is_empty() {
            continue;
        }
        let shared: Vec<&String> = f.iter().filter(|x| t.contains(x)).collect();
        let common = shared.len();
        if common == 0 || !shared.iter().any(|x| x.chars().count() >= 4) {
            continue;
        }
        let f_in_t = common == f.len();
        let t_in_f = t.iter().all(|x| f.contains(x));
        let sure = (f_in_t || t_in_f)
            && (common >= 2
                || (common == 1 && f.len() == 1 && t.len() == 1 && shared[0].chars().count() >= 5));
        out.push(LinkSuggestion {
            game_id: g.game_id,
            title: g.title.clone(),
            score: (common * 100 / f.len().max(t.len())) as u32,
            sure,
        });
    }
    out.sort_by(|a, b| {
        b.sure
            .cmp(&a.sure)
            .then(b.score.cmp(&a.score))
            .then(a.game_id.cmp(&b.game_id))
    });
    out.truncate(5);
    out
}

/// Some only if exactly one suggestion is `sure`.
pub fn auto_target(file_name: &str, games: &[GameKey]) -> Option<i64> {
    let sure: Vec<_> = suggest(file_name, games)
        .into_iter()
        .filter(|s| s.sure)
        .collect();
    (sure.len() == 1).then(|| sure[0].game_id)
}

// ---------- Adding / linking ----------

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AddedFile {
    pub name: String,
    pub game_id: Option<i64>,
    pub copied: bool,
    pub auto: bool,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AddReport {
    pub added: Vec<AddedFile>,
    /// (name, reason in Dutch)
    pub skipped: Vec<(String, String)>,
}

pub enum AddDest<'a> {
    Game {
        game_id: i64,
        game_dir: &'a Path,
    },
    /// Loose attachments with automatic linking: an unambiguous name match goes to the game (for
    /// automatic scanning of the inbox/a folder).
    Pool,
    /// Explicit "Loose attachments": stays loose in `<lib>\_attachments`, never linked
    /// automatically.
    Loose,
}

fn taken_names(dir: &Path) -> HashSet<String> {
    attach_dirs(dir)
        .iter()
        .filter_map(|d| fs::read_dir(extended(d)).ok())
        .flat_map(|rd| {
            rd.flatten()
                .map(|e| e.file_name().to_string_lossy().to_lowercase())
                .collect::<Vec<_>>()
        })
        .collect()
}

/// Name + size already present (case-insensitive)?
fn has_duplicate(dir: &Path, name: &str, size: u64) -> bool {
    attach_dirs(dir)
        .iter()
        .any(|d| has_duplicate_in(d, name, size))
}

fn has_duplicate_in(dir: &Path, name: &str, size: u64) -> bool {
    let p = dir.join(name);
    fs::symlink_metadata(extended(&p)).is_ok_and(|m| m.is_file() && m.len() == size)
        || fs::read_dir(extended(dir)).is_ok_and(|rd| {
            rd.flatten().any(|e| {
                e.file_name().to_string_lossy().to_lowercase() == name.to_lowercase()
                    && e.metadata().is_ok_and(|m| m.is_file() && m.len() == size)
            })
        })
}

fn split_name(name: &str) -> (String, String) {
    match Path::new(name).extension() {
        Some(ext) => (stem_of(name), format!(".{}", ext.to_string_lossy())),
        None => (name.to_string(), String::new()),
    }
}

fn unique_in(dir: &Path, name: &str) -> String {
    let (stem, ext) = split_name(name);
    let mut taken = taken_names(dir);
    unique_file_name(&stem, &ext, &mut taken).0
}

pub fn add_files(
    lib: &Path,
    sources: &[PathBuf],
    dest: AddDest,
    games: &[GameKey],
    game_dir_of: &dyn Fn(i64) -> Option<PathBuf>,
) -> AddReport {
    let mut report = AddReport::default();
    let pool = pool_dir(lib);
    let inbox = lib.join("inbox");
    for src in sources {
        let name = src
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let mut skip = |why: &str| report.skipped.push((name.clone(), why.to_string()));
        let Some(meta) = regular_meta(src) else {
            skip(&tr("att.skip_not_regular", &[]));
            continue;
        };
        if kind_of(&name) == AttachmentKind::Other {
            skip(&tr("att.skip_not_document", &[]));
            continue;
        }
        // Determine the target.
        let (game_id, game_dir, auto) = match &dest {
            AddDest::Game { game_id, game_dir } => {
                (Some(*game_id), Some(game_dir.to_path_buf()), false)
            }
            AddDest::Loose => (None, None, false),
            AddDest::Pool => match auto_target(&name, games) {
                Some(id) => match game_dir_of(id) {
                    Some(d) => (Some(id), Some(d), true),
                    None => (None, None, false),
                },
                None => (None, None, false),
            },
        };
        let target_dir = match &game_dir {
            Some(d) => {
                if !game_dir_ok(lib, d) {
                    skip(&tr("att.game_not_in_library", &[]));
                    continue;
                }
                game_attach_dir(d)
            }
            None => pool.clone(),
        };
        let src_ok = path_shape_ok(src)
            && src
                .parent()
                .is_some_and(|p| real_names_ok(&p.join(&name), p));
        if !src_ok {
            skip(&tr("att.invalid_path", &[]));
            continue;
        }
        if has_duplicate(&target_dir, &name, meta.len())
            || (game_dir.is_some() && has_duplicate(&pool, &name, meta.len()))
        {
            skip(&tr("att.skip_already_in_library", &[]));
            continue;
        }
        if !ancestors_clean_dir(&target_dir, lib) {
            skip(&tr("att.skip_target_link", &[]));
            continue;
        }
        migrate_legacy(&target_dir);
        if let Err(e) = fs::create_dir_all(extended(&target_dir)) {
            skip(&tr("att.skip_mkdir_failed", &[("error", &e.to_string())]));
            continue;
        }
        if !ancestors_clean_dir(&target_dir, lib) {
            skip(&tr("att.skip_target_link", &[]));
            continue;
        }
        let new_name = unique_in(&target_dir, &name);
        let to = target_dir.join(&new_name);
        let move_it = attach_dirs(&pool)
            .iter()
            .any(|p| is_within(src, p) && ancestors_clean(src, p))
            || (is_within(src, &inbox) && ancestors_clean(src, &inbox));
        let res = if move_it {
            safe_rename(src, &to)
        } else {
            copy_new_file(src, &to)
        };
        match res {
            Ok(()) => report.added.push(AddedFile {
                name: new_name,
                game_id,
                copied: !move_it,
                auto,
            }),
            Err(e) => skip(&tr("att.skip_add_failed", &[("error", &e.to_string())])),
        }
    }
    report
}

fn invalid(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, msg.to_string())
}

/// `rel` may only consist of plain components (no `..`, no absolute path, no `:`).
fn checked_rel(rel: &str) -> io::Result<PathBuf> {
    let p = Path::new(rel);
    let ok = !rel.is_empty()
        && !rel.contains(':')
        && p.components().all(|c| match c {
            Component::Normal(n) => {
                let s = n.to_string_lossy();
                !s.ends_with('.') && !s.ends_with(' ')
            }
            _ => false,
        });
    if ok {
        Ok(p.to_path_buf())
    } else {
        Err(invalid(&tr("att.invalid_attachment_path", &[])))
    }
}

/// All folders from `file`'s parent up to and including `anchor` must not be a reparse point.
fn ancestors_clean(file: &Path, anchor: &Path) -> bool {
    let mut cur = file.parent();
    while let Some(d) = cur {
        match fs::symlink_metadata(extended(d)) {
            Ok(m) if m.is_dir() && !m.file_type().is_symlink() && !is_reparse(&m) => {}
            _ => return false,
        }
        if is_within(anchor, d) {
            return true;
        }
        cur = d.parent();
    }
    false
}

fn move_attachment(from_dir: &Path, rel: &str, to_dir: &Path, lib: &Path) -> io::Result<PathBuf> {
    let rel = checked_rel(rel)?;
    if !is_within(to_dir, lib) {
        return Err(invalid(&tr("att.path_outside_library", &[])));
    }
    // Source in `_attachments`, or else in the old `_bijlagen`.
    let found = attach_dirs(from_dir).into_iter().find_map(|d| {
        let f = d.join(&rel);
        regular_meta(&f).map(|_| (d, f))
    });
    let (from_dir, from) = found.unwrap_or_else(|| (from_dir.to_path_buf(), from_dir.join(&rel)));
    if !is_within(&from, &from_dir) {
        return Err(invalid(&tr("att.path_outside_library", &[])));
    }
    if regular_meta(&from).is_none()
        || !ancestors_clean(&from, &from_dir)
        || !real_names_ok(&from, &from_dir)
        || !ancestors_clean_dir(to_dir, lib)
    {
        return Err(invalid(&tr("att.attachment_not_found", &[])));
    }
    let name = from
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .ok_or_else(|| invalid(&tr("fs.no_file_name", &[])))?;
    migrate_legacy(to_dir);
    fs::create_dir_all(extended(to_dir))?;
    if !ancestors_clean_dir(to_dir, lib) {
        return Err(invalid(&tr("att.target_link", &[])));
    }
    let to = to_dir.join(unique_in(to_dir, &name));
    safe_rename(&from, &to)?;
    Ok(to)
}

/// Pool to game: `rel` must be in the pool; `safe_rename` to a unique name.
pub fn link(lib: &Path, rel: &str, game_dir: &Path) -> io::Result<PathBuf> {
    if !game_dir_ok(lib, game_dir) {
        return Err(invalid(&tr("att.game_not_in_library", &[])));
    }
    move_attachment(&pool_dir(lib), rel, &game_attach_dir(game_dir), lib)
}

/// Game to pool (reversible unlinking).
pub fn unlink(lib: &Path, game_dir: &Path, rel: &str) -> io::Result<PathBuf> {
    if !game_dir_ok(lib, game_dir) {
        return Err(invalid(&tr("att.game_not_in_library", &[])));
    }
    move_attachment(&game_attach_dir(game_dir), rel, &pool_dir(lib), lib)
}

/// A path is only allowed: in `<lib>\_attachments`, in `common\<g>\_attachments` (or the old
/// `_bijlagen`), or a Pdf/Text file directly in one of the `allowed_roots`; an existing regular
/// file, no reparse points, no `:` in the path.
pub fn resolve_open(lib: &Path, path: &Path, allowed_roots: &[PathBuf]) -> Result<PathBuf, String> {
    let deny = |m: &str| Err(m.to_string());
    if !path_shape_ok(path) {
        return deny(&tr("att.invalid_path", &[]));
    }
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    if name.is_empty() || name.contains(':') {
        return deny(&tr("att.invalid_file_name", &[]));
    }
    let kind = kind_of(&name);
    if !openable(kind) {
        return deny(&tr("att.file_type_not_opened", &[]));
    }
    if regular_meta(path).is_none() {
        return deny(&tr("att.file_not_found", &[]));
    }
    let pools = attach_dirs(&pool_dir(lib));
    let common = lib.join("common");
    let anchor: Option<PathBuf> = if let Some(pool) =
        pools.iter().find(|p| is_within(path, p) && !same(path, p))
    {
        Some(pool.clone())
    } else if is_within(path, &common) {
        // common\<g>\_attachments\... (or the old _bijlagen)
        let rel: Vec<_> = path_after(path, &common);
        (rel.len() >= 3 && is_attach_dir_name(&rel[1])).then(|| common.join(&rel[0]).join(&rel[1]))
    } else {
        None
    };
    let anchor = match anchor {
        Some(a) => Some(a),
        None if is_doc(kind) => path
            .parent()
            .filter(|p| {
                allowed_roots
                    .iter()
                    .any(|r| same(r, p) && game_dir_ok_root(lib, r))
            })
            .map(Path::to_path_buf),
        None => None,
    };
    let Some(anchor) = anchor else {
        return deny(&tr("att.path_not_allowed", &[]));
    };
    if !real_names_ok(path, lib) {
        return deny(&tr("att.invalid_path", &[]));
    }
    // Also the anchor folder itself and everything above it up to the library (e.g. a junction on
    // `common\<g>`).
    if !ancestors_clean_dir(&anchor, lib) {
        return deny(&tr("att.path_has_link", &[]));
    }
    if !ancestors_clean(path, &anchor) {
        return deny(&tr("att.path_has_link", &[]));
    }
    Ok(path.to_path_buf())
}

/// An allowed root must be inside `<lib>\common` (not `common` itself).
fn game_dir_ok_root(lib: &Path, root: &Path) -> bool {
    let common = lib.join("common");
    path_shape_ok(root) && is_within(root, &common) && !same(root, &common)
}

fn same(a: &Path, b: &Path) -> bool {
    is_within(a, b) && is_within(b, a)
}

/// Components of `path` after `base` (both already confirmed to be within each other);
/// case-preserving.
fn path_after(path: &Path, base: &Path) -> Vec<String> {
    let n = extended(base).components().count();
    extended(path)
        .components()
        .skip(n)
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(p: &Path, c: &str) {
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, c).unwrap();
    }

    fn games() -> Vec<GameKey> {
        [
            (1, "Love and Ledger - Weimar"),
            (2, "Gladiator Who Fucks"),
            (3, "HDUN"),
            (4, "Monster Girl Tavern"),
        ]
        .iter()
        .map(|(id, t)| GameKey {
            game_id: *id,
            folder: t.to_string(),
            title: t.to_string(),
        })
        .collect()
    }

    fn junction(link: &Path, target: &Path) -> bool {
        std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .output()
            .is_ok_and(|o| o.status.success())
    }

    #[test]
    fn kinds_and_openable() {
        assert_eq!(kind_of("Guide.PDF"), AttachmentKind::Pdf);
        assert_eq!(kind_of("Walkthrough.txt"), AttachmentKind::Text);
        assert_eq!(kind_of("cover.png"), AttachmentKind::Image);
        for n in ["setup.exe", "run.bat", "x.lnk", "page.html", "a.url"] {
            assert_eq!(kind_of(n), AttachmentKind::Other, "{n}");
            assert!(!openable(kind_of(n)));
        }
        assert!(openable(AttachmentKind::Image));
    }

    #[test]
    fn tokens_basic() {
        assert_eq!(tokens("Guide love and ledger"), ["love", "ledger"]);
        assert_eq!(
            tokens("Love and Ledger - Weimar (1.1)"),
            ["love", "ledger", "weimar"]
        );
        assert_eq!(tokens("攻略ガイド_Walkthrough"), ["攻略ガイド"]);
        assert_eq!(tokens("Foo v0.3 1.02 v2"), ["foo"]);
    }

    #[test]
    fn autolink_love_and_ledger() {
        let g = games();
        assert_eq!(auto_target("Guide love and ledger.pdf", &g), Some(1));
        let s = suggest("Guide love and ledger.pdf", &g);
        assert_eq!(s.len(), 1);
        assert!(s[0].sure);
    }

    #[test]
    fn autolink_ambiguous_stays_loose() {
        let mut g = games();
        g.push(GameKey {
            game_id: 9,
            folder: "Love and Ledger - Berlin".into(),
            title: "Love and Ledger - Berlin".into(),
        });
        assert_eq!(auto_target("Guide love and ledger.pdf", &g), None);
        assert_eq!(suggest("Guide love and ledger.pdf", &g).len(), 2);
    }

    #[test]
    fn no_match_stays_loose() {
        let g = games();
        assert!(suggest("notes.txt", &g).is_empty());
        assert!(suggest("Game guide.pdf", &g).is_empty());
        let s = suggest("tavern.pdf", &g);
        assert_eq!(s.len(), 1);
        assert_eq!(s[0].game_id, 4);
        assert!(!s[0].sure);
        assert_eq!(auto_target("tavern.pdf", &g), None);
    }

    #[test]
    fn add_from_outside_copies_and_keeps_original() {
        let (lib, bron) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let src = bron.path().join("Guide love and ledger.pdf");
        w(&src, "pdf");
        let before = fs::metadata(&src).unwrap().modified().unwrap();
        let gd = lib.path().join("common").join("Love and Ledger - Weimar");
        let r = add_files(
            lib.path(),
            std::slice::from_ref(&src),
            AddDest::Pool,
            &games(),
            &|id| (id == 1).then(|| gd.clone()),
        );
        assert!(r.skipped.is_empty(), "{r:?}");
        assert_eq!(r.added.len(), 1);
        assert!(r.added[0].copied && r.added[0].auto);
        assert_eq!(r.added[0].game_id, Some(1));
        let dst = gd.join("_attachments").join("Guide love and ledger.pdf");
        assert_eq!(fs::read_to_string(dst).unwrap(), "pdf");
        assert_eq!(fs::read_to_string(&src).unwrap(), "pdf");
        assert_eq!(fs::metadata(&src).unwrap().modified().unwrap(), before);
    }

    #[test]
    fn explicit_loose_never_autolinks() {
        let (lib, bron) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let src = bron.path().join("Guide love and ledger.pdf");
        w(&src, "pdf");
        let gd = lib.path().join("common").join("Love and Ledger - Weimar");
        let r = add_files(
            lib.path(),
            std::slice::from_ref(&src),
            AddDest::Loose,
            &games(),
            &|id| (id == 1).then(|| gd.clone()),
        );
        assert!(r.skipped.is_empty(), "{r:?}");
        assert_eq!(r.added.len(), 1);
        assert_eq!(r.added[0].game_id, None);
        assert!(!r.added[0].auto);
        assert!(
            lib.path()
                .join("_attachments")
                .join("Guide love and ledger.pdf")
                .is_file()
        );
        assert!(!gd.join("_attachments").exists());
    }

    #[test]
    fn add_loose_goes_to_pool_and_skips_other_kinds() {
        let (lib, bron) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (a, b) = (bron.path().join("notes.txt"), bron.path().join("setup.exe"));
        w(&a, "n");
        w(&b, "x");
        let r = add_files(lib.path(), &[a, b], AddDest::Pool, &games(), &|_| None);
        assert_eq!(r.added.len(), 1);
        assert_eq!(r.added[0].game_id, None);
        assert!(lib.path().join("_attachments").join("notes.txt").is_file());
        assert_eq!(r.skipped[0].1, "geen document of afbeelding");
    }

    #[test]
    fn add_from_inbox_moves() {
        let lib = tempfile::tempdir().unwrap();
        let src = lib.path().join("inbox").join("Guide love and ledger.pdf");
        w(&src, "pdf");
        let gd = lib.path().join("common").join("G");
        let r = add_files(
            lib.path(),
            std::slice::from_ref(&src),
            AddDest::Game {
                game_id: 1,
                game_dir: &gd,
            },
            &[],
            &|_| None,
        );
        assert!(!r.added[0].copied && !r.added[0].auto);
        assert!(!src.exists());
        assert!(
            gd.join("_attachments")
                .join("Guide love and ledger.pdf")
                .is_file()
        );
    }

    #[test]
    fn add_from_version_folder_copies() {
        let lib = tempfile::tempdir().unwrap();
        let src = lib
            .path()
            .join("common")
            .join("G")
            .join("1.0")
            .join("manual.pdf");
        w(&src, "m");
        let gd = lib.path().join("common").join("G");
        let r = add_files(
            lib.path(),
            std::slice::from_ref(&src),
            AddDest::Game {
                game_id: 1,
                game_dir: &gd,
            },
            &[],
            &|_| None,
        );
        assert!(r.added[0].copied);
        assert!(src.exists());
    }

    #[test]
    fn add_refuses_game_dir_outside_lib() {
        let (lib, other) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let src = lib.path().join("inbox").join("a.pdf");
        w(&src, "m");
        let r = add_files(
            lib.path(),
            std::slice::from_ref(&src),
            AddDest::Game {
                game_id: 1,
                game_dir: other.path(),
            },
            &[],
            &|_| None,
        );
        assert!(r.added.is_empty() && src.exists());
        assert!(!other.path().join("_attachments").exists());
    }

    #[test]
    fn link_never_overwrites() {
        let lib = tempfile::tempdir().unwrap();
        let gd = lib.path().join("common").join("G");
        w(&lib.path().join("_attachments").join("a.pdf"), "nieuw");
        w(&gd.join("_attachments").join("a.pdf"), "oud");
        let to = link(lib.path(), "a.pdf", &gd).unwrap();
        assert_eq!(to, gd.join("_attachments").join("a (2).pdf"));
        assert_eq!(
            fs::read_to_string(gd.join("_attachments/a.pdf")).unwrap(),
            "oud"
        );
        assert_eq!(fs::read_to_string(&to).unwrap(), "nieuw");
        assert!(!lib.path().join("_attachments").join("a.pdf").exists());
        unlink(lib.path(), &gd, "a (2).pdf").unwrap();
        assert_eq!(
            fs::read_to_string(lib.path().join("_attachments/a (2).pdf")).unwrap(),
            "nieuw"
        );
        // A duplicate (same name + size) is skipped.
        let bron = tempfile::tempdir().unwrap();
        let dup = bron.path().join("a.pdf");
        w(&dup, "oud");
        let r = add_files(
            lib.path(),
            &[dup],
            AddDest::Game {
                game_id: 1,
                game_dir: &gd,
            },
            &[],
            &|_| None,
        );
        assert!(r.added.is_empty());
        assert_eq!(r.skipped[0].1, "staat al in de bibliotheek");
        assert_eq!(fs::read_dir(gd.join("_attachments")).unwrap().count(), 1);
    }

    #[test]
    fn link_rejects_escape() {
        let lib = tempfile::tempdir().unwrap();
        let gd = lib.path().join("common").join("G");
        w(&lib.path().join("x.pdf"), "x");
        fs::create_dir_all(lib.path().join("_attachments")).unwrap();
        assert!(link(lib.path(), "..\\x.pdf", &gd).is_err());
        assert!(link(lib.path(), "..\\..\\x.pdf", &gd).is_err());
        let abs = lib.path().join("x.pdf");
        assert!(link(lib.path(), &abs.to_string_lossy(), &gd).is_err());
        assert!(lib.path().join("x.pdf").exists());
        assert!(!gd.join("_attachments").exists());
    }

    #[test]
    fn open_refuses_executables_and_escapes() {
        let (lib, bron) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let l = lib.path();
        let pool = l.join("_attachments");
        w(&pool.join("setup.exe"), "x");
        w(&pool.join("a.pdf"), "x");
        w(&bron.path().join("x.pdf"), "x");
        assert!(resolve_open(l, &pool.join("setup.exe"), &[]).is_err());
        assert!(resolve_open(l, &bron.path().join("x.pdf"), &[]).is_err());
        assert!(resolve_open(l, &pool.join("a.pdf"), &[]).is_ok());
        assert!(resolve_open(l, &pool.join("..\\_attachments\\a.pdf"), &[]).is_err());
        assert!(resolve_open(l, &pool.join("a.pdf:evil.exe"), &[]).is_err());
        assert!(resolve_open(l, &pool.join("ontbreekt.pdf"), &[]).is_err());
        // Game attachments
        let gd = l.join("common").join("G");
        w(&gd.join("_attachments").join("b.png"), "x");
        assert!(resolve_open(l, &gd.join("_attachments").join("b.png"), &[]).is_ok());
        // Top level of a game root
        let root = gd.join("1.0");
        w(&root.join("Walkthrough.txt"), "x");
        w(&root.join("sub").join("script.txt"), "x");
        w(&root.join("run.bat"), "x");
        let roots = vec![root.clone()];
        assert!(resolve_open(l, &root.join("Walkthrough.txt"), &roots).is_ok());
        assert!(resolve_open(l, &root.join("sub").join("script.txt"), &roots).is_err());
        assert!(resolve_open(l, &root.join("run.bat"), &roots).is_err());
        assert!(resolve_open(l, &root.join("Walkthrough.txt"), &[]).is_err());
        // Junction in _attachments
        let target = bron.path().join("doel");
        w(&target.join("c.pdf"), "x");
        assert!(
            junction(&pool.join("link"), &target),
            "mklink /J moet werken"
        );
        assert!(resolve_open(l, &pool.join("link").join("c.pdf"), &[]).is_err());
    }

    #[test]
    fn open_refuses_bad_shapes_and_roots() {
        let lib = tempfile::tempdir().unwrap();
        let l = lib.path();
        w(&l.join("_attachments").join("a.pdf"), "x");
        assert!(resolve_open(l, Path::new("_attachments\\a.pdf"), &[]).is_err());
        // A root outside common is not accepted.
        let root = l.join("elders");
        w(&root.join("w.txt"), "x");
        assert!(resolve_open(l, &root.join("w.txt"), std::slice::from_ref(&root)).is_err());
        // Trace of a path with a trailing dot.
        assert!(resolve_open(l, &l.join("_attachments.").join("a.pdf"), &[]).is_err());
    }

    #[test]
    fn inbox_junction_copies_instead_of_moving() {
        let (lib, buiten) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let inbox = lib.path().join("inbox");
        fs::create_dir_all(&inbox).unwrap();
        let orig = buiten.path().join("Guide love and ledger.pdf");
        w(&orig, "pdf");
        assert!(
            junction(&inbox.join("jn"), buiten.path()),
            "mklink /J moet werken"
        );
        let via = inbox.join("jn").join("Guide love and ledger.pdf");
        let r = add_files(lib.path(), &[via], AddDest::Pool, &[], &|_| None);
        assert_eq!(r.added.len(), 1, "{r:?}");
        assert!(r.added[0].copied);
        assert!(orig.exists());
        assert!(
            lib.path()
                .join("_attachments")
                .join("Guide love and ledger.pdf")
                .is_file()
        );
    }

    #[test]
    fn junctioned_target_dir_is_refused() {
        let (lib, buiten) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let gd = lib.path().join("common").join("G");
        fs::create_dir_all(&gd).unwrap();
        assert!(
            junction(&gd.join("_attachments"), buiten.path()),
            "mklink /J moet werken"
        );
        let src = lib.path().join("inbox").join("a.pdf");
        w(&src, "x");
        let r = add_files(
            lib.path(),
            std::slice::from_ref(&src),
            AddDest::Game {
                game_id: 1,
                game_dir: &gd,
            },
            &[],
            &|_| None,
        );
        assert!(r.added.is_empty() && src.exists());
        assert_eq!(fs::read_dir(buiten.path()).unwrap().count(), 0);
    }

    #[test]
    fn game_dir_must_be_below_common_and_pool_dup_skipped() {
        let lib = tempfile::tempdir().unwrap();
        let common = lib.path().join("common");
        fs::create_dir_all(&common).unwrap();
        w(&lib.path().join("_attachments").join("m.pdf"), "x");
        assert!(link(lib.path(), "m.pdf", &common).is_err());
        let gd = common.join("G");
        let bron = tempfile::tempdir().unwrap();
        w(&bron.path().join("m.pdf"), "y");
        let r = add_files(
            lib.path(),
            &[bron.path().join("m.pdf")],
            AddDest::Game {
                game_id: 1,
                game_dir: &gd,
            },
            &[],
            &|_| None,
        );
        assert_eq!(r.skipped[0].1, "staat al in de bibliotheek");
    }

    #[test]
    fn resolve_open_refuses_junction_at_game_folder() {
        let lib = tempfile::tempdir().unwrap();
        let buiten = tempfile::tempdir().unwrap();
        w(&buiten.path().join("_attachments").join("a.pdf"), "x");
        fs::create_dir_all(lib.path().join("common")).unwrap();
        let g = lib.path().join("common").join("G");
        assert!(junction(&g, buiten.path()), "mklink /J moet werken");
        let p = g.join("_attachments").join("a.pdf");
        assert!(resolve_open(lib.path(), &p, &[]).is_err());
    }

    #[test]
    fn game_docs_skip_logs() {
        let t = tempfile::tempdir().unwrap();
        for f in [
            "log.txt",
            "Traceback.txt",
            "errors.txt",
            "x.log",
            "guide.txt",
        ] {
            w(&t.path().join(f), "x");
        }
        let v: Vec<_> = in_game_docs(t.path()).into_iter().map(|a| a.name).collect();
        assert_eq!(v, ["guide.txt"]);
    }

    #[test]
    fn collect_from_folder_docs_only() {
        let t = tempfile::tempdir().unwrap();
        for f in [
            "Guide love and ledger.pdf",
            "x.zip",
            "foto.jpg",
            "G/readme.txt",
        ] {
            w(&t.path().join(f), "x");
        }
        let v = collect_from_folder(t.path()).unwrap();
        assert_eq!(v, vec![t.path().join("Guide love and ledger.pdf")]);
        assert!(collect_from_folder(&t.path().join("nope")).is_err());
    }

    #[test]
    fn list_dir_bounds() {
        let t = tempfile::tempdir().unwrap();
        let d = t.path().join("_attachments");
        assert!(list_dir(&d).unwrap().is_empty());
        w(&d.join("B.pdf"), "x");
        w(&d.join("a").join("b").join("ok.txt"), "x");
        w(&d.join("a").join("b").join("c").join("deep.txt"), "x");
        let outside = t.path().join("buiten");
        w(&outside.join("j.pdf"), "x");
        assert!(junction(&d.join("jn"), &outside), "mklink /J moet werken");
        let l = list_dir(&d).unwrap();
        let rels: Vec<_> = l.iter().map(|a| a.rel.as_str()).collect();
        assert_eq!(rels, ["a\\b\\ok.txt", "B.pdf"]);
        assert_eq!(l[1].kind, AttachmentKind::Pdf);
        assert_eq!(l[1].size, 1);
    }

    #[test]
    fn special_names() {
        let (lib, bron) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let names = [
            "【閲覧注意・SPOILER】攻略ガイド_Walkthrough.txt",
            "Guide [v1] ~x~.pdf",
        ];
        let srcs: Vec<PathBuf> = names.iter().map(|n| bron.path().join(n)).collect();
        for s in &srcs {
            w(s, "x");
        }
        let r = add_files(lib.path(), &srcs, AddDest::Pool, &[], &|_| None);
        assert_eq!(r.added.len(), 2, "{r:?}");
        let gd = lib.path().join("common").join("G");
        for n in names {
            let to = link(lib.path(), n, &gd).unwrap();
            assert!(resolve_open(lib.path(), &to, &[]).is_ok(), "{n}");
        }
        assert_eq!(in_game_docs(&gd).len(), 0);
    }

    #[test]
    fn in_game_docs_top_level_docs_only() {
        let t = tempfile::tempdir().unwrap();
        for f in [
            "Walkthrough.txt",
            "m.pdf",
            "cover.png",
            "game.exe",
            "sub/x.txt",
        ] {
            w(&t.path().join(f), "x");
        }
        let v: Vec<_> = in_game_docs(t.path()).into_iter().map(|a| a.name).collect();
        assert_eq!(v, ["m.pdf", "Walkthrough.txt"]);
    }

    fn gdir(lib: &Path) -> PathBuf {
        let gd = lib.join("common").join("G");
        fs::create_dir_all(&gd).unwrap();
        gd
    }

    #[test]
    fn new_writes_use_english_name() {
        let (lib, src) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let gd = gdir(lib.path());
        w(&src.path().join("a.pdf"), "x");
        let r = add_files(
            lib.path(),
            &[src.path().join("a.pdf")],
            AddDest::Game {
                game_id: 1,
                game_dir: &gd,
            },
            &[],
            &|_| None,
        );
        assert_eq!(r.added.len(), 1, "{r:?}");
        assert!(gd.join("_attachments").join("a.pdf").is_file());
        assert!(!gd.join("_bijlagen").exists());
        assert_eq!(game_attach_dir(&gd), gd.join("_attachments"));
        assert_eq!(pool_dir(lib.path()), lib.path().join("_attachments"));
    }

    #[test]
    fn legacy_only_is_renamed_on_first_write_and_files_stay() {
        let (lib, src) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let gd = gdir(lib.path());
        w(&gd.join("_bijlagen").join("old.pdf"), "oud");
        // Before writing: the old folder is read and is public.
        let l = list_merged(&game_attach_dir(&gd)).unwrap();
        assert_eq!(l.len(), 1);
        assert!(resolve_open(lib.path(), &l[0].path, &[]).is_ok());
        w(&src.path().join("new.pdf"), "nieuw");
        let r = add_files(
            lib.path(),
            &[src.path().join("new.pdf")],
            AddDest::Game {
                game_id: 1,
                game_dir: &gd,
            },
            &[],
            &|_| None,
        );
        assert_eq!(r.added.len(), 1, "{r:?}");
        assert!(!gd.join("_bijlagen").exists());
        assert!(gd.join("_attachments").join("old.pdf").is_file());
        assert!(gd.join("_attachments").join("new.pdf").is_file());
        let l = list_merged(&game_attach_dir(&gd)).unwrap();
        assert_eq!(l.len(), 2);
        assert!(resolve_open(lib.path(), &l[0].path, &[]).is_ok());
    }

    #[test]
    fn both_present_lists_both_and_writes_new() {
        let (lib, src) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let gd = gdir(lib.path());
        w(&gd.join("_bijlagen").join("old.pdf"), "oud");
        w(&gd.join("_bijlagen").join("same.pdf"), "oud");
        w(&gd.join("_attachments").join("same.pdf"), "nieuw");
        w(&src.path().join("n.txt"), "x");
        let r = add_files(
            lib.path(),
            &[src.path().join("n.txt")],
            AddDest::Game {
                game_id: 1,
                game_dir: &gd,
            },
            &[],
            &|_| None,
        );
        assert_eq!(r.added.len(), 1, "{r:?}");
        assert!(gd.join("_bijlagen").join("old.pdf").is_file());
        assert!(gd.join("_attachments").join("n.txt").is_file());
        let l = list_merged(&game_attach_dir(&gd)).unwrap();
        let rels: Vec<_> = l.iter().map(|a| a.rel.as_str()).collect();
        assert_eq!(rels, ["n.txt", "old.pdf", "same.pdf"]);
        // The duplicate name comes from the new folder.
        assert_eq!(l[2].path, gd.join("_attachments").join("same.pdf"));
        let o = gd.join("_bijlagen").join("old.pdf");
        assert!(resolve_open(lib.path(), &o, &[]).is_ok());
    }

    #[test]
    fn link_from_legacy_pool_migrates_target_only() {
        let lib = tempfile::tempdir().unwrap();
        let gd = gdir(lib.path());
        w(&lib.path().join("_bijlagen").join("p.pdf"), "x");
        w(&gd.join("_bijlagen").join("q.pdf"), "x");
        let to = link(lib.path(), "p.pdf", &gd).unwrap();
        assert_eq!(to, gd.join("_attachments").join("p.pdf"));
        assert!(gd.join("_attachments").join("q.pdf").is_file());
        assert!(!gd.join("_bijlagen").exists());
        let back = unlink(lib.path(), &gd, "q.pdf").unwrap();
        assert_eq!(back, lib.path().join("_attachments").join("q.pdf"));
    }

    #[test]
    fn legacy_junction_is_not_renamed() {
        let (lib, out) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let gd = gdir(lib.path());
        if !junction(&gd.join("_bijlagen"), out.path()) {
            return;
        }
        migrate_legacy(&gd.join("_attachments"));
        assert!(!gd.join("_attachments").exists());
    }
}
