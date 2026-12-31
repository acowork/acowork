use std::path::Path;

/// Run `git` from the package dir; `None` when git is absent or the command
/// fails (a source tarball with no `.git`, a fresh CI checkout with no
/// commits, a locked index …). A missing stamp must never fail the build.
fn git(args: &[&str]) -> Option<String> {
    let out = std::process::Command::new("git").args(args).output().ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Build stamp = git HEAD sha (+ `-dirty` when the work tree differs from it).
///
/// `CARGO_PKG_VERSION` does not move with a commit and a file mtime is
/// perturbed by copying and build caches, so neither answers the one question
/// a mixed-binary deployment has to answer: *was this binary built from the
/// commit that is checked out?* The commit id does, and the harness compares
/// it against `git rev-parse HEAD` after boot.
///
/// `-dirty` is a hint, not proof: the stamp is computed when the build script
/// runs, so editing a file and rebuilding without moving HEAD keeps the old
/// sha and the old (clean) flag. `ponytail:` ceiling — no content hash, so
/// the *same-commit, edited-but-not-committed* case is indistinguishable from
/// a clean build; a moved HEAD still moves the sha and is still caught.
fn build_stamp() -> String {
    let sha = git(&["rev-parse", "--short=12", "HEAD"]).unwrap_or_default();
    if sha.is_empty() {
        return "unknown".to_string();
    }
    let dirty = git(&["status", "--porcelain", "--untracked-files=no"])
        .map(|s| !s.is_empty())
        .unwrap_or(false);
    if dirty {
        format!("{sha}-dirty")
    } else {
        sha
    }
}

/// Re-run the build script when the checked-out commit moves.
///
/// Only the HEAD file, the current branch ref and `packed-refs` are watched:
/// watching `.git` as a whole would include the index (`git status` rewrites
/// it) and relink the workspace on every git command. Commits, checkouts and
/// pulls rewrite one of the three.
fn rerun_when_commit_moves() {
    let mut watch = vec![];
    if let Some(head) = git(&["rev-parse", "--git-path", "HEAD"]) {
        watch.push(head);
    }
    if let Some(reference) = git(&["symbolic-ref", "-q", "HEAD"])
        .and_then(|branch| git(&["rev-parse", "--git-path", &branch]))
    {
        watch.push(reference);
    }
    if let Some(packed) = git(&["rev-parse", "--git-path", "packed-refs"]) {
        watch.push(packed);
    }
    for path in watch {
        // A path that does not exist (a branch that has never been packed,
        // a detached HEAD's ref) would make cargo re-run the script on every
        // build — the whole workspace relinked each time.
        if Path::new(&path).exists() {
            println!("cargo:rerun-if-changed={path}");
        }
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Use vendored protoc so contributors and CI don't need to install protoc manually.
    // This works on Windows, macOS, and Linux without any extra setup.
    let protoc_path = protoc_bin_vendored::protoc_bin_path()
        .expect("protoc-bin-vendored: failed to locate bundled protoc binary");
    // SAFETY: build scripts are single-threaded; setting PROTOC here is safe.
    unsafe { std::env::set_var("PROTOC", protoc_path) };

    // ADR-033: Compile MQTT payload protos (prost-only — no gRPC bindings).
    // `mqtt_payload.proto` carries the wire format for every PUBLISH payload
    // that flows over the local MQTT bus between Gateway, Runtime, Desktop, and
    // sidecars.
    prost_build::Config::new()
        .compile_protos(&["proto/mqtt_payload.proto"], &["proto"])?;

    // Printing `rerun-if-changed` at all switches cargo off its default
    // "package files" watch, so the proto directory has to be listed too.
    println!("cargo:rerun-if-changed=proto");
    rerun_when_commit_moves();
    println!("cargo:rustc-env=ACOWORK_BUILD_STAMP={}", build_stamp());

    Ok(())
}
