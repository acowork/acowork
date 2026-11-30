# Changelog

All notable changes to ACowork are documented here.

Release notes attached to a GitHub Release are **generated** at publish time by
[`dev/common/gen_changelog.mjs`](dev/common/gen_changelog.mjs) from Conventional
Commits, so this file is a human-readable summary rather than a second source of
truth. If a change needs a paragraph of explanation that a commit subject cannot
carry, add it here in the same commit as the change.

Versioning follows [Semantic Versioning](https://semver.org/). The single source
of truth for the current version is [`VERSION`](VERSION); see
[`RELEASING.md`](RELEASING.md).

Commit subjects are English, `<type>(<scope>): <summary>` — see
[`CONTRIBUTING.md`](CONTRIBUTING.md#commit-messages).

## [Unreleased]

## [0.1.1]

The first published release. `v0.1.0` was never cut — the tag and the release
did not exist, so this release carries everything since the tree's first
`VERSION` declaration.

### The mobile app (Android) ships as a signed APK

The mobile app is the release driver for this version: the Android shell is
what a phone can actually install, and the release path had never completed a
build. Three defects stood between `build_mobile.ps1 -ReleaseApk` and a
shippable APK, and none of them had been exercised before, because the build
failed before it produced anything:

- `tauri android build` has **no `--release` flag** — release is the default
  and the only profile switch is `--debug`. The script passed `--release`, so
  the CLI exited 2 with "unexpected argument '--release' found".
- The release build type was **never given plaintext-HTTP support**. The
  generated project defaults release to `cleartext=false`, so a release APK
  could not reach a Gateway over `http://<LAN-IP>:19876` — the OS network
  security policy rejects the request before the app sees it. The overlay
  meant to fix this matched its marker against the whole file, where
  `defaultConfig` and the debug build type already declare the same line, so
  it always matched and the release block was never patched.
- The `signingConfigs` block the README documents **did not exist** in the
  generated project, so the four `acowork.release.*` properties had nothing
  reading them and the release APK came out unsigned.

Both release-only settings now live in one committed overlay script
(`dev/android/apply_release_overlays.py`) that both build scripts call. It is
idempotent, and the signing block is empty-safe: with no properties present
the release build still produces an APK (unsigned), with them present it is
signed.

### The mobile app gets a project search, and the image viewer gets zoom

- `feat(mobile): search the project list, the same bar the chat and docs
  lists have` — the project list takes a search field, matching the bar the
  chat and document lists already have.
- `feat(mobile): pinch, drag and wheel zoom in the image viewer` — with the
  desktop's `feat(desktop): pinch and wheel zoom in both image entry points`
  alongside it, so the two shells zoom the same way.
- The chat geometry catches up with the desktop: the composer's capsule
  (filled, never framed), rounded bot avatars, the bubble corner squared where
  it meets the avatar, the explore block painted transparent, the desktop
  default project mark, and the document library taking the project icon's
  shape language — project and library rows now share the bot row geometry.

### Two CI gates that had been red on master are green again

Master's CI had been failing for two weeks — the desktop job and the Rust
workspace job both exited 1 on every push — so no tag could be cut from a
green commit. Both failures are fixed here:

- **The Rust one** was a rename that changed the contract on one side only.
  The hub interop guard used to read `ACOWORK_HUB_AGENTS` and was `#[ignore]`d,
  so the default `cargo test` run skipped it; a later commit renamed the
  variable to `ACOWORK_HUB_DIR` and dropped the `#[ignore]` — but `ci.yml`
  still exported `ACOWORK_HUB_AGENTS`, and the default run has no hub
  checkout next to the main repo. The test now reads both names and is
  `#[ignore]`d again, so the default run is quiet and the packages job checks
  the real hub.
- **The desktop one** was a missing test stub. jsdom is not a Tauri webview,
  so `window.__TAURI_INTERNALS__` does not exist and every
  `@tauri-apps/api` call throws. `FileEditorPanel` mounts `usePreviewBridge`,
  which subscribes to the native preview events; its test mocked
  `UrlPreviewView` but not `lib/previewHost`, so the real `listen()` ran. The
  throw happened in a React effect, so it did not fail a test directly — it
  surfaced as an unhandled rejection after the test had already passed, and
  Vitest counted the file as failed: "453 test files passed" in the log,
  exit code 1. The global test setup now provides the internals the API
  needs.

### A Linux-only safety bug in the stale-PID reap

`process_image_name` read `/proc/<pid>/comm`, which the kernel caps at 15
characters. A binary with a longer name came back truncated, and the caller
compares that against the expected name before **killing** the process — so a
truncated name that matches the wrong process kills an innocent one, exactly
what the reap exists to prevent. It now reads `/proc/<pid>/exe`, which carries
the full name.

### The in-app page preview is now a real browser view (ADR-118)

The desktop workspace preview could not open github.com — or any site that answers
`X-Frame-Options: deny` / `CSP frame-ancestors 'none'` — because it rendered pages in an
`<iframe>`, and that restriction is enforced by the browser engine on the embedded
document. There is no frontend workaround; Cursor and VS Code instead load the page as a
top-level webview.

The preview is now a **same-window child webview** (`Webview::add_child`, Tauri's
`unstable` feature): the page loads as a top-level document, so those headers do not
apply. Alongside it:

- navigation policy is parameterised by webview role (`App` unchanged, `Preview` allows
  `http`/`https` only), so an external URL is no longer blocked by the app's own allow-list;
- preview sessions are registered, capped at 3 with LRU eviction, and parked (not
  destroyed) on tab switch, so switching tabs no longer reloads the page;
- `capabilities/default.json` scopes by `webviews` instead of `windows` — previously every
  child webview inherited the app's IPC surface, which included `shell:allow-open` and `fs`;
  `dev/ci.sh` gained `run_desktop_ipc_scope_redline` to keep it that way;
- native surfaces paint above HTML, so HTML overlays hide the webview while open, and the
  toolbar/error card live outside its rectangle.

Two defects fixed by the same change: the "page is taking longer" hint that never fired
(an iframe still dispatches `onLoad` when XFO refuses it) and the "open in browser" button
that did nothing (`target="_blank"` with no new-window handler).

Two edges settled afterwards. A download inside a preview is still refused — there is no
download shelf and no destination UI — but the refusal is now reported and offers the system
browser — the download URL when a browser can fetch it, the page itself when the file was
  generated in memory (`blob:`), and no action at all when neither is openable — instead of a
  click that visibly does nothing. And the loopback refusal is scoped to
the app's own `devUrl` port rather than every `localhost` port: a dev server an agent is
working on is the page this host is most useful for.

### A turn's output is one row under the reply (ADR-119)

A turn can run a hundred tool calls and fold them into a dozen collapsed `Explored (N steps)`
blocks. The files and images that turn *produced* now get their own row under the last
assistant message: thumbnails for images, capsules for documents, one row per turn regardless
of step count.

The rule is general, not browser-specific: the Runtime persists the image bytes a tool
returned, records the files a tool declared, and writes one `system` row
(`metadata.type = "deliverables"`) at the turn's single exit. Nothing in either side reads a
tool name — swap the Playwright MCP for any other image-returning MCP and the diff is empty.
Only `(workspace_id, rel_path)` crosses the message channel; the desktop re-fetches the bytes
through the ordinary workspace file route and caches them in the existing LRU, and a click
opens the existing editor image viewer. Images from the built-in `image_read` tool, previously
visible to the model but never to the user, now appear there too.

Known gap in v1: a file written by `bash` is not visible (only `file_write` declares).
