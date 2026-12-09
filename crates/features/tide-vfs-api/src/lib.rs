//! tide-vfs-api: Tide-owned virtual-filesystem contract.
//!
//! Paths are [`std::path::Path`] values; provider implementations (such as
//! `tide-vfs-std` on top of [`std::fs`]) stay behind this contract. No
//! provider-specific types appear in this crate.
//!
//! Coordinate note: paths here are filesystem paths, not source byte
//! offsets, grapheme positions, or terminal cells.

#![forbid(unsafe_code)]

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};

/// Error returned by [`VirtualFileSystem`] operations.
///
/// This is a Tide-owned type: implementations map their provider errors
/// onto these variants instead of leaking provider error types.
#[derive(Debug, thiserror::Error)]
pub enum VfsError {
    /// The path does not exist.
    #[error("not found: {}", path.display())]
    NotFound {
        /// Path that was not found.
        path: PathBuf,
    },
    /// A file was expected but the path is a directory.
    #[error("not a file: {}", path.display())]
    NotAFile {
        /// Path that was expected to be a file.
        path: PathBuf,
    },
    /// A directory was expected but the path is not one.
    #[error("not a directory: {}", path.display())]
    NotADirectory {
        /// Path that was expected to be a directory.
        path: PathBuf,
    },
    /// File contents were not valid UTF-8 (see `read_to_string`).
    #[error("invalid UTF-8 in {}: {source}", path.display())]
    InvalidUtf8 {
        /// Path whose contents were not UTF-8.
        path: PathBuf,
        /// Underlying conversion error.
        #[source]
        source: std::string::FromUtf8Error,
    },
    /// Any other I/O failure.
    #[error("I/O error for {}: {source}", path.display())]
    Io {
        /// Path the operation was attempted on.
        path: PathBuf,
        /// Underlying I/O error.
        #[source]
        source: io::Error,
    },
}

impl VfsError {
    /// Maps an [`io::Error`] for `path` onto a `VfsError`.
    ///
    /// `ErrorKind::NotFound` becomes [`VfsError::NotFound`]; everything
    /// else becomes [`VfsError::Io`].
    #[must_use]
    pub fn from_io(path: impl Into<PathBuf>, source: io::Error) -> Self {
        let path = path.into();
        if source.kind() == io::ErrorKind::NotFound {
            Self::NotFound { path }
        } else {
            Self::Io { path, source }
        }
    }

    /// Returns the path associated with this error.
    #[must_use]
    pub fn path(&self) -> &Path {
        match self {
            Self::NotFound { path } | Self::NotAFile { path } | Self::NotADirectory { path } => {
                path
            }
            Self::InvalidUtf8 { path, .. } | Self::Io { path, .. } => path,
        }
    }
}

/// Kind of a filesystem node, as reported by [`VirtualFileSystem::metadata`]
/// and [`VirtualFileSystem::list_dir`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FileKind {
    /// A regular file.
    File,
    /// A directory.
    Directory,
    /// A symbolic link (the link itself; not the target).
    Symlink,
    /// Anything else (socket, FIFO, device, ...).
    Other,
}

/// Metadata for a single path, without file contents.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Metadata {
    /// Path the metadata describes.
    pub path: PathBuf,
    /// Kind of node at `path`.
    pub kind: FileKind,
    /// Length in bytes (`0` for directories on most platforms; the
    /// underlying metadata length is reported as-is).
    pub len: u64,
}

impl Metadata {
    /// Whether this path is a directory.
    #[must_use]
    pub fn is_dir(&self) -> bool {
        self.kind == FileKind::Directory
    }

    /// Whether this path is a regular file.
    #[must_use]
    pub fn is_file(&self) -> bool {
        self.kind == FileKind::File
    }

    /// Whether this path is a symbolic link.
    #[must_use]
    pub fn is_symlink(&self) -> bool {
        self.kind == FileKind::Symlink
    }
}

/// One entry of a directory listing, as returned by
/// [`VirtualFileSystem::list_dir`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirEntry {
    /// Full path of the entry.
    pub path: PathBuf,
    /// Final component of `path` (the file name).
    pub name: OsString,
    /// Kind of node at `path` (not following symlinks).
    pub kind: FileKind,
}

impl DirEntry {
    /// Whether this entry is a directory.
    #[must_use]
    pub fn is_dir(&self) -> bool {
        self.kind == FileKind::Directory
    }

    /// Whether this entry is a regular file.
    #[must_use]
    pub fn is_file(&self) -> bool {
        self.kind == FileKind::File
    }
}

/// The Tide virtual-filesystem contract.
///
/// Implementations must not leak provider types through this API: all
/// failures are reported as [`VfsError`].
pub trait VirtualFileSystem {
    /// Reads the whole contents of the file at `path`.
    ///
    /// # Errors
    /// Returns [`VfsError::NotFound`] if `path` does not exist and
    /// [`VfsError::NotAFile`] if `path` is a directory.
    fn read_file(&self, path: &Path) -> Result<Vec<u8>, VfsError>;

    /// Reads the whole contents of `path` as a UTF-8 `String`.
    ///
    /// Default implementation: [`read_file`](Self::read_file) plus UTF-8
    /// validation ([`VfsError::InvalidUtf8`] on failure).
    ///
    /// # Errors
    /// As [`read_file`](Self::read_file), plus [`VfsError::InvalidUtf8`].
    fn read_to_string(&self, path: &Path) -> Result<String, VfsError> {
        let bytes = self.read_file(path)?;
        String::from_utf8(bytes).map_err(|source| VfsError::InvalidUtf8 {
            path: path.to_path_buf(),
            source,
        })
    }

    /// Lists the direct entries of the directory at `path` (non-recursive).
    ///
    /// Order is implementation-defined unless an implementation documents
    /// otherwise.
    ///
    /// # Errors
    /// Returns [`VfsError::NotFound`] if `path` does not exist and
    /// [`VfsError::NotADirectory`] if `path` is not a directory.
    fn list_dir(&self, path: &Path) -> Result<Vec<DirEntry>, VfsError>;

    /// Returns metadata for `path` without following a final symlink.
    ///
    /// # Errors
    /// Returns [`VfsError::NotFound`] if `path` does not exist.
    fn metadata(&self, path: &Path) -> Result<Metadata, VfsError>;

    /// Whether `path` exists (a dangling symlink counts as existing,
    /// matching `metadata` succeeding).
    fn exists(&self, path: &Path) -> bool {
        self.metadata(path).is_ok()
    }
}
