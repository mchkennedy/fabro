//! File access below a repository root that never follows a symlink.
//!
//! Detection reads, and init writes, files in a repository the caller may not
//! control: a server-side checkout of someone else's code, for example. A
//! symlink on any component of a path could point the read or the write
//! anywhere on the host, so every component below the root is checked with
//! `symlink_metadata` and a symlink is treated as a refusal.

#![expect(
    clippy::disallowed_methods,
    clippy::disallowed_types,
    reason = "sync metadata reads for scaffold detection and writes; callers run them off the async runtime"
)]

use std::fs::Metadata;
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};

/// The largest manifest detection reads. A larger file is treated as absent.
pub(crate) const MAX_MANIFEST_BYTES: u64 = 1024 * 1024;

/// What is at a path below a root.
#[derive(Debug)]
pub(crate) enum Entry {
    Missing,
    /// A component of the path, relative to the root, is a symlink.
    Symlink(PathBuf),
    Present(Metadata),
}

/// Look up `root/relative` without following a symlink on any component of
/// `relative`. `root` itself is trusted: it is the caller's directory and may
/// sit behind a symlink such as macOS's `/var`.
pub(crate) fn lookup(root: &Path, relative: &Path) -> io::Result<Entry> {
    let mut current = root.to_path_buf();
    let mut walked = PathBuf::new();
    let mut last = None;
    for component in relative.components() {
        match component {
            Component::CurDir => continue,
            Component::Normal(name) => {
                current.push(name);
                walked.push(name);
            }
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("{} leaves the repository", relative.display()),
                ));
            }
        }
        match std::fs::symlink_metadata(&current) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                return Ok(Entry::Symlink(walked));
            }
            Ok(metadata) => last = Some(metadata),
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Entry::Missing),
            Err(err) => return Err(err),
        }
    }
    match last {
        Some(metadata) => Ok(Entry::Present(metadata)),
        None => std::fs::symlink_metadata(root).map(Entry::Present),
    }
}

/// True when `root/relative` is a regular file reached through no symlink.
pub(crate) fn is_file(root: &Path, relative: &Path) -> bool {
    matches!(lookup(root, relative), Ok(Entry::Present(metadata)) if metadata.is_file())
}

/// True when `root/relative` is a directory reached through no symlink.
pub(crate) fn is_dir(root: &Path, relative: &Path) -> bool {
    matches!(lookup(root, relative), Ok(Entry::Present(metadata)) if metadata.is_dir())
}

/// The text of `root/relative`, or `None` when it is missing, reached
/// through a symlink, larger than [`MAX_MANIFEST_BYTES`], or not UTF-8.
pub(crate) fn read_text(root: &Path, relative: &Path) -> Option<String> {
    let Ok(Entry::Present(metadata)) = lookup(root, relative) else {
        return None;
    };
    if !metadata.is_file() || metadata.len() > MAX_MANIFEST_BYTES {
        return None;
    }
    let file = std::fs::File::open(root.join(relative)).ok()?;
    // The file may have grown since the metadata was read.
    let mut bytes = Vec::new();
    file.take(MAX_MANIFEST_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_MANIFEST_BYTES {
        return None;
    }
    String::from_utf8(bytes).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_leaving_the_root_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        assert!(lookup(dir.path(), Path::new("../etc/passwd")).is_err());
        assert!(lookup(dir.path(), Path::new("/etc/passwd")).is_err());
    }

    #[test]
    fn an_oversized_file_is_not_read() {
        let dir = tempfile::tempdir().unwrap();
        let big = vec![b'a'; usize::try_from(MAX_MANIFEST_BYTES).unwrap() + 1];
        std::fs::write(dir.path().join("package.json"), big).unwrap();
        std::fs::write(dir.path().join("small.json"), "{}").unwrap();
        assert_eq!(read_text(dir.path(), Path::new("package.json")), None);
        assert_eq!(
            read_text(dir.path(), Path::new("small.json")).as_deref(),
            Some("{}")
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_on_any_component_is_reported() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("secret"), "x").unwrap();
        std::os::unix::fs::symlink(outside.path(), dir.path().join("linked")).unwrap();
        assert!(matches!(
            lookup(dir.path(), Path::new("linked/secret")).unwrap(),
            Entry::Symlink(path) if path == Path::new("linked")
        ));
        assert!(!is_file(dir.path(), Path::new("linked/secret")));
        assert_eq!(read_text(dir.path(), Path::new("linked/secret")), None);
    }
}
