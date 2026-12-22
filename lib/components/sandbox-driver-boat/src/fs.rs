//! Files over SFTP: no size limit and no path restriction, unlike Boat's HTTP
//! file API (5 MiB, only under `/home/user` and `/tmp`).
//!
//! SFTP has no recursive create, delete or list; they are built here to the
//! driver's filesystem contract. Relative paths resolve against the sandbox's
//! working directory.

use std::collections::VecDeque;
use std::future::Future;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

use async_trait::async_trait;
use russh_sftp::client::SftpSession;
use russh_sftp::client::error::Error as SftpError;
use russh_sftp::protocol::{FileAttributes, FileType, OpenFlags, StatusCode};
use sandbox_driver::{
    DirEntry, Error, FileKind, FileMetadata, Filesystem, ResourceKind, Result, TransportError,
};
use tokio::fs as local_fs;
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio::sync::Mutex;

use crate::ssh::{ChannelLease, SshPool, ssh_error};

const SFTP_TIMEOUT_SECS: u64 = 120;

struct OpenSession {
    sftp:   Arc<SftpSession>,
    _lease: ChannelLease,
}

/// The filesystem facet of a Boat sandbox.
pub(crate) struct SftpFiles {
    ssh:         Arc<SshPool>,
    working_dir: String,
    session:     Mutex<Option<Arc<OpenSession>>>,
}

impl SftpFiles {
    pub(crate) fn new(ssh: Arc<SshPool>, working_dir: &str) -> Self {
        Self {
            ssh,
            working_dir: working_dir.to_owned(),
            session: Mutex::new(None),
        }
    }

    /// Drops the cached SFTP session, after the machine may have changed.
    pub(crate) async fn reset(&self) {
        *self.session.lock().await = None;
    }

    async fn session(&self) -> Result<Arc<OpenSession>> {
        let mut cached = self.session.lock().await;
        if let Some(session) = cached.as_ref() {
            return Ok(Arc::clone(session));
        }
        let leased = self.ssh.channel().await?;
        leased
            .channel
            .request_subsystem(true, "sftp")
            .await
            .map_err(|error| ssh_error("starting SFTP", error))?;
        let sftp = SftpSession::new(leased.channel.into_stream())
            .await
            .map_err(|error| sftp_transport("starting SFTP", &error))?;
        sftp.set_timeout(SFTP_TIMEOUT_SECS);
        let session = Arc::new(OpenSession {
            sftp:   Arc::new(sftp),
            _lease: leased.lease,
        });
        *cached = Some(Arc::clone(&session));
        Ok(session)
    }

    /// Runs `operation` on the SFTP session, reopening it once when the
    /// session itself failed (a dropped connection), never on a status error
    /// from the server.
    async fn with_sftp<T, F, Fut>(&self, operation: F) -> Result<T>
    where
        F: Fn(Arc<SftpSession>) -> Fut,
        Fut: Future<Output = std::result::Result<T, FsError>>,
    {
        let session = self.session().await?;
        match operation(Arc::clone(&session.sftp)).await {
            Err(FsError::Sftp(error)) if is_session_failure(&error) => {
                self.reset().await;
                let session = self.session().await?;
                operation(Arc::clone(&session.sftp))
                    .await
                    .map_err(FsError::into_error)
            }
            other => other.map_err(FsError::into_error),
        }
    }

    pub(crate) fn resolve(&self, path: &str) -> String {
        if path.starts_with('/') {
            path.to_owned()
        } else if path.is_empty() || path == "." {
            self.working_dir.clone()
        } else {
            format!(
                "{}/{}",
                self.working_dir.trim_end_matches('/'),
                path.trim_start_matches("./")
            )
        }
    }

    /// Writes a file only its owner can read, creating its directory.
    pub(crate) async fn write_private(&self, path: &str, content: &[u8]) -> Result<()> {
        let path = self.resolve(path);
        let content = content.to_vec();
        self.with_sftp(|sftp| {
            let path = path.clone();
            let content = content.clone();
            async move {
                create_parent(&sftp, &path).await?;
                let mut attributes = FileAttributes::empty();
                attributes.permissions = Some(0o600);
                let mut file = sftp
                    .open_with_flags_and_attributes(
                        path.as_str(),
                        OpenFlags::CREATE | OpenFlags::TRUNCATE | OpenFlags::WRITE,
                        attributes,
                    )
                    .await
                    .map_err(|error| FsError::at(&path, error))?;
                file.write_all(&content)
                    .await
                    .map_err(|error| FsError::io(&path, error))?;
                file.close()
                    .await
                    .map_err(|error| FsError::io(&path, error))?;
                let mut mode = FileAttributes::empty();
                mode.permissions = Some(0o600);
                sftp.set_metadata(path.as_str(), mode)
                    .await
                    .map_err(|error| FsError::at(&path, error))?;
                Ok(())
            }
        })
        .await
    }
}

