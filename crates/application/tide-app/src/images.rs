//! Shared block-image resolver (off-thread doc §3.5 slice 3).
//!
//! Owns the injected [`ImageLoader`] plus the bounded decoded-image
//! cache (LRU, [`MAX_CACHED_IMAGES`] entries, failures negative-cached)
//! behind interior mutability, so ONE instance can serve both the
//! app-thread synchronous refresh path and the off-thread render
//! worker: the composition root constructs a single
//! `Arc<ImageResolver>`, clones it into the `App`
//! (`with_image_resolver`) and rides a clone on every
//! [`RenderRequest`](crate::RenderRequest) to the worker, whose
//! `RenderService` resolves against that same loader+cache (no
//! duplicate caches that diverge, no per-thread decode caches).
//! The bound document path is *not* captured here: callers pass it
//! per resolve (the app's live path on sync refreshes, the
//! request's `bound_path` snapshot worker-side), so resolution
//! never borrows `App` state and is safe to run on any thread.
//!
//! Collection mirrors the predicate in tide-layout's
//! `pending_image_slot`: a paragraph or blockquote block whose
//! inlines are exactly one `Image` span with a destination and
//! whose block text is exactly that span's text — the text check
//! is what keeps mixed prose (`See ![a](i.png) end`, whose block
//! text carries the surrounding words) out. Destinations are
//! deduplicated in document order.
//!
//! Safety/performance (guide §8.1): only local files are ever
//! touched — destinations containing `://` (remote), empty once
//! any `#fragment` is stripped, or relative with no bound
//! document path are rejected before any filesystem or loader
//! call. `data:` destinations (case-insensitive) are the one
//! non-file exception: they are accepted as
//! [`ImageSource::Data`] (raw URI forwarded to the loader, which
//! decodes it behind its own size caps — see `ImageSource`)
//! after a media-type allowlist and the
//! [`MAX_DATA_URI_CHARS`](crate::types::MAX_DATA_URI_CHARS)
//! pre-rejection bound memory. Everything else resolves against
//! the bound document's parent directory and must pass
//! `metadata` before the loader is invoked, so missing files
//! never reach the decoder.
//!
//! Cache validity for path sources is the `(modified, len,
//! target)` triple from the metadata taken *before* the load,
//! keyed by resolved path; for data sources it is the stored
//! full URI compared for equality plus `target` (see
//! [`ImageCacheKey`]). That ordering has a TOCTOU window: a file
//! changed *during* the load can leave pixels whose bytes
//! postdate the recorded metadata; the next refresh's metadata
//! comparison usually catches the change, but a same-length/
//! same-mtime swap inside the window would go unnoticed until
//! the file changes again. Loader failures are negative-cached
//! under the same validity triple (bounded alongside the pixel
//! cache): a corrupt/expensive image is not re-decoded on every
//! refresh, and any change to the file (mtime/length) or the URI
//! invalidates the failure entry so a fixed image is picked up
//! without extra plumbing. Missing files never reach the loader
//! (metadata fails first) and stay uncached, so a created file
//! appears on the next resolve.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::SystemTime;

use tide_document::{BlockKind, Document, InlineKind};
use tide_render_model::DecodedPixels;

use crate::types::{ImageLoader, ImageSource, MAX_DATA_URI_CHARS};

/// Maximum number of decoded block images retained in the shared
/// image cache; least-recently-used entries are evicted past this
/// bound.
pub(crate) const MAX_CACHED_IMAGES: usize = 16;

