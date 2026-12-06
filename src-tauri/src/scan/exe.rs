use crate::model::{Engine, LaunchPick, LaunchTarget};
use crate::naming::title_key;
use std::fs;
use std::path::{Path, PathBuf};

const HELPER_NAMES: &[&str] = &[
    "notification_helper.exe",
    "python.exe",
    "pythonw.exe",
    "zsync.exe",
    "zsyncmake.exe",
    "uninstaller.exe",
    "opensavefolder.exe",
    "resetconfig.exe",
    "uninst.exe",
    "エンジン設定.exe",
    "nwjc.exe",
    "dxwebsetup.exe",
    "dxsetup.exe",
    "oalinst.exe",
    "physxsetup.exe",
];

/// Recognizes helper exes (crash handlers, uninstallers, runtimes) that are never the launch exe.
pub fn is_helper_exe(file_name: &str) -> bool {
    let lower = file_name.to_lowercase();
    HELPER_NAMES.contains(&lower.as_str())
        || lower.contains("crashhandler")
        || lower.contains("crashpad")
        || lower.starts_with("unins")
        || lower.starts_with("config")
        || lower.starts_with("vc_redist")
        || lower.starts_with("vcredist")
        || lower.starts_with("dotnetfx")
}

fn collect_exes(dir: &Path, depth: u32, out: &mut Vec<(PathBuf, u32)>) {
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = rd.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let p = e.path();
        if p.is_dir() {
            if depth < 2 {
                collect_exes(&p, depth + 1, out);
            }
        } else if p
            .extension()
            .is_some_and(|x| x.to_string_lossy().eq_ignore_ascii_case("exe"))
        {
            let name = e.file_name().to_string_lossy().into_owned();
            if !is_helper_exe(&name) {
                out.push((p, depth));
            }
        }
    }
}

fn sibling_exists(dir: &Path, name: &str, want_dir: bool) -> bool {
    let want = name.to_lowercase();
    fs::read_dir(dir).is_ok_and(|rd| {
        rd.flatten().any(|e| {
            e.file_name().to_string_lossy().to_lowercase() == want && e.path().is_dir() == want_dir
        })
    })
}

fn score(path: &Path, depth: u32, root: &Path, engine: Engine) -> i32 {
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let stem_key = title_key(&stem);
    let mut s = 0;

    let dir_name = root
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let first_word = dir_name.split_whitespace().next().unwrap_or("");
    let matches_name = |k: &str| !k.is_empty() && !stem_key.is_empty() && stem_key.starts_with(k);
    if matches_name(&title_key(&dir_name)) || matches_name(&title_key(first_word)) {
        s += 50;
    }

    let parent = path.parent().unwrap_or(root);
    let main_exe = match engine {
        Engine::RpgMakerVxAce | Engine::RpgMakerMv | Engine::RpgMakerMz | Engine::WolfRpg => {
            stem.eq_ignore_ascii_case("game")
        }
        Engine::Godot => sibling_exists(parent, &format!("{stem}.pck"), false),
        Engine::Unity => sibling_exists(parent, &format!("{stem}_Data"), true),
        _ => false,
    };
    if main_exe {
        s += 40;
    }

    if depth == 0 {
        s += 20;
    }
    s - 30 * depth as i32
}

