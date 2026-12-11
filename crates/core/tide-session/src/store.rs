//! TOML persistence for [`SessionSnapshot`]: pure string round-trips,
//! atomic-ish file writes, and default-path resolution.
//!
//! Format choice: the workspace `toml` crate (already declared in the
//! root manifest, also used by `tide-config-toml` for parsing). Unlike
//! `tide-config-toml` (which owns the user-editable config document and
//! preserves unknown keys/comments via `toml_edit`), a session snapshot
//! is machine-written state, so plain `toml::to_string` /
//! `toml::from_str` over the serde derives is sufficient. Unknown
//! fields in a loaded document are ignored by serde, so newer files
//! remain readable by older builds. This crate deliberately does not
//! depend on `tide-config-toml`: core must not depend on the
//! extensibility layer.
//!
//! Writes go to a temporary sibling file in the same directory and are
//! then renamed over the target, so a crash mid-write cannot leave a
//! truncated session file behind (same-filesystem rename). A symlinked
//! `path` is written through to its target (the link is preserved) and
//! an existing file's Unix permissions are carried over to the
//! replacement, mirroring `tide-config-toml`'s writer.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::{Session, SessionSnapshot};

/// Default file name for the persisted session snapshot.
pub const SESSION_FILE_NAME: &str = "session.toml";

