//! Minimal `data:` URI decoding (RFC 2397) with hard size caps.
//!
//! Tide deliberately does not take a `base64` crate dependency
//! (approved in `docs/plans/svg-support.md` §2.1): the decoder below
//! covers the standard RFC 4648 alphabet/padding these URIs carry and
//! never panics on malformed input — every failure is an
//! [`ImageError`] (`Unsupported` for malformed input, `TooLarge` when
//! the decoded payload would exceed the caller's cap).

use crate::ImageError;

/// Maximum accepted decoded `data:` URI payload (4 MiB).
pub const MAX_DATA_URI_BYTES: usize = 4 * 1024 * 1024;

/// A decoded `data:` URI: normalized media type plus payload bytes.
#[derive(Debug, Clone, PartialEq)]
pub struct DecodedDataUri {
    /// Lower-cased media type (e.g. `image/svg+xml`); `text/plain`
    /// when the URI omits it, per RFC 2397.
    pub mime: String,
    /// Decoded payload bytes.
    pub data: Vec<u8>,
}

/// Decode a `data:` URI, capped at [`MAX_DATA_URI_BYTES`] decoded bytes.
///
/// Handles `;base64` payloads (RFC 4648, whitespace tolerated,
/// missing padding tolerated) and percent-encoded payloads such as
/// `data:image/svg+xml;utf8,<svg…>` / `data:text/plain,%3Csvg…`.
/// A literal `+` stays a plus (data URIs are not form-encoded).
pub fn decode_data_uri(uri: &str) -> Result<DecodedDataUri, ImageError> {
    decode_data_uri_capped(uri, MAX_DATA_URI_BYTES)
}

/// [`decode_data_uri`] with an explicit decoded-size cap.
pub(crate) fn decode_data_uri_capped(
    uri: &str,
    max_bytes: usize,
) -> Result<DecodedDataUri, ImageError> {
    let Some(rest) = uri.get(5..) else {
        return Err(ImageError::Unsupported("not a data URI".into()));
    };
    if !uri[..5].eq_ignore_ascii_case("data:") {
        return Err(ImageError::Unsupported("not a data URI".into()));
    }
    let Some(comma) = rest.find(',') else {
        return Err(ImageError::Unsupported(
            "data URI is missing the ',' separator".into(),
        ));
    };
    let header = &rest[..comma];
    let payload = &rest[comma + 1..];

    let mut parts = header.split(';');
    let mime_part = parts.next().unwrap_or_default().trim();
    let mime = if mime_part.is_empty() {
        "text/plain".to_string()
    } else {
        mime_part.to_ascii_lowercase()
    };
    let is_base64 = parts.any(|p| p.trim().eq_ignore_ascii_case("base64"));

    let data = if is_base64 {
        decode_base64(payload.as_bytes(), max_bytes)?
    } else {
        percent_decode(payload.as_bytes(), max_bytes)?
    };
    Ok(DecodedDataUri { mime, data })
}

fn too_large(max_bytes: usize) -> ImageError {
    ImageError::TooLarge(format!("decoded data exceeds the {max_bytes}-byte limit"))
}

