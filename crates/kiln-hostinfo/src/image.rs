//! Disk images: whether a file is qcow2 and which image lies below it (its
//! backing file), read from the image header. Plans name every layer, so
//! QEMU never opens an image by a path it found in a header.

use std::fs;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// Backing chains longer than this are refused.
pub const MAX_LAYERS: usize = 16;

/// One image file as found on the host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct DiskImage {
    /// As the configuration (or the image above) names it.
    pub path: String,
    /// The header says qcow2.
    pub qcow2: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backing: Option<Backing>,
    /// Why it could not be read; `missing` when there is no such file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<ImageProblem>,
}

/// The image below a qcow2 image.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Backing {
    /// As written in the header.
    pub name: String,
    /// The file it names, absolute; `None` when it is not a plain path
    /// (`json:…`, a URL).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// `qcow2` or `raw` when the header names the format.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "kind", content = "detail", rename_all = "snake_case")]
pub enum ImageProblem {
    Missing,
    Unreadable(String),
    /// The header is qcow2 but not one Kiln can follow.
    BadHeader(String),
}

impl std::fmt::Display for ImageProblem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ImageProblem::Missing => f.write_str("文件不存在"),
            ImageProblem::Unreadable(e) => write!(f, "读不了：{e}"),
            ImageProblem::BadHeader(e) => write!(f, "文件头不对：{e}"),
        }
    }
}

/// Reads `path` (absolute, as seen on the host) under `root`.
pub fn read_image(root: &Path, path: &str) -> DiskImage {
    let mut image = DiskImage {
        path: path.to_string(),
        qcow2: false,
        backing: None,
        problem: None,
    };
    match header(&under(root, path)) {
        Ok(Header::Other) => {}
        Ok(Header::Qcow2(backing)) => {
            image.qcow2 = true;
            image.backing = backing.map(|(name, format)| Backing {
                path: resolve(path, &name),
                name,
                format,
            });
        }
        Err(p) => image.problem = Some(p),
    }
    image
}

/// Every image `paths` are made of: each path and the layers below it,
/// once each, at most [`MAX_LAYERS`] deep.
pub fn probe_images<'a>(root: &Path, paths: impl IntoIterator<Item = &'a str>) -> Vec<DiskImage> {
    let mut out: Vec<DiskImage> = Vec::new();
    for top in paths {
        let mut next = Some(top.to_string());
        let mut depth = 0;
        while let Some(path) = next.take() {
            if out.iter().any(|i| i.path == path) || depth > MAX_LAYERS {
                break;
            }
            depth += 1;
            let image = read_image(root, &path);
            next = image.backing.as_ref().and_then(|b| b.path.clone());
            out.push(image);
        }
    }
    out
}

fn under(root: &Path, path: &str) -> PathBuf {
    root.join(path.trim_start_matches('/'))
}

/// A backing file name relative to the image that names it.
fn resolve(image: &str, name: &str) -> Option<String> {
    if name.starts_with("json:") || name.contains("://") {
        return None;
    }
    let p = Path::new(name);
    Some(if p.is_absolute() {
        name.to_string()
    } else {
        Path::new(image)
            .parent()
            .unwrap_or(Path::new("/"))
            .join(p)
            .display()
            .to_string()
    })
}

enum Header {
    Other,
    /// Backing file name and format, when there is one.
    Qcow2(Option<(String, Option<String>)>),
}