/// Errors from serialising/parsing a [`SessionSnapshot`] as TOML.
#[derive(Debug, thiserror::Error)]
pub enum SessionTomlError {
    /// The snapshot cannot be represented in TOML (e.g. a non-UTF-8
    /// path, which TOML strings cannot hold).
    #[error("failed to serialize session snapshot to TOML: {0}")]
    Serialize(#[from] toml::ser::Error),
    /// The input is not valid TOML, or not a valid snapshot shape.
    #[error("failed to parse session snapshot TOML: {0}")]
    Parse(#[from] toml::de::Error),
}

/// Errors from [`save_session`] / [`load_session`].
#[derive(Debug, thiserror::Error)]
pub enum SessionStoreError {
    /// Reading or writing the file failed.
    #[error("session io error at {path}: {source}")]
    Io {
        /// Path that was being read or written.
        path: PathBuf,
        /// Underlying I/O error.
        source: std::io::Error,
    },
    /// The file at `path` is not a valid session snapshot.
    #[error("failed to parse session at {path}: {source}")]
    Parse {
        /// Path that was parsed.
        path: PathBuf,
        /// Underlying parse error.
        source: toml::de::Error,
    },
    /// Serialisation (or an embedded TOML error) failed.
    #[error("session TOML error: {0}")]
    Toml(#[from] SessionTomlError),
}

impl SessionSnapshot {
    /// Serialises this snapshot as a TOML string.
    ///
    /// # Errors
    ///
    /// Returns [`SessionTomlError::Serialize`] if a value cannot be
    /// represented in TOML (currently only non-UTF-8 paths).
    pub fn to_toml_string(&self) -> Result<String, SessionTomlError> {
        Ok(toml::to_string(self)?)
    }

    /// Parses a snapshot from a TOML string. Unknown fields are
    /// ignored; malformed input is an error, never a panic.
    ///
    /// # Errors
    ///
    /// Returns [`SessionTomlError::Parse`] for malformed TOML or a
    /// shape mismatch.
    pub fn from_toml_str(text: &str) -> Result<Self, SessionTomlError> {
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
/// Returns [`SessionStoreError`] on serialisation or I/O failure. On
/// failure the previous file at `path` (if any) is left untouched.
pub fn save_session(path: &Path, snapshot: &SessionSnapshot) -> Result<(), SessionStoreError> {
    let text = snapshot.to_toml_string()?;
    atomic_write(path, &text).map_err(|source| SessionStoreError::Io {
        path: path.to_path_buf(),
        source,
    })
}

/// Loads a snapshot from `path`.
///
/// A missing file is **not** an error and yields `Ok(None)`. Other
/// I/O failures and malformed content are errors. The returned
/// snapshot is raw file contents; pass it through
/// [`Session::restore`] (or use [`load_restored_session`]) to apply
/// the sanitising restore.
///
/// # Errors
///
/// See [`SessionStoreError`].
pub fn load_session(path: &Path) -> Result<Option<SessionSnapshot>, SessionStoreError> {
    match std::fs::read_to_string(path) {
        Ok(text) => match SessionSnapshot::from_toml_str(&text) {
            Ok(snapshot) => Ok(Some(snapshot)),
            Err(SessionTomlError::Parse(source)) => Err(SessionStoreError::Parse {
                path: path.to_path_buf(),
                source,
            }),
            Err(other) => Err(SessionStoreError::Toml(other)),
        },
        Err(source) if source.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(source) => Err(SessionStoreError::Io {
            path: path.to_path_buf(),
            source,
        }),
    }
}

/// Loads a session from `path`, applying the sanitising
/// [`Session::restore`] so the session invariants hold regardless of
/// what was on disk (duplicates, dangling MRU/active/view entries).
/// A missing file yields `Ok(None)`.
///
/// # Errors
///
/// See [`load_session`].
pub fn load_restored_session(path: &Path) -> Result<Option<Session>, SessionStoreError> {
    Ok(load_session(path)?.map(Session::restore))
}

/// Resolves the base config directory from injected
/// `XDG_CONFIG_HOME` / `HOME` values (pure; no environment access):
/// a non-empty XDG value wins, otherwise `$HOME/.config`, otherwise
/// `None`.
#[must_use]
pub fn resolve_config_dir(
    xdg_config_home: Option<PathBuf>,
    home: Option<PathBuf>,
) -> Option<PathBuf> {
    tide_types::paths::resolve_config_dir(xdg_config_home, home)
}

/// Session path under an already-resolved config directory: pure.
/// `Some(dir)` yields `<dir>/tide/session.toml`; `None` (or an empty
/// path) yields the `./.tide/session.toml` fallback.
#[must_use]
pub fn session_path_with_config_dir(config_dir: Option<&Path>) -> PathBuf {
    tide_types::paths::config_file_path(config_dir, SESSION_FILE_NAME)
}

/// The default session path: `$XDG_CONFIG_HOME/tide/session.toml` if
/// `XDG_CONFIG_HOME` is set and non-empty, else
/// `$HOME/.config/tide/session.toml` if `HOME` is set and non-empty,
/// else `./.tide/session.toml`. Thin environment-reading wrapper over
/// [`resolve_config_dir`] + [`session_path_with_config_dir`].
#[must_use]
pub fn default_session_path() -> PathBuf {
    let config_dir = resolve_config_dir(
        std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from),
        std::env::var_os("HOME").map(PathBuf::from),
    );
    session_path_with_config_dir(config_dir.as_deref())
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
/// symlinked session file (a common dotfiles setup) keeps working as
/// a link. An existing target's Unix permissions are copied onto the
/// temporary file before the rename, preserving the mode a plain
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
        .unwrap_or_else(|| SESSION_FILE_NAME.to_owned());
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
    use crate::DocumentViewState;
    use std::time::{SystemTime, UNIX_EPOCH};
    use tide_types::ByteOffset;
    fn sr(a: usize, b: usize) -> tide_types::SourceRange {
        tide_types::SourceRange::try_new(ByteOffset(a), ByteOffset(b)).expect("valid")
    }

    fn unique_temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!(
            "tide-session-test-{label}-{}-{nanos}",
            std::process::id()
        ))
    }

    fn rich_snapshot() -> SessionSnapshot {
        let mut session = Session::new();
        session.open("/docs/a.md");
        session.open("/docs/b.md");
        session.open("/docs/c.md");
        // Active is /a.md (not the last opened); MRU: a, c, b.
        assert!(session.set_active(Path::new("/docs/a.md")));

        let mut view_a = DocumentViewState::new("/docs/a.md");
        view_a.cursor_byte = ByteOffset(42);
        view_a.anchor_byte = Some(ByteOffset(10));
        view_a.scroll_line = 7;
        assert!(session.set_view_state(view_a));

        let mut view_b = DocumentViewState::new("/docs/b.md");
        view_b.cursor_byte = ByteOffset(5);
        view_b.scroll_line = 2;
        assert!(session.set_view_state(view_b));

        session.snapshot()
    }

    #[test]
    fn toml_string_round_trip_preserves_order_active_and_views() {
        let snapshot = rich_snapshot();
        let text = snapshot.to_toml_string().expect("serializes");
        let parsed = SessionSnapshot::from_toml_str(&text).expect("parses");
        assert_eq!(parsed, snapshot);

        // Open order, MRU order, active path (index of /a.md is 0).
        assert_eq!(
            parsed.open,
            [
                PathBuf::from("/docs/a.md"),
                PathBuf::from("/docs/b.md"),
                PathBuf::from("/docs/c.md")
            ]
        );
        assert_eq!(
            parsed.mru,
            [
                PathBuf::from("/docs/a.md"),
                PathBuf::from("/docs/c.md"),
                PathBuf::from("/docs/b.md")
            ]
        );
        assert_eq!(parsed.active, Some(PathBuf::from("/docs/a.md")));

        // View states incl. selection range.
        assert_eq!(parsed.views.len(), 2);
        let view_a = &parsed.views[0];
        assert_eq!(view_a.path, PathBuf::from("/docs/a.md"));
        assert_eq!(view_a.cursor_byte, ByteOffset(42));
        assert_eq!(view_a.anchor_byte, Some(ByteOffset(10)));
        assert_eq!(view_a.scroll_line, 7);
        assert_eq!(view_a.selection_range(), Some(sr(10, 42)));
        let view_b = &parsed.views[1];
        assert_eq!(view_b.cursor_byte, ByteOffset(5));
        assert_eq!(view_b.anchor_byte, None);
        assert_eq!(view_b.scroll_line, 2);
        assert_eq!(view_b.selection_range(), None);

        // Restored session equals the original session.
        let session = Session::restore(parsed);
        assert_eq!(session.snapshot(), snapshot);
        assert_eq!(session.active_path(), Some(Path::new("/docs/a.md")));
        assert_eq!(
            session
                .view_state(Path::new("/docs/a.md"))
                .expect("view")
                .selection_range(),
            Some(sr(10, 42))
        );
    }

    #[test]
    fn empty_snapshot_round_trips() {
        let snapshot = SessionSnapshot::default();
        let text = snapshot.to_toml_string().expect("serializes");
        assert_eq!(
            SessionSnapshot::from_toml_str(&text).expect("parses"),
            snapshot
        );
        assert_eq!(
            SessionSnapshot::from_toml_str("").expect("empty parses"),
            snapshot,
            "an empty document is an empty snapshot (serde defaults)"
        );
    }

    #[test]
    fn malformed_toml_string_is_typed_error_not_panic() {
        for bad in [
            "open = [unclosed\n",
            "open = 42\n",
            "active = 3\n",
            "[[views]]\ncursor_byte = \"nope\"\n",
            "= oops [\n",
        ] {
            let err = SessionSnapshot::from_toml_str(bad).expect_err("must fail");
            assert!(
                matches!(err, SessionTomlError::Parse(_)),
                "{bad:?} -> {err:?}"
            );
        }
    }

    #[test]
    fn unknown_fields_are_tolerated() {
        let text =
            "open = [\"/a\"]\nactive = \"/a\"\nfuture_field = 123\n\n[future_table]\nx = 1\n";
        let parsed = SessionSnapshot::from_toml_str(text).expect("parses");
        assert_eq!(parsed.open, [PathBuf::from("/a")]);
        assert_eq!(parsed.active, Some(PathBuf::from("/a")));
        assert!(parsed.mru.is_empty());
        assert!(parsed.views.is_empty());
    }

    #[test]
    fn missing_fields_default() {
        let parsed = SessionSnapshot::from_toml_str("open = [\"/a\", \"/b\"]\n").expect("parses");
        assert_eq!(parsed.open.len(), 2);
        assert_eq!(parsed.active, None);
        assert!(parsed.mru.is_empty());
        assert!(parsed.views.is_empty());
    }

    #[test]
    fn save_and_load_round_trip_through_disk() {
        let dir = unique_temp_dir("roundtrip");
        let path = dir.join("nested").join("session.toml");
        let snapshot = rich_snapshot();

        save_session(&path, &snapshot).expect("save creates parent and writes");
        assert_eq!(load_session(&path).expect("load"), Some(snapshot.clone()));

        // Overwrite via the atomic path leaves a parseable file and no
        // stray temporary siblings.
        let empty = SessionSnapshot::default();
        save_session(&path, &empty).expect("overwrite");
        assert_eq!(load_session(&path).expect("load overwritten"), Some(empty));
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
        assert_eq!(entries, ["session.toml"], "no temp files left: {entries:?}");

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

    #[test]
    #[cfg(unix)]
    fn save_through_symlink_preserves_link_and_updates_target() {
        let dir = unique_temp_dir("save-symlink");
        std::fs::create_dir_all(&dir).expect("mkdir");
        let target = dir.join("real-session.toml");
        let link = dir.join("session.toml");
        save_session(&target, &SessionSnapshot::default()).expect("save target");

        // Absolute symlink: the rename must land on the target, not
        // replace the link with a regular file (the dotfiles case).
        std::os::unix::fs::symlink(&target, &link).expect("create absolute symlink");
        let updated = rich_snapshot();
        save_session(&link, &updated).expect("save through absolute symlink");
        let metadata = std::fs::symlink_metadata(&link).expect("link metadata");
        assert!(
            metadata.file_type().is_symlink(),
            "save replaced the symlink with a regular file"
        );
        assert_eq!(std::fs::read_link(&link).expect("read link"), target);
        assert_eq!(
            load_session(&target).expect("load target"),
            Some(updated.clone())
        );
        assert_eq!(load_session(&link).expect("load via link"), Some(updated));

        // Relative symlink: resolves against the link's directory.
        std::fs::remove_file(&link).expect("remove absolute link");
        std::os::unix::fs::symlink("real-session.toml", &link).expect("create relative symlink");
        let updated = SessionSnapshot::default();
        save_session(&link, &updated).expect("save through relative symlink");
        let metadata = std::fs::symlink_metadata(&link).expect("link metadata");
        assert!(
            metadata.file_type().is_symlink(),
            "save replaced the relative symlink with a regular file"
        );
        assert_eq!(load_session(&target).expect("load target"), Some(updated));

        // The temporary sibling is created next to the *target*, so
        // neither view of the directory may retain one.
        assert_eq!(
            sorted_dir_entries(&dir),
            ["real-session.toml", "session.toml"],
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
        let path = dir.join("session.toml");
        save_session(&path, &SessionSnapshot::default()).expect("save fixture");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
            .expect("chmod fixture");

        save_session(&path, &rich_snapshot()).expect("save over 0600 file");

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
            load_session(&dir.join("nope.toml")).expect("missing is Ok(None)"),
            None
        );
        assert_eq!(
            load_restored_session(&dir.join("nope.toml")).expect("missing is Ok(None)"),
            None
        );
    }

    #[test]
    fn malformed_file_is_error_with_path() {
        let dir = unique_temp_dir("malformed");
        std::fs::create_dir_all(&dir).expect("mkdir");
        let path = dir.join("session.toml");
        std::fs::write(&path, "open = [unclosed\n").expect("write fixture");
        let err = load_session(&path).expect_err("must fail");
        assert!(
            matches!(&err, SessionStoreError::Parse { path: p, .. } if *p == path),
            "{err:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_restored_session_applies_sanitising_restore() {
        let dir = unique_temp_dir("sanitise");
        std::fs::create_dir_all(&dir).expect("mkdir");
        let path = dir.join("session.toml");
        // Duplicates, dangling MRU/active, ghost + duplicate views.
        std::fs::write(
            &path,
            concat!(
                "open = [\"/a\", \"/b\", \"/a\"]\n",
                "mru = [\"/ghost\", \"/b\", \"/b\"]\n",
                "active = \"/ghost\"\n",
                "[[views]]\npath = \"/ghost\"\ncursor_byte = 99\nanchor_byte = 1\nscroll_line = 3\n",
                "[[views]]\npath = \"/a\"\ncursor_byte = 4\nscroll_line = 1\n",
                "[[views]]\npath = \"/a\"\ncursor_byte = 8\nscroll_line = 9\n",
            ),
        )
        .expect("write fixture");

        // Raw load returns exactly what was on disk...
        let raw = load_session(&path).expect("load raw").expect("present");
        assert_eq!(raw.open.len(), 3);
        assert_eq!(raw.active, Some(PathBuf::from("/ghost")));

        // ...while the restored session is sanitised.
        let session = load_restored_session(&path)
            .expect("load restored")
            .expect("present");
        assert_eq!(
            session.open_paths(),
            [PathBuf::from("/a"), PathBuf::from("/b")].as_slice()
        );
        assert_eq!(
            session.mru_paths(),
            [PathBuf::from("/b"), PathBuf::from("/a")].as_slice()
        );
        assert_eq!(
            session.active_path(),
            Some(Path::new("/b")),
            "dangling active falls back to MRU front"
        );
        assert_eq!(session.view_states().len(), 1);
        assert_eq!(
            session
                .view_state(Path::new("/a"))
                .expect("view")
                .cursor_byte,
            ByteOffset(4),
            "first view state per path wins"
        );
        assert_eq!(session.view_state(Path::new("/ghost")), None);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn path_resolution_with_injected_config_dir() {
        assert_eq!(
            session_path_with_config_dir(Some(Path::new("/cfg"))),
            PathBuf::from("/cfg/tide/session.toml")
        );
        assert_eq!(
            session_path_with_config_dir(None),
            PathBuf::from(".tide/session.toml")
        );
        assert_eq!(
            session_path_with_config_dir(Some(Path::new(""))),
            PathBuf::from(".tide/session.toml"),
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
        assert_eq!(resolve_config_dir(Some(PathBuf::new()), None), None);
    }

    #[test]
    fn default_session_path_ends_with_session_file_name() {
        let path = default_session_path();
        assert_eq!(
            path.file_name().and_then(|n| n.to_str()),
            Some(SESSION_FILE_NAME)
        );
    }

    #[test]
    fn malformed_toml_wrong_types_and_missing_view_path() {
        for bad in [
            "mru = 42\n",
            "open = \"/a\"\n",
            "open = [1, 2]\n",
            "active = [\"/a\"]\n",
            "views = 42\n",
            "[[views]]\npath = \"/a\"\ncursor_byte = -1\n",
            "[[views]]\npath = \"/a\"\nanchor_byte = \"x\"\n",
            "[[views]]\npath = \"/a\"\nscroll_line = 1.5\n",
            // `path` has no serde default on a view entry.
            "[[views]]\ncursor_byte = 1\n",
        ] {
            let err = SessionSnapshot::from_toml_str(bad).expect_err("must fail");
            assert!(
                matches!(err, SessionTomlError::Parse(_)),
                "{bad:?} -> {err:?}"
            );
        }
    }

    #[test]
    fn missing_fields_view_entry_defaults() {
        // Only `path` is required on a view entry; the rest default.
        let parsed = SessionSnapshot::from_toml_str("[[views]]\npath = \"/a\"\n")
            .expect("path-only view parses");
        assert_eq!(parsed.views.len(), 1);
        let view = &parsed.views[0];
        assert_eq!(view.path, PathBuf::from("/a"));
        assert_eq!(view.cursor_byte, ByteOffset(0));
        assert_eq!(view.anchor_byte, None);
        assert_eq!(view.scroll_line, 0);

        // A snapshot with only `mru` set defaults every other field.
        let parsed = SessionSnapshot::from_toml_str("mru = [\"/a\"]\n").expect("mru-only parses");
        assert!(parsed.open.is_empty());
        assert_eq!(parsed.mru, [PathBuf::from("/a")]);
        assert_eq!(parsed.active, None);
        assert!(parsed.views.is_empty());
    }

    #[test]
    fn save_to_nonexistent_nested_dir_creates_parents() {
        let dir = unique_temp_dir("deep-nested");
        let path = dir.join("a").join("b").join("c").join("session.toml");
        let snapshot = rich_snapshot();

        save_session(&path, &snapshot).expect("save creates all parents");
        assert!(path.parent().expect("parent").is_dir());
        assert_eq!(load_session(&path).expect("load"), Some(snapshot));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_restored_malformed_file_errors_with_path() {
        let dir = unique_temp_dir("restored-malformed");
        std::fs::create_dir_all(&dir).expect("mkdir");
        let path = dir.join("session.toml");
        std::fs::write(&path, "open = 42\n").expect("write fixture");

        let err = load_restored_session(&path).expect_err("must fail");
        assert!(
            matches!(&err, SessionStoreError::Parse { path: p, .. } if *p == path),
            "{err:?}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn non_utf8_path_serialize_is_typed_error_no_panic() {
        use std::os::unix::ffi::OsStringExt;

        // A path TOML strings cannot represent must fail with the
        // typed Serialize variant, never a panic or lossy rewrite.
        let snapshot = SessionSnapshot {
            open: vec![PathBuf::from(std::ffi::OsString::from_vec(vec![0xFF]))],
            ..SessionSnapshot::default()
        };
        let err = snapshot
            .to_toml_string()
            .expect_err("non-UTF-8 path cannot serialize");
        assert!(
            matches!(err, SessionTomlError::Serialize(_)),
            "unexpected error: {err:?}"
        );

        // save_session surfaces the same typed error wrapped as
        // SessionStoreError::Toml and creates no file.
        let dir = unique_temp_dir("nonutf8");
        let path = dir.join("session.toml");
        let err = save_session(&path, &snapshot).expect_err("save must fail");
        assert!(
            matches!(err, SessionStoreError::Toml(SessionTomlError::Serialize(_))),
            "unexpected error: {err:?}"
        );
        assert!(!path.exists(), "failed save leaves no file behind");
    }
}