/// An SFTP failure with the path it concerned.
enum FsError {
    Sftp(SftpError),
    At(String, SftpError),
    Io(String, std::io::Error),
}

impl FsError {
    fn at(path: &str, error: SftpError) -> Self {
        Self::At(path.to_owned(), error)
    }

    fn io(path: &str, error: std::io::Error) -> Self {
        Self::Io(path.to_owned(), error)
    }

    fn into_error(self) -> Error {
        match self {
            Self::Sftp(error) => sftp_transport("SFTP", &error),
            Self::At(path, SftpError::Status(status))
                if status.status_code == StatusCode::NoSuchFile =>
            {
                Error::NotFound {
                    resource: ResourceKind::File,
                    id:       path,
                }
            }
            Self::At(path, error) => sftp_transport(format!("SFTP on {path}"), &error),
            Self::Io(path, error) => Error::io(format!("SFTP on {path}"), error),
        }
    }
}

impl From<SftpError> for FsError {
    fn from(error: SftpError) -> Self {
        Self::Sftp(error)
    }
}

fn is_session_failure(error: &SftpError) -> bool {
    matches!(
        error,
        SftpError::IO(_) | SftpError::Timeout | SftpError::UnexpectedPacket
    )
}

fn sftp_transport(context: impl Into<String>, error: &SftpError) -> Error {
    Error::Transport(TransportError::new(format!("{}: {error}", context.into())))
}

fn is_not_found(error: &SftpError) -> bool {
    matches!(error, SftpError::Status(status) if status.status_code == StatusCode::NoSuchFile)
}

fn parent_of(path: &str) -> Option<&str> {
    let trimmed = path.trim_end_matches('/');
    let (parent, _) = trimmed.rsplit_once('/')?;
    Some(if parent.is_empty() { "/" } else { parent })
}

fn kind_of(attributes: &FileAttributes) -> FileKind {
    match attributes.file_type() {
        FileType::Dir => FileKind::Directory,
        FileType::File => FileKind::File,
        FileType::Symlink => FileKind::Symlink,
        FileType::Other => FileKind::Other,
    }
}

fn metadata_of(attributes: &FileAttributes) -> FileMetadata {
    let mut metadata = FileMetadata::new(kind_of(attributes), attributes.size.unwrap_or_default());
    metadata.mode = attributes.permissions.map(|mode| mode & 0o7777);
    metadata.modified_at = attributes
        .mtime
        .map(|secs| UNIX_EPOCH + Duration::from_secs(u64::from(secs)));
    metadata
}

/// `mkdir -p`: creates every missing directory of `path`.
async fn create_dir_all(sftp: &SftpSession, path: &str) -> std::result::Result<(), FsError> {
    let mut missing = Vec::new();
    let mut current = path.trim_end_matches('/').to_owned();
    loop {
        if current.is_empty() {
            break;
        }
        match sftp.metadata(current.as_str()).await {
            Ok(attributes) if attributes.is_dir() => break,
            Ok(_) => {
                return Err(FsError::At(
                    current.clone(),
                    SftpError::UnexpectedBehavior("a file is in the way of a directory".to_owned()),
                ));
            }
            Err(error) if is_not_found(&error) => {
                missing.push(current.clone());
                match parent_of(&current) {
                    Some(parent) if parent != current => current = parent.to_owned(),
                    _ => break,
                }
            }
            Err(error) => return Err(FsError::at(&current, error)),
        }
    }
    for directory in missing.into_iter().rev() {
        if let Err(error) = sftp.create_dir(directory.as_str()).await {
            // Another writer may have created it in the meantime.
            match sftp.metadata(directory.as_str()).await {
                Ok(attributes) if attributes.is_dir() => {}
                _ => return Err(FsError::at(&directory, error)),
            }
        }
    }
    Ok(())
}

async fn create_parent(sftp: &SftpSession, path: &str) -> std::result::Result<(), FsError> {
    match parent_of(path) {
        Some(parent) if parent != "/" => create_dir_all(sftp, parent).await,
        _ => Ok(()),
    }
}

