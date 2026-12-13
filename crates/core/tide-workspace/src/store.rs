//! TOML persistence for [`WorkspaceSnapshot`]: pure string
//! round-trips, atomic-ish file writes, and default-path resolution.
//!
//! Format choice mirrors `tide-session`: the workspace `toml` crate
//! (already declared in the root manifest) over the serde derives.
//! A workspace snapshot is machine-written state, not a user-edited
//! document, so no `toml_edit` preservation is needed; unknown fields
//! are ignored by serde on load. This crate deliberately does not
//! depend on `tide-config-toml` (core must not depend on the
//! extensibility layer).
//!
//! Writes go to a temporary sibling file in the same directory and
//! are then renamed over the target, so a crash mid-write cannot
//! leave a truncated workspace file behind (same-filesystem rename).
//! A symlinked `path` is written through to its target (the link is
//! preserved) and an existing file's Unix permissions are carried
//! over to the replacement, mirroring `tide-config-toml`'s writer.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::{Workspace, WorkspaceSnapshot};

/// Default file name for the persisted workspace snapshot.
pub const WORKSPACE_FILE_NAME: &str = "workspace.toml";

/// Errors from serialising/parsing a [`WorkspaceSnapshot`] as TOML.
#[derive(Debug, thiserror::Error)]
pub enum WorkspaceTomlError {
    /// The snapshot cannot be represented in TOML (e.g. a non-UTF-8
    /// path, which TOML strings cannot hold).
    #[error("failed to serialize workspace snapshot to TOML: {0}")]
    Serialize(#[from] toml::ser::Error),
    /// The input is not valid TOML, or not a valid snapshot shape.
    #[error("failed to parse workspace snapshot TOML: {0}")]
    Parse(#[from] toml::de::Error),
}

/// Errors from [`save_workspace_snapshot`] / [`load_workspace_snapshot`].
#[derive(Debug, thiserror::Error)]
pub enum WorkspaceStoreError {
    /// Reading or writing the file failed.
    #[error("workspace io error at {path}: {source}")]
    Io {
        /// Path that was being read or written.
        path: PathBuf,
        /// Underlying I/O error.
        source: std::io::Error,
    },
    /// The file at `path` is not a valid workspace snapshot.
    #[error("failed to parse workspace at {path}: {source}")]
    Parse {
        /// Path that was parsed.
        path: PathBuf,
        /// Underlying parse error.
        source: toml::de::Error,
    },
    /// Serialisation (or an embedded TOML error) failed.
    #[error("workspace TOML error: {0}")]
    Toml(#[from] WorkspaceTomlError),
}

impl WorkspaceSnapshot {
    /// Serialises this snapshot as a TOML string.
    ///
    /// # Errors
    ///
    /// Returns [`WorkspaceTomlError::Serialize`] if a value cannot be
    /// represented in TOML (currently only non-UTF-8 paths).
    pub fn to_toml_string(&self) -> Result<String, WorkspaceTomlError> {
        Ok(toml::to_string(self)?)
    }

    /// Parses a snapshot from a TOML string. Unknown fields are
    /// ignored; malformed input is an error, never a panic.
    ///
    /// # Errors
    ///
    /// Returns [`WorkspaceTomlError::Parse`] for malformed TOML or a
    /// shape mismatch.
    pub fn from_toml_str(text: &str) -> Result<Self, WorkspaceTomlError> {
        Ok(toml::from_str(text)?)
    }
}

/// Saves `snapshot` to `path` atomically-ish: the parent directory is
/// created if needed, the TOML is written to a temporary sibling
/// file, then renamed over `path`. A symlinked `path` is written
/// through to its target (the link itself is preserved), and an
/// existing file's Unix permissions are carried over to the
/// replacement. There is no lock, so concurrent saves are
/// last-writer-wins.
///
/// # Errors
///
/// Returns [`WorkspaceStoreError`] on serialisation or I/O failure.
/// On failure the previous file at `path` (if any) is left untouched.
pub fn save_workspace_snapshot(
    path: &Path,
    snapshot: &WorkspaceSnapshot,
) -> Result<(), WorkspaceStoreError> {
    let text = snapshot.to_toml_string()?;
    atomic_write(path, &text).map_err(|source| WorkspaceStoreError::Io {
        path: path.to_path_buf(),
        source,
    })
}

/// Loads a snapshot from `path`.
///
/// A missing file is **not** an error and yields `Ok(None)`. Other
/// I/O failures and malformed content are errors. The returned
/// snapshot is raw file contents; pass it through
/// [`Workspace::restore`] (or use [`load_restored_workspace`]) to
/// de-duplicate roots.
///
/// # Errors
///
/// See [`WorkspaceStoreError`].
pub fn load_workspace_snapshot(
    path: &Path,
) -> Result<Option<WorkspaceSnapshot>, WorkspaceStoreError> {
    match std::fs::read_to_string(path) {
        Ok(text) => match WorkspaceSnapshot::from_toml_str(&text) {
            Ok(snapshot) => Ok(Some(snapshot)),
            Err(WorkspaceTomlError::Parse(source)) => Err(WorkspaceStoreError::Parse {
                path: path.to_path_buf(),
                source,
            }),
            Err(other) => Err(WorkspaceStoreError::Toml(other)),
        },
        Err(source) if source.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(source) => Err(WorkspaceStoreError::Io {
            path: path.to_path_buf(),
            source,
        }),
    }
}

/// Loads a workspace from `path`, applying the de-duplicating
/// [`Workspace::restore`]. A missing file yields `Ok(None)`.
///
/// # Errors
///
/// See [`load_workspace_snapshot`].
pub fn load_restored_workspace(path: &Path) -> Result<Option<Workspace>, WorkspaceStoreError> {
    Ok(load_workspace_snapshot(path)?.map(Workspace::restore))
}

/// Resolves the base config directory from injected
/// `XDG_CONFIG_HOME` / `HOME` values (pure; no environment access):
/// a non-empty XDG value wins, otherwise `$HOME/.config`, otherwise
/// `None`. Mirrors `tide-session::resolve_config_dir`; kept local so
/// the two core crates stay independent.
#[must_use]
pub fn resolve_config_dir(
    xdg_config_home: Option<PathBuf>,
    home: Option<PathBuf>,
) -> Option<PathBuf> {
    tide_types::paths::resolve_config_dir(xdg_config_home, home)
}

/// Workspace path under an already-resolved config directory: pure.
/// `Some(dir)` yields `<dir>/tide/workspace.toml`; `None` (or an
/// empty path) yields the `./.tide/workspace.toml` fallback.
#[must_use]
pub fn workspace_path_with_config_dir(config_dir: Option<&Path>) -> PathBuf {
    tide_types::paths::config_file_path(config_dir, WORKSPACE_FILE_NAME)
}

/// The default workspace path: `$XDG_CONFIG_HOME/tide/workspace.toml`
/// if `XDG_CONFIG_HOME` is set and non-empty, else
/// `$HOME/.config/tide/workspace.toml` if `HOME` is set and
/// non-empty, else `./.tide/workspace.toml`. Thin
/// environment-reading wrapper over [`resolve_config_dir`] +
/// [`workspace_path_with_config_dir`].
#[must_use]
pub fn default_workspace_path() -> PathBuf {
    let config_dir = resolve_config_dir(
        std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from),
        std::env::var_os("HOME").map(PathBuf::from),
    );
    workspace_path_with_config_dir(config_dir.as_deref())
}

/// Process-local counter making temporary names unique even for
/// concurrent saves that land on the same nanosecond timestamp.
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Writes `contents` to a temporary sibling of `path` in the same
/// directory, then renames it over `path` (mirrors the `atomic_write`
/// helper in `tide-config-toml`, except that — per this store's
/// contract — a missing parent directory is created rather than an
/// error). The temporary name carries the process id, a nanosecond
/// timestamp, and a process-local counter so concurrent saves do not
/// collide on the temp path (the rename itself is still
/// last-writer-wins). On failure the temporary file is removed
/// best-effort.
///
/// `path` is first resolved through any symlink chain: the rename
/// must land on the link *target*, not replace the link itself, so a
/// symlinked workspace file (a common dotfiles setup) keeps working
/// as a link. An existing target's Unix permissions are copied onto
/// the temporary file before the rename, preserving the mode a plain
/// truncating write would have kept.
fn atomic_write(path: &Path, contents: &str) -> std::io::Result<()> {
    let target = resolve_symlink(path);
    let parent = target.parent().filter(|p| !p.as_os_str().is_empty());
    if let Some(parent) = parent {
        std::fs::create_dir_all(parent)?;
    }
    let file_name = target
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| WORKSPACE_FILE_NAME.to_owned());
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let counter = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let temp_name = format!(".{file_name}.tmp-{}-{nanos}-{counter}", std::process::id());
    let temp_path = match parent {
        Some(parent) => parent.join(&temp_name),
        None => PathBuf::from(&temp_name),
    };
    let result = (|| -> std::io::Result<()> {
        std::fs::write(&temp_path, contents)?;
        copy_permissions(&target, &temp_path)?;
        std::fs::rename(&temp_path, &target)
    })();
    if result.is_err() {
        // Best-effort cleanup: the original error is the useful one.
        let _ = std::fs::remove_file(&temp_path);
    }
    result
}

/// Follows the symlink chain at `path` hop by hop, returning the final
/// (possibly non-existent) target. Relative link targets resolve
/// against the directory containing the link. The hop count is
/// bounded so a symlink loop terminates (returning the last hop)
/// instead of spinning.
fn resolve_symlink(path: &Path) -> PathBuf {
    let mut target = path.to_path_buf();
    for _ in 0..40 {
        let Ok(metadata) = std::fs::symlink_metadata(&target) else {
            break;
        };
        if !metadata.file_type().is_symlink() {
            break;
        }
        let Ok(link) = std::fs::read_link(&target) else {
            break;
        };
        target = if link.is_absolute() {
            link
        } else {
            match target.parent().filter(|p| !p.as_os_str().is_empty()) {
                Some(parent) => parent.join(link),
                None => link,
            }
        };
    }
    target
}

/// Copies `target`'s Unix permission bits onto the temporary file so
/// the rename does not widen (or narrow) the replaced file's mode.
/// A missing target (first save) keeps the default mode.
#[cfg(unix)]
fn copy_permissions(target: &Path, temp_path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;

    let Ok(metadata) = std::fs::metadata(target) else {
        return Ok(());
    };
    let mode = metadata.permissions().mode() & 0o7777;
    std::fs::set_permissions(temp_path, std::fs::Permissions::from_mode(mode))
}

/// Permission preservation is a Unix-only concern here; other
/// platforms keep the temporary file's default permissions.
#[cfg(not(unix))]
fn copy_permissions(_target: &Path, _temp_path: &Path) -> std::io::Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!(
            "tide-workspace-test-{label}-{}-{nanos}",
            std::process::id()
        ))
    }

    #[test]
    fn toml_string_round_trip_preserves_roots() {
        let snapshot = WorkspaceSnapshot {
            badges_mode: None,
            roots: vec![
                PathBuf::from("/work/a"),
                PathBuf::from("/work/b"),
                PathBuf::from("relative/root"),
            ],
        };
        let text = snapshot.to_toml_string().expect("serializes");
        let parsed = WorkspaceSnapshot::from_toml_str(&text).expect("parses");
        assert_eq!(parsed, snapshot);
        assert_eq!(
            Workspace::restore(parsed).roots(),
            snapshot.roots.as_slice()
        );
    }

    #[test]
    fn empty_snapshot_round_trips() {
        let snapshot = WorkspaceSnapshot::default();
        let text = snapshot.to_toml_string().expect("serializes");
        assert_eq!(
            WorkspaceSnapshot::from_toml_str(&text).expect("parses"),
            snapshot
        );
        assert_eq!(
            WorkspaceSnapshot::from_toml_str("").expect("empty parses"),
            snapshot,
            "an empty document is an empty snapshot (serde default)"
        );
    }

    #[test]
    fn malformed_toml_string_is_typed_error_not_panic() {
        for bad in ["roots = [unclosed\n", "roots = 42\n", "= oops [\n"] {
            let err = WorkspaceSnapshot::from_toml_str(bad).expect_err("must fail");
            assert!(
                matches!(err, WorkspaceTomlError::Parse(_)),
                "{bad:?} -> {err:?}"
            );
        }
    }

    #[test]
    fn unknown_fields_are_tolerated() {
        let parsed = WorkspaceSnapshot::from_toml_str(
            "roots = [\"/a\"]\nfuture_field = true\n[future]\nx = 1\n",
        )
        .expect("parses");
        assert_eq!(parsed.roots, [PathBuf::from("/a")]);
    }

    #[test]
    fn save_and_load_round_trip_through_disk() {
        let dir = unique_temp_dir("roundtrip");
        let path = dir.join("nested").join("workspace.toml");
        let snapshot = WorkspaceSnapshot {
            badges_mode: None,
            roots: vec![PathBuf::from("/a"), PathBuf::from("/b")],
        };

        save_workspace_snapshot(&path, &snapshot).expect("save creates parent");
        assert_eq!(
            load_workspace_snapshot(&path).expect("load"),
            Some(snapshot.clone())
        );

        save_workspace_snapshot(&path, &WorkspaceSnapshot::default()).expect("overwrite");
        assert_eq!(
            load_workspace_snapshot(&path).expect("load overwritten"),
            Some(WorkspaceSnapshot::default())
        );
        let entries: Vec<String> = std::fs::read_dir(path.parent().expect("parent"))
            .expect("read dir")
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert_eq!(
            entries,
            ["workspace.toml"],
            "no temp files left: {entries:?}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    fn sorted_dir_entries(dir: &Path) -> Vec<String> {
        let mut entries: Vec<String> = std::fs::read_dir(dir)
            .expect("read dir")
            .map(|entry| {
                entry
                    .expect("dir entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        entries.sort();
        entries
    }

    fn snap(roots: &[&str]) -> WorkspaceSnapshot {
        WorkspaceSnapshot {
            badges_mode: None,
            roots: roots.iter().map(PathBuf::from).collect(),
        }
    }

    #[test]
    #[cfg(unix)]
    fn save_through_symlink_preserves_link_and_updates_target() {
        let dir = unique_temp_dir("save-symlink");
        std::fs::create_dir_all(&dir).expect("mkdir");
        let target = dir.join("real-workspace.toml");
        let link = dir.join("workspace.toml");
        save_workspace_snapshot(&target, &WorkspaceSnapshot::default()).expect("save target");

        // Absolute symlink: the rename must land on the target, not
        // replace the link with a regular file (the dotfiles case).
        std::os::unix::fs::symlink(&target, &link).expect("create absolute symlink");
        let updated = snap(&["/a", "/b"]);
        save_workspace_snapshot(&link, &updated).expect("save through absolute symlink");
        let metadata = std::fs::symlink_metadata(&link).expect("link metadata");
        assert!(
            metadata.file_type().is_symlink(),
            "save replaced the symlink with a regular file"
        );
        assert_eq!(std::fs::read_link(&link).expect("read link"), target);
        assert_eq!(
            load_workspace_snapshot(&target).expect("load target"),
            Some(updated.clone())
        );
        assert_eq!(
            load_workspace_snapshot(&link).expect("load via link"),
            Some(updated)
        );

        // Relative symlink: resolves against the link's directory.
        std::fs::remove_file(&link).expect("remove absolute link");
        std::os::unix::fs::symlink("real-workspace.toml", &link).expect("create relative symlink");
        let updated = snap(&["/c"]);
        save_workspace_snapshot(&link, &updated).expect("save through relative symlink");
        let metadata = std::fs::symlink_metadata(&link).expect("link metadata");
        assert!(
            metadata.file_type().is_symlink(),
            "save replaced the relative symlink with a regular file"
        );
        assert_eq!(
            load_workspace_snapshot(&target).expect("load target"),
            Some(updated)
        );

        // The temporary sibling is created next to the *target*, so
        // neither view of the directory may retain one.
        assert_eq!(
            sorted_dir_entries(&dir),
            ["real-workspace.toml", "workspace.toml"],
            "no temp files left"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[cfg(unix)]
    fn save_preserves_existing_file_permissions() {
        use std::os::unix::fs::PermissionsExt;

        let dir = unique_temp_dir("save-permissions");
        std::fs::create_dir_all(&dir).expect("mkdir");
        let path = dir.join("workspace.toml");
        save_workspace_snapshot(&path, &WorkspaceSnapshot::default()).expect("save fixture");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
            .expect("chmod fixture");

        save_workspace_snapshot(&path, &snap(&["/a"])).expect("save over 0600 file");

        let mode = std::fs::metadata(&path)
            .expect("metadata after save")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "save must not change the file's mode");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_file_loads_none() {
        let dir = unique_temp_dir("missing");
        assert_eq!(
            load_workspace_snapshot(&dir.join("nope.toml")).expect("missing is Ok(None)"),
            None
        );
        assert_eq!(
            load_restored_workspace(&dir.join("nope.toml")).expect("missing is Ok(None)"),
            None
        );
    }

    #[test]
    fn malformed_file_is_error_with_path() {
        let dir = unique_temp_dir("malformed");
        std::fs::create_dir_all(&dir).expect("mkdir");
        let path = dir.join("workspace.toml");
        std::fs::write(&path, "roots = [unclosed\n").expect("write fixture");
        let err = load_workspace_snapshot(&path).expect_err("must fail");
        assert!(
            matches!(&err, WorkspaceStoreError::Parse { path: p, .. } if *p == path),
            "{err:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_restored_workspace_dedupes_roots() {
        let dir = unique_temp_dir("dedup");
        std::fs::create_dir_all(&dir).expect("mkdir");
        let path = dir.join("workspace.toml");
        std::fs::write(&path, "roots = [\"/x\", \"/x\", \"/y\"]\n").expect("write fixture");

        let raw = load_workspace_snapshot(&path)
            .expect("load raw")
            .expect("present");
        assert_eq!(raw.roots.len(), 3, "raw load keeps duplicates");

        let restored = load_restored_workspace(&path)
            .expect("load restored")
            .expect("present");
        assert_eq!(
            restored.roots(),
            [PathBuf::from("/x"), PathBuf::from("/y")].as_slice()
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn path_resolution_with_injected_config_dir() {
        assert_eq!(
            workspace_path_with_config_dir(Some(Path::new("/cfg"))),
            PathBuf::from("/cfg/tide/workspace.toml")
        );
        assert_eq!(
            workspace_path_with_config_dir(None),
            PathBuf::from(".tide/workspace.toml")
        );
        assert_eq!(
            workspace_path_with_config_dir(Some(Path::new(""))),
            PathBuf::from(".tide/workspace.toml"),
            "empty injected dir falls back like None"
        );
    }

    #[test]
    fn resolve_config_dir_prefers_xdg_then_home_config() {
        assert_eq!(
            resolve_config_dir(Some(PathBuf::from("/xdg")), Some(PathBuf::from("/home/u"))),
            Some(PathBuf::from("/xdg"))
        );
        assert_eq!(
            resolve_config_dir(None, Some(PathBuf::from("/home/u"))),
            Some(PathBuf::from("/home/u/.config"))
        );
        assert_eq!(
            resolve_config_dir(Some(PathBuf::new()), Some(PathBuf::from("/home/u"))),
            Some(PathBuf::from("/home/u/.config")),
            "empty XDG is ignored"
        );
        assert_eq!(resolve_config_dir(None, None), None);
    }

    #[test]
    fn default_workspace_path_ends_with_workspace_file_name() {
        let path = default_workspace_path();
        assert_eq!(
            path.file_name().and_then(|n| n.to_str()),
            Some(WORKSPACE_FILE_NAME)
        );
    }
}
