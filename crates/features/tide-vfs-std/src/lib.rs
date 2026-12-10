//! tide-vfs-std: [`std::fs`]-backed [`VirtualFileSystem`].
//!
//! Provider (`std::fs`) types and errors stay inside this crate; callers
//! only see the [`tide_vfs_api`] contract.

#![forbid(unsafe_code)]

use std::fs;
use std::path::Path;

use tide_vfs_api::{DirEntry, FileKind, Metadata, VfsError, VirtualFileSystem};

/// A [`VirtualFileSystem`] backed by the local filesystem via [`std::fs`].
#[derive(Debug, Default, Clone, Copy)]
pub struct StdFileSystem;

impl StdFileSystem {
    /// Creates a new `StdFileSystem`.
    #[must_use]
    pub fn new() -> Self {
        Self
    }
}

fn kind_of(file_type: std::fs::FileType) -> FileKind {
    if file_type.is_dir() {
        FileKind::Directory
    } else if file_type.is_file() {
        FileKind::File
    } else if file_type.is_symlink() {
        FileKind::Symlink
    } else {
        FileKind::Other
    }
}

impl VirtualFileSystem for StdFileSystem {
    fn read_file(&self, path: &Path) -> Result<Vec<u8>, VfsError> {
        // Follow symlinks for the directory check so a symlink to a file
        // is readable, while a directory is reported as NotAFile.
        let metadata = fs::metadata(path).map_err(|e| VfsError::from_io(path, e))?;
        if metadata.is_dir() {
            return Err(VfsError::NotAFile {
                path: path.to_path_buf(),
            });
        }
        fs::read(path).map_err(|e| VfsError::from_io(path, e))
    }

    fn write_file(&self, path: &Path, contents: &[u8]) -> Result<(), VfsError> {
        // `fs::write` creates/truncates; a missing parent yields
        // NotFound and a directory path yields IsADirectory, both mapped
        // by `VfsError::from_io`.
        fs::write(path, contents).map_err(|e| VfsError::from_io(path, e))
    }

    fn list_dir(&self, path: &Path) -> Result<Vec<DirEntry>, VfsError> {
        let metadata = fs::metadata(path).map_err(|e| VfsError::from_io(path, e))?;
        if !metadata.is_dir() {
            return Err(VfsError::NotADirectory {
                path: path.to_path_buf(),
            });
        }
        let read_dir = fs::read_dir(path).map_err(|e| VfsError::from_io(path, e))?;
        let mut entries = Vec::new();
        for entry in read_dir {
            let entry = entry.map_err(|e| VfsError::from_io(path, e))?;
            let file_type = entry
                .file_type()
                .map_err(|e| VfsError::from_io(entry.path(), e))?;
            entries.push(DirEntry {
                name: entry.file_name(),
                path: entry.path(),
                kind: kind_of(file_type),
            });
        }
        // Deterministic order for this implementation (callers must not
        // rely on it; see the trait docs).
        entries.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(entries)
    }

