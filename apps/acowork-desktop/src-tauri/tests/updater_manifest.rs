//! Mock end-to-end of the update manifest (`tests/fixtures/updater/`).
//!
//! A published update cannot be rehearsed before publishing: `latest.json` and
//! the `.sig` files only exist once the release workflow has run, and a draft
//! release is invisible to the updater. So the parts that fail *silently* are
//! pinned here instead, against a real manifest produced by
//! `dev/common/release_assets.mjs merge` and signed with the key whose public
//! half is committed in `tauri.conf.json`:
//!
//! 1. the manifest parses into the updater plugin's own types, and today's
//!    platform key is among the entries (a typo there is indistinguishable
//!    from "no update available" — `Error::TargetNotFound` is swallowed);
//! 2. the signature verifies with the same crate and the same extra base64
//!    layer the plugin uses (`updater::verify_signature`);
//! 3. tampered bytes are rejected — the one property the whole update trust
//!    model rests on.
//!
//! Not covered, and not coverable here: running the installer, stopping the
//! Gateway process tree first, and the relaunch. Those need a real signed
//! installer on a real machine (RELEASING.md §4).
//!
//! Fixtures are regenerated when the signing key is rotated:
//! `npx tauri signer sign -f <key> artifact.bin`, then `release_assets.mjs
//! merge` over four fragments, as the header of `tests/fixtures/updater/`
//! describes.

use std::{collections::HashMap, fs, path::PathBuf};

use base64::{engine::general_purpose::STANDARD, Engine};
use minisign_verify::{PublicKey, Signature};
use tauri_plugin_updater::{ReleaseManifestPlatform, RemoteReleaseInner};

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/updater")
        .join(name)
}

/// Both the pubkey and the signature travel wrapped in an extra base64 layer
/// (`tauri_plugin_updater`'s private `base64_to_string`). Mirror exactly that —
/// skipping it makes a perfectly valid signature read as garbage.
fn unwrap_base64(s: &str) -> String {
    let raw = STANDARD.decode(s.trim()).expect("base64 payload");
    String::from_utf8(raw).expect("utf8 payload")
}

fn platforms() -> HashMap<String, ReleaseManifestPlatform> {
    let raw = fs::read_to_string(fixture("latest.json")).expect("latest.json fixture");
    match serde_json::from_str::<RemoteReleaseInner>(&raw).expect("plugin accepts the manifest") {
        RemoteReleaseInner::Static { platforms } => platforms,
        RemoteReleaseInner::Dynamic(_) => {
            panic!("release_assets.mjs must emit the static format: one manifest for every platform")
        }
    }
}

/// The key that will sign real releases. Reading it out of the config (rather
/// than hardcoding) is the point: rotating the key without re-signing the
/// fixture fails here instead of in the field.
fn configured_pubkey() -> String {
    let raw = fs::read_to_string(fixture("../../../tauri.conf.json")).expect("tauri.conf.json");
    let conf: serde_json::Value = serde_json::from_str(&raw).expect("valid JSON");
    conf["plugins"]["updater"]["pubkey"]
        .as_str()
        .expect("plugins.updater.pubkey must be set")
        .to_string()
}

#[test]
fn this_platform_is_in_the_manifest() {
    let platforms = platforms();
    // `tauri_plugin_updater::target()` is the updater's own key spelling, so
    // this fails if `release_assets.mjs` invents a name the client never asks
    // for. Every platform the release matrix publishes is asserted, because one
    // missing key is one platform that can never update.
    for key in [
        "windows-x86_64",
        "darwin-aarch64",
        "darwin-x86_64",
        "linux-x86_64",
    ] {
        assert!(platforms.contains_key(key), "manifest is missing {key}");
    }
    let here = tauri_plugin_updater::target().expect("supported OS/arch");
    let entry = platforms.get(&here).expect("this platform resolves");
    assert!(!entry.signature.is_empty());
    assert!(entry.url.as_str().ends_with("/artifact.bin"));
}

#[test]
fn the_signature_verifies_with_the_configured_pubkey() {
    let platforms = platforms();
    let entry = platforms
        .get(&tauri_plugin_updater::target().expect("supported OS/arch"))
        .expect("platform entry");

    let bytes = fs::read(fixture("artifact.bin")).expect("artifact");
    let public_key = PublicKey::decode(&unwrap_base64(&configured_pubkey())).expect("pubkey");
    let signature = Signature::decode(&unwrap_base64(&entry.signature)).expect("signature");
    public_key
        .verify(&bytes, &signature, true)
        .expect("the manifest signature matches tauri.conf.json");
}

#[test]
fn tampered_bytes_fail_verification() {
    let platforms = platforms();
    let entry = platforms
        .get(&tauri_plugin_updater::target().expect("supported OS/arch"))
        .expect("platform entry");

    let mut bytes = fs::read(fixture("artifact.bin")).expect("artifact");
    bytes[0] ^= 0xff;
    let public_key = PublicKey::decode(&unwrap_base64(&configured_pubkey())).expect("pubkey");
    let signature = Signature::decode(&unwrap_base64(&entry.signature)).expect("signature");
    assert!(
        public_key.verify(&bytes, &signature, true).is_err(),
        "a modified artifact must never verify"
    );
}