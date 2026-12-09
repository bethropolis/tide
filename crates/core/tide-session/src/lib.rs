//! tide-session: open-document / session state model.
//!
//! A pure value type tracking three things:
//!
//! * the set of open paths, in the order they were first opened
//!   ([`Session::open_paths`]);
//! * the most-recently-used order ([`Session::mru_paths`],
//!   most-recent first), updated by [`open`](Session::open) and
//!   [`set_active`](Session::set_active);
//! * the active path ([`Session::active_path`]).
//!
//! Invariants: every open path appears exactly once in both lists;
//! `active` is either `None` (no open paths) or one of the open paths.
//! Closing the active path activates the most-recent remaining path.

#![forbid(unsafe_code)]

use std::path::{Path, PathBuf};

/// Open-document session state.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Session {
    /// Open paths in first-opened order.
    open: Vec<PathBuf>,
    /// Open paths, most-recently-used first.
    mru: Vec<PathBuf>,
    /// Currently active path, if any.
    active: Option<PathBuf>,
}

impl Session {
    /// Creates an empty session.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Opens `path` and makes it active (and most-recently-used).
    ///
    /// Returns `true` if `path` was newly opened, `false` if it was
    /// already open (in which case only recency/active are updated; its
    /// position in [`open_paths`](Self::open_paths) is unchanged).
    pub fn open(&mut self, path: impl Into<PathBuf>) -> bool {
        let path = path.into();
        let is_new = !self.open.contains(&path);
        if is_new {
            self.open.push(path.clone());
        }
        self.touch_mru(&path);
        self.active = Some(path);
        is_new
    }

    /// Makes an already-open `path` active and most-recently-used.
    ///
    /// Returns `false` (and changes nothing) if `path` is not open.
    pub fn set_active(&mut self, path: &Path) -> bool {
        if !self.open.iter().any(|p| p == path) {
            return false;
        }
        self.touch_mru(path);
        self.active = Some(path.to_path_buf());
        true
    }

    /// Closes `path`. Returns `true` if it was open.
    ///
    /// If the closed path was active, the most-recent remaining path
    /// becomes active (or `None` if none remain).
    pub fn close(&mut self, path: &Path) -> bool {
        let Some(index) = self.open.iter().position(|p| p == path) else {
            return false;
        };
        self.open.remove(index);
        if let Some(mru_index) = self.mru.iter().position(|p| p == path) {
            self.mru.remove(mru_index);
        }
        if self.active.as_deref() == Some(path) {
            self.active = self.mru.first().cloned();
        }
        true
    }

    /// Closes the active path, if any, and returns it.
    pub fn close_active(&mut self) -> Option<PathBuf> {
        let active = self.active.clone()?;
        if self.close(&active) {
            Some(active)
        } else {
            None
        }
    }

    /// Open paths in first-opened order.
    #[must_use]
    pub fn open_paths(&self) -> &[PathBuf] {
        &self.open
    }

    /// Open paths in most-recently-used order (index `0` is most recent).
    #[must_use]
    pub fn mru_paths(&self) -> &[PathBuf] {
        &self.mru
    }

    /// The active path, if any path is open.
    #[must_use]
    pub fn active_path(&self) -> Option<&Path> {
        self.active.as_deref()
    }

    /// Whether `path` is currently open.
    #[must_use]
    pub fn is_open(&self, path: &Path) -> bool {
        self.open.iter().any(|p| p == path)
    }

    /// Number of open paths.
    #[must_use]
    pub fn len(&self) -> usize {
        self.open.len()
    }

    /// Whether no paths are open.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.open.is_empty()
    }

    fn touch_mru(&mut self, path: &Path) {
        if let Some(index) = self.mru.iter().position(|p| p == path) {
            self.mru.remove(index);
        }
        self.mru.insert(0, path.to_path_buf());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(list: &[PathBuf]) -> Vec<String> {
        list.iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn open_tracks_active_and_mru() {
        let mut s = Session::new();
        assert!(s.is_empty());
        assert_eq!(s.active_path(), None);

        assert!(s.open("/docs/a.md"));
        assert!(s.open("/docs/b.md"));
        assert!(s.open("/docs/c.md"));

        assert_eq!(s.len(), 3);
        assert_eq!(s.active_path(), Some(Path::new("/docs/c.md")));
        // Open order = first-opened order; MRU = most-recent first.
        assert_eq!(
            paths(s.open_paths()),
            ["/docs/a.md", "/docs/b.md", "/docs/c.md"]
        );
        assert_eq!(
            paths(s.mru_paths()),
            ["/docs/c.md", "/docs/b.md", "/docs/a.md"]
        );
        assert!(s.is_open(Path::new("/docs/a.md")));
    }

    #[test]
    fn reopen_moves_to_mru_front_without_duplicating() {
        let mut s = Session::new();
        s.open("/a");
        s.open("/b");
        s.open("/c");

        assert!(!s.open("/a"), "already open");
        assert_eq!(s.len(), 3);
        assert_eq!(paths(s.open_paths()), ["/a", "/b", "/c"]);
        assert_eq!(paths(s.mru_paths()), ["/a", "/c", "/b"]);
        assert_eq!(s.active_path(), Some(Path::new("/a")));
    }

    #[test]
    fn set_active_only_for_open_paths() {
        let mut s = Session::new();
        s.open("/a");
        s.open("/b");
        s.open("/c");

        assert!(!s.set_active(Path::new("/missing")));
        assert_eq!(s.active_path(), Some(Path::new("/c")));

        assert!(s.set_active(Path::new("/a")));
        assert_eq!(s.active_path(), Some(Path::new("/a")));
        assert_eq!(paths(s.mru_paths()), ["/a", "/c", "/b"]);
    }

    #[test]
    fn closing_active_falls_back_to_mru() {
        let mut s = Session::new();
        s.open("/a");
        s.open("/b");
        s.open("/c");
        s.set_active(Path::new("/a")); // MRU: a, c, b

        assert!(s.close(Path::new("/a")));
        assert_eq!(s.active_path(), Some(Path::new("/c")));
        assert_eq!(paths(s.open_paths()), ["/b", "/c"]);
        assert_eq!(paths(s.mru_paths()), ["/c", "/b"]);

        // Closing a non-active path leaves the active path alone.
        assert!(s.close(Path::new("/b")));
        assert_eq!(s.active_path(), Some(Path::new("/c")));

        assert!(!s.close(Path::new("/b")), "already closed");
        assert!(s.close(Path::new("/c")));
        assert_eq!(s.active_path(), None);
        assert!(s.is_empty());
    }

    #[test]
    fn close_active() {
        let mut s = Session::new();
        assert_eq!(s.close_active(), None);
        s.open("/a");
        s.open("/b");
        assert_eq!(s.close_active(), Some(PathBuf::from("/b")));
        assert_eq!(s.active_path(), Some(Path::new("/a")));
        assert_eq!(s.close_active(), Some(PathBuf::from("/a")));
        assert_eq!(s.close_active(), None);
    }
}
