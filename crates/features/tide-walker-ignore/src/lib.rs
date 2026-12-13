//! tide-walker-ignore: [`ignore`]-crate-backed [`Walker`].
//!
//! Honours `.gitignore` (and `.ignore` / `.git/info/exclude`) files found
//! under the walk root. Unlike ripgrep's default, a `.git` directory is
//! *not* required for `.gitignore` rules to apply (`require_git(false)`),
//! which makes the walker usable on plain folders. Parent-directory and
//! global gitignore files are intentionally not consulted, so results
//! depend only on the tree under the root.
//!
//! Provider (`ignore`) types and errors stay inside this crate; callers
//! only see the [`tide_walker_api`] contract.

#![forbid(unsafe_code)]

use std::fs;
use std::path::Path;

use tide_walker_api::{FileKind, WalkEntry, WalkError, WalkOptions, WalkSort, Walker};

/// A [`Walker`] backed by the `ignore` crate.
#[derive(Debug, Default, Clone, Copy)]
pub struct IgnoreWalker;

impl IgnoreWalker {
    /// Creates a new `IgnoreWalker`.
    #[must_use]
    pub fn new() -> Self {
        Self
    }
}

fn kind_of(file_type: fs::FileType) -> FileKind {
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

impl Walker for IgnoreWalker {
    fn walk(&self, root: &Path, options: &WalkOptions) -> Result<Vec<WalkEntry>, WalkError> {
        // Follow symlinks for the root itself: a symlinked directory is a
        // sensible walk root even when follow_links is off for children.
        let root_metadata = fs::metadata(root).map_err(|e| WalkError::from_io(root, e))?;

        if options.max_entries == Some(0) {
            return Ok(Vec::new());
        }
        if !root_metadata.is_dir() {
            // Single-file root: yield it as the only entry (depth 0),
            // unless a zero max_depth excludes depth 0 itself.
            if options.max_depth == Some(0) {
                return Ok(Vec::new());
            }
            return Ok(vec![WalkEntry {
                path: root.to_path_buf(),
                depth: 0,
                kind: kind_of(root_metadata.file_type()),
            }]);
        }

        let mut builder = ignore::WalkBuilder::new(root);
        builder
            .max_depth(options.max_depth)
            .follow_links(options.follow_links)
            .hidden(!options.include_hidden)
            .git_ignore(options.respect_ignore_files)
            .git_global(false)
            .git_exclude(options.respect_ignore_files)
            .ignore(options.respect_ignore_files)
            .parents(false)
            .require_git(false);
        match options.sort {
            WalkSort::None => {}
            WalkSort::PathAscending => {
                builder.sort_by_file_path(|a, b| a.cmp(b));
            }
            WalkSort::PathDescending => {
                builder.sort_by_file_path(|a, b| b.cmp(a));
            }
        }

        let mut entries = Vec::new();
        for result in builder.build() {
            // B11: a mid-traversal failure (one unreadable
            // subdirectory — common under macOS-protected folders —
            // a vanishing entry, a symlink loop child) skips that
            // entry and continues with the rest of the tree instead
            // of aborting the whole walk into a flat fallback. The
            // root itself is still validated up front
            // (`root_metadata` above), so a missing root errors.
            let Ok(entry) = result else {
                continue;
            };
            if let Some(err) = entry.error()
                && !err.is_partial()
            {
                // Non-partial per-entry errors skip just this entry;
                // partial (ignore-file) errors keep the entry, as
                // before.
                continue;
            }
            let depth = entry.depth();
            if depth == 0 {
                continue; // the root itself is never yielded
            }
            let kind = entry.file_type().map_or(FileKind::Other, kind_of);
            entries.push(WalkEntry {
                path: entry.into_path(),
                depth,
                kind,
            });
            if let Some(max) = options.max_entries
                && entries.len() >= max
            {
                break;
            }
        }
        Ok(entries)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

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
                "tide-walker-ignore-test-{label}-{}-{nanos}-{n}",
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

    fn rel_paths(root: &Path, entries: &[WalkEntry]) -> Vec<String> {
        let mut out: Vec<String> = entries
            .iter()
            .map(|e| {
                e.path
                    .strip_prefix(root)
                    .expect("entry under root")
                    .to_string_lossy()
                    .replace('\\', "/")
            })
            .collect();
        out.sort();
        out
    }

    /// Fixture:
    /// ```text
    /// keep.txt
    /// ignored.txt        (.gitignore)
    /// app.log            (.gitignore: *.log)
    /// .hidden.txt
    /// src/main.rs
    /// src/notes.log      (.gitignore: *.log)
    /// ignored_dir/secret.txt  (.gitignore: ignored_dir/)
    /// ```
    fn fixture(label: &str) -> TempDir {
        let dir = TempDir::new(label);
        fs::write(
            dir.path.join(".gitignore"),
            "ignored.txt\n*.log\nignored_dir/\n",
        )
        .expect("write gitignore");
        fs::write(dir.path.join("keep.txt"), b"keep").expect("write keep");
        fs::write(dir.path.join("ignored.txt"), b"x").expect("write ignored");
        fs::write(dir.path.join("app.log"), b"x").expect("write log");
        fs::write(dir.path.join(".hidden.txt"), b"x").expect("write hidden");
        fs::create_dir(dir.path.join("src")).expect("mkdir src");
        fs::write(dir.path.join("src").join("main.rs"), b"fn main() {}").expect("write main");
        fs::write(dir.path.join("src").join("notes.log"), b"x").expect("write notes");
        fs::create_dir(dir.path.join("ignored_dir")).expect("mkdir ignored");
        fs::write(dir.path.join("ignored_dir").join("secret.txt"), b"x").expect("write secret");
        dir
    }

    #[test]
    fn respects_gitignore() {
        let walker = IgnoreWalker::new();
        let dir = fixture("gitignore");
        let entries = walker
            .walk(&dir.path, &WalkOptions::default())
            .expect("walk");
        let rel = rel_paths(&dir.path, &entries);
        // .gitignore itself is hidden (dotfile) and excluded by default;
        // ignored files/dirs/logs are excluded by .gitignore rules.
        assert_eq!(rel, vec!["keep.txt", "src", "src/main.rs"]);
        // Depths: direct children are 1.
        for e in &entries {
            if e.path.ends_with("keep.txt") || e.path.ends_with("src") {
                assert_eq!(e.depth, 1, "entry {:?}", e.path);
            }
            if e.path.ends_with("main.rs") {
                assert_eq!(e.depth, 2);
                assert!(!e.is_dir());
            }
        }
    }

    #[test]
    fn include_hidden_shows_dotfiles_but_not_ignored() {
        let walker = IgnoreWalker::new();
        let dir = fixture("hidden");
        let entries = walker
            .walk(&dir.path, &WalkOptions::default().with_include_hidden(true))
            .expect("walk");
        let rel = rel_paths(&dir.path, &entries);
        assert!(rel.contains(&".hidden.txt".to_string()), "got {rel:?}");
        assert!(rel.contains(&".gitignore".to_string()), "got {rel:?}");
        assert!(!rel.contains(&"ignored.txt".to_string()), "got {rel:?}");
        assert!(!rel.iter().any(|p| p.starts_with("ignored_dir")));
    }

    #[test]
    fn max_depth_and_max_entries() {
        let walker = IgnoreWalker::new();
        let dir = fixture("limits");

        let shallow = walker
            .walk(&dir.path, &WalkOptions::default().with_max_depth(1))
            .expect("walk shallow");
        assert_eq!(rel_paths(&dir.path, &shallow), vec!["keep.txt", "src"]);

        let none = walker
            .walk(&dir.path, &WalkOptions::default().with_max_depth(0))
            .expect("walk depth 0");
        assert!(none.is_empty());

        let limited = walker
            .walk(&dir.path, &WalkOptions::default().with_max_entries(2))
            .expect("walk limited");
        assert_eq!(limited.len(), 2);

        let zero = walker
            .walk(&dir.path, &WalkOptions::default().with_max_entries(0))
            .expect("walk zero");
        assert!(zero.is_empty());
    }

    #[test]
    fn respect_ignore_files_false_includes_ignored_paths() {
        let walker = IgnoreWalker::new();
        let dir = fixture("no-ignore");
        let entries = walker
            .walk(
                &dir.path,
                &WalkOptions::default().with_respect_ignore_files(false),
            )
            .expect("walk");
        let rel = rel_paths(&dir.path, &entries);
        // Ignore rules are off, but hidden files are still excluded.
        for expected in [
            "ignored.txt",
            "app.log",
            "ignored_dir",
            "ignored_dir/secret.txt",
            "src/notes.log",
        ] {
            assert!(rel.contains(&expected.to_string()), "{expected} in {rel:?}");
        }
        assert!(!rel.contains(&".hidden.txt".to_string()), "{rel:?}");
        assert!(!rel.contains(&".gitignore".to_string()), "{rel:?}");
    }

    #[test]
    fn descending_sort_reverses_ascending_order() {
        let walker = IgnoreWalker::new();
        let dir = fixture("sort");
        let asc = walker
            .walk(&dir.path, &WalkOptions::default())
            .expect("walk asc");
        let desc = walker
            .walk(
                &dir.path,
                &WalkOptions::default().with_sort(WalkSort::PathDescending),
            )
            .expect("walk desc");
        assert_eq!(asc.len(), desc.len());
        assert!(asc.len() > 1, "fixture needs >1 entry: {asc:?}");
        // `ignore` sorts siblings within each directory, and a directory
        // is always visited before its contents, so descending order is
        // NOT the exact global reverse of ascending (that would put
        // `src/main.rs` before its parent `src`).
        let ordered = |entries: &[WalkEntry]| -> Vec<String> {
            entries
                .iter()
                .map(|e| {
                    e.path
                        .strip_prefix(&dir.path)
                        .expect("entry under root")
                        .to_string_lossy()
                        .replace('\\', "/")
                })
                .collect()
        };
        assert_eq!(ordered(&asc), ["keep.txt", "src", "src/main.rs"]);
        assert_eq!(ordered(&desc), ["src", "src/main.rs", "keep.txt"]);
    }

    #[cfg(unix)]
    #[test]
    fn follow_links_descends_into_symlinked_dir() {
        let walker = IgnoreWalker::new();
        let dir = TempDir::new("links");
        fs::create_dir(dir.path.join("real")).expect("mkdir real");
        fs::write(dir.path.join("real").join("inside.txt"), b"x").expect("write inside");
        std::os::unix::fs::symlink(dir.path.join("real"), dir.path.join("link"))
            .expect("symlink dir");

        let no_follow = walker
            .walk(&dir.path, &WalkOptions::default())
            .expect("walk no follow");
        let descended_via_link = no_follow
            .iter()
            .any(|e| e.path.to_string_lossy().contains("/link/"));
        assert!(
            !descended_via_link,
            "must not descend through link: {no_follow:?}"
        );
        // The link itself is reported as a symlink, not as a file.
        let link = no_follow
            .iter()
            .find(|e| e.path.file_name().is_some_and(|n| n == "link"))
            .expect("link entry");
        assert!(
            link.is_symlink() && !link.is_file() && !link.is_dir(),
            "{link:?}"
        );

        let follow = walker
            .walk(&dir.path, &WalkOptions::default().with_follow_links(true))
            .expect("walk follow");
        let via_link = follow
            .iter()
            .any(|e| e.path.to_string_lossy().contains("/link/inside.txt"));
        assert!(via_link, "must descend through link: {follow:?}");
    }

    #[test]
    fn missing_root_is_root_not_found() {
        let walker = IgnoreWalker::new();
        let dir = TempDir::new("missing");
        let missing = dir.path.join("no-such-dir");
        let err = walker
            .walk(&missing, &WalkOptions::default())
            .expect_err("must fail");
        assert!(matches!(err, WalkError::NotFound { .. }), "got {err:?}");
    }

    #[test]
    fn sort_none_returns_the_full_set() {
        let walker = IgnoreWalker::new();
        let dir = fixture("sort-none");
        let unsorted = walker
            .walk(&dir.path, &WalkOptions::default().with_sort(WalkSort::None))
            .expect("walk unsorted");
        let sorted = walker
            .walk(&dir.path, &WalkOptions::default())
            .expect("walk sorted");
        // Order is unspecified for `None`, but the entry set must match.
        assert_eq!(
            rel_paths(&dir.path, &unsorted),
            rel_paths(&dir.path, &sorted)
        );
        assert_eq!(unsorted.len(), 3);
        // Depths/kinds still describe each entry regardless of order.
        for entry in &unsorted {
            let rel = entry
                .path
                .strip_prefix(&dir.path)
                .expect("under root")
                .to_string_lossy()
                .replace('\\', "/");
            match rel.as_str() {
                "src" => assert!(entry.is_dir() && entry.depth == 1, "{rel}"),
                "src/main.rs" => assert!(!entry.is_dir() && entry.depth == 2, "{rel}"),
                "keep.txt" => assert!(!entry.is_dir() && entry.depth == 1, "{rel}"),
                other => panic!("unexpected entry {other}"),
            }
        }
    }

    #[test]
    fn max_entries_truncates_in_descending_traversal_order() {
        let walker = IgnoreWalker::new();
        let dir = fixture("desc-limit");
        let desc = |max: usize| {
            walker
                .walk(
                    &dir.path,
                    &WalkOptions::default()
                        .with_sort(WalkSort::PathDescending)
                        .with_max_entries(max),
                )
                .expect("walk desc limited")
        };
        // Descending traversal visits `src` (and its child) before
        // `keep.txt`, so truncation keeps that prefix of the traversal.
        let one = desc(1);
        assert_eq!(rel_paths(&dir.path, &one), vec!["src"]);
        assert_eq!(
            one.iter()
                .map(|e| e.path.file_name().expect("name").to_string_lossy())
                .collect::<Vec<_>>(),
            vec!["src"]
        );
        let two = desc(2);
        assert_eq!(two.len(), 2);
        let names: Vec<String> = two
            .iter()
            .map(|e| {
                e.path
                    .strip_prefix(&dir.path)
                    .expect("under root")
                    .to_string_lossy()
                    .replace('\\', "/")
            })
            .collect();
        assert_eq!(names, vec!["src", "src/main.rs"]);
        // A limit above the entry count returns everything.
        assert_eq!(desc(99).len(), 3);
    }

    #[test]
    fn single_file_root_yields_only_that_file_at_depth_zero() {
        let walker = IgnoreWalker::new();
        let dir = fixture("file-root");
        let file = dir.path.join("keep.txt");
        let entries = walker
            .walk(&file, &WalkOptions::default())
            .expect("walk file root");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].path, file);
        assert_eq!(entries[0].depth, 0);
        assert!(!entries[0].is_dir());
        assert!(entries[0].is_file());
        // max_depth = 0 excludes even the depth-0 file root.
        let shallow = walker
            .walk(&file, &WalkOptions::default().with_max_depth(0))
            .expect("walk depth0 file");
        assert!(shallow.is_empty(), "{shallow:?}");
        // max_entries = 0 still yields nothing, even for a file root.
        let none = walker
            .walk(&file, &WalkOptions::default().with_max_entries(0))
            .expect("walk zero");
        assert!(none.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_root_is_walked_even_without_follow_links() {
        let walker = IgnoreWalker::new();
        let dir = TempDir::new("link-root");
        fs::create_dir(dir.path.join("real")).expect("mkdir real");
        fs::write(dir.path.join("real").join("inside.txt"), b"x").expect("write inside");
        fs::create_dir(dir.path.join("real").join("nested")).expect("mkdir nested");
        let link_root = dir.path.join("link-root");
        std::os::unix::fs::symlink(dir.path.join("real"), &link_root).expect("symlink root");

        // follow_links = false: the root itself is still followed (see
        // the walker docs), only links *below* the root are not descended.
        let entries = walker
            .walk(&link_root, &WalkOptions::default())
            .expect("walk symlinked root");
        let names: Vec<String> = entries
            .iter()
            .map(|e| {
                e.path
                    .file_name()
                    .expect("name")
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert!(names.contains(&"inside.txt".to_string()), "got {entries:?}");
        assert!(names.contains(&"nested".to_string()), "got {entries:?}");
        for entry in &entries {
            assert!(
                entry.depth >= 1,
                "root itself must not be yielded: {entry:?}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn unreadable_subdirectory_is_skipped_not_fatal() {
        use std::os::unix::fs::PermissionsExt;

        let walker = IgnoreWalker::new();
        let dir = TempDir::new("unreadable");
        fs::write(dir.path.join("keep.txt"), b"x").expect("write keep");
        let secret = dir.path.join("secret");
        fs::create_dir(&secret).expect("mkdir secret");
        fs::write(secret.join("hidden.txt"), b"x").expect("write hidden");
        fs::set_permissions(&secret, fs::Permissions::from_mode(0o000)).expect("chmod 000");
        if fs::read_dir(&secret).is_ok() {
            // Permission bits are not enforced for this process
            // (e.g. running as root): nothing to prove here.
            fs::set_permissions(&secret, fs::Permissions::from_mode(0o700)).expect("chmod back");
            return;
        }

        let entries = walker
            .walk(&dir.path, &WalkOptions::default())
            .expect("walk must survive one unreadable subdirectory");

        // Restore permissions so TempDir cleanup can remove the tree.
        fs::set_permissions(&secret, fs::Permissions::from_mode(0o700)).expect("chmod back");

        let rel = rel_paths(&dir.path, &entries);
        assert!(rel.contains(&"keep.txt".to_string()), "got {rel:?}");
        assert!(
            !rel.iter().any(|p| p.contains("hidden.txt")),
            "unreadable contents stay out: {rel:?}"
        );
    }
}
