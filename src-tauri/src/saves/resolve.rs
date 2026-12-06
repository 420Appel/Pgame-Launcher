//! Save-folder candidates per engine. Only reads; never writes.

use super::known::KnownDirs;
use super::{is_real_dir, is_reparse, real_subdirs};
use crate::fsops::extended;
use crate::i18n::tr;
use crate::model::Engine;
use crate::naming::title_key;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SaveLocation {
    InGame,
    UserData,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveCandidate {
    pub path: PathBuf,
    pub location: SaveLocation,
    pub source: String,
    pub exists: bool,
    pub newest: Option<i64>,
    pub file_pattern: Option<String>,
}

pub struct ResolveCtx<'a> {
    pub version_root: &'a Path,
    pub engine: Engine,
    pub title: &'a str,
    pub exe: Option<&'a Path>,
    pub known: &'a KnownDirs,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RenpySaveDir {
    Named(String),
    Disabled,
}

#[derive(Debug, Clone, PartialEq)]
pub struct NwPackage {
    pub app_dir: PathBuf,
    pub name: Option<String>,
    pub main_dir: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InGameSpec {
    Dir(PathBuf),
    TopFiles { prefix: String, ext: String },
}

const MAX_RPY_FILES: usize = 400;
const MAX_RPY_BYTES: u64 = 2 * 1024 * 1024;
const GENERIC_NAMES: [&str; 6] = [
    "save",
    "saves",
    "savedata",
    "save_data",
    "savefile",
    "savefiles",
];

fn read_text(p: &Path) -> Option<String> {
    let bytes = fs::read(extended(p)).ok()?;
    let bytes = bytes
        .strip_prefix(&[0xEF, 0xBB, 0xBF][..])
        .unwrap_or(&bytes);
    Some(String::from_utf8_lossy(bytes).into_owned())
}

/// One safe path segment from text supplied by the game (folder/company name); otherwise `None`.
pub(crate) fn safe_segment(s: &str) -> Option<&str> {
    if s.is_empty()
        || s == "."
        || s == ".."
        || s.contains([':', '\\', '/'])
        || s.chars().any(char::is_control)
        || s.starts_with(r"\\?\")
        || s.ends_with(['.', ' '])
    {
        return None;
    }
    Some(s)
}

/// Best effort: an intermediate segment between `base` and `p` (excluding `p` itself) is a link.
fn reparse_below(base: &Path, p: &Path) -> bool {
    let Ok(rel) = p.strip_prefix(base) else {
        return false;
    };
    let n = rel.components().count();
    let mut cur = base.to_path_buf();
    rel.components().take(n.saturating_sub(1)).any(|c| {
        cur.push(c);
        is_reparse(&cur)
    })
}

fn lc(p: &Path) -> String {
    p.to_string_lossy().to_lowercase()
}

// ---------- Ren'Py ----------

/// Looks for `config.save_directory = "…"` in the `.rpy` files under `game`.
pub fn renpy_save_directory(root: &Path) -> Option<RenpySaveDir> {
    let game = root.join("game");
    // First the fixed option files directly, so the file limit never misses them.
    let direct = [game.join("options.rpy"), game.join("_options.rpy")];
    let mut files: Vec<PathBuf> = direct.to_vec();
    let mut walked: Vec<PathBuf> = Vec::new();
    collect_rpy(&game, 0, &mut walked);
    files.extend(
        walked
            .into_iter()
            .filter(|p| !direct.iter().any(|d| lc(d) == lc(p))),
    );
    for f in files {
        let Some(text) = read_text(&f) else { continue };
        for line in text.lines() {
            if let Some(v) = parse_save_directory_line(line) {
                return Some(v);
            }
        }
    }
    None
}

fn collect_rpy(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if depth > 3 || out.len() >= MAX_RPY_FILES {
        return;
    }
    let Ok(rd) = fs::read_dir(extended(dir)) else {
        return;
    };
    let mut entries: Vec<_> = rd.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        if out.len() >= MAX_RPY_FILES {
            return;
        }
        let p = dir.join(e.file_name());
        let Ok(ft) = e.file_type() else { continue };
        if is_reparse(&p) {
            continue;
        }
        if ft.is_dir() {
            collect_rpy(&p, depth + 1, out);
        } else if ft.is_file()
            && lc(&p).ends_with(".rpy")
            && e.metadata().is_ok_and(|m| m.len() <= MAX_RPY_BYTES)
        {
            out.push(p);
        }
    }
}

fn parse_save_directory_line(line: &str) -> Option<RenpySaveDir> {
    let t = line.trim();
    if t.starts_with('#') {
        return None;
    }
    let idx = t.find("config.save_directory")?;
    let before = t[..idx].strip_suffix("renpy.").unwrap_or(&t[..idx]);
    if !(before.is_empty()
        || before.ends_with(char::is_whitespace)
        || before.ends_with('$')
        || before.ends_with(';'))
    {
        return None;
    }
    let rest = t[idx + "config.save_directory".len()..].trim_start();
    let rest = rest.strip_prefix('=')?;
    if rest.starts_with('=') {
        return None;
    }
    let rest = rest.trim_start();
    if rest.starts_with("None") {
        return Some(RenpySaveDir::Disabled);
    }
    let rest = rest.trim_start_matches(['u', 'U', 'r', 'R']);
    let quote = rest.chars().next().filter(|c| *c == '"' || *c == '\'')?;
    let body = &rest[1..];
    let end = body.find(quote)?;
    let name = body[..end].trim();
    safe_segment(name).map(|n| RenpySaveDir::Named(n.to_string()))
}

// ---------- Unity ----------

/// (company, product) from `<X>_Data\app.info`; preference X = exe stem.
pub fn unity_app_info(root: &Path, exe: Option<&Path>) -> Option<(String, String)> {
    let stem = exe
        .and_then(|e| e.file_stem())
        .map(|s| s.to_string_lossy().to_lowercase());
    let mut data_dirs: Vec<PathBuf> = real_subdirs(root)
        .into_iter()
        .filter(|d| {
            d.file_name()
                .is_some_and(|n| n.to_string_lossy().to_lowercase().ends_with("_data"))
        })
        .collect();
    data_dirs.sort_by_key(|d| {
        let n = d
            .file_name()
            .map(|n| n.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        let preferred = stem.as_ref().is_some_and(|s| n == format!("{s}_data"));
        !preferred
    });
    for d in data_dirs {
        let Some(text) = read_text(&d.join("app.info")) else {
            continue;
        };
        let lines: Vec<&str> = text.lines().map(str::trim).collect();
        let [company, product, ..] = lines[..] else {
            continue;
        };
        let company = if company.is_empty() {
            "DefaultCompany"
        } else {
            company
        };
        if let (Some(c), Some(p)) = (safe_segment(company), safe_segment(product)) {
            return Some((c.to_string(), p.to_string()));
        }
    }
    None
}

// ---------- NW.js / package.json ----------

/// `main_dir` = folder of `main` (default `app_dir`); `..`, absolute or drive paths are rejected.
pub fn nw_package(root: &Path) -> Option<NwPackage> {
    let app_dir = crate::scan::engine::nw_app_dir(root)?;
    let text = read_text(&app_dir.join("package.json"))?;
    let v: serde_json::Value = serde_json::from_str(&text).ok()?;
    let name = v
        .get("name")
        .and_then(|n| n.as_str())
        .map(str::trim)
        .and_then(safe_segment)
        .map(str::to_string);
    let mut main_dir = app_dir.clone();
    if let Some(main) = v.get("main").and_then(|m| m.as_str()) {
        let ok = !main.contains(':')
            && !main.starts_with(['/', '\\'])
            && !main.split(['/', '\\']).any(|s| s == "..");
        if ok {
            let segs: Vec<&str> = main.split(['/', '\\']).filter(|s| !s.is_empty()).collect();
            if segs.len() > 1 {
                for s in &segs[..segs.len() - 1] {
                    if *s != "." {
                        main_dir.push(s);
                    }
                }
            }
        }
    }
    Some(NwPackage {
        app_dir,
        name,
        main_dir,
    })
}

// ---------- In-game specs ----------

/// Relative to `root`.
pub fn in_game_specs(root: &Path, engine: Engine) -> Vec<InGameSpec> {
    let dir = |s: &str| vec![InGameSpec::Dir(PathBuf::from(s))];
    match engine {
        Engine::RenPy => dir("game\\saves"),
        Engine::RpgMakerMv | Engine::RpgMakerMz => {
            let is_mv = engine == Engine::RpgMakerMv;
            let rel = nw_package(root)
                .and_then(|p| p.main_dir.strip_prefix(root).ok().map(|r| r.to_path_buf()));
            let rel = match rel {
                Some(r) if r.as_os_str().is_empty() && is_mv && is_real_dir(&root.join("www")) => {
                    PathBuf::from("www")
                }
                Some(r) => r,
                None if is_mv => PathBuf::from("www"),
                None => PathBuf::new(),
            };
            vec![InGameSpec::Dir(rel.join("save"))]
        }
        Engine::RpgMakerVxAce => vec![InGameSpec::TopFiles {
            prefix: "save".into(),
            ext: ".rvdata2".into(),
        }],
        Engine::WolfRpg => dir("Save"),
        _ => Vec::new(),
    }
}

/// Existing folders with a save name down to depth 2 under `root`, no reparse points, max 10.
pub fn generic_in_game_dirs(root: &Path) -> Vec<PathBuf> {
    let is_save = |p: &Path| {
        p.file_name()
            .is_some_and(|n| GENERIC_NAMES.contains(&n.to_string_lossy().to_lowercase().as_str()))
    };
    let mut out = Vec::new();
    for d1 in real_subdirs(root) {
        if is_save(&d1) {
            out.push(d1.clone());
        }
        for d2 in real_subdirs(&d1) {
            if is_save(&d2) {
                out.push(d2);
            }
        }
    }
    out.sort_by_key(|p| (p.components().count(), lc(p)));
    out.truncate(10);
    out
}

// ---------- Name matching ----------

pub fn name_keys(title: &str, exe: Option<&Path>) -> Vec<String> {
    let mut keys = Vec::new();
    let stem = exe
        .and_then(|e| e.file_stem())
        .map(|s| s.to_string_lossy().into_owned());
    for k in [Some(title.to_string()), stem]
        .into_iter()
        .flatten()
        .map(|s| title_key(&s))
    {
        if !k.is_empty() && !keys.contains(&k) {
            keys.push(k);
        }
    }
    keys
}

pub fn name_matches(dir_name: &str, keys: &[String]) -> bool {
    let base = match dir_name.rsplit_once('-') {
        Some((head, tail)) if !tail.is_empty() && tail.chars().all(|c| c.is_ascii_digit()) => head,
        _ => dir_name,
    };
    let k = title_key(base);
    if k.is_empty() {
        return false;
    }
    keys.iter()
        .any(|key| !key.is_empty() && (k == *key || (key.chars().count() >= 5 && k.contains(key))))
}

// ---------- resolve ----------

struct Raw {
    cand: SaveCandidate,
    rank: u8,
}

fn make(
    path: PathBuf,
    location: SaveLocation,
    source: &str,
    file_pattern: Option<String>,
    rank: u8,
) -> Raw {
    let exists = is_real_dir(&path);
    let newest = if exists {
        newest_mtime(&path, file_pattern.as_deref())
    } else {
        None
    };
    Raw {
        cand: SaveCandidate {
            path,
            location,
            source: source.to_string(),
            exists,
            newest,
            file_pattern,
        },
        rank,
    }
}

fn newest_mtime(dir: &Path, pattern: Option<&str>) -> Option<i64> {
    let (prefix, ext) = match pattern.and_then(|p| p.split_once('*')) {
        Some((a, b)) => (a.to_lowercase(), b.to_lowercase()),
        None => (String::new(), String::new()),
    };
    let rd = fs::read_dir(extended(dir)).ok()?;
    rd.flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().to_lowercase();
            if !name.starts_with(&prefix) || !name.ends_with(&ext) {
                return None;
            }
            let m = fs::symlink_metadata(extended(&dir.join(e.file_name()))).ok()?;
            if !m.is_file() {
                return None;
            }
            let t = m.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
            i64::try_from(t.as_secs()).ok()
        })
        .max()
}