/// Cache key for one decoded block image (see [`ImageResolver`]).
///
/// Path sources key on the resolved path (validated by the entry's
/// `(modified, len, target)` triple). Data sources have no file to
/// stat, so they key on `(len, hash)` of the raw URI string — a
/// cheap FNV-1a 64-bit hash ([`fnv1a64`]) — and the entry
/// additionally stores the full URI so a hit verifies the bytes
/// actually match: a same-length/different-URI collision (or a
/// hash collision) is a miss, never a stale hit.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum ImageCacheKey {
    /// Resolved local filesystem path.
    Path(PathBuf),
    /// `data:` source: `(uri byte length, FNV-1a hash of the URI)`.
    Data {
        /// Byte length of the raw URI string.
        len: usize,
        /// FNV-1a 64-bit hash of the raw URI bytes.
        hash: u64,
    },
}

/// FNV-1a 64-bit hash of `bytes` (the data-source cache key hash).
/// Deliberately tiny and dependency-free; collision safety comes
/// from the full-URI equality check on every data hit, not from
/// this hash being strong.
pub(crate) fn fnv1a64(bytes: &[u8]) -> u64 {
    const OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;
    let mut hash = OFFSET_BASIS;
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(PRIME);
    }
    hash
}

/// One cached decoded block image. Validity is the
/// `(modified, len, target)` triple captured before the load that
/// produced `pixels` (path sources), or, for data sources, the
/// stored full `data_uri` compared for equality (plus `target`).
pub(crate) struct ImageCacheEntry {
    /// Modification time from the metadata taken before the load
    /// (`None` when the platform/filesystem reported none; always
    /// `None` for data sources, which have no file).
    pub(crate) modified: Option<SystemTime>,
    /// File length from that same pre-load metadata (path sources),
    /// or the raw URI byte length (data sources).
    pub(crate) len: u64,
    /// `(max_w, max_h)` bounds the pixels were decoded for.
    pub(crate) target: (u32, u32),
    /// Decoded pixels handed to layout (cloned into the image map).
    pub(crate) pixels: DecodedPixels,
    /// `clock` tick of the last use (hit or insert).
    pub(crate) last_used: u64,
    /// Full raw `data:` URI for data-source entries (compared on
    /// every hit, see [`ImageCacheKey`]); `None` for path entries.
    pub(crate) data_uri: Option<String>,
}

/// One negative-cache entry: a loader failure remembered under the
/// same validity triple a success would carry, until the source
/// changes (file mtime/length/target, or the data URI bytes).
struct ImageFailureEntry {
    modified: Option<SystemTime>,
    len: u64,
    target: (u32, u32),
    last_used: u64,
    data_uri: Option<String>,
}

/// Mutable cache state behind the resolver's `Mutex`.
struct ImageResolverInner {
    /// Decoded-image cache keyed by [`ImageCacheKey`], bounded to
    /// [`MAX_CACHED_IMAGES`] entries by LRU eviction.
    cache: HashMap<ImageCacheKey, ImageCacheEntry>,
    /// Failed-decode memo keyed by [`ImageCacheKey`], bounded to
    /// [`MAX_CACHED_IMAGES`] entries by LRU eviction.
    failures: HashMap<ImageCacheKey, ImageFailureEntry>,
    /// Monotonic tick stamped into `ImageCacheEntry::last_used`.
    clock: u64,
}

/// Shared block-image resolver: one loader + one bounded cache,
/// usable from the app thread and the render-worker thread alike
/// (off-thread doc §3.5 slice 3). Construct once
/// (`Arc::new(ImageResolver::new(loader))`), clone the `Arc` into
/// the `App` and into every render request; do not construct a
/// second instance from the same loader — the point is a single
/// cache both paths hit.
pub struct ImageResolver {
    loader: ImageLoader,
    native: bool,
    inner: Mutex<ImageResolverInner>,
}

impl std::fmt::Debug for ImageResolver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Opaque (loader + cache): identity is all callers can
        // meaningfully compare, mirroring the badge resolver's
        // `Arc::ptr_eq` treatment in layout options.
        f.debug_struct("ImageResolver").finish()
    }
}

impl PartialEq for ImageResolver {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::eq(self, other)
    }
}

impl Eq for ImageResolver {}

