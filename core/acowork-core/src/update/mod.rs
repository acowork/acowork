//! Version comparison for update checks, plus the core bundle upgrade.
//!
//! `bundle` is the standalone Gateway / Node install path (there is no Desktop
//! installer there); this module is the shared "is there a newer version?"
//! ordering both of them use to decide whether it is worth applying.
//!
//! Every component answers "is there a newer version?" about itself — the
//! Gateway for its own machine, the Node Agent for a machine with no Gateway,
//! the Desktop for the shell — and the Desktop only *displays* what it is
//! told. That means the ordering rule is shared state: a second
//! implementation is not duplication, it is a fleet where two machines
//! disagree about being up to date.
//!
//! Ordering is `semver`, never string order. The Desktop's service panel used
//! to rank node versions with `Vec::sort`, which puts `0.10.0` *below* `0.9.0`
//! — a fleet that all looks older than it is, forever.

pub mod bundle;

use semver::Version;

/// Parse a release tag or a version string. `v0.2.0`, `V0.2.0` and `0.2.0`
/// are the same version; anything else is `None`.
pub fn parse(v: &str) -> Option<Version> {
    Version::parse(v.trim().trim_start_matches(['v', 'V'])).ok()
}

/// Is `candidate` strictly newer than `current`?
///
/// An unparseable side answers `false`: offering an upgrade on a version the
/// client cannot read is how a device upgrades itself in a loop.
pub fn is_newer(candidate: &str, current: &str) -> bool {
    match (parse(candidate), parse(current)) {
        (Some(candidate), Some(current)) => candidate > current,
        _ => false,
    }
}

/// Does this version carry a pre-release tag (`0.2.0-rc1`)?
///
/// A stable channel must skip these. semver ranks `0.2.0-rc1` above `0.1.1` —
/// correct ordering, wrong policy — so the filter belongs to the caller that
/// knows which channel a machine subscribed to.
pub fn is_prerelease(v: &str) -> bool {
    parse(v).is_some_and(|v| !v.pre.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_and_plain_versions_compare_the_same() {
        assert!(is_newer("v0.2.0", "0.1.1"));
        assert!(is_newer("0.2.0", "v0.1.1"));
        assert!(!is_newer("0.1.1", "0.1.1"));
        assert!(!is_newer("0.1.1", "0.2.0"));
    }

    #[test]
    fn numeric_segments_order_numerically() {
        // The bug this module exists for: string order says "0.10.0" < "0.9.0".
        assert!(is_newer("0.10.0", "0.9.0"));
        assert!(!is_newer("0.9.0", "0.10.0"));
        assert!(is_newer("1.0.0", "0.99.99"));
    }

    #[test]
    fn a_prerelease_is_older_than_its_release() {
        assert!(is_newer("0.2.0", "0.2.0-rc1"));
        assert!(!is_newer("0.2.0-rc1", "0.2.0"));
        // ...but still newer than the previous stable, which is why callers
        // filter by channel instead of relying on ordering alone.
        assert!(is_newer("0.2.0-rc1", "0.1.1"));
        assert!(is_prerelease("v0.2.0-rc1"));
        assert!(!is_prerelease("v0.2.0"));
    }

    #[test]
    fn unparseable_versions_never_offer_an_update() {
        assert!(!is_newer("latest", "0.1.1"));
        assert!(!is_newer("0.2.0", "unknown"));
        assert!(!is_newer("", ""));
        assert!(parse("  v0.2.0 ").is_some());
        assert!(parse("0.2").is_none());
    }
}