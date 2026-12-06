//! Save-folder resolvers per engine. Read-only: never write in game or save folders.

pub mod changed;
pub mod known;
pub mod registry;
pub mod resolve;

use crate::fsops::extended;
use std::fs;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};

const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;

/// Path exists and is a reparse point (junction/symlink).
pub(crate) fn is_reparse(p: &Path) -> bool {
    fs::symlink_metadata(extended(p))
        .map(|m| {
            m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 || m.file_type().is_symlink()
        })
        .unwrap_or(false)
}

/// Real folder: exists, is a folder and not a reparse point.
pub(crate) fn is_real_dir(p: &Path) -> bool {
    match fs::symlink_metadata(extended(p)) {
        Ok(m) => {
            m.is_dir()
                && m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0
                && !m.file_type().is_symlink()
        }
        Err(_) => false,
    }
}

/// Real subfolders (no reparse points), sorted by name.
pub(crate) fn real_subdirs(p: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = match fs::read_dir(extended(p)) {
        Ok(rd) => rd
            .flatten()
            .map(|e| p.join(e.file_name()))
            .filter(|c| is_real_dir(c))
            .collect(),
        Err(_) => Vec::new(),
    };
    out.sort();
    out
}
