//! Listing host directories for the path fields of the web UI (disk
//! images, ISOs). Any directory may be listed: whoever may call kilnd can
//! already point a VM's disk at any path (decided 2026-12-19). Nothing is
//! read beyond names, kinds and sizes.

use std::fs;
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::path::{Path, PathBuf};

use kiln_api::{DirEntry, DirListing, EntryKind};

/// More entries than this are left out (`truncated`).
pub const MAX_ENTRIES: usize = 5000;

#[derive(Debug, thiserror::Error)]
pub enum BrowseError {
    #[error("要写绝对路径：{0}")]
    NotAbsolute(String),
    #[error("{0} 不存在")]
    NotFound(String),
    #[error("{0} 不是目录")]
    NotDir(String),
    #[error("读不了 {0}：{1}")]
    Unreadable(String, std::io::Error),
}

/// Lists `path`. `sys` is the root `/sys` is read under, for block device
/// sizes (`/` outside tests).
pub fn list(path: &str, sys: &Path) -> Result<DirListing, BrowseError> {
    if !path.starts_with('/') {
        return Err(BrowseError::NotAbsolute(path.into()));
    }
    let dir = fs::canonicalize(path).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => BrowseError::NotFound(path.into()),
        _ => BrowseError::Unreadable(path.into(), e),
    })?;
    if !dir.is_dir() {
        return Err(BrowseError::NotDir(dir.display().to_string()));
    }
    let shown = dir.display().to_string();
    let read = fs::read_dir(&dir).map_err(|e| BrowseError::Unreadable(shown.clone(), e))?;
    let mut entries = Vec::new();
    let mut truncated = false;
    for e in read.flatten() {
        if entries.len() == MAX_ENTRIES {
            truncated = true;
            break;
        }
        let Ok(name) = e.file_name().into_string() else {
            continue; // not UTF-8: no path field could hold it
        };
        entries.push(entry(&dir.join(&name), name, sys));
    }
    entries.sort_by(|a, b| {
        (a.kind != EntryKind::Dir)
            .cmp(&(b.kind != EntryKind::Dir))
            .then_with(|| a.name.cmp(&b.name))
    });
    Ok(DirListing {
        parent: dir.parent().map(|p| p.display().to_string()),
        path: shown,
        entries,
        truncated,
    })
}

fn entry(path: &Path, name: String, sys: &Path) -> DirEntry {
    let link = fs::symlink_metadata(path)
        .ok()
        .filter(|m| m.file_type().is_symlink())
        .and_then(|_| fs::read_link(path).ok())
        .map(|t| t.display().to_string());
    let (kind, size) = match fs::metadata(path) {
        Err(_) if link.is_some() => (EntryKind::Broken, None),
        Err(_) => (EntryKind::Other, None),
        Ok(m) if m.is_dir() => (EntryKind::Dir, None),
        Ok(m) if m.is_file() => (EntryKind::File, Some(m.len())),
        Ok(m) if m.file_type().is_block_device() => (EntryKind::Block, block_size(sys, m.rdev())),
        Ok(_) => (EntryKind::Other, None),
    };
    DirEntry {
        name,
        kind,
        size,
        link,
    }
}

/// A block device's capacity from `/sys/dev/block/<major>:<minor>/size`
/// (in 512-byte sectors).
fn block_size(sys: &Path, rdev: u64) -> Option<u64> {
    let p: PathBuf = sys.join(format!(
        "sys/dev/block/{}:{}/size",
        nix::sys::stat::major(rdev),
        nix::sys::stat::minor(rdev)
    ));
    fs::read_to_string(p)
        .ok()?
        .trim()
        .parse::<u64>()
        .ok()
        .map(|s| s * 512)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn lists_dirs_first_and_resolves_links() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path();
        fs::create_dir(root.join("isos")).unwrap();
        fs::write(root.join("b.qcow2"), vec![0u8; 1234]).unwrap();
        fs::write(root.join("a.iso"), b"x").unwrap();
        symlink("b.qcow2", root.join("link.qcow2")).unwrap();
        symlink("nowhere", root.join("dead")).unwrap();
        symlink(root.join("isos"), root.join("to-isos")).unwrap();

        let l = list(&format!("{}/isos/..", root.display()), Path::new("/")).unwrap();
        assert_eq!(
            l.path,
            fs::canonicalize(root).unwrap().display().to_string()
        );
        assert!(!l.truncated);
        let got: Vec<_> = l
            .entries
            .iter()
            .map(|e| (e.name.as_str(), e.kind, e.size))
            .collect();
        assert_eq!(
            got,
            [
                ("isos", EntryKind::Dir, None),
                ("to-isos", EntryKind::Dir, None),
                ("a.iso", EntryKind::File, Some(1)),
                ("b.qcow2", EntryKind::File, Some(1234)),
                ("dead", EntryKind::Broken, None),
                ("link.qcow2", EntryKind::File, Some(1234)),
            ]
        );
        assert_eq!(l.entries[5].link.as_deref(), Some("b.qcow2"));
        assert!(l.entries[2].link.is_none());

        let top = list("/", Path::new("/")).unwrap();
        assert_eq!(top.parent, None);
    }

    #[test]
    fn refuses_what_is_not_a_directory() {
        let t = tempfile::tempdir().unwrap();
        fs::write(t.path().join("f"), b"").unwrap();
        let p = |s: &str| format!("{}/{s}", t.path().display());
        assert!(matches!(
            list("relative/dir", Path::new("/")),
            Err(BrowseError::NotAbsolute(_))
        ));
        assert!(matches!(
            list(&p("missing"), Path::new("/")),
            Err(BrowseError::NotFound(_))
        ));
        assert!(matches!(
            list(&p("f"), Path::new("/")),
            Err(BrowseError::NotDir(_))
        ));
    }
}