/// `rm -rf` for a directory: children first.
async fn remove_tree(sftp: &SftpSession, root: &str) -> std::result::Result<(), FsError> {
    let mut directories = vec![root.to_owned()];
    let mut queue = VecDeque::from([root.to_owned()]);
    while let Some(directory) = queue.pop_front() {
        let entries = match sftp.read_dir(directory.as_str()).await {
            Ok(entries) => entries,
            Err(error) if is_not_found(&error) => continue,
            Err(error) => return Err(FsError::at(&directory, error)),
        };
        for entry in entries {
            let name = entry.file_name().clone();
            if name == "." || name == ".." {
                continue;
            }
            let child = format!("{}/{name}", directory.trim_end_matches('/'));
            if entry.file_type() == FileType::Dir {
                directories.push(child.clone());
                queue.push_back(child);
            } else if let Err(error) = sftp.remove_file(child.as_str()).await {
                if !is_not_found(&error) {
                    return Err(FsError::at(&child, error));
                }
            }
        }
    }
    for directory in directories.into_iter().rev() {
        if let Err(error) = sftp.remove_dir(directory.as_str()).await {
            if !is_not_found(&error) {
                return Err(FsError::at(&directory, error));
            }
        }
    }
    Ok(())
}

#[async_trait]
impl Filesystem for SftpFiles {
    async fn read(&self, path: &str) -> Result<Vec<u8>> {
        let path = self.resolve(path);
        self.with_sftp(|sftp| {
            let path = path.clone();
            async move {
                sftp.read(path.as_str())
                    .await
                    .map_err(|error| FsError::at(&path, error))
            }
        })
        .await
    }

    async fn read_range(&self, path: &str, offset: u64, length: Option<u64>) -> Result<Vec<u8>> {
        let path = self.resolve(path);
        self.with_sftp(|sftp| {
            let path = path.clone();
            async move {
                let mut file = sftp
                    .open(path.as_str())
                    .await
                    .map_err(|error| FsError::at(&path, error))?;
                let size = file
                    .metadata()
                    .await
                    .map_err(|error| FsError::at(&path, error))?
                    .size
                    .unwrap_or_default();
                if offset >= size {
                    return Ok(Vec::new());
                }
                file.seek(std::io::SeekFrom::Start(offset))
                    .await
                    .map_err(|error| FsError::io(&path, error))?;
                let mut content = Vec::new();
                match length {
                    Some(length) => {
                        (&mut file)
                            .take(length)
                            .read_to_end(&mut content)
                            .await
                            .map_err(|error| FsError::io(&path, error))?;
                    }
                    None => {
                        file.read_to_end(&mut content)
                            .await
                            .map_err(|error| FsError::io(&path, error))?;
                    }
                }
                Ok(content)
            }
        })
        .await
    }

    async fn write(&self, path: &str, content: &[u8]) -> Result<()> {
        let path = self.resolve(path);
        let content = content.to_vec();
        self.with_sftp(|sftp| {
            let path = path.clone();
            let content = content.clone();
            async move {
                create_parent(&sftp, &path).await?;
                let mut file = sftp
                    .create(path.as_str())
                    .await
                    .map_err(|error| FsError::at(&path, error))?;
                file.write_all(&content)
                    .await
                    .map_err(|error| FsError::io(&path, error))?;
                file.close()
                    .await
                    .map_err(|error| FsError::io(&path, error))?;
                Ok(())
            }
        })
        .await
    }

    async fn write_append(&self, path: &str, content: &[u8]) -> Result<()> {
        let path = self.resolve(path);
        let content = content.to_vec();
        self.with_sftp(|sftp| {
            let path = path.clone();
            let content = content.clone();
            async move {
                create_parent(&sftp, &path).await?;
                // SFTP's APPEND flag is advisory on some servers; seek to the
                // end explicitly.
                let mut file = sftp
                    .open_with_flags(
                        path.as_str(),
                        OpenFlags::CREATE | OpenFlags::APPEND | OpenFlags::WRITE,
                    )
                    .await
                    .map_err(|error| FsError::at(&path, error))?;
                file.seek(std::io::SeekFrom::End(0))
                    .await
                    .map_err(|error| FsError::io(&path, error))?;
                file.write_all(&content)
                    .await
                    .map_err(|error| FsError::io(&path, error))?;
                file.close()
                    .await
                    .map_err(|error| FsError::io(&path, error))?;
                Ok(())
            }
        })
        .await
    }

    async fn delete(&self, path: &str, recursive: bool) -> Result<()> {
        let path = self.resolve(path);
        self.with_sftp(|sftp| {
            let path = path.clone();
            async move {
                let attributes = match sftp.symlink_metadata(path.as_str()).await {
                    Ok(attributes) => attributes,
                    Err(error) if is_not_found(&error) => return Ok(()),
                    Err(error) => return Err(FsError::at(&path, error)),
                };
                let result = if attributes.is_dir() {
                    if recursive {
                        return remove_tree(&sftp, &path).await;
                    }
                    sftp.remove_dir(path.as_str()).await
                } else {
                    sftp.remove_file(path.as_str()).await
                };
                match result {
                    Ok(()) => Ok(()),
                    Err(error) if is_not_found(&error) => Ok(()),
                    Err(error) => Err(FsError::at(&path, error)),
                }
            }
        })
        .await
    }

