//! Provider-independent contract for fetching dynamic badge data.
//!
//! Dynamic shields badges carry their value server-side; the JSON
//! form (`https://<host><path>.json`) returns
//! `{label, message, color, ...}`. This crate owns the
//! [`BadgeFetcher`] trait and the [`FetchedBadge`] result type;
//! implementations (currently `tide-badge-curl`, a `curl` subprocess
//! adapter) live in provider crates and are selected in
//! `tide-bootstrap`. No provider types appear here.
//!
//! The worker thread + channel plumbing that will call a fetcher in
//! the background is application wiring and deliberately not part of
//! this crate: a [`BadgeFetcher`] call is a plain synchronous,
//! blocking fetch suitable for running on such a worker.

#![forbid(unsafe_code)]

/// Badge domain types shared with providers, re-exported so callers
/// (and the app layer applying a [`FetchedBadge`] to a placeholder
/// [`BadgeSpec`]) have a single import site and no duplicated types.
pub use tide_badge::{BadgeOverrides, BadgeRef, BadgeSpec, BadgeState, BadgeStyle, Rgb};

/// Parsed dynamic-badge data as returned by a badge endpoint.
///
/// Strings are already sanitised by the provider (control/ANSI/OSC
/// stripped, length-capped — see `tide-badge-curl`); `color` is
/// `None` when the endpoint sent no colour or an unrecognised one,
/// in which case the caller keeps its placeholder/override colour.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchedBadge {
    /// Endpoint-supplied label (may be empty if the endpoint sent
    /// none; the caller decides whether to keep its placeholder).
    pub label: String,
    /// Endpoint-supplied message/value.
    pub message: String,
    /// Endpoint-supplied colour, parsed through the shields table.
    pub color: Option<Rgb>,
}

impl FetchedBadge {
    /// Creates a fetched badge from its parts.
    #[must_use]
    pub fn new(label: String, message: String, color: Option<Rgb>) -> Self {
        Self {
            label,
            message,
            color,
        }
    }
}

/// Why a badge fetch failed. `Failed("curl not found")` is the
/// canonical missing-`curl` outcome (plan §4): the caller keeps the
/// placeholder badge and shows the failure state instead of crashing.
#[derive(Debug, thiserror::Error)]
pub enum FetchError {
    /// The host/path was rejected before any network/process activity
    /// (non-allow-listed host, path outside the validated charset,
    /// missing `.json` suffix, …).
    #[error("invalid badge fetch request: {0}")]
    InvalidRequest(String),
    /// The fetch itself failed: transport error, non-2xx status
    /// (redirects included — the curl adapter caps redirects at 0),
    /// oversized response, missing `curl` binary, …
    #[error("badge fetch failed: {0}")]
    Failed(String),
    /// The response body was not usable badge JSON (malformed JSON,
    /// or an empty message after sanitising).
    #[error("invalid badge response: {0}")]
    InvalidResponse(String),
}

/// Fetches dynamic badge JSON from an allow-listed badge host.
///
/// Implementations must be usable shared across threads
/// (`Send + Sync`), must be synchronous/blocking (callers run them on
/// a background worker), and must not panic on any input.
///
/// The URL fetched is always built as `https://<host><json_path>`
/// from the two parts — never from a raw document URL. `host` must
/// be on the implementation's allow-list and `json_path` must match
/// the validated charset (`[A-Za-z0-9/_.-]`, leading `/`, `.json`
/// suffix, no query) produced by `tide_badge::parse_badge_url`;
/// implementations re-validate both before doing anything.
pub trait BadgeFetcher: Send + Sync {
    /// Fetches and parses the badge JSON at `https://<host><json_path>`.
    fn fetch(&self, host: &str, json_path: &str) -> Result<FetchedBadge, FetchError>;

    /// Fetches raw text at `https://<host><path>` for the one
    /// non-JSON badge source: GitHub workflow `badge.svg` bodies
    /// (plan §6 Phase C; the SVG is parsed to a spec by
    /// `tide_badge::parse_github_workflow_svg`, never rasterized).
    ///
    /// Same pre-spawn rules as [`Self::fetch`]: `host` allow-listed,
    /// `path` in the validated charset (`[A-Za-z0-9/_.-]`, leading
    /// `/`, no query, no empty/`.`/`..` segments), body capped at
    /// 64 KiB. The default implementation reports the fetch as
    /// unsupported; providers that cannot serve text keep it.
    fn fetch_text(&self, _host: &str, _path: &str) -> Result<String, FetchError> {
        Err(FetchError::InvalidRequest(
            "text badge fetch not supported by this fetcher".to_string(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Stub fetcher: proves the trait is object-safe and usable as
    /// `dyn BadgeFetcher` the way the (future) app worker will hold it.
    struct StubFetcher;

    impl BadgeFetcher for StubFetcher {
        fn fetch(&self, host: &str, json_path: &str) -> Result<FetchedBadge, FetchError> {
            if host.is_empty() || !json_path.ends_with(".json") {
                return Err(FetchError::InvalidRequest("stub".to_string()));
            }
            Ok(FetchedBadge::new(
                "tag".to_string(),
                "v1.0.0".to_string(),
                Some((0xfe, 0x7d, 0x37)),
            ))
        }
    }

    #[test]
    fn trait_object_dispatches() {
        let fetcher: Box<dyn BadgeFetcher> = Box::new(StubFetcher);
        let got = fetcher
            .fetch("img.shields.io", "/github/v/tag/o/r.json")
            .expect("stub fetch");
        assert_eq!(got.label, "tag");
        assert_eq!(got.message, "v1.0.0");
        assert_eq!(got.color, Some((0xfe, 0x7d, 0x37)));
        assert!(matches!(
            fetcher.fetch("img.shields.io", "/no-suffix"),
            Err(FetchError::InvalidRequest(_))
        ));
    }
}