    fn metadata(&self, path: &Path) -> Result<Metadata, VfsError> {
        // symlink_metadata: report the link itself, not its target.
        let metadata = fs::symlink_metadata(path).map_err(|e| VfsError::from_io(path, e))?;
        Ok(Metadata {
            path: path.to_path_buf(),
            kind: kind_of(metadata.file_type()),
            len: metadata.len(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    /// Unique temp directory, removed on drop.
    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let path = std::env::temp_dir().join(format!(
                "tide-vfs-std-test-{label}-{}-{nanos}-{n}",
                std::process::id()
            ));
            fs::create_dir_all(&path).expect("create temp dir");
            Self { path }
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    #[test]
    fn missing_file_is_not_found() {
        let fs = StdFileSystem::new();
        let dir = TempDir::new("missing");
        let missing = dir.path.join("does-not-exist.txt");

        let err = fs.read_file(&missing).expect_err("missing read must fail");
        assert!(matches!(err, VfsError::NotFound { .. }), "got {err:?}");
        assert_eq!(err.path(), missing.as_path());
        assert!(!fs.exists(&missing));

        let err = fs
            .metadata(&missing)
            .expect_err("missing metadata must fail");
        assert!(matches!(err, VfsError::NotFound { .. }), "got {err:?}");
    }

    #[test]
    fn read_list_and_metadata() {
        let fs = StdFileSystem::new();
        let dir = TempDir::new("basic");
        fs::create_dir(dir.path.join("sub")).expect("mkdir");
        fs::write(dir.path.join("a.txt"), b"hello").expect("write a");
        fs::write(dir.path.join("sub").join("b.txt"), b"world").expect("write b");

        assert_eq!(
            fs.read_file(&dir.path.join("a.txt")).expect("read a"),
            b"hello"
        );
        assert_eq!(
            fs.read_to_string(&dir.path.join("a.txt"))
                .expect("read a str"),
            "hello"
        );

        let meta = fs.metadata(&dir.path.join("a.txt")).expect("meta a");
        assert!(meta.is_file());
        assert_eq!(meta.len, 5);
        let meta = fs.metadata(&dir.path.join("sub")).expect("meta sub");
        assert!(meta.is_dir());
        assert!(fs.exists(&dir.path.join("sub")));

        let mut entries = fs.list_dir(&dir.path).expect("list");
        entries.sort_by(|x, y| x.name.cmp(&y.name));
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].name, "a.txt");
        assert!(entries[0].is_file());
        assert_eq!(entries[1].name, "sub");
        assert!(entries[1].is_dir());
    }

    #[test]
    fn type_mismatch_errors() {
        let fs = StdFileSystem::new();
        let dir = TempDir::new("mismatch");
        fs::create_dir(dir.path.join("sub")).expect("mkdir");
        fs::write(dir.path.join("a.txt"), b"x").expect("write");

        let err = fs
            .read_file(&dir.path.join("sub"))
            .expect_err("reading a dir must fail");
        assert!(matches!(err, VfsError::NotAFile { .. }), "got {err:?}");

        let err = fs
            .list_dir(&dir.path.join("a.txt"))
            .expect_err("listing a file must fail");
        assert!(matches!(err, VfsError::NotADirectory { .. }), "got {err:?}");
    }

    #[test]
    fn write_creates_truncates_and_round_trips() {
        let fs = StdFileSystem::new();
        let dir = TempDir::new("write");
        let path = dir.path.join("out.txt");

        fs.write_file(&path, b"hello").expect("create");
        assert_eq!(fs.read_file(&path).expect("read back"), b"hello");

        fs.write_to_string(&path, "hi").expect("overwrite");
        assert_eq!(
            fs.read_to_string(&path).expect("read str back"),
            "hi",
            "second write must truncate the first"
        );
        assert_eq!(fs.metadata(&path).expect("meta").len, 2);
    }

    #[test]
    fn write_error_mapping() {
        let fs = StdFileSystem::new();
        let dir = TempDir::new("write-err");
        fs::create_dir(dir.path.join("sub")).expect("mkdir");

        let err = fs
            .write_file(&dir.path.join("sub"), b"x")
            .expect_err("writing a directory must fail");
        assert!(matches!(err, VfsError::NotAFile { .. }), "got {err:?}");

        let missing_parent = dir.path.join("nope").join("f.txt");
        let err = fs
            .write_file(&missing_parent, b"x")
            .expect_err("missing parent must fail");
        assert!(matches!(err, VfsError::NotFound { .. }), "got {err:?}");
        assert_eq!(err.path(), missing_parent.as_path());
    }

    #[test]
    fn invalid_utf8_is_reported() {
        let fs = StdFileSystem::new();
        let dir = TempDir::new("utf8");
        let bad = dir.path.join("bad.bin");
        fs::write(&bad, [0xff, 0xfe]).expect("write bad");
        let err = fs.read_to_string(&bad).expect_err("must fail");
        assert!(matches!(err, VfsError::InvalidUtf8 { .. }), "got {err:?}");
        assert_eq!(err.path(), bad.as_path());
    }

    #[test]
    fn write_file_binary_and_empty_round_trip_and_truncate() {
        let fs = StdFileSystem::new();
        let dir = TempDir::new("binary");
        let path = dir.path.join("blob.bin");

        let bytes: Vec<u8> = (0u16..=255)
            .map(|b| u8::try_from(b).expect("byte"))
            .collect();
        fs.write_file(&path, &bytes).expect("write binary");
        assert_eq!(fs.read_file(&path).expect("read binary"), bytes);
        assert_eq!(fs.metadata(&path).expect("meta").len, 256);

        // An empty write truncates an existing file to zero bytes.
        fs.write_file(&path, b"").expect("truncate empty");
        assert!(fs.read_file(&path).expect("read empty").is_empty());
        assert_eq!(fs.metadata(&path).expect("meta empty").len, 0);
        assert!(fs.exists(&path));
    }

    #[test]
    fn write_to_string_default_propagates_write_errors() {
        let fs = StdFileSystem::new();
        let dir = TempDir::new("write-str-err");
        fs::create_dir(dir.path.join("sub")).expect("mkdir");

        // `write_to_string` is the trait default over `write_file`, so it
        // must surface the same NotFound / NotAFile mapping.
        let missing_parent = dir.path.join("nope").join("f.txt");
        let err = fs
            .write_to_string(&missing_parent, "x")
            .expect_err("missing parent must fail");
        assert!(matches!(err, VfsError::NotFound { .. }), "got {err:?}");
        assert_eq!(err.path(), missing_parent.as_path());

        let err = fs
            .write_to_string(&dir.path.join("sub"), "x")
            .expect_err("writing a directory as text must fail");
        assert!(matches!(err, VfsError::NotAFile { .. }), "got {err:?}");
    }

    #[cfg(unix)]
    #[test]
    fn symlink_metadata_list_and_read_follow_the_link_where_documented() {
        let fs = StdFileSystem::new();
        let dir = TempDir::new("symlink");
        fs::write(dir.path.join("real.txt"), b"target").expect("write real");
        std::os::unix::fs::symlink(dir.path.join("real.txt"), dir.path.join("link.txt"))
            .expect("symlink file");
        std::os::unix::fs::symlink(
            dir.path.join("absent-target"),
            dir.path.join("dangling.txt"),
        )
        .expect("dangling symlink");

        // metadata uses symlink_metadata: it reports the link itself.
        let meta = fs.metadata(&dir.path.join("link.txt")).expect("meta link");
        assert!(meta.is_symlink(), "{meta:?}");
        assert!(!meta.is_file() && !meta.is_dir());

        // read_file follows the link to the target's contents.
        assert_eq!(
            fs.read_file(&dir.path.join("link.txt"))
                .expect("read via link"),
            b"target"
        );

        // A dangling symlink still exists as a link (metadata succeeds).
        let dangling = fs
            .metadata(&dir.path.join("dangling.txt"))
            .expect("meta dangling");
        assert!(dangling.is_symlink());
        assert!(fs.exists(&dir.path.join("dangling.txt")));

        // list_dir reports symlink entries as Symlink, not their target kind.
        let entries = fs.list_dir(&dir.path).expect("list");
        let link = entries
            .iter()
            .find(|e| e.name == "link.txt")
            .expect("link entry");
        assert!(link.is_symlink() && !link.is_file(), "{link:?}");
        let real = entries
            .iter()
            .find(|e| e.name == "real.txt")
            .expect("real entry");
        assert!(real.is_file() && !real.is_symlink(), "{real:?}");
    }
}