    async fn exists(&self, path: &str) -> Result<bool> {
        let path = self.resolve(path);
        self.with_sftp(|sftp| {
            let path = path.clone();
            async move {
                match sftp.metadata(path.as_str()).await {
                    Ok(_) => Ok(true),
                    Err(error) if is_not_found(&error) => Ok(false),
                    Err(error) => Err(FsError::at(&path, error)),
                }
            }
        })
        .await
    }

    async fn metadata(&self, path: &str) -> Result<FileMetadata> {
        let path = self.resolve(path);
        self.with_sftp(|sftp| {
            let path = path.clone();
            async move {
                sftp.metadata(path.as_str())
                    .await
                    .map(|attributes| metadata_of(&attributes))
                    .map_err(|error| FsError::at(&path, error))
            }
        })
        .await
    }

    async fn list_dir(&self, path: &str, depth: usize) -> Result<Vec<DirEntry>> {
        let root = self.resolve(path);
        self.with_sftp(|sftp| {
            let root = root.clone();
            async move {
                let mut entries = Vec::new();
                let mut queue = VecDeque::from([(String::new(), 1usize)]);
                while let Some((relative, level)) = queue.pop_front() {
                    let directory = if relative.is_empty() {
                        root.clone()
                    } else {
                        format!("{}/{relative}", root.trim_end_matches('/'))
                    };
                    let listing = sftp
                        .read_dir(directory.as_str())
                        .await
                        .map_err(|error| FsError::at(&directory, error))?;
                    for entry in listing {
                        let name = entry.file_name().clone();
                        if name == "." || name == ".." {
                            continue;
                        }
                        let child = if relative.is_empty() {
                            name
                        } else {
                            format!("{relative}/{name}")
                        };
                        let attributes = entry.metadata();
                        let kind = kind_of(&attributes);
                        let mut dir_entry = DirEntry::new(child.clone(), kind);
                        if kind == FileKind::File {
                            dir_entry.size = attributes.size;
                        }
                        entries.push(dir_entry);
                        if kind == FileKind::Directory && level < depth {
                            queue.push_back((child, level + 1));
                        }
                    }
                }
                entries.sort_by(|a, b| a.path.cmp(&b.path));
                Ok(entries)
            }
        })
        .await
    }

    async fn create_dir(&self, path: &str) -> Result<()> {
        let path = self.resolve(path);
        self.with_sftp(|sftp| {
            let path = path.clone();
            async move { create_dir_all(&sftp, &path).await }
        })
        .await
    }

    async fn rename(&self, from: &str, to: &str) -> Result<()> {
        let from = self.resolve(from);
        let to = self.resolve(to);
        self.with_sftp(|sftp| {
            let from = from.clone();
            let to = to.clone();
            async move {
                // Plain SFTP rename refuses an existing target; OpenSSH's
                // posix-rename replaces it, as `mv` does.
                match sftp.posix_rename(from.as_str(), to.as_str()).await {
                    Ok(true) => return Ok(()),
                    Ok(false) => {}
                    Err(error) => return Err(FsError::at(&from, error)),
                }
                sftp.rename(from.as_str(), to.as_str())
                    .await
                    .map_err(|error| FsError::at(&from, error))
            }
        })
        .await
    }

    async fn set_permissions(&self, path: &str, mode: u32) -> Result<()> {
        let path = self.resolve(path);
        self.with_sftp(|sftp| {
            let path = path.clone();
            async move {
                let mut attributes = FileAttributes::empty();
                attributes.permissions = Some(mode & 0o7777);
                sftp.set_metadata(path.as_str(), attributes)
                    .await
                    .map_err(|error| FsError::at(&path, error))
            }
        })
        .await
    }

    async fn upload(&self, local: &Path, remote: &str) -> Result<()> {
        let content = local_fs::read(local)
            .await
            .map_err(|error| Error::io(format!("reading {}", local.display()), error))?;
        self.write(remote, &content).await
    }

    async fn download(&self, remote: &str, local: &Path) -> Result<()> {
        let content = self.read(remote).await?;
        if let Some(parent) = local.parent() {
            local_fs::create_dir_all(parent).await.map_err(|error| {
                Error::io(format!("creating parent of {}", local.display()), error)
            })?;
        }
        local_fs::write(local, content)
            .await
            .map_err(|error| Error::io(format!("writing {}", local.display()), error))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parents_walk_up_to_the_root() {
        assert_eq!(parent_of("/a/b/c"), Some("/a/b"));
        assert_eq!(parent_of("/a"), Some("/"));
        assert_eq!(parent_of("/a/b/"), Some("/a"));
        assert_eq!(parent_of("relative"), None);
    }
}
