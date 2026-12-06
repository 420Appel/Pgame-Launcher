//! Known user folders and (de)coding of paths with tokens.

use crate::fsops::is_within;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnownDirs {
    pub appdata: PathBuf,
    pub local_appdata: PathBuf,
    pub local_low: PathBuf,
    pub documents: PathBuf,
    pub saved_games: PathBuf,
    pub home: PathBuf,
}

impl KnownDirs {
    /// `None` if the home folder is missing.
    pub fn from_system() -> Option<KnownDirs> {
        let home = dirs::home_dir()?;
        Some(KnownDirs {
            appdata: dirs::data_dir().unwrap_or_else(|| home.join("AppData").join("Roaming")),
            local_appdata: dirs::data_local_dir()
                .unwrap_or_else(|| home.join("AppData").join("Local")),
            local_low: home.join("AppData").join("LocalLow"),
            documents: dirs::document_dir().unwrap_or_else(|| home.join("Documents")),
            saved_games: home.join("Saved Games"),
            home,
        })
    }

    /// For tests: everything under `root`.
    pub fn under(root: &Path) -> KnownDirs {
        KnownDirs {
            appdata: root.join("Roaming"),
            local_appdata: root.join("Local"),
            local_low: root.join("LocalLow"),
            documents: root.join("Documents"),
            saved_games: root.join("Saved Games"),
            home: root.to_path_buf(),
        }
    }

    fn tokens<'a>(&'a self, version_root: Option<&'a Path>) -> Vec<(&'static str, &'a Path)> {
        let mut v: Vec<(&'static str, &Path)> = Vec::new();
        if let Some(r) = version_root {
            v.push(("{versie}", r));
        }
        v.push(("%LOCALLOW%", &self.local_low));
        v.push(("%LOCALAPPDATA%", &self.local_appdata));
        v.push(("%APPDATA%", &self.appdata));
        v.push(("%SAVEDGAMES%", &self.saved_games));
        v.push(("%DOCUMENTS%", &self.documents));
        v.push(("%USERPROFILE%", &self.home));
        v
    }
}

/// Longest matching prefix wins; otherwise the absolute path.
pub fn encode_dir(p: &Path, version_root: Option<&Path>, k: &KnownDirs) -> String {
    let mut best: Option<(&str, usize)> = None;
    for (tok, base) in k.tokens(version_root) {
        if is_within(p, base) {
            let n = base.components().count();
            if best.is_none_or(|(_, bn)| n > bn) {
                best = Some((tok, n));
            }
        }
    }
    match best {
        Some((tok, n)) => {
            let rest: Vec<String> = p
                .components()
                .skip(n)
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect();
            if rest.is_empty() {
                tok.to_string()
            } else {
                format!("{tok}\\{}", rest.join("\\"))
            }
        }
        None => p.to_string_lossy().into_owned(),
    }
}

/// Reverse; `None` for an unknown token, a `..` segment or a relative path without token.
pub fn decode_dir(s: &str, version_root: &Path, k: &KnownDirs) -> Option<PathBuf> {
    if s.split(['\\', '/']).any(|seg| seg == "..") {
        return None;
    }
    let tok_end = if let Some(inner) = s.strip_prefix('%') {
        inner.find('%').map(|i| i + 2)?
    } else if s.starts_with('{') {
        s.find('}').map(|i| i + 1)?
    } else {
        let p = Path::new(s);
        return p.is_absolute().then(|| p.to_path_buf());
    };
    let (tok, rest) = s.split_at(tok_end);
    if !(rest.is_empty() || rest.starts_with('\\') || rest.starts_with('/')) {
        return None;
    }
    let mut out: PathBuf = match tok.to_uppercase().as_str() {
        "{VERSIE}" => version_root.to_path_buf(),
        "%LOCALLOW%" => k.local_low.clone(),
        "%LOCALAPPDATA%" => k.local_appdata.clone(),
        "%APPDATA%" => k.appdata.clone(),
        "%SAVEDGAMES%" => k.saved_games.clone(),
        "%DOCUMENTS%" => k.documents.clone(),
        "%USERPROFILE%" => k.home.clone(),
        _ => return None,
    };
    for seg in rest.split(['\\', '/']).filter(|x| !x.is_empty()) {
        if seg.contains(':') {
            return None;
        }
        out.push(seg);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn encode_decode_round_trip() {
        let t = tempdir().unwrap();
        let k = KnownDirs::under(t.path());
        let vr = t.path().join("lib").join("Game").join("1.0");
        let cases = [
            (
                k.appdata.join("RenPy").join("HDUN-1792808682"),
                "%APPDATA%\\RenPy\\HDUN-1792808682".to_string(),
            ),
            (
                k.local_low
                    .join("Sand Traveler")
                    .join("Elven Watcher Demo v0.2"),
                "%LOCALLOW%\\Sand Traveler\\Elven Watcher Demo v0.2".to_string(),
            ),
            (
                vr.join("package.nw").join("save"),
                "{versie}\\package.nw\\save".to_string(),
            ),
            (PathBuf::from("E:\\Saves\\x"), "E:\\Saves\\x".to_string()),
        ];
        for (p, expect) in cases {
            let e = encode_dir(&p, Some(&vr), &k);
            assert_eq!(e, expect);
            assert_eq!(decode_dir(&e, &vr, &k).unwrap(), p);
        }
        // case does not matter; LocalLow beats the home folder
        let up = PathBuf::from(k.appdata.to_string_lossy().to_uppercase()).join("x");
        assert_eq!(encode_dir(&up, None, &k), "%APPDATA%\\x");
        assert_eq!(
            encode_dir(&k.local_low.join("a"), None, &k),
            "%LOCALLOW%\\a"
        );
        assert_eq!(
            encode_dir(&k.home.join("zzz"), None, &k),
            "%USERPROFILE%\\zzz"
        );
    }

    #[test]
    fn decode_rejects_bad() {
        let t = tempdir().unwrap();
        let k = KnownDirs::under(t.path());
        assert_eq!(decode_dir("%APPDATA%\\..\\x", t.path(), &k), None);
        assert_eq!(decode_dir("%ONBEKEND%\\x", t.path(), &k), None);
        assert_eq!(decode_dir("relatief\\pad", t.path(), &k), None);
        assert_eq!(decode_dir("%APPDATA%x", t.path(), &k), None);
        assert_eq!(decode_dir("%APPDATA%\\C:\\Windows", t.path(), &k), None);
    }
}