impl ImageResolver {
    /// Builds a resolver over `loader` with an empty cache.
    #[must_use]
    pub fn new(loader: ImageLoader) -> Self {
        Self {
            loader,
            native: false,
            inner: Mutex::new(ImageResolverInner {
                cache: HashMap::new(),
                failures: HashMap::new(),
                clock: 0,
            }),
        }
    }

    /// Retain a higher-resolution raster for native terminal graphics.
    #[must_use]
    pub fn with_native_graphics(mut self, native: bool) -> Self {
        self.native = native;
        self
    }

    /// Whether layout should retain the original decoded pixels.
    #[must_use]
    pub fn native_graphics(&self) -> bool {
        self.native
    }

    /// Number of entries currently retained in the shared cache
    /// (for tests/diagnostics; never exceeds
    /// [`MAX_CACHED_IMAGES`] after a [`resolve`](Self::resolve)).
    #[must_use]
    pub fn cached_count(&self) -> usize {
        self.lock_inner().cache.len()
    }

    /// Locks the cache, recovering from poisoning: the loader is
    /// never called while the lock is held, so a panicking decode
    /// (caught worker-side per request, propagated on the sync
    /// path) cannot poison it, and any hypothetical poison from
    /// other code paths must not wedge image resolution forever.
    fn lock_inner(&self) -> MutexGuard<'_, ImageResolverInner> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Resolves the document's sole block images in `blocks` to
    /// decoded pixels, keyed by destination exactly as written in
    /// the source (the key layout looks up). Half-block resolution
    /// needs two pixels per terminal row. Native graphics retain a
    /// higher-resolution raster with a bounded total pixel budget.
    /// Destinations that cannot be resolved to a
    /// readable local file (or an accepted `data:` URI) simply
    /// get no entry, so layout slots them as cards. `bound_path`
    /// is the document path relative destinations resolve
    /// against; `None` (unnamed buffer) cards every relative
    /// destination without touching the filesystem.
    #[must_use]
    pub fn resolve(
        &self,
        document: &Document,
        blocks: Range<usize>,
        bound_path: Option<&Path>,
        width: u32,
    ) -> HashMap<String, DecodedPixels> {
        let mut destinations: Vec<String> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        // `blocks` bounds collection to a block range: the whole
        // document on the full path, the materialized hull's blocks
        // while windowed (§3.7 — no decoding for off-window images).
        for block in document
            .blocks
            .iter()
            .enumerate()
            .filter(|(index, _)| blocks.contains(index))
            .map(|(_, block)| block)
        {
            if !matches!(
                block.kind,
                BlockKind::Paragraph | BlockKind::BlockQuote { .. }
            ) {
                continue;
            }
            if block.inlines.len() != 1 {
                continue;
            }
            let span = &block.inlines[0];
            if span.kind != InlineKind::Image || block.text != span.text {
                continue;
            }
            let Some(destination) = &span.destination else {
                continue;
            };
            if seen.insert(destination.clone()) {
                destinations.push(destination.clone());
            }
        }

        let target = if self.native {
            let side = (2_000_000 / destinations.len().max(1)).isqrt().max(40) as u32;
            (
                width.saturating_mul(12).clamp(1, side.min(640)),
                side.min(480),
            )
        } else {
            (width.max(1), 40)
        };
        let mut images: HashMap<String, DecodedPixels> = HashMap::new();
        for destination in &destinations {
            let Some(source) = resolve_image_source(destination, bound_path) else {
                continue;
            };
            // Cache key + pre-load validity data, per source kind.
            // Path: metadata first — a missing/unreadable file skips
            // the loader entirely (card fallback), and its
            // `(modified, len)` pair is recorded *before* any load
            // (see the TOCTOU note in the module docs). Data:
            // `(len, hash)` of the raw URI, with the full URI
            // stored in the entry for the equality check on hit.
            let (key, modified, len) = match &source {
                ImageSource::Path(resolved) => {
                    let Ok(metadata) = std::fs::metadata(resolved) else {
                        continue;
                    };
                    (
                        ImageCacheKey::Path(resolved.clone()),
                        metadata.modified().ok(),
                        metadata.len(),
                    )
                }
                ImageSource::Data { uri } => (
                    ImageCacheKey::Data {
                        len: uri.len(),
                        hash: fnv1a64(uri.as_bytes()),
                    },
                    None,
                    u64::try_from(uri.len()).unwrap_or(u64::MAX),
                ),
            };

            // Cache lookup under the lock, loader call without it:
            // a panicking/slow decode must not wedge the other
            // thread (sync refresh vs worker) sharing this cache.
            let cached = {
                let mut inner = self.lock_inner();
                inner.clock = inner.clock.saturating_add(1);
                let tick = inner.clock;
                match inner.cache.get_mut(&key) {
                    Some(entry)
                        if entry.target == target
                            && match &source {
                                ImageSource::Path(_) => {
                                    entry.modified == modified && entry.len == len
                                }
                                ImageSource::Data { uri } => {
                                    entry.data_uri.as_deref() == Some(uri.as_str())
                                }
                            } =>
                    {
                        entry.last_used = tick;
                        Some(entry.pixels.clone())
                    }
                    _ => None,
                }
            };
            // Negative-cache hit: this exact source already failed
            // to decode; skip the loader until its validity triple
            // changes. (Checked under the same lock discipline as
            // the pixel cache above.)
            let negatively_cached = {
                let mut inner = self.lock_inner();
                inner.clock = inner.clock.saturating_add(1);
                let tick = inner.clock;
                match inner.failures.get_mut(&key) {
                    Some(entry)
                        if entry.target == target
                            && match &source {
                                ImageSource::Path(_) => {
                                    entry.modified == modified && entry.len == len
                                }
                                ImageSource::Data { uri } => {
                                    entry.data_uri.as_deref() == Some(uri.as_str())
                                }
                            } =>
                    {
                        entry.last_used = tick;
                        true
                    }
                    _ => false,
                }
            };
            if negatively_cached {
                continue;
            }
            let pixels = match cached {
                Some(pixels) => pixels,
                None => match (self.loader)(&source, target.0, target.1) {
                    Ok(decoded) => {
                        {
                            let mut inner = self.lock_inner();
                            inner.clock = inner.clock.saturating_add(1);
                            let tick = inner.clock;
                            inner.failures.remove(&key);
                            inner.cache.insert(
                                key,
                                ImageCacheEntry {
                                    modified,
                                    len,
                                    target,
                                    pixels: decoded.clone(),
                                    last_used: tick,
                                    data_uri: match &source {
                                        ImageSource::Path(_) => None,
                                        ImageSource::Data { uri } => Some(uri.clone()),
                                    },
                                },
                            );
                        }
                        decoded
                    }
                    Err(_) => {
                        let mut inner = self.lock_inner();
                        inner.clock = inner.clock.saturating_add(1);
                        let tick = inner.clock;
                        inner.failures.insert(
                            key.clone(),
                            ImageFailureEntry {
                                modified,
                                len,
                                target,
                                last_used: tick,
                                data_uri: match &source {
                                    ImageSource::Path(_) => None,
                                    ImageSource::Data { uri } => Some(uri.clone()),
                                },
                            },
                        );
                        continue;
                    }
                },
            };
            images.insert(destination.clone(), pixels);
        }

        // Evict least-recently-used entries until the cache fits its
        // bound (the returned map above is unaffected: it already
        // holds clones for every resolved destination this pass).
        {
            let mut inner = self.lock_inner();
            while inner.failures.len() > MAX_CACHED_IMAGES {
                let victim = inner
                    .failures
                    .iter()
                    .min_by_key(|(_, entry)| entry.last_used)
                    .map(|(key, _)| key.clone());
                match victim {
                    Some(key) => {
                        inner.failures.remove(&key);
                    }
                    None => break,
                }
            }
            while inner.cache.len() > MAX_CACHED_IMAGES {
                let victim = inner
                    .cache
                    .iter()
                    .min_by_key(|(_, entry)| entry.last_used)
                    .map(|(key, _)| key.clone());
                match victim {
                    Some(key) => {
                        inner.cache.remove(&key);
                    }
                    None => break,
                }
            }
        }
        images
    }
}