fn matching_subdirs(parent: &Path, keys: &[String]) -> Vec<PathBuf> {
    real_subdirs(parent)
        .into_iter()
        .filter(|d| {
            d.file_name()
                .is_some_and(|n| name_matches(&n.to_string_lossy(), keys))
        })
        .collect()
}

/// All candidates, deduplicated; existing before non-existing, within that specific before name before generic.
pub fn resolve(ctx: &ResolveCtx) -> Vec<SaveCandidate> {
    let root = ctx.version_root;
    let k = ctx.known;
    let mut raws: Vec<Raw> = Vec::new();
    let mut keys = name_keys(ctx.title, ctx.exe);

    match ctx.engine {
        Engine::RenPy => {
            let renpy_dir = k.appdata.join("RenPy");
            match renpy_save_directory(root) {
                Some(RenpySaveDir::Named(n)) => raws.push(make(
                    renpy_dir.join(n),
                    SaveLocation::UserData,
                    "options.rpy: config.save_directory",
                    None,
                    0,
                )),
                Some(RenpySaveDir::Disabled) => {}
                None => {
                    for d in matching_subdirs(&renpy_dir, &keys) {
                        raws.push(make(
                            d,
                            SaveLocation::UserData,
                            &tr("save.source_name_match", &[]),
                            None,
                            1,
                        ));
                    }
                }
            }
        }
        Engine::Unity => {
            if let Some((company, product)) = unity_app_info(root, ctx.exe) {
                raws.push(make(
                    k.local_low.join(company).join(product),
                    SaveLocation::UserData,
                    "app.info (Unity)",
                    None,
                    0,
                ));
            }
        }
        Engine::Godot => {
            if let Ok(rd) = fs::read_dir(extended(root)) {
                for e in rd.flatten() {
                    let p = PathBuf::from(e.file_name());
                    if lc(&p).ends_with(".pck")
                        && let Some(s) = p.file_stem()
                    {
                        let key = title_key(&s.to_string_lossy());
                        if !key.is_empty() && !keys.contains(&key) {
                            keys.push(key);
                        }
                    }
                }
            }
            for parent in [
                k.appdata.join("Godot").join("app_userdata"),
                k.appdata.clone(),
            ] {
                for d in matching_subdirs(&parent, &keys) {
                    raws.push(make(
                        d,
                        SaveLocation::UserData,
                        &tr("save.source_name_match", &[]),
                        None,
                        1,
                    ));
                }
            }
        }
        Engine::NwJs => {
            let name = nw_package(root).and_then(|p| p.name);
            match name {
                Some(n) => raws.push(make(
                    k.local_appdata.join(n).join("User Data"),
                    SaveLocation::UserData,
                    "package.json (NW.js)",
                    None,
                    0,
                )),
                None => {
                    for d in matching_subdirs(&k.local_appdata, &keys) {
                        raws.push(make(
                            d,
                            SaveLocation::UserData,
                            &tr("save.source_name_match", &[]),
                            None,
                            1,
                        ));
                    }
                }
            }
        }
        _ => {}
    }

    for spec in in_game_specs(root, ctx.engine) {
        match spec {
            InGameSpec::Dir(rel) => {
                let source = match ctx.engine {
                    Engine::RpgMakerMv | Engine::RpgMakerMz if nw_package(root).is_some() => {
                        tr("save.source_nw_main", &[])
                    }
                    _ => tr("save.source_engine_default", &[]),
                };
                raws.push(make(root.join(rel), SaveLocation::InGame, &source, None, 0));
            }
            InGameSpec::TopFiles { prefix, ext } => raws.push(make(
                root.to_path_buf(),
                SaveLocation::InGame,
                &tr("save.source_engine_default", &[]),
                Some(format!("{}*{}", capitalize(&prefix), ext)),
                0,
            )),
        }
    }
    for d in generic_in_game_dirs(root) {
        raws.push(make(
            d,
            SaveLocation::InGame,
            &tr("save.source_save_dir", &[]),
            None,
            2,
        ));
    }

    // Best effort: a link in an intermediate segment invalidates the candidate as "existing".
    let bases = [
        root.to_path_buf(),
        k.appdata.clone(),
        k.local_appdata.clone(),
        k.local_low.clone(),
    ];
    for r in &mut raws {
        if r.cand.exists && bases.iter().any(|b| reparse_below(b, &r.cand.path)) {
            r.cand.exists = false;
            r.cand.newest = None;
        }
    }

    let mut seen: Vec<String> = Vec::new();
    let mut out: Vec<Raw> = Vec::new();
    for r in raws {
        let key = lc(&r.cand.path);
        if !seen.contains(&key) {
            seen.push(key);
            out.push(r);
        }
    }
    out.sort_by_key(|r| (!r.cand.exists, r.rank));
    out.into_iter().map(|r| r.cand).collect()
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn w(root: &Path, rel: &str, c: &str) {
        let p = root.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, c).unwrap();
    }

    fn setup() -> (tempfile::TempDir, PathBuf, KnownDirs) {
        let t = tempdir().unwrap();
        let k = KnownDirs::under(&t.path().join("home"));
        let root = t.path().join("game");
        fs::create_dir_all(&root).unwrap();
        (t, root, k)
    }

    fn run(
        root: &Path,
        engine: Engine,
        title: &str,
        exe: Option<&str>,
        k: &KnownDirs,
    ) -> Vec<SaveCandidate> {
        let exe = exe.map(PathBuf::from);
        resolve(&ResolveCtx {
            version_root: root,
            engine,
            title,
            exe: exe.as_deref(),
            known: k,
        })
    }

    #[test]
    fn resolve_renpy_options_rpy() {
        let (_t, root, k) = setup();
        w(
            &root,
            "game/options.rpy",
            "## Windows: %APPDATA\\RenPy\\<config.save_directory>\ndefine config.save_directory = \"HDUN-1792808682\"\n",
        );
        fs::create_dir_all(k.appdata.join("RenPy").join("HDUN-1792808682")).unwrap();
        let c = run(&root, Engine::RenPy, "HDUN", Some("HDUN.exe"), &k);
        assert_eq!(c[0].path, k.appdata.join("RenPy").join("HDUN-1792808682"));
        assert!(c[0].exists);
        assert_eq!(c[0].location, SaveLocation::UserData);
        assert!(c.iter().any(|x| x.path == root.join("game").join("saves")));
    }

    #[test]
    fn resolve_renpy_underscore_options_python_form() {
        let (_t, root, _k) = setup();
        w(
            &root,
            "game/_options.rpy",
            "# define config.save_directory = \"oud\"\ninit python:\n    config.save_directory = \"Gladiator Who Fucks\"\n",
        );
        assert_eq!(
            renpy_save_directory(&root),
            Some(RenpySaveDir::Named("Gladiator Who Fucks".into()))
        );
        let (_t2, root2, _) = setup();
        w(
            &root2,
            "game/options.rpy",
            "    config.save_directory = None\n",
        );
        assert_eq!(renpy_save_directory(&root2), Some(RenpySaveDir::Disabled));
        let (_t3, root3, _) = setup();
        w(
            &root3,
            "game/sub/x.rpy",
            "$ config.save_directory = u'Abc'\n",
        );
        assert_eq!(
            renpy_save_directory(&root3),
            Some(RenpySaveDir::Named("Abc".into()))
        );
    }

    #[test]
    fn resolve_renpy_name_fallback() {
        let (_t, root, k) = setup();
        w(&root, "game/archive.rpa", "x");
        let rp = k.appdata.join("RenPy");
        fs::create_dir_all(rp.join("MonsterGirlTavern-1699999999")).unwrap();
        fs::create_dir_all(rp.join("OtherGame-1")).unwrap();
        let c = run(
            &root,
            Engine::RenPy,
            "Monster Girl Tavern",
            Some("MonsterGirlTavern.exe"),
            &k,
        );
        let hit = c
            .iter()
            .find(|x| x.path == rp.join("MonsterGirlTavern-1699999999"))
            .expect("kandidaat");
        assert_eq!(hit.source, "naam lijkt op de game");
        assert!(!c.iter().any(|x| x.path == rp.join("OtherGame-1")));
    }

    #[test]
    fn resolve_unity_app_info() {
        for nl in ["\n", "\r\n"] {
            let (_t, root, k) = setup();
            w(&root, "UnityPlayer.dll", "x");
            w(
                &root,
                "Elven Watcher Demo v0.2_Data/app.info",
                &format!("Sand Traveler{nl}Elven Watcher Demo v0.2"),
            );
            let c = run(
                &root,
                Engine::Unity,
                "Elven",
                Some("Elven Watcher Demo v0.2.exe"),
                &k,
            );
            assert_eq!(
                c[0].path,
                k.local_low
                    .join("Sand Traveler")
                    .join("Elven Watcher Demo v0.2")
            );
            assert_eq!(c[0].source, "app.info (Unity)");
        }
    }

    #[test]
    fn resolve_mz_packaged() {
        let (_t, root, k) = setup();
        w(
            &root,
            "package.nw/package.json",
            "{\"name\":\"rmmz-game\",\"main\":\"index.html\"}",
        );
        let c = run(&root, Engine::RpgMakerMz, "G", None, &k);
        assert_eq!(c[0].path, root.join("package.nw").join("save"));
        assert_eq!(c[0].location, SaveLocation::InGame);

        let (_t, root, k) = setup();
        w(&root, "package.json", "{\"main\":\"www/index.html\"}");
        w(&root, "www/js/rpg_core.js", "x");
        let c = run(&root, Engine::RpgMakerMv, "G", None, &k);
        assert_eq!(c[0].path, root.join("www").join("save"));

        let (_t, root, k) = setup();
        let c = run(&root, Engine::RpgMakerMz, "G", None, &k);
        assert_eq!(c[0].path, root.join("save"));

        let (_t, root, k) = setup();
        w(&root, "package.json", "{\"main\":\"../x.html\"}");
        let p = nw_package(&root).unwrap();
        assert_eq!(p.main_dir, root);
        for e in [Engine::RpgMakerMv, Engine::RpgMakerMz] {
            for c in run(&root, e, "G", None, &k) {
                assert!(c.path.starts_with(&root), "{:?}", c.path);
            }
        }
    }

    #[test]
    fn resolve_nwjs_hex() {
        let (_t, root, k) = setup();
        w(&root, "package.nw/package.json", "{\"name\":\"hex\"}");
        let c = run(&root, Engine::NwJs, "Hex", Some("Hex.exe"), &k);
        assert_eq!(c[0].path, k.local_appdata.join("hex").join("User Data"));
        assert_eq!(c[0].location, SaveLocation::UserData);
        assert_eq!(c[0].source, "package.json (NW.js)");
    }

    #[test]
    fn resolve_godot_by_name() {
        let (_t, root, k) = setup();
        w(&root, "FarmDystopia.exe", "x");
        w(&root, "FarmDystopia.pck", "x");
        let a = k
            .appdata
            .join("Godot")
            .join("app_userdata")
            .join("FarmDystopia");
        let b = k.appdata.join("Farm Dystopia");
        fs::create_dir_all(&a).unwrap();
        fs::create_dir_all(&b).unwrap();
        let c = run(
            &root,
            Engine::Godot,
            "Farm Dystopia",
            Some("FarmDystopia.exe"),
            &k,
        );
        assert!(c.iter().any(|x| x.path == a && x.exists));
        assert!(c.iter().any(|x| x.path == b && x.exists));
    }

    #[test]
    fn resolve_generic_save_dirs() {
        let (_t, root, k) = setup();
        w(&root, "save/a.dat", "x");
        w(&root, "ysbin/x.bin", "x");
        w(&root, "data.ypf", "x");
        let c = run(
            &root,
            Engine::Unknown,
            "Kotoneiro",
            Some("コトネイロ.exe"),
            &k,
        );
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].path, root.join("save"));
        assert!(c[0].exists);
        assert!(c[0].newest.is_some());

        let (_t, root, k) = setup();
        w(&root, "Data/Save/x.sav", "x");
        w(&root, "Data/Start.exe", "x");
        let c = run(&root, Engine::Unknown, "Mamatomo", None, &k);
        assert_eq!(c[0].path, root.join("Data").join("Save"));
    }

    #[test]
    fn resolve_generic_junction_not_followed() {
        let (t, root, _k) = setup();
        let target = t.path().join("elsewhere");
        fs::create_dir_all(&target).unwrap();
        let ok = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .arg(root.join("save"))
            .arg(&target)
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        if !ok {
            eprintln!("mklink /J niet beschikbaar; test overgeslagen");
            return;
        }
        assert!(generic_in_game_dirs(&root).is_empty());
    }

    #[test]
    fn resolve_order_and_dedup() {
        let (_t, root, k) = setup();
        // Ren'Py: game\saves does not exist, the appdata folder does; generic also finds game\saves.
        w(
            &root,
            "game/options.rpy",
            "define config.save_directory = \"Zed\"\n",
        );
        w(&root, "game/saves/a.save", "x");
        let c = run(&root, Engine::RenPy, "Zed", None, &k);
        // AppData does not exist, game\saves does: existing first.
        assert_eq!(c[0].path, root.join("game").join("saves"));
        assert!(c[0].exists);
        assert!(!c[1].exists);
        let n = c
            .iter()
            .filter(|x| lc(&x.path) == lc(&root.join("game").join("saves")))
            .count();
        assert_eq!(n, 1, "ontdubbeld");
    }

    #[test]
    fn vxace_pattern_and_newest() {
        let (_t, root, k) = setup();
        w(&root, "Save01.rvdata2", "x");
        let c = run(&root, Engine::RpgMakerVxAce, "G", None, &k);
        assert_eq!(c[0].file_pattern.as_deref(), Some("Save*.rvdata2"));
        assert!(c[0].newest.is_some());
    }

    #[test]
    fn hostile_names_never_escape() {
        for bad in [
            "..\\..\\Windows",
            "C:\\Windows",
            "..",
            "a/b",
            "x.",
            "\\\\?\\C",
        ] {
            assert_eq!(safe_segment(bad), None, "{bad}");
        }
        assert_eq!(safe_segment("Sand Traveler"), Some("Sand Traveler"));
        for bad in ["..\\..\\Windows", "C:\\Windows", ".."] {
            let (_t, root, k) = setup();
            w(
                &root,
                "game/options.rpy",
                &format!("define config.save_directory = \"{bad}\"\n"),
            );
            let c = run(&root, Engine::RenPy, "Zzzzzz", None, &k);
            assert!(
                c.iter()
                    .all(|x| x.path.starts_with(&root) || x.path.starts_with(&k.appdata))
            );
            assert!(
                c.iter()
                    .all(|x| !x.path.starts_with(k.appdata.join("RenPy").join(".."))
                        || x.path.starts_with(&root))
            );
            assert!(renpy_save_directory(&root).is_none());

            let (_t, root, k) = setup();
            w(&root, "UnityPlayer.dll", "x");
            w(&root, "G_Data/app.info", &format!("{bad}\nProd"));
            let c = run(&root, Engine::Unity, "G", None, &k);
            assert!(c.iter().all(|x| !x.path.starts_with(&k.local_low)));

            let (_t, root, k) = setup();
            w(
                &root,
                "package.json",
                &format!("{{\"name\":\"{}\"}}", bad.replace('\\', "\\\\")),
            );
            let c = run(&root, Engine::NwJs, "Zzzzzz", None, &k);
            assert!(c.iter().all(|x| !x.path.starts_with(&k.local_appdata)));
        }
    }

    #[test]
    fn app_info_defaults_and_short_files() {
        let (_t, root, _k) = setup();
        w(&root, "A_Data/app.info", "only one line");
        w(&root, "B_Data/app.info", "\nProd");
        assert_eq!(
            unity_app_info(&root, None),
            Some(("DefaultCompany".into(), "Prod".into()))
        );
    }

    #[test]
    fn renpy_options_found_beyond_file_cap() {
        let (_t, root, _k) = setup();
        for i in 0..450 {
            w(&root, &format!("game/a/f{i:03}.rpy"), "# niets\n");
        }
        w(
            &root,
            "game/options.rpy",
            "renpy.config.save_directory = \"Late\"\n",
        );
        assert_eq!(
            renpy_save_directory(&root),
            Some(RenpySaveDir::Named("Late".into()))
        );
    }

    #[test]
    fn name_matching_rules() {
        let keys = name_keys("Monster Girl Tavern", Some(Path::new("MGT.exe")));
        assert!(name_matches("MonsterGirlTavern-12345", &keys));
        assert!(name_matches("Monster Girl Tavern Remake", &keys));
        assert!(!name_matches("Other-1", &keys));
        assert!(name_matches("mgt", &keys));
    }
}
