//! Cache files of the metadata scraper that live under a game folder name
//! (`.launcher\cache\scrape\candidates\<folder>.json`, `<folder>.f95.json` and the key in
//! `enriched.json`). After a game folder is renamed they follow it to the new name, so that the
//! candidate list and the "already enriched" marker are not lost. Only own cache files
//! under `.launcher\cache\scrape\`; never overwrite, never delete.

use super::worker::{F95_VARIANT, candidates_path, enriched_path, read_enriched};
use crate::fsops::{extended, safe_rename, write_atomic};
use std::path::Path;

/// Moves the scraper cache of game folder `from` to the name `to`. Best effort: a cache is
/// replaceable, so errors are only counted. Returns the number of moved/adjusted items.
pub fn rename_folder_cache(root: &Path, from: &str, to: &str) -> usize {
    let mut n = 0;
    for variant in [None, Some(F95_VARIANT)] {
        let (Some(src), Some(dst)) = (
            candidates_path(root, from, variant),
            candidates_path(root, to, variant),
        ) else {
            continue;
        };
        if std::fs::symlink_metadata(extended(&src)).is_ok()
            && std::fs::symlink_metadata(extended(&dst)).is_err()
            && safe_rename(&src, &dst).is_ok()
        {
            n += 1;
        }
    }
    n += rename_in_queue_file(root, from, to);
    let mut map = read_enriched(root);
    let has_to = map.keys().any(|k| k.eq_ignore_ascii_case(to));
    let key = map.keys().find(|k| k.eq_ignore_ascii_case(from)).cloned();
    if let Some(key) = key
        && !has_to
        && let Some(v) = map.remove(&key)
    {
        map.insert(to.to_string(), v);
        if let Ok(json) = serde_json::to_string(&map)
            && write_atomic(&enriched_path(root), &json).is_ok()
        {
            n += 1;
        }
    }
    n
}

/// Adjusts the folder name in `queue.json` (`jobs`, `f95Only`, `enrichOnly`), so that after a
/// restart the queue still finds the renamed game. Unreadable file: left alone.
fn rename_in_queue_file(root: &Path, from: &str, to: &str) -> usize {
    let path = super::worker::cache_dir(root).join("queue.json");
    let Ok(text) = std::fs::read_to_string(extended(&path)) else {
        return 0;
    };
    let Ok(mut v) = serde_json::from_str::<serde_json::Value>(&text) else {
        return 0;
    };
    let mut changed = false;
    for key in ["jobs", "f95Only", "enrichOnly"] {
        if let Some(arr) = v.get_mut(key).and_then(|a| a.as_array_mut()) {
            for item in arr.iter_mut() {
                if item.as_str().is_some_and(|s| s.eq_ignore_ascii_case(from)) {
                    *item = serde_json::Value::String(to.to_string());
                    changed = true;
                }
            }
        }
    }
    if changed
        && let Ok(json) = serde_json::to_string_pretty(&v)
        && write_atomic(&path, &json).is_ok()
    {
        return 1;
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn candidates_and_enriched_follow_the_folder() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path();
        let dir = candidates_path(root, "Old", None)
            .unwrap()
            .parent()
            .unwrap()
            .to_path_buf();
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("Old.json"), "{}").unwrap();
        fs::write(dir.join("Old.f95.json"), "{}").unwrap();
        fs::write(dir.join("Other.json"), "{}").unwrap();
        let enriched = enriched_path(root);
        fs::write(&enriched, r#"{"Old":5,"Other":7}"#).unwrap();
        assert_eq!(rename_folder_cache(root, "Old", "New"), 3);
        assert!(!dir.join("Old.json").exists());
        assert!(dir.join("New.json").is_file());
        assert!(dir.join("New.f95.json").is_file());
        assert!(dir.join("Other.json").is_file());
        let map = read_enriched(root);
        assert_eq!(map.get("New"), Some(&5));
        assert_eq!(map.get("Other"), Some(&7));
        assert!(!map.contains_key("Old"));
        // Back (undo) and never over an existing file.
        fs::write(dir.join("Old.json"), "x").unwrap();
        assert_eq!(rename_folder_cache(root, "New", "Old"), 2);
        assert_eq!(fs::read_to_string(dir.join("Old.json")).unwrap(), "x");
        assert!(dir.join("New.json").is_file());
    }
}
