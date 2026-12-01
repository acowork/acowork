"""Put dev/craft-bridge/hosted-bridge.js into each Craft adapter's injected bridge.

The six adapters (`<app>-app/apps/<app>-acowork/src/ui.rs`, sibling checkouts of
ACowork under the projects root) serve the same script with three per-app
differences: the app id, its theme command, and (VectorCraft only) the
download-capture poll. Its interface-language mapping is a fourth as soon as an
app's wasm grows a language command; an app without one keeps the empty
default. This rewrites the `<script data-acowork-bridge>` block from one
template so the six cannot drift.

    python3 dev/craft-bridge/apply-bridge.py [--check] [app ...]

The apps root is the directory holding the `<app>-app` checkouts, which sit
beside ACowork itself; `CRAFT_APPS_ROOT` overrides it for a layout where they
do not, so the script never needs editing to move.

`--check` renders the template and compares it to what each file already holds,
writing nothing: it exits non-zero on any drift. Run it before and after a
template change; `dev/ci.sh` runs it as part of the `craft_bridge` gate.
"""

import io
import os
import pathlib
import re
import sys

# This file is <apps-root>/ACowork/dev/craft-bridge/apply-bridge.py, so the
# checkout root is four levels up - the apps are ACowork's siblings, not its
# children.
ACOWORK_DIR = pathlib.Path(__file__).resolve().parents[2]
ROOT = pathlib.Path(os.environ.get("CRAFT_APPS_ROOT") or ACOWORK_DIR.parent)
TEMPLATE = (pathlib.Path(__file__).resolve().parent / "hosted-bridge.js").read_text(encoding="utf-8")
APPS = ["wordcraft", "gridcraft", "deckcraft", "pdfcraft", "vectorcraft", "figcraft"]
BLOCK = re.compile(r'const BRIDGE_SCRIPT: &str = r##"<script data-acowork-bridge=".*?</script>"##;', re.S)


def main() -> int:
    argv = sys.argv[1:]
    check_only = "--check" in argv
    apps = [a for a in argv if a != "--check"] or APPS
    rc = 0
    for app in apps:
        path = ROOT / f"{app}-app/apps/{app}-acowork/src/ui.rs"
        # A missing sibling checkout is a skip, not a crash: the list outlives
        # any one machine, and one absent app must not abort the other five.
        if not path.exists():
            print(f"{app}: NO TARGET at {path}")
            rc = 1
            continue
        source = io.open(path, encoding="utf-8").read()
        match = BLOCK.search(source)
        if not match:
            print(f"{app}: NO BRIDGE BLOCK in {path}")
            rc = 1
            continue
        current = match.group(0)
        theme = re.search(r"  function themeCommand\(dark\)\{(.*?)\}\n", current, re.S)
        lang = re.search(r"  function langCommand\(tag\)\{(.*?)\}\n", current, re.S)
        capture = re.search(r"(  function captureDownloads\(\)\{.*?\n  \})\n", current, re.S)
        body = (
            TEMPLATE.replace("__APP__", app)
            .replace("__THEME__", theme.group(1) if theme else 'return null;')
            .replace("__LANG__", lang.group(1) if lang else 'return null;')
            .replace("__CAPTURE__", capture.group(1) if capture else "  function captureDownloads(){}")
        )
        rendered = 'const BRIDGE_SCRIPT: &str = r##"' + body + '"##;'
        slots = f"{'+capture' if capture else ''}{'+lang' if lang else ''}"
        # A slot that did not match fell back to its no-op body above, which
        # renders a legal but behaviour-less bridge. Say so either way: an
        # in-sync file with a lost slot is exactly how an app silently stops
        # answering the host.
        if check_only:
            if rendered == current:
                print(f"{app}: in sync{slots}")
            else:
                print(
                    f"{app}: DRIFT — the file does not hold the template output"
                    f"{slots} ({len(current)} bytes on disk, {len(rendered)} rendered)"
                )
                rc = 1
            continue
        io.open(path, "w", encoding="utf-8", newline="").write(
            source[: match.start()] + rendered + source[match.end() :]
        )
        print(f"{app}: bridge{slots} written")
    return rc


if __name__ == "__main__":
    sys.exit(main())