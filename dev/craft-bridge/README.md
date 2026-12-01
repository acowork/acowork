# craft-bridge

One template, six adapters. `hosted-bridge.js` is the single source of the
`postMessage` bridge that the six Craft hosted apps (`wordcraft`, `gridcraft`,
`deckcraft`, `pdfcraft`, `vectorcraft`, `figcraft`) inject into the HTML they
serve, and `apply-bridge.py` renders it into each app's
`<app>-app/apps/<app>-acowork/src/ui.rs`. Six hand-written copies is how a bridge
ends up answering the host in one app and silently dropping the message in
another, so the copies are not allowed to exist.

## Layout

```
hosted-bridge.js      the template - the only file to edit for a new channel
apply-bridge.py       renders it into each adapter's BRIDGE_SCRIPT
bridge-harness.html   a sandboxed page that boots one app's UI in an iframe,
                      which is the only way to see the injected bridge: the
                      shim is woven at serve time, so the index.html on disk is
                      not the thing under test, and as a top-level frame the
                      page posts nothing (PAGE is null outside an iframe).
                      Serve this directory and open
                      bridge-harness.html?app=<app>&src=http://127.0.0.1:<port>/ui/
```

## Regenerating

```bash
python3 dev/craft-bridge/apply-bridge.py --check   # compare, write nothing, non-zero on drift
python3 dev/craft-bridge/apply-bridge.py           # rewrite all six
python3 dev/craft-bridge/apply-bridge.py figcraft  # one app
```

The apps live beside this checkout (`../<app>-app`); `CRAFT_APPS_ROOT` overrides
that for a different layout. An app with no checkout is reported and skipped,
because the list outlives any one machine.

Per-app differences are the three slots `themeCommand`, `langCommand` and
`captureDownloads`; they are read back out of the block already in the target
file and restored into the rendered output, so the apps keep their own command
names while sharing everything else. `--check` prints which slots it found and
names any file that is not the template output. Read that: an app whose slot
stopped matching is not drifting, it lost a behaviour - the rendered bridge
falls back to a legal, silent `return null;`. Applying is idempotent, and it is
worth proving that before trusting a template change.

## The gate

`dev/ci.sh` runs `run_craft_bridge_redline`, which pairs the message surface
against the host side
(`apps/acowork-desktop/src/components/apps/AppFrame.tsx`) in both directions:
everything the template posts must be handled by the host, and everything the
host sends must be handled by the template. It is not symmetric on purpose -
`AppFrame` hosts every packaged app, so a channel the host answers that no Craft
template posts is a feature. Where the app checkouts are present it also asserts
`--check`, so a template change cannot land without the six being rewritten.

## Contract

The message set is specified in `docs/adr/{zh,en}/ADR-116-hosted-application-framework.md`
§3.4 (bridge v2). A change to the surface is four edits in one commit: the
template here, ADR-116, `docs/design/{zh,en}/35-hosted-app-dual-canvas.md`, and
the apps after a re-run of `apply-bridge.py`.

## Not brought over

Two scripts that used to sit beside these files stayed behind: the packaged-app
acceptance runner and the trunk rebuild-and-pack helper. Both hardcoded one
Windows box (`/e/projects/tranxon/...`, `chrome.exe`, `cygpath`, `powershell`) and
neither had a caller or a macOS port, which is the same reason this directory
belongs under `dev/` rather than `build/`: a script nobody can run gets deleted,
and with it the knowledge. What they did is written down above instead.

A fourth file, `hosted-bridge.check.js`, was dropped rather than moved. It looked
like a self-check and was in fact an older copy of the template - no `__LANG__`
slot, no `openRequest` takeover, no font settling - and keeping a second template
next to the single source is exactly the failure this directory exists to prevent.