/// Maps one destination to the [`ImageSource`] to decode.
///
/// `data:` destinations (case-insensitive prefix, checked on the
/// unstripped destination so a `#` inside a percent-encoded
/// payload is never treated as a fragment delimiter) become
/// [`ImageSource::Data`] with the raw URI, subject to
/// [`data_uri_accepted`] and the [`MAX_DATA_URI_CHARS`]
/// pre-rejection bound. Everything else is a path: `#fragment`
/// stripped (the layout map key stays the exact destination),
/// then any `?query` dropped and the remainder percent-decoded —
/// the same B18 normalisation link targets get in
/// `activate_link_destination` (shared [`percent_decode`]: malformed
/// escapes stay literal, `+` is a literal plus, never a space).
/// Remote (`://`) / empty / unbound-relative destinations are
/// rejected (`None` → card fallback) on the pre-decode path part.
/// Absolute paths are used as-is (after decoding); relative paths
/// join the bound document's parent dir.
///
/// [`percent_decode`]: crate::edit::percent_decode
fn resolve_image_source(destination: &str, bound_path: Option<&Path>) -> Option<ImageSource> {
    if destination
        .get(.."data:".len())
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("data:"))
    {
        if destination.len() > MAX_DATA_URI_CHARS || !data_uri_accepted(destination) {
            return None;
        }
        return Some(ImageSource::Data {
            uri: destination.to_owned(),
        });
    }
    let stripped = destination
        .split_once('#')
        .map_or(destination, |(head, _)| head);
    // B18: same treatment as link targets — drop any `?query`, then
    // percent-decode (`my%20pic.png?v=2` -> `my pic.png`).
    let stripped = stripped.split('?').next().unwrap_or(stripped);
    if stripped.is_empty() || stripped.contains("://") {
        return None;
    }
    let decoded = crate::edit::percent_decode(stripped);
    let candidate = PathBuf::from(decoded);
    if candidate.is_absolute() {
        return Some(ImageSource::Path(candidate));
    }
    let parent = bound_path?.parent()?;
    Some(ImageSource::Path(parent.join(candidate)))
}