/// Decode RFC 4648 base64 (standard alphabet). ASCII whitespace in
/// the input is ignored; padding may be omitted but misplaced `=`
/// is rejected. The decoded size is checked against `max_bytes`
/// before allocating.
pub(crate) fn decode_base64(input: &[u8], max_bytes: usize) -> Result<Vec<u8>, ImageError> {
    let cleaned: Vec<u8> = input
        .iter()
        .copied()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();

    let mut padding = 0usize;
    for &b in cleaned.iter().rev() {
        if b == b'=' {
            padding += 1;
        } else {
            break;
        }
    }
    if padding > 2 {
        return Err(ImageError::Unsupported("invalid base64 padding".into()));
    }
    let body = &cleaned[..cleaned.len() - padding];
    if body.len() % 4 == 1 {
        return Err(ImageError::Unsupported("invalid base64 length".into()));
    }
    // Validate alphabet up front so the decode loop cannot fail midway.
    for &b in body {
        if base64_value(b).is_none() {
            return Err(ImageError::Unsupported(format!(
                "invalid base64 character {:?}",
                b as char
            )));
        }
    }

    // Exact decoded size: full groups of 4 chars -> 3 bytes, plus a
    // trailing group of 2 chars -> 1 byte or 3 chars -> 2 bytes.
    let decoded_len = (body.len() / 4) * 3
        + match body.len() % 4 {
            0 => 0,
            2 => 1,
            3 => 2,
            _ => unreachable!("length % 4 == 1 rejected above"),
        };
    if decoded_len > max_bytes {
        return Err(too_large(max_bytes));
    }

    let mut out = Vec::with_capacity(decoded_len);
    let full = body.len() / 4 * 4;
    for chunk in body[..full].as_chunks::<4>().0 {
        let n = (u32::from(base64_value(chunk[0]).unwrap_or_default()) << 18)
            | (u32::from(base64_value(chunk[1]).unwrap_or_default()) << 12)
            | (u32::from(base64_value(chunk[2]).unwrap_or_default()) << 6)
            | u32::from(base64_value(chunk[3]).unwrap_or_default());
        out.push((n >> 16) as u8);
        out.push((n >> 8) as u8);
        out.push(n as u8);
    }
    match &body[full..] {
        [a, b] => {
            let n = (u32::from(base64_value(*a).unwrap_or_default()) << 18)
                | (u32::from(base64_value(*b).unwrap_or_default()) << 12);
            out.push((n >> 16) as u8);
        }
        [a, b, c] => {
            let n = (u32::from(base64_value(*a).unwrap_or_default()) << 18)
                | (u32::from(base64_value(*b).unwrap_or_default()) << 12)
                | (u32::from(base64_value(*c).unwrap_or_default()) << 6);
            out.push((n >> 16) as u8);
            out.push((n >> 8) as u8);
        }
        [] => {}
        _ => return Err(ImageError::Unsupported("invalid base64 length".into())),
    }
    Ok(out)
}

