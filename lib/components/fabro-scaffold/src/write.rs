//! Writing rendered files into a repository.

#![expect(
    clippy::disallowed_methods,
    clippy::disallowed_types,
    reason = "sync file writes for the CLI's `repo init`; not on a Tokio path"
)]

use std::path::Path;

use crate::ScaffoldError;
use crate::guard::{self, Entry};
use crate::render::RenderedFile;

/// What [`write_files`] did with each file.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WriteReport {
    pub created:     Vec<String>,
    pub overwritten: Vec<String>,
    /// Files that already existed and were left alone.
    pub skipped:     Vec<String>,
}

/// Write `files` under `root`. An existing file is kept unless `force` is
/// set. Each file is written beside its destination and renamed into place,
/// so an interrupted write never leaves a partial file.
///
/// A path with a symlink on any component below `root`, or one that leaves
/// `root`, is refused before anything is written, so a repository cannot
/// redirect the write elsewhere on the host.
pub fn write_files(
    root: &Path,
    files: &[RenderedFile],
    force: bool,
) -> Result<WriteReport, ScaffoldError> {
    let mut existing = Vec::with_capacity(files.len());
    for file in files {
        let entry =
            guard::lookup(root, Path::new(&file.path)).map_err(|source| ScaffoldError::Write {
                path: file.path.clone(),
                source,
            })?;
        match entry {
            Entry::Symlink(component) => {
                return Err(ScaffoldError::Symlink {
                    path:      file.path.clone(),
                    component: component.to_string_lossy().into_owned(),
                });
            }
            Entry::Missing => existing.push(false),
            Entry::Present(metadata) if metadata.is_file() => existing.push(true),
            Entry::Present(_) => {
                return Err(ScaffoldError::Write {
                    path:   file.path.clone(),
                    source: std::io::Error::new(
                        std::io::ErrorKind::AlreadyExists,
                        "something that is not a regular file is in the way",
                    ),
                });
            }
        }
    }

    let mut report = WriteReport::default();
    for (file, exists) in files.iter().zip(existing) {
        let path = root.join(&file.path);
        let error = |source| ScaffoldError::Write {
            path: file.path.clone(),
            source,
        };
        if exists && !force {
            report.skipped.push(file.path.clone());
            continue;
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(error)?;
        }
        let staged = stage(&path, file.contents.as_bytes()).map_err(error)?;
        std::fs::rename(&staged, &path).map_err(|source| {
            let _ = std::fs::remove_file(&staged);
            error(source)
        })?;
        if exists {
            report.overwritten.push(file.path.clone());
        } else {
            report.created.push(file.path.clone());
        }
    }
    Ok(report)
}

/// Write `contents` to a new file beside `path` and return where it is.
///
/// The staging file is opened with `create_new`, which fails on anything
/// already at that name, a symlink included, instead of writing through it.
fn stage(path: &Path, contents: &[u8]) -> std::io::Result<std::path::PathBuf> {
    use std::io::Write as _;

    let mut last = None;
    for attempt in 0..16_u32 {
        let mut staged = path.as_os_str().to_os_string();
        staged.push(format!(".tmp-{}-{attempt}", std::process::id()));
        let staged = std::path::PathBuf::from(staged);
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&staged)
        {
            Ok(mut file) => {
                if let Err(err) = file.write_all(contents) {
                    drop(file);
                    let _ = std::fs::remove_file(&staged);
                    return Err(err);
                }
                return Ok(staged);
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => last = Some(err),
            Err(err) => return Err(err),
        }
    }
    Err(last.unwrap_or_else(|| std::io::Error::other("no free staging file name")))
}

/// A file already at a rendered file's path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExistingFile {
    Missing,
    /// A regular file, with its text when it is UTF-8 and at most 1 MiB.
    File(Option<String>),
    /// Something that is not a regular file, or a path reached through a
    /// symlink: never read, and never written through.
    Refused,
}

