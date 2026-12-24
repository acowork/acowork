//! Content fingerprints for conditional image reads (RFC 9110 `ETag`).
//!
//! Image reads (`/avatar`, `/avatar-file`, project icons) are the one place a
//! client re-fetches bytes it already holds. The URL is a *path*, not a content
//! address, so "did the file behind this path change?" can only be asked, never
//! derived — and asked without a fingerprint the answer always carries the whole
//! picture again.
//!
//! Two halves of that contract live here, shared by every hop that serves image
//! bytes (`acowork-node`'s package content, `acowork-user`'s avatar files) so a
//! token minted by one is recognisable to the other:
//!
//! 1. [`content_etag`] — the fingerprint of a body, as a quoted `ETag` value.
//! 2. [`if_none_match_hits`] — whether the request's `If-None-Match` names it,
//!    which is what turns the answer into `304 Not Modified` with no body.
//!
//! The token is the first 16 hex digits of the body's sha256 — the shape
//! `chat_prompt::body_fingerprint` already uses. Not a security primitive: an
//! identity for "these exact bytes".

use sha2::{Digest, Sha256};

/// Hex digits kept from the digest. 64 bits: the comparison is only ever
/// between two versions of the *same* image, so a birthday collision is not
/// the threat model — a truncated token keeps the header short.
const FINGERPRINT_HEX_LEN: usize = 16;

/// Fingerprint of an image body, quoted for the `ETag` header: `"a1b2…"`.
///
/// Quoted here, once, because both sides must agree on the exact wire form:
/// the client echoes this string back verbatim in `If-None-Match`.
pub fn content_etag(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut hex = String::with_capacity(FINGERPRINT_HEX_LEN + 2);
    hex.push('"');
    for byte in digest.iter().take(FINGERPRINT_HEX_LEN / 2) {
        use std::fmt::Write as _;
        let _ = write!(hex, "{byte:02x}");
    }
    hex.push('"');
    hex
}

/// Does an `If-None-Match` header value name `etag`?
///
/// `etag` is what [`content_etag`] returned (quotes included). The header may
/// arrive in any of the shapes RFC 9110 §13.1.2 allows — a single token, a
/// comma-separated list, a weak `W/"…"` comparison, or `*` — and a client that
/// did not understand the token sends something that simply does not match,
/// which is the safe answer (a `200` with the body).
pub fn if_none_match_hits(header: Option<&str>, etag: &str) -> bool {
    let Some(header) = header else {
        return false;
    };
    let want = etag.trim();
    header.split(',').any(|candidate| {
        let candidate = candidate.trim();
        candidate == want
            || candidate == "*"
            || candidate.strip_prefix("W/").map(str::trim) == Some(want)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn etag_is_quoted_and_content_addressed() {
        let a = content_etag(b"one image");
        assert!(a.starts_with('"') && a.ends_with('"'));
        assert_eq!(a, content_etag(b"one image"));
        assert_ne!(a, content_etag(b"another image"));
        // 16 hex digits + the two quotes.
        assert_eq!(a.len(), FINGERPRINT_HEX_LEN + 2);
    }

    #[test]
    fn if_none_match_accepts_the_shapes_a_client_may_send() {
        let etag = content_etag(b"one image");
        assert!(if_none_match_hits(Some(&etag), &etag));
        assert!(if_none_match_hits(Some(&format!("W/{}", etag)), &etag));
        assert!(if_none_match_hits(Some(&format!("\"x\", {}", etag)), &etag));
        assert!(if_none_match_hits(Some("*"), &etag));
    }

    #[test]
    fn if_none_match_misses_on_a_different_or_absent_token() {
        let etag = content_etag(b"one image");
        assert!(!if_none_match_hits(None, &etag));
        assert!(!if_none_match_hits(Some(""), &etag));
        assert!(!if_none_match_hits(Some("\"something-else\""), &etag));
        // An unquoted token is not the wire form we minted.
        assert!(!if_none_match_hits(Some(etag.trim_matches('"')), &etag));
    }
}