fn base64_value(b: u8) -> Option<u8> {
    match b {
        b'A'..=b'Z' => Some(b - b'A'),
        b'a'..=b'z' => Some(b - b'a' + 26),
        b'0'..=b'9' => Some(b - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

/// Percent-decode (`%XX`) bytes; `+` is literal. Output is capped
/// at `max_bytes`; malformed `%` escapes are errors, never panics.
pub(crate) fn percent_decode(input: &[u8], max_bytes: usize) -> Result<Vec<u8>, ImageError> {
    let mut out = Vec::with_capacity(input.len().min(max_bytes));
    let mut i = 0;
    while i < input.len() {
        let byte = if input[i] == b'%' {
            let hi = input
                .get(i + 1)
                .copied()
                .ok_or_else(|| ImageError::Unsupported("truncated percent escape".into()))?;
            let lo = input
                .get(i + 2)
                .copied()
                .ok_or_else(|| ImageError::Unsupported("truncated percent escape".into()))?;
            let hex = |b: u8| -> Result<u8, ImageError> {
                match b {
                    b'0'..=b'9' => Ok(b - b'0'),
                    b'a'..=b'f' => Ok(b - b'a' + 10),
                    b'A'..=b'F' => Ok(b - b'A' + 10),
                    _ => Err(ImageError::Unsupported("invalid percent escape".into())),
                }
            };
            i += 3;
            (hex(hi)? << 4) | hex(lo)?
        } else {
            let b = input[i];
            i += 1;
            b
        };
        if out.len() >= max_bytes {
            return Err(too_large(max_bytes));
        }
        out.push(byte);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc4648_vectors() {
        assert_eq!(decode_base64(b"", 16).unwrap(), b"");
        assert_eq!(decode_base64(b"TWFu", 16).unwrap(), b"Man");
        assert_eq!(decode_base64(b"TWE=", 16).unwrap(), b"Ma");
        assert_eq!(decode_base64(b"TQ==", 16).unwrap(), b"M");
        // Missing padding is tolerated.
        assert_eq!(decode_base64(b"TWE", 16).unwrap(), b"Ma");
        assert_eq!(decode_base64(b"TQ", 16).unwrap(), b"M");
        // Whitespace (e.g. line-wrapped payloads) is ignored.
        assert_eq!(decode_base64(b" TW\nFu\r\n", 16).unwrap(), b"Man");
    }

    #[test]
    fn base64_rejects_malformed_input() {
        assert!(matches!(
            decode_base64(b"TW*u", 16),
            Err(ImageError::Unsupported(_))
        ));
        assert!(matches!(
            decode_base64(b"T", 16),
            Err(ImageError::Unsupported(_))
        ));
        assert!(matches!(
            decode_base64(b"TWFu====", 16),
            Err(ImageError::Unsupported(_))
        ));
        assert!(matches!(
            decode_base64(b"TW=u", 16),
            Err(ImageError::Unsupported(_))
        ));
    }

    #[test]
    fn base64_cap_is_enforced_before_decode() {
        // "TWFuTWFu" decodes to 6 bytes.
        assert!(matches!(
            decode_base64(b"TWFuTWFu", 5),
            Err(ImageError::TooLarge(_))
        ));
        assert_eq!(decode_base64(b"TWFuTWFu", 6).unwrap(), b"ManMan");
    }

    #[test]
    fn percent_decoding() {
        assert_eq!(percent_decode(b"%3Csvg%3E", 16).unwrap(), b"<svg>");
        assert_eq!(
            percent_decode(b"a+b", 16).unwrap(),
            b"a+b",
            "'+' is literal"
        );
        assert_eq!(percent_decode(b"100%25", 16).unwrap(), b"100%");
        assert!(percent_decode(b"%ZZ", 16).is_err());
        assert!(percent_decode(b"trailing%", 16).is_err());
        assert!(percent_decode(b"trailing%1", 16).is_err());
        assert!(matches!(
            percent_decode(b"abcdef", 3),
            Err(ImageError::TooLarge(_))
        ));
    }

    #[test]
    fn data_uri_base64_svg() {
        let decoded =
            decode_data_uri("data:image/svg+xml;base64,PHN2Zz48L3N2Zz4=").expect("decode");
        assert_eq!(decoded.mime, "image/svg+xml");
        assert_eq!(decoded.data, b"<svg></svg>");
    }

    #[test]
    fn data_uri_percent_encoded_svg() {
        let decoded =
            decode_data_uri("data:image/svg+xml;utf8,%3Csvg%3E%3C/svg%3E").expect("decode");
        assert_eq!(decoded.data, b"<svg></svg>");
        let decoded = decode_data_uri("data:,hello%20world").expect("decode");
        assert_eq!(decoded.mime, "text/plain", "RFC 2397 default media type");
        assert_eq!(decoded.data, b"hello world");
    }

    #[test]
    fn data_uri_rejects_malformed_and_oversize() {
        assert!(matches!(
            decode_data_uri("https://example.com/x.png"),
            Err(ImageError::Unsupported(_))
        ));
        assert!(matches!(
            decode_data_uri("data:image/png;base64"),
            Err(ImageError::Unsupported(_))
        ));
        assert!(matches!(
            decode_data_uri("data:image/png;base64,%%%"),
            Err(ImageError::Unsupported(_))
        ));
        // Scheme matching is case-insensitive.
        assert!(decode_data_uri("DATA:,hi").is_ok());
        assert!(matches!(
            decode_data_uri_capped("data:,abcdef", 3),
            Err(ImageError::TooLarge(_))
        ));
    }
}