/// Picks the launch exe (or index.html) of a game. When in doubt: no target.
pub fn pick_launch_target(root: &Path, engine: Engine) -> LaunchPick {
    let mut found = Vec::new();
    collect_exes(root, 0, &mut found);
    let mut scored: Vec<(i32, PathBuf)> = found
        .into_iter()
        .map(|(p, d)| (score(&p, d, root, engine), p))
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));

    if engine == Engine::Html {
        let index = root.join("index.html");
        if index.is_file() {
            return LaunchPick {
                target: Some(LaunchTarget::Html(index)),
                candidates: scored.into_iter().map(|(_, p)| p).collect(),
                confident: true,
            };
        }
    }

    let confident = match scored.as_slice() {
        [] => false,
        [_] => true,
        [a, b, ..] => a.0 - b.0 >= 30,
    };
    let target = if confident {
        Some(LaunchTarget::Exe(scored[0].1.clone()))
    } else {
        None
    };
    LaunchPick {
        target,
        candidates: scored.into_iter().map(|(_, p)| p).collect(),
        confident,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::make_tree;

    fn pick(files: &[&str], engine: Engine) -> (LaunchPick, PathBuf) {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("Something");
        make_tree(&root, files);
        (pick_launch_target(&root, engine), root)
    }

    fn exe_of(p: &LaunchPick) -> String {
        match &p.target {
            Some(LaunchTarget::Exe(x)) => x.file_name().unwrap().to_string_lossy().into_owned(),
            other => panic!("geen exe: {other:?}"),
        }
    }

    #[test]
    fn helpers() {
        for n in [
            "UnityCrashHandler64.exe",
            "UnityCrashHandler32.exe",
            "notification_helper.exe",
            "python.exe",
            "pythonw.exe",
            "zsync.exe",
            "zsyncmake.exe",
            "unins000.exe",
            "Uninstaller.exe",
            "OpenSaveFolder.exe",
            "エンジン設定.exe",
            "dxwebsetup.exe",
            "vc_redist.x64.exe",
            "crashpad_handler.exe",
            "nwjc.exe",
        ] {
            assert!(is_helper_exe(n), "{n}");
        }
        assert!(!is_helper_exe("Game.exe"));
        assert!(!is_helper_exe("HDUN.exe"));
    }

    #[test]
    fn unity() {
        let (p, _) = pick(
            &[
                "Red Hood Dark Desire.exe",
                "UnityCrashHandler64.exe",
                "Red Hood Dark Desire_Data/",
                "UnityPlayer.dll",
            ],
            Engine::Unity,
        );
        assert_eq!(exe_of(&p), "Red Hood Dark Desire.exe");
        assert!(p.confident);
    }

    #[test]
    fn renpy() {
        let (p, _) = pick(
            &[
                "Gladiator Who Fucks.exe",
                "renpy/",
                "game/",
                "lib/py3-windows-x86_64/python.exe",
                "lib/py3-windows-x86_64/pythonw.exe",
                "lib/py3-windows-x86_64/zsync.exe",
            ],
            Engine::RenPy,
        );
        assert_eq!(exe_of(&p), "Gladiator Who Fucks.exe");
        assert!(p.confident);
        assert_eq!(p.candidates.len(), 1);
    }

    #[test]
    fn japanese() {
        let (p, _) = pick(&["エンジン設定.exe", "コトネイロ.exe"], Engine::Unknown);
        assert_eq!(exe_of(&p), "コトネイロ.exe");
        assert!(p.confident);
    }

    #[test]
    fn utilities_excluded() {
        let (p, _) = pick(
            &["Daiteikoku.exe", "OpenSaveFolder.exe", "Uninstaller.exe"],
            Engine::Unknown,
        );
        assert_eq!(exe_of(&p), "Daiteikoku.exe");
        assert!(p.confident);
    }

    #[test]
    fn godot() {
        let (p, _) = pick(&["FarmDystopia.exe", "FarmDystopia.pck"], Engine::Godot);
        assert_eq!(exe_of(&p), "FarmDystopia.exe");
        assert!(p.confident);
    }

    #[test]
    fn rpgmaker_mv() {
        let (p, _) = pick(
            &["Game.exe", "notification_helper.exe", "www/js/rpg_core.js"],
            Engine::RpgMakerMv,
        );
        assert_eq!(exe_of(&p), "Game.exe");
        assert!(p.confident);
    }

    #[test]
    fn html() {
        let (p, root) = pick(&["index.html", "assets/js/"], Engine::Html);
        assert_eq!(p.target, Some(LaunchTarget::Html(root.join("index.html"))));
        assert!(p.confident);
    }

    #[test]
    fn only_helper_gives_nothing() {
        let (p, _) = pick(&["UnityCrashHandler64.exe"], Engine::Unity);
        assert_eq!(p.target, None);
        assert!(!p.confident);
        assert!(p.candidates.is_empty());
    }

    #[test]
    fn ambiguous_is_not_guessed() {
        let (p, _) = pick(&["Alpha.exe", "Beta.exe"], Engine::Unknown);
        assert_eq!(p.target, None);
        assert!(!p.confident);
        assert_eq!(p.candidates.len(), 2);
    }

    #[test]
    fn extra_helpers() {
        for n in [
            "DXSETUP.exe",
            "dxsetup.exe",
            "oalinst.exe",
            "dotnetfx35.exe",
            "vcredist_x86.exe",
            "physxsetup.exe",
        ] {
            assert!(is_helper_exe(n), "{n}");
        }
    }

    #[test]
    fn heartful_maman_helpers_are_never_the_target() {
        for n in [
            "ResetConfig.exe",
            "OpenSaveFolder.exe",
            "Uninstaller.exe",
            "uninst.exe",
            "Uninstall.exe",
            "config.exe",
            "ConfigTool.exe",
        ] {
            assert!(is_helper_exe(n), "{n}");
        }
        assert!(!is_helper_exe("Maman.exe"));
        let (p, root) = pick(
            &[
                "Maman.exe",
                "ResetConfig.exe",
                "OpenSaveFolder.exe",
                "Uninstaller.exe",
            ],
            Engine::AliceSoft,
        );
        assert_eq!(exe_of(&p), "Maman.exe");
        let _ = root;
    }
}
