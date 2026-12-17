//! The core bundle upgrade path (`update::bundle`), pinned against the real
//! release fixtures.
//!
//! A published bundle cannot be rehearsed before publishing, so the two
//! properties that fail *silently* are pinned here: the committed public key is
//! the one `tauri.conf.json` pins for the shell, and a signature from that key
//! verifies while tampered bytes do not. The fixture files are the Desktop
//! updater's own (`apps/acowork-desktop/src-tauri/tests/fixtures/updater/`) —
//! one signed artifact, one key, read from one place.

use std::path::PathBuf;

use acowork_core::update::bundle;

fn desktop_fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../apps/acowork-desktop/src-tauri/tests/fixtures/updater")
        .join(name)
}

#[test]
fn the_baked_pubkey_is_the_one_tauri_conf_pins() {
    let raw = std::fs::read_to_string(desktop_fixture("../../../tauri.conf.json"))
        .expect("tauri.conf.json");
    let conf: serde_json::Value = serde_json::from_str(&raw).expect("valid JSON");
    let configured = conf["plugins"]["updater"]["pubkey"].as_str().expect("pubkey");
    assert_eq!(
        bundle::UPDATE_PUBKEY, configured,
        "rotate the key in both places or the standalone upgrade stops trusting releases"
    );
}

#[test]
fn a_release_signature_verifies_and_tampering_does_not() {
    let bytes = std::fs::read(desktop_fixture("artifact.bin")).expect("artifact");
    let sig = std::fs::read_to_string(desktop_fixture("artifact.bin.sig")).expect("signature");

    bundle::verify_bundle(bundle::UPDATE_PUBKEY, &bytes, &sig).expect("real signature verifies");

    let mut tampered = bytes.clone();
    tampered[0] ^= 0xff;
    assert!(
        bundle::verify_bundle(bundle::UPDATE_PUBKEY, &tampered, &sig).is_err(),
        "a modified bundle must never verify"
    );
}

#[test]
fn apply_swaps_every_file_and_keeps_the_old_image() {
    // A bundle shaped like the published one: flat files at the archive root.
    let dir = tempfile::tempdir().expect("temp dir");
    let install = dir.path().join("bin");
    std::fs::create_dir_all(&install).expect("install dir");
    std::fs::write(install.join("acowork-gateway"), b"old").expect("old binary");

    let mut tar_gz = Vec::new();
    {
        let enc = flate2::write::GzEncoder::new(&mut tar_gz, flate2::Compression::default());
        let mut builder = tar::Builder::new(enc);
        for (name, body) in [("acowork-gateway", &b"new"[..]), ("acowork-node", &b"node"[..])] {
            let mut header = tar::Header::new_gnu();
            header.set_size(body.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            builder.append_data(&mut header, name, body).expect("append");
        }
        builder.into_inner().expect("finish");
    }

    let mut replaced = bundle::unpack(&tar_gz, &install).expect("unpack");
    replaced.sort();
    assert_eq!(replaced, vec!["acowork-gateway", "acowork-node"]);

    assert_eq!(std::fs::read(install.join("acowork-gateway")).expect("new binary"), b"new");
    assert_eq!(std::fs::read(install.join("acowork-node")).expect("added binary"), b"node");
    // The previous image stays behind as `.old` — that is what made the swap
    // possible while the binary was running.
    assert_eq!(std::fs::read(install.join("acowork-gateway.old")).expect("old"), b"old");
    // And the staging directory is gone.
    assert!(!install.join(".acowork-update").exists());
}

#[test]
fn an_app_bundle_install_dir_is_refused() {
    // macOS seals the whole `.app`; swapping one binary inside it breaks that
    // seal, so the desktop updater must be the one to install there.
    let dir = tempfile::tempdir().expect("temp dir");
    let inside = dir.path().join("ACowork.app/Contents/Resources/bin");
    std::fs::create_dir_all(&inside).expect("install dir");
    let err = bundle::unpack(b"not even a tarball", &inside).unwrap_err();
    assert!(err.contains("app bundle"), "unexpected error: {err}");
}

#[test]
fn a_bundle_with_no_files_is_refused() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut tar_gz = Vec::new();
    {
        let enc = flate2::write::GzEncoder::new(&mut tar_gz, flate2::Compression::default());
        tar::Builder::new(enc).into_inner().expect("empty archive");
    }
    assert!(bundle::unpack(&tar_gz, dir.path()).is_err());
}
