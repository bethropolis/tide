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
    /// The implementation does not support this operation (for
    /// example a read-only or in-memory filesystem asked to write).
    /// Distinct from [`VfsError::Io`] so callers can tell "this
    /// provider cannot do that" from a genuine I/O failure — the
    /// taxonomy leaves room here instead of faking an I/O error kind.
    #[error("unsupported operation {operation} for {}", path.display())]
    Unsupported {
        /// Path the operation was attempted on.
        path: PathBuf,
        /// Name of the unsupported operation (for example
        /// `"write_file"`).
        operation: &'static str,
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
    /// `ErrorKind::NotFound` becomes [`VfsError::NotFound`],
    /// `ErrorKind::IsADirectory` becomes [`VfsError::NotAFile`], and
    /// `ErrorKind::NotADirectory` becomes [`VfsError::NotADirectory`];
    /// everything else becomes [`VfsError::Io`].
    #[must_use]
    pub fn from_io(path: impl Into<PathBuf>, source: io::Error) -> Self {
        let path = path.into();
        match source.kind() {
            io::ErrorKind::NotFound => Self::NotFound { path },
            io::ErrorKind::IsADirectory => Self::NotAFile { path },
            io::ErrorKind::NotADirectory => Self::NotADirectory { path },
            _ => Self::Io { path, source },
        }
    }

    /// Returns the path associated with this error.
    #[must_use]
    pub fn path(&self) -> &Path {
        match self {
            Self::NotFound { path }
            | Self::NotAFile { path }
            | Self::NotADirectory { path }
            | Self::Unsupported { path, .. } => path,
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

impl FileKind {
    /// Whether this kind is a directory.
    #[must_use]
    pub fn is_dir(self) -> bool {
        self == Self::Directory
    }

    /// Whether this kind is a regular file.
    #[must_use]
    pub fn is_file(self) -> bool {
        self == Self::File
    }

    /// Whether this kind is a symbolic link.
    #[must_use]
    pub fn is_symlink(self) -> bool {
        self == Self::Symlink
    }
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
        self.kind.is_dir()
    }

    /// Whether this path is a regular file.
    #[must_use]
    pub fn is_file(&self) -> bool {
        self.kind.is_file()
    }

    /// Whether this path is a symbolic link.
    #[must_use]
    pub fn is_symlink(&self) -> bool {
        self.kind.is_symlink()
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
        self.kind.is_dir()
    }

    /// Whether this entry is a regular file.
    #[must_use]
    pub fn is_file(&self) -> bool {
        self.kind.is_file()
    }

    /// Whether this entry is a symbolic link.
    #[must_use]
    pub fn is_symlink(&self) -> bool {
        self.kind.is_symlink()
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

    /// Writes `contents` to the file at `path`, creating it if needed
    /// and truncating it if it already exists. Parent directories are
    /// not created.
    ///
    /// The default implementation reports
    /// [`VfsError::Unsupported`] (existing implementors keep
    /// compiling); filesystem implementations override it.
    ///
    /// # Errors
    /// Returns [`VfsError::NotFound`] if the parent directory does not
    /// exist and [`VfsError::NotAFile`] if `path` is a directory.
    fn write_file(&self, path: &Path, contents: &[u8]) -> Result<(), VfsError> {
        let _ = contents;
        Err(VfsError::Unsupported {
            path: path.to_path_buf(),
            operation: "write_file",
        })
    }

    /// Writes `contents` to `path` as UTF-8 text.
    ///
    /// Default implementation: [`write_file`](Self::write_file) with
    /// the string's bytes.
    ///
    /// # Errors
    /// As [`write_file`](Self::write_file).
    fn write_to_string(&self, path: &Path, contents: &str) -> Result<(), VfsError> {
        self.write_file(path, contents.as_bytes())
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::sync::Mutex;

    /// Minimal in-memory filesystem exercising the default methods.
    #[derive(Debug, Default)]
    struct MemFs {
        files: Mutex<BTreeMap<PathBuf, Vec<u8>>>,
    }

    impl VirtualFileSystem for MemFs {
        fn read_file(&self, path: &Path) -> Result<Vec<u8>, VfsError> {
            self.files
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .get(path)
                .cloned()
                .ok_or_else(|| VfsError::NotFound {
                    path: path.to_path_buf(),
                })
        }

        fn list_dir(&self, _path: &Path) -> Result<Vec<DirEntry>, VfsError> {
            Ok(Vec::new())
        }

        fn metadata(&self, path: &Path) -> Result<Metadata, VfsError> {
            if self
                .files
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .contains_key(path)
            {
                Ok(Metadata {
                    path: path.to_path_buf(),
                    kind: FileKind::File,
                    len: 0,
                })
            } else {
                Err(VfsError::NotFound {
                    path: path.to_path_buf(),
                })
            }
        }
        // Intentionally no write_file override: default must be exercised.
    }

    #[test]
    fn from_io_maps_kinds() {
        let p = PathBuf::from("/x");
        let e = VfsError::from_io(&p, io::Error::new(io::ErrorKind::NotFound, "x"));
        assert!(matches!(e, VfsError::NotFound { .. }));
        let e = VfsError::from_io(&p, io::Error::new(io::ErrorKind::IsADirectory, "x"));
        assert!(matches!(e, VfsError::NotAFile { .. }), "{e:?}");
        let e = VfsError::from_io(&p, io::Error::new(io::ErrorKind::NotADirectory, "x"));
        assert!(matches!(e, VfsError::NotADirectory { .. }), "{e:?}");
        let e = VfsError::from_io(&p, io::Error::new(io::ErrorKind::PermissionDenied, "x"));
        assert!(matches!(e, VfsError::Io { .. }), "{e:?}");
        assert_eq!(e.path(), p.as_path());
    }

    #[test]
    fn default_read_to_string_validates_utf8() {
        let fs = MemFs::default();
        fs.files
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(PathBuf::from("/bad"), vec![0xff]);
        let err = fs
            .read_to_string(Path::new("/bad"))
            .expect_err("invalid utf8 must fail");
        assert!(matches!(err, VfsError::InvalidUtf8 { .. }), "{err:?}");
        assert_eq!(err.path(), Path::new("/bad"));
    }

    #[test]
    fn default_write_file_is_unsupported_not_panic() {
        let fs = MemFs::default();
        let err = fs
            .write_file(Path::new("/a"), b"hi")
            .expect_err("default write must fail");
        assert!(matches!(err, VfsError::Unsupported { .. }), "{err:?}");
        assert_eq!(err.path(), Path::new("/a"));
        let err = fs
            .write_to_string(Path::new("/a"), "hi")
            .expect_err("default write_to_string must fail");
        assert!(matches!(err, VfsError::Unsupported { .. }), "{err:?}");
    }

    #[test]
    fn entry_and_metadata_helpers() {
        let e = DirEntry {
            path: PathBuf::from("/a/link"),
            name: "link".into(),
            kind: FileKind::Symlink,
        };
        assert!(e.is_symlink());
        assert!(!e.is_file() && !e.is_dir());
        let m = Metadata {
            path: PathBuf::from("/a"),
            kind: FileKind::Directory,
            len: 0,
        };
        assert!(m.is_dir() && !m.is_file() && !m.is_symlink());
    }

    #[test]
    fn kind_helpers_cover_every_variant() {
        for (kind, is_file, is_dir, is_symlink) in [
            (FileKind::File, true, false, false),
            (FileKind::Directory, false, true, false),
            (FileKind::Symlink, false, false, true),
            (FileKind::Other, false, false, false),
        ] {
            let entry = DirEntry {
                path: PathBuf::from("/a/x"),
                name: "x".into(),
                kind,
            };
            assert_eq!(entry.is_file(), is_file, "{kind:?}");
            assert_eq!(entry.is_dir(), is_dir, "{kind:?}");
            assert_eq!(entry.is_symlink(), is_symlink, "{kind:?}");

            let meta = Metadata {
                path: PathBuf::from("/a/x"),
                kind,
                len: 7,
            };
            assert_eq!(meta.is_file(), is_file, "{kind:?}");
            assert_eq!(meta.is_dir(), is_dir, "{kind:?}");
            assert_eq!(meta.is_symlink(), is_symlink, "{kind:?}");
            assert_eq!(meta.len, 7);
        }
    }

    #[test]
    fn error_path_covers_io_and_invalid_utf8_variants() {
        let io_err = VfsError::Io {
            path: PathBuf::from("/a/io"),
            source: io::Error::new(io::ErrorKind::PermissionDenied, "nope"),
        };
        assert_eq!(io_err.path(), Path::new("/a/io"));
        assert!(io_err.to_string().contains("nope"), "{io_err}");

        let source = String::from_utf8(vec![0xff]).expect_err("invalid utf8");
        let utf8_err = VfsError::InvalidUtf8 {
            path: PathBuf::from("/a/bad"),
            source,
        };
        assert_eq!(utf8_err.path(), Path::new("/a/bad"));
        assert!(utf8_err.to_string().contains("/a/bad"), "{utf8_err}");

        // from_io also accepts an owned PathBuf path.
        let owned = VfsError::from_io(
            PathBuf::from("/a/owned"),
            io::Error::new(io::ErrorKind::NotFound, "gone"),
        );
        assert_eq!(owned.path(), Path::new("/a/owned"));
        assert!(matches!(owned, VfsError::NotFound { .. }));
    }
}