fn header(path: &Path) -> Result<Header, ImageProblem> {
    let f = fs::File::open(path).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => ImageProblem::Missing,
        _ => ImageProblem::Unreadable(e.to_string()),
    })?;
    let bad = |m: &str| ImageProblem::BadHeader(m.to_string());
    let io = |e: std::io::Error| ImageProblem::Unreadable(e.to_string());
    let mut h = [0u8; 104];
    let n = f.read_at(&mut h, 0).map_err(io)?;
    if n < 72 || &h[..4] != b"QFI\xfb" {
        return Ok(Header::Other);
    }
    let be32 = |b: &[u8]| u32::from_be_bytes(b[..4].try_into().expect("4 bytes"));
    let be64 = |b: &[u8]| u64::from_be_bytes(b[..8].try_into().expect("8 bytes"));
    let version = be32(&h[4..]);
    let (offset, size) = (be64(&h[8..]), be32(&h[16..]) as usize);
    if offset == 0 || size == 0 {
        return Ok(Header::Qcow2(None));
    }
    if size > 1023 {
        return Err(bad("底层盘名字太长"));
    }
    let mut name = vec![0u8; size];
    f.read_exact_at(&mut name, offset).map_err(io)?;
    let name = String::from_utf8(name).map_err(|_| bad("底层盘名字不是 UTF-8"))?;
    // Header extensions follow the header; 0xE2792ACA names the format.
    let mut pos = if version >= 3 && n >= 104 {
        u64::from(be32(&h[100..]))
    } else {
        72
    };
    let mut format = None;
    for _ in 0..64 {
        let mut e = [0u8; 8];
        if f.read_exact_at(&mut e, pos).is_err() {
            break;
        }
        let (kind, len) = (be32(&e), u64::from(be32(&e[4..])));
        if kind == 0 || len > 65536 {
            break;
        }
        if kind == 0xE279_2ACA {
            let mut v = vec![0u8; len as usize];
            f.read_exact_at(&mut v, pos + 8).map_err(io)?;
            format = String::from_utf8(v).ok();
        }
        pos += 8 + len.div_ceil(8) * 8;
    }
    Ok(Header::Qcow2(Some((name, format))))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A minimal qcow2 v3 header naming `backing` with `format`.
    fn qcow2(path: &Path, backing: Option<(&str, &str)>) {
        let mut h = vec![0u8; 512];
        h[..4].copy_from_slice(b"QFI\xfb");
        h[4..8].copy_from_slice(&3u32.to_be_bytes());
        h[100..104].copy_from_slice(&104u32.to_be_bytes());
        if let Some((name, format)) = backing {
            // Format extension at 104, then the end marker, then the name.
            h[104..108].copy_from_slice(&0xE279_2ACAu32.to_be_bytes());
            h[108..112].copy_from_slice(&(format.len() as u32).to_be_bytes());
            h[112..112 + format.len()].copy_from_slice(format.as_bytes());
            let at = 300usize;
            h[8..16].copy_from_slice(&(at as u64).to_be_bytes());
            h[16..20].copy_from_slice(&(name.len() as u32).to_be_bytes());
            h[at..at + name.len()].copy_from_slice(name.as_bytes());
        }
        fs::write(path, h).unwrap();
    }

    #[test]
    fn follows_a_chain_relative_to_each_image() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("v/base")).unwrap();
        qcow2(&root.join("v/top.qcow2"), Some(("base/mid.qcow2", "qcow2")));
        qcow2(&root.join("v/base/mid.qcow2"), Some(("/v/raw.img", "raw")));
        fs::write(root.join("v/raw.img"), b"raw").unwrap();
        let all = probe_images(root, ["/v/top.qcow2", "/v/missing.qcow2"]);
        let paths: Vec<_> = all.iter().map(|i| i.path.as_str()).collect();
        assert_eq!(
            paths,
            [
                "/v/top.qcow2",
                "/v/base/mid.qcow2",
                "/v/raw.img",
                "/v/missing.qcow2"
            ]
        );
        let mid = all[0].backing.as_ref().unwrap();
        assert_eq!(mid.path.as_deref(), Some("/v/base/mid.qcow2"));
        assert_eq!(mid.format.as_deref(), Some("qcow2"));
        assert!(!all[2].qcow2 && all[2].backing.is_none());
        assert_eq!(all[3].problem, Some(ImageProblem::Missing));
    }

    #[test]
    fn json_backing_names_no_file() {
        let dir = tempfile::tempdir().unwrap();
        qcow2(&dir.path().join("a.qcow2"), Some(("json:{}", "raw")));
        let a = read_image(dir.path(), "/a.qcow2");
        assert_eq!(a.backing.unwrap().path, None);
    }
}
