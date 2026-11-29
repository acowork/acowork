#!/usr/bin/env python3
"""Apply the release-only overlays to the generated Android gradle project.

Run:  python dev/android/apply_release_overlays.py <gen/android dir>

WHY THIS EXISTS
  `tauri android init` regenerates src-tauri/gen/android/ from scratch and that
  whole tree is gitignored. Two release-only settings therefore do not survive
  an init:

    1. `usesCleartextTraffic = true` inside the `release` build type. The
       generated project defaults release to cleartext=false, so a release APK
       cannot reach a Gateway over `http://<LAN-IP>:19876` - the OS network
       security policy rejects the plaintext request before the app sees it.
       The debug build type already sets it to true.

    2. The `signingConfigs` block and the `signingConfig = ...` assignment in
       the release build type. Gradle signing lives in gradle.properties, not
       in tauri.conf.json; the four `acowork.release.*` keys are read with
       findProperty so the block is empty-safe - with no properties present
       the release build still produces an APK (unsigned), and with them
       present it produces a signed one.

  Both used to be hand-edits into gen/, which is exactly what a re-init wipes.
  The README called the signing block a manual step to re-paste; this script
  makes it an overlay like the icon and the permissions.

  The cleartext overlay was ALSO broken independently of init: the marker was
  searched across the whole file, but `manifestPlaceholders["usesCleartext..."]`
  already appears in defaultConfig and in the debug build type - so the marker
  was always found and the release block was never patched. A release APK
  therefore shipped with cleartext=false, and the phone could not connect to a
  LAN Gateway. This script scopes the check to the release block itself.

  Idempotent: every overlay is guarded by a marker, so re-running over an
  already-patched file is a no-op.
"""

from __future__ import annotations

import re
import sys
from pathlib import Path

CLEARTEXT_MARKER = 'manifestPlaceholders["usesCleartextTraffic"]'
SIGNING_MARKER = "// acowork:signing-configs"


def _block_span(src: str, open_index: int) -> int:
    """Return the index just past the `}` that closes the block opened at
    `open_index` (the index of its `{`).

    Brace counting that skips string literals and comments, because the gradle
    file contains both and a `}` inside a string would end the block early.
    """
    depth = 0
    i = open_index
    n = len(src)
    while i < n:
        ch = src[i]
        if ch == '"':
            # Skip the string literal (handle the escaped quote).
            i += 1
            while i < n:
                if src[i] == "\\":
                    i += 2
                    continue
                if src[i] == '"':
                    i += 1
                    break
                i += 1
            continue
        if src.startswith("//", i):
            j = src.find("\n", i)
            i = n if j == -1 else j
            continue
        if src.startswith("/*", i):
            j = src.find("*/", i)
            i = n if j == -1 else j + 2
            continue
        if ch == "{":
            depth += 1
        elif ch == "}":
            depth -= 1
            if depth == 0:
                return i + 1
        i += 1
    return -1


def _release_block(src: str) -> tuple[int, int] | None:
    """Span of the `getByName("release") { ... }` statement, or None.

    The span starts at the `getByName` head (not at the brace) so the caller
    can both locate the statement and read the whole block body.
    """
    match = re.search(r'getByName\(\s*"release"\s*\)\s*\{', src)
    if not match:
        return None
    open_index = src.index("{", match.start())
    end = _block_span(src, open_index)
    if end == -1:
        return None
    return match.start(), end


def _android_block(src: str) -> tuple[int, int] | None:
    """Span of the top-level `android { ... }` block, or None."""
    match = re.search(r'(?m)^android\s*\{', src)
    if not match:
        return None
    open_index = src.index("{", match.start())
    end = _block_span(src, open_index)
    if end == -1:
        return None
    return open_index, end


def apply_cleartext(src: str) -> tuple[str, bool, str]:
    """Enable plaintext HTTP in the release build type.

    The marker check is scoped to the release block: the same
    `manifestPlaceholders[...]` line also exists in defaultConfig and in the
    debug build type, so a whole-file search always matched and the release
    block was never patched.
    """
    block = _release_block(src)
    if block is None:
        return src, False, 'no getByName("release") block found; left build.gradle.kts untouched'
    start, end = block
    if CLEARTEXT_MARKER in src[start:end]:
        return src, False, "release cleartext already enabled"

    brace = src.index("{", start)
    indent = re.match(r'(?m)^([ \t]*)', src[start:brace]).group(1)
    line = f'{indent}    {CLEARTEXT_MARKER} = "true"'
    out = src[: brace + 1] + "\n" + line + src[brace + 1 :]
    return out, True, "release cleartext enabled"


