//! Writing rendered files into a repository.

#![expect(
    clippy::disallowed_methods,
    reason = "sync file writes for the CLI's `repo init`; not on a Tokio path"
)]

use std::path::Path;

use crate::ScaffoldError;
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
pub fn write_files(
    root: &Path,
    files: &[RenderedFile],
    force: bool,
) -> Result<WriteReport, ScaffoldError> {
    let mut report = WriteReport::default();
    for file in files {
        let path = root.join(&file.path);
        let error = |source| ScaffoldError::Write {
            path: file.path.clone(),
            source,
        };
        let exists = path.exists();
        if exists && !force {
            report.skipped.push(file.path.clone());
            continue;
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(error)?;
        }
        let mut staged = path.clone().into_os_string();
        staged.push(format!(".tmp-{}", std::process::id()));
        std::fs::write(&staged, &file.contents).map_err(error)?;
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
}
