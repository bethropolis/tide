//! tide-walker-api: Tide-owned directory traversal contract.
//!
//! A [`Walker`] yields [`WalkEntry`] values for everything under a root
//! directory. Provider implementations (such as `tide-walker-ignore` on
//! top of the `ignore` crate) stay behind this contract.

#![forbid(unsafe_code)]

use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};

/// Error returned by [`Walker::walk`].
#[derive(Debug, thiserror::Error)]
pub enum WalkError {
    /// The walk root does not exist.
    #[error("walk root not found: {}", path.display())]
    RootNotFound {
        /// Root path that was not found.
        path: PathBuf,
    },
    /// An I/O failure while walking.
    #[error("I/O error while walking {}: {source}", path.display())]
    Io {
        /// Path associated with the failure (may be an ancestor of the
        /// entry that failed).
        path: PathBuf,
        /// Underlying I/O error.
        #[source]
        source: io::Error,
    },
    /// A non-I/O failure reported by the provider.
    #[error("walk error: {message}")]
    Other {
        /// Path associated with the failure, if known.
        path: Option<PathBuf>,
        /// Provider-provided description.
        message: String,
    },
}

impl WalkError {
    /// Maps an [`io::Error`] for `path` onto a `WalkError`
    /// (`NotFound` becomes [`WalkError::RootNotFound`]).
    #[must_use]
    pub fn from_io(path: impl Into<PathBuf>, source: io::Error) -> Self {
        let path = path.into();
        if source.kind() == io::ErrorKind::NotFound {
            Self::RootNotFound { path }
        } else {
            Self::Io { path, source }
        }
    }

    /// Returns the path associated with this error, if known.
    #[must_use]
    pub fn path(&self) -> Option<&Path> {
        match self {
            Self::RootNotFound { path } | Self::Io { path, .. } => Some(path),
            Self::Other { path, .. } => path.as_deref(),
        }
    }
}

/// Order in which [`Walker::walk`] yields entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WalkSort {
    /// Provider-defined traversal order (no sorting guarantee).
    None,
    /// Ascending full-path order within each directory. This is the
    /// default, preserving the order `tide-walker-ignore`-style
    /// providers have always produced.
    #[default]
    PathAscending,
    /// Descending full-path order within each directory.
    PathDescending,
}

/// Options controlling a [`Walker::walk`] traversal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WalkOptions {
    /// Maximum depth to descend to, where the root is depth `0` and its
    /// direct children are depth `1`. `Some(1)` therefore yields only
    /// direct children, `Some(0)` yields nothing (the root itself is
    /// never yielded), and `None` is unbounded.
    pub max_depth: Option<usize>,
    /// Maximum number of entries to yield. `Some(0)` yields nothing and
    /// `None` is unbounded. Truncation happens in traversal order.
    pub max_entries: Option<usize>,
    /// Whether symbolic links to directories are followed.
    pub follow_links: bool,
    /// Whether hidden entries (names starting with `.`) are included.
    /// The root itself is unaffected.
    pub include_hidden: bool,
    /// Whether ignore files found under the root (for example
    /// `.gitignore`, `.ignore`, `.git/info/exclude`) should be honoured.
    /// Providers without ignore-file support may ignore this flag.
    /// Defaults to `true`.
    pub respect_ignore_files: bool,
    /// Order in which entries are yielded. Defaults to
    /// [`WalkSort::PathAscending`].
    pub sort: WalkSort,
}

impl Default for WalkOptions {
    fn default() -> Self {
        Self {
            max_depth: None,
            max_entries: None,
            follow_links: false,
            include_hidden: false,
            respect_ignore_files: true,
            sort: WalkSort::PathAscending,
        }
    }
}

impl WalkOptions {
    /// Creates options with no limits, hidden entries excluded, and
    /// ignore files honoured (see [`WalkOptions::default`]).
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets [`max_depth`](Self::max_depth) and returns `self`.
    #[must_use]
    pub fn with_max_depth(mut self, max_depth: Option<usize>) -> Self {
        self.max_depth = max_depth;
        self
    }

    /// Sets [`max_entries`](Self::max_entries) and returns `self`.
    #[must_use]
    pub fn with_max_entries(mut self, max_entries: Option<usize>) -> Self {
        self.max_entries = max_entries;
        self
    }

    /// Sets the [`follow_links`](Self::follow_links) flag and returns `self`.
    #[must_use]
    pub fn with_follow_links(mut self, follow_links: bool) -> Self {
        self.follow_links = follow_links;
        self
    }

    /// Sets the [`include_hidden`](Self::include_hidden) flag and returns `self`.
    #[must_use]
    pub fn with_include_hidden(mut self, include_hidden: bool) -> Self {
        self.include_hidden = include_hidden;
        self
    }

    /// Sets [`respect_ignore_files`](Self::respect_ignore_files) and returns `self`.
    #[must_use]
    pub fn with_respect_ignore_files(mut self, respect_ignore_files: bool) -> Self {
        self.respect_ignore_files = respect_ignore_files;
        self
    }