SIGNING_BLOCK = """

// acowork:signing-configs
// Empty-safe: with no `acowork.release.*` properties in ~/.gradle/gradle.properties
// the release build still produces an APK (unsigned). With them present the
// release APK is signed with that keystore. The properties live outside the
// repository, so no password is ever committed.
signingConfigs {
    create("release") {
        val storeFilePath = findProperty("acowork.release.storeFile") as String?
        if (storeFilePath != null) {
            storeFile = file(storeFilePath)
            storePassword = findProperty("acowork.release.storePassword") as String?
            keyAlias = findProperty("acowork.release.keyAlias") as String?
            keyPassword = findProperty("acowork.release.keyPassword") as String?
        }
    }
}
"""

SIGNING_ASSIGN = """
    // acowork:signing-assign
    val acoworkSigning = signingConfigs.findByName("release")
    val acoworkStoreFile = findProperty("acowork.release.storeFile") as String?
    if (acoworkSigning != null && acoworkStoreFile != null) {
        signingConfig = acoworkSigning
    }
"""


def apply_signing(src: str) -> tuple[str, bool, str]:
    """Add the signingConfigs block and the release signingConfig assignment.

    The two parts are handled INDEPENDENTLY. An earlier revision returned
    early when the block marker was already present - which skipped the
    assignment, so a `gen/` tree that carried the block but not the
    assignment stayed unsigned while the script reported "signing block
    already present". The two halves are separate patches with separate
    markers, so each one has to be checked on its own.
    """
    changed = False
    notes: list[str] = []

    if SIGNING_MARKER in src:
        notes.append("signing block already present")
    else:
        android = _android_block(src)
        if android is None:
            return src, False, "no android { } block found; signing block not applied"
        _, android_end = android

        # The signingConfigs block, as a direct child of `android { }`.
        # Inserted before buildTypes so the config exists when the build type
        # references it.
        build_types = re.search(r'(?m)^([ \t]*)buildTypes\s*\{', src[:android_end])
        if build_types:
            insert_at = build_types.start()
            indent = build_types.group(1)
        else:
            insert_at = android_end
            indent = "    "
        block = "\n".join(
            indent + line if line.strip() else line
            for line in SIGNING_BLOCK.strip("\n").split("\n")
        )
        src = src[:insert_at] + block + "\n\n" + src[insert_at:]
        changed = True
        notes.append("signingConfigs block added")

    # The assignment, inside the release build type.
    src, assigned, note = apply_signing_assignment(src)
    notes.append(note)
    changed = changed or assigned
    return src, changed, "; ".join(notes)


def apply_signing_assignment(src: str) -> tuple[str, bool, str]:
    block = _release_block(src)
    if block is None:
        return src, False, 'no getByName("release") block for the signingConfig assignment'
    start, end = block
    if "acowork:signing-assign" in src[start:end]:
        return src, False, "release signingConfig already assigned"
    brace = src.index("{", start)
    indent = re.match(r'(?m)^([ \t]*)', src[start:brace]).group(1)
    assign = "\n".join(
        indent + line if line.strip() else line
        for line in SIGNING_ASSIGN.strip("\n").split("\n")
    )
    out = src[: brace + 1] + "\n" + assign.rstrip("\n") + src[brace + 1 :]
    return out, True, "release signingConfig assigned"


def main() -> int:
    if len(sys.argv) < 2:
        print("usage: apply_release_overlays.py <gen/android dir>", file=sys.stderr)
        return 2
    gen = Path(sys.argv[1])
    gradle = gen / "app" / "build.gradle.kts"
    if not gradle.is_file():
        print(f"not found: {gradle}", file=sys.stderr)
        return 2

    src = gradle.read_text(encoding="utf-8")
    original = src

    src, _, note1 = apply_cleartext(src)
    print(f"      {note1}")
    src, _, note2 = apply_signing(src)
    print(f"      {note2}")

    if src != original:
        gradle.write_text(src, encoding="utf-8", newline="")
        print(f"      patched {gradle}")
    else:
        print(f"      {gradle} already up to date")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
