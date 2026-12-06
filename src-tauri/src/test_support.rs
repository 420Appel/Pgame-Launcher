use std::fs;
use std::path::Path;

/// Creates empty files (and intermediate folders) under `root`. Paths use `/`; a path ending in `/`
/// creates only a folder.
pub fn make_tree(root: &Path, files: &[&str]) {
    fs::create_dir_all(root).expect("create root");
    for rel in files {
        let is_dir = rel.ends_with('/');
        let mut p = root.to_path_buf();
        for part in rel.split('/').filter(|s| !s.is_empty()) {
            p.push(part);
        }
        if is_dir {
            fs::create_dir_all(&p).expect("create dir");
        } else {
            if let Some(parent) = p.parent() {
                fs::create_dir_all(parent).expect("create parent");
            }
            fs::write(&p, b"").expect("create file");
        }
    }
}