/// What is at `root/relative`, without following a symlink on any
/// component.
#[must_use]
pub fn existing_file(root: &Path, relative: &str) -> ExistingFile {
    match guard::lookup(root, Path::new(relative)) {
        Ok(Entry::Missing) => ExistingFile::Missing,
        Ok(Entry::Present(metadata)) if metadata.is_file() => {
            ExistingFile::File(guard::read_text(root, Path::new(relative)))
        }
        Ok(Entry::Present(_) | Entry::Symlink(_)) | Err(_) => ExistingFile::Refused,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str, contents: &str) -> RenderedFile {
        RenderedFile {
            path:     path.to_string(),
            contents: contents.to_string(),
        }
    }

    #[test]
    fn existing_files_are_kept_unless_forced() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("AGENTS.md"), "mine").unwrap();
        let files = [
            file("AGENTS.md", "theirs"),
            file(".fabro/a/b.toml", "x = 1\n"),
        ];

        let report = write_files(dir.path(), &files, false).unwrap();
        assert_eq!(report.created, vec![".fabro/a/b.toml"]);
        assert_eq!(report.skipped, vec!["AGENTS.md"]);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("AGENTS.md")).unwrap(),
            "mine"
        );

        let report = write_files(dir.path(), &files, true).unwrap();
        assert_eq!(report.overwritten, vec!["AGENTS.md", ".fabro/a/b.toml"]);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("AGENTS.md")).unwrap(),
            "theirs"
        );
        let leftovers: Vec<_> = std::fs::read_dir(dir.path().join(".fabro/a"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(leftovers, vec!["b.toml"]);
    }

    #[test]
    fn a_path_leaving_the_root_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let error = write_files(dir.path(), &[file("../escape.txt", "x")], true).unwrap_err();
        assert!(matches!(error, ScaffoldError::Write { .. }), "{error:?}");
        assert!(!dir.path().parent().unwrap().join("escape.txt").exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_directory_is_never_written_through() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(outside.path(), dir.path().join(".fabro")).unwrap();
        let files = [
            file("AGENTS.md", "first"),
            file(".fabro/project.toml", "_version = 1\n"),
        ];
        let error = write_files(dir.path(), &files, true).unwrap_err();
        assert!(
            matches!(&error, ScaffoldError::Symlink { component, .. } if component == ".fabro"),
            "{error:?}"
        );
        // Nothing is written, not even the files before the refused one.
        assert!(!dir.path().join("AGENTS.md").exists());
        assert_eq!(std::fs::read_dir(outside.path()).unwrap().count(), 0);
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_at_the_staging_name_is_never_written_through() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let target = outside.path().join("target");
        std::fs::write(&target, "keep").unwrap();
        let staging = format!("AGENTS.md.tmp-{}-0", std::process::id());
        std::os::unix::fs::symlink(&target, dir.path().join(staging)).unwrap();
        write_files(dir.path(), &[file("AGENTS.md", "new")], false).unwrap();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "keep");
        assert_eq!(
            std::fs::read_to_string(dir.path().join("AGENTS.md")).unwrap(),
            "new"
        );
    }

    #[test]
    fn a_directory_in_the_way_of_a_file_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("AGENTS.md")).unwrap();
        let error = write_files(dir.path(), &[file("AGENTS.md", "x")], true).unwrap_err();
        assert!(matches!(error, ScaffoldError::Write { .. }), "{error:?}");
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_file_is_not_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let target = outside.path().join("target");
        std::fs::write(&target, "keep").unwrap();
        std::os::unix::fs::symlink(&target, dir.path().join("AGENTS.md")).unwrap();
        let error = write_files(dir.path(), &[file("AGENTS.md", "x")], true).unwrap_err();
        assert!(matches!(error, ScaffoldError::Symlink { .. }), "{error:?}");
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "keep");
    }

    #[cfg(unix)]
    #[test]
    fn an_existing_file_is_read_without_following_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("secret"), "host file").unwrap();
        std::fs::write(dir.path().join("AGENTS.md"), "guide").unwrap();
        std::os::unix::fs::symlink(outside.path().join("secret"), dir.path().join("link")).unwrap();
        std::os::unix::fs::symlink(outside.path(), dir.path().join(".fabro")).unwrap();
        assert_eq!(
            existing_file(dir.path(), "AGENTS.md"),
            ExistingFile::File(Some("guide".to_string()))
        );
        assert_eq!(existing_file(dir.path(), "link"), ExistingFile::Refused);
        assert_eq!(
            existing_file(dir.path(), ".fabro/secret"),
            ExistingFile::Refused
        );
        assert_eq!(existing_file(dir.path(), "missing"), ExistingFile::Missing);
        assert_eq!(
            existing_file(dir.path(), "../escape"),
            ExistingFile::Refused
        );
    }
}
