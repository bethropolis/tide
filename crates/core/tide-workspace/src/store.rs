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

use std::path::{Path, PathBuf};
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

/// Serialises `snapshot` as a TOML string. See
/// [`WorkspaceSnapshot::to_toml_string`].
///
/// # Errors
///
/// See [`WorkspaceSnapshot::to_toml_string`].
pub fn workspace_snapshot_to_toml_string(
    snapshot: &WorkspaceSnapshot,
) -> Result<String, WorkspaceTomlError> {
    snapshot.to_toml_string()
}

/// Parses a snapshot from a TOML string. See
/// [`WorkspaceSnapshot::from_toml_str`].
///
/// # Errors
///
/// See [`WorkspaceSnapshot::from_toml_str`].
pub fn workspace_snapshot_from_toml_str(
    text: &str,
) -> Result<WorkspaceSnapshot, WorkspaceTomlError> {
    WorkspaceSnapshot::from_toml_str(text)
}

/// Saves `snapshot` to `path` atomically-ish: the parent directory is
/// created if needed, the TOML is written to a temporary sibling
/// file, then renamed over `path`.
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
    if let Some(xdg) = xdg_config_home.filter(|p| !p.as_os_str().is_empty()) {
        return Some(xdg);
    }
    home.filter(|p| !p.as_os_str().is_empty())
        .map(|home| home.join(".config"))
}

/// Workspace path under an already-resolved config directory: pure.
/// `Some(dir)` yields `<dir>/tide/workspace.toml`; `None` (or an
/// empty path) yields the `./.tide/workspace.toml` fallback.
#[must_use]
pub fn workspace_path_with_config_dir(config_dir: Option<&Path>) -> PathBuf {
    match config_dir.filter(|p| !p.as_os_str().is_empty()) {
        Some(dir) => dir.join("tide").join(WORKSPACE_FILE_NAME),
        None => PathBuf::from(".tide").join(WORKSPACE_FILE_NAME),
    }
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

fn atomic_write(path: &Path, contents: &str) -> std::io::Result<()> {
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty());
    if let Some(parent) = parent {
        std::fs::create_dir_all(parent)?;
    }
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| WORKSPACE_FILE_NAME.to_owned());
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let temp_name = format!(".{file_name}.tmp-{}-{nanos}", std::process::id());
    let temp_path = match parent {
        Some(parent) => parent.join(&temp_name),
        None => PathBuf::from(&temp_name),
    };
    let result = (|| -> std::io::Result<()> {
        std::fs::write(&temp_path, contents)?;
        std::fs::rename(&temp_path, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temp_path);
    }
    result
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
            workspace_snapshot_from_toml_str(
                &workspace_snapshot_to_toml_string(&snapshot).expect("ser")
            )
            .expect("parse"),
            snapshot
        );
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