    /// Sets [`sort`](Self::sort) and returns `self`.
    #[must_use]
    pub fn with_sort(mut self, sort: WalkSort) -> Self {
        self.sort = sort;
        self
    }
}

/// One entry yielded by a walk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WalkEntry {
    /// Full path of the entry.
    pub path: PathBuf,
    /// Depth relative to the walk root: direct children of the root are
    /// depth `1`, their children depth `2`, and so on. (The root itself,
    /// depth `0`, is never yielded.)
    pub depth: usize,
    /// Whether this entry is a directory. A symlink to a directory only
    /// counts when the walker follows links and reports the target type.
    pub is_dir: bool,
}

impl WalkEntry {
    /// Whether this entry is not a directory.
    #[must_use]
    pub fn is_file(&self) -> bool {
        !self.is_dir
    }

    /// Final component of `path`, if it has one.
    #[must_use]
    pub fn name(&self) -> Option<&OsStr> {
        self.path.file_name()
    }
}

/// The Tide traversal contract.
pub trait Walker {
    /// Walks `root` according to `options`, yielding every entry below
    /// `root` (never `root` itself). If `root` is a file, implementations
    /// yield that file as the sole entry at depth `0`.
    ///
    /// Implementations may additionally honour ignore files (for example
    /// `.gitignore`); see the implementation crate's documentation.
    ///
    /// # Errors
    /// Returns [`WalkError::RootNotFound`] if `root` does not exist, and
    /// a `WalkError` on the first provider/IO failure encountered during
    /// traversal (no partial results are returned).
    fn walk(&self, root: &Path, options: &WalkOptions) -> Result<Vec<WalkEntry>, WalkError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_preserve_historical_shape() {
        let opts = WalkOptions::default();
        assert_eq!(opts.max_depth, None);
        assert_eq!(opts.max_entries, None);
        assert!(!opts.follow_links);
        assert!(!opts.include_hidden);
        assert!(opts.respect_ignore_files);
        assert_eq!(opts.sort, WalkSort::PathAscending);
        assert_eq!(WalkOptions::new(), opts);
    }

    #[test]
    fn builders_set_each_field() {
        let opts = WalkOptions::new()
            .with_max_depth(Some(2))
            .with_max_entries(Some(9))
            .with_follow_links(true)
            .with_include_hidden(true)
            .with_respect_ignore_files(false)
            .with_sort(WalkSort::PathDescending);
        assert_eq!(opts.max_depth, Some(2));
        assert_eq!(opts.max_entries, Some(9));
        assert!(opts.follow_links);
        assert!(opts.include_hidden);
        assert!(!opts.respect_ignore_files);
        assert_eq!(opts.sort, WalkSort::PathDescending);
    }

    #[test]
    fn walk_entry_helpers_and_error_path() {
        let entry = WalkEntry {
            path: PathBuf::from("/r/src/main.rs"),
            depth: 2,
            is_dir: false,
        };
        assert!(entry.is_file());
        assert_eq!(
            entry.name().map(|n| n.to_string_lossy()),
            Some("main.rs".into())
        );

        let err = WalkError::from_io(
            "/r/missing",
            io::Error::new(io::ErrorKind::NotFound, "gone"),
        );
        assert!(matches!(err, WalkError::RootNotFound { .. }));
        assert_eq!(err.path(), Some(Path::new("/r/missing")));
        let other = WalkError::Other {
            path: None,
            message: "boom".to_string(),
        };
        assert_eq!(other.path(), None);
    }

    #[test]
    fn non_not_found_io_and_other_error_paths() {
        let err = WalkError::from_io(
            "/r/denied",
            io::Error::new(io::ErrorKind::PermissionDenied, "denied"),
        );
        assert!(matches!(err, WalkError::Io { .. }), "{err:?}");
        assert_eq!(err.path(), Some(Path::new("/r/denied")));
        assert!(err.to_string().contains("denied"), "{err}");

        let with_path = WalkError::Other {
            path: Some(PathBuf::from("/r/loop")),
            message: "loop".to_string(),
        };
        assert_eq!(with_path.path(), Some(Path::new("/r/loop")));
    }

    #[test]
    fn walk_entry_helpers_cover_directories_and_root_paths() {
        let dir = WalkEntry {
            path: PathBuf::from("/r/src"),
            depth: 1,
            is_dir: true,
        };
        assert!(!dir.is_file());
        assert_eq!(dir.name().and_then(|n| n.to_str()), Some("src"));

        // A root path has no file name.
        let root = WalkEntry {
            path: PathBuf::from("/"),
            depth: 0,
            is_dir: true,
        };
        assert_eq!(root.name(), None);
        assert!(!root.is_file());
    }

    #[test]
    fn walk_sort_default_is_ascending() {
        assert_eq!(WalkSort::default(), WalkSort::PathAscending);
        assert_eq!(
            WalkOptions::new().with_sort(WalkSort::None).sort,
            WalkSort::None
        );
    }
}
