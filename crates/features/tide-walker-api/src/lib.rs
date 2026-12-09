//! tide-walker-api: Tide-owned directory traversal contract.
//!
//! A [`Walker`] yields [`WalkEntry`] values for everything under a root
//! directory. Provider implementations (such as `tide-walker-ignore` on
//! top of the `ignore` crate) stay behind this contract.

#![forbid(unsafe_code)]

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
}

/// Options controlling a [`Walker::walk`] traversal.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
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
}

impl WalkOptions {
    /// Creates options with no limits and hidden entries excluded.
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
