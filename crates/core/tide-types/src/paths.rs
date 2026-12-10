//! Pure path-resolution and list-sanitisation helpers shared by the
//! state-persistence crates (`tide-session`, `tide-workspace`).
//!
//! Only pure functions live here (no environment or filesystem access):
//! callers inject `XDG_CONFIG_HOME` / `HOME` values and own all I/O.

use std::path::{Path, PathBuf};

/// Resolves the base config directory from injected
/// `XDG_CONFIG_HOME` / `HOME` values (pure; no environment access):
/// a non-empty XDG value wins, otherwise `$HOME/.config`, otherwise
/// `None`.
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

/// Path of `file_name` under an already-resolved config directory: pure.
/// `Some(dir)` yields `<dir>/tide/<file_name>`; `None` (or an empty
/// path) yields the `./.tide/<file_name>` fallback.
#[must_use]
pub fn config_file_path(config_dir: Option<&Path>, file_name: &str) -> PathBuf {
    match config_dir.filter(|p| !p.as_os_str().is_empty()) {
        Some(dir) => dir.join("tide").join(file_name),
        None => PathBuf::from(".tide").join(file_name),
    }
}

/// De-duplicates `paths` keeping the first occurrence of each path
/// (lexical [`Path`] equality), preserving order. The shared
/// sanitisation step behind session/workspace restore.
#[must_use]
pub fn dedup_paths(paths: impl IntoIterator<Item = PathBuf>) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    for path in paths {
        if !out.contains(&path) {
            out.push(path);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn config_file_path_resolution() {
        assert_eq!(
            config_file_path(Some(Path::new("/cfg")), "session.toml"),
            PathBuf::from("/cfg/tide/session.toml")
        );
        assert_eq!(
            config_file_path(None, "session.toml"),
            PathBuf::from(".tide/session.toml")
        );
        assert_eq!(
            config_file_path(Some(Path::new("")), "session.toml"),
            PathBuf::from(".tide/session.toml"),
            "empty injected dir falls back like None"
        );
    }

    #[test]
    fn dedup_paths_keeps_first_seen_order() {
        assert_eq!(
            dedup_paths([
                PathBuf::from("/a"),
                PathBuf::from("/b"),
                PathBuf::from("/a/")
            ]),
            [PathBuf::from("/a"), PathBuf::from("/b")]
        );
        assert!(dedup_paths([] as [PathBuf; 0]).is_empty());
    }
}