/// Whether a `data:` destination (already prefix-checked by the
/// caller) is an image type forwarded to the loader: `image/svg+xml`
/// in base64 or percent-encoded (`utf8`/bare) form, and
/// `image/png|jpeg|gif|webp` in base64 form (the
/// `docs/plans/svg-support.md` §2.5 set). Only the header before the
/// first `,` is inspected (media type + parameters, case-insensitive,
/// surrounding whitespace ignored) — the payload is never decoded
/// here; that stays behind the composition root's loader (see
/// `ImageSource`). Anything else (wrong media type, missing `,`,
/// a non-base64 raster) is rejected to the card fallback.
fn data_uri_accepted(destination: &str) -> bool {
    // Slicing at 5 is safe: the caller verified the first 5 bytes
    // case-insensitively equal the ASCII string "data:".
    let Some(rest) = destination.get(5..) else {
        return false;
    };
    let Some(comma) = rest.find(',') else {
        return false;
    };
    let header = &rest[..comma];
    let mut parts = header.split(';');
    let mime = parts.next().unwrap_or_default().trim().to_ascii_lowercase();
    let is_base64 = parts.any(|param| param.trim().eq_ignore_ascii_case("base64"));
    match mime.as_str() {
        "image/svg+xml" => true,
        "image/png" | "image/jpeg" | "image/gif" | "image/webp" => is_base64,
        _ => false,
    }
}
