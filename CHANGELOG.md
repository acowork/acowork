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

## [0.1.5]

- **In-package subagents (ADR-135).** A host Bot can now carry selected library
  packages as `subagents/` inside its own package; the Runtime orchestrates them
  without spawning extra instances. The desktop gains the specialist step, the
  subagent bubble and the capsule bar; the runtime gains the observability
  endpoints and parent-session sync.
- **Outbound-only node data plane (ADR-134).** Gateway ↔ node traffic rides a
  reverse `/node-tunnel`, so a node behind NAT no longer needs an inbound port.
- **Self-update for gateway and node.** `acowork-gateway self-update` /
  `acowork-node self-update` pull a signed `acowork-core-<os>-<arch>.tar.gz`
  from the release channel; the desktop installs its shell update over the old
  version, behind one update store shared by the dots, the panel and the
  restart button.
- **Android ships as a release asset**: `build-android` builds and signs the
  APK from CI, alongside the Windows / macOS / Ubuntu installers.
- **Desktop:** the group right panel is rebuilt around
  setup / docs / tasks / workflows tabs, the sidebar tree draws its hierarchy
  with guide rails, and the recommended-MCP page is merged into MCP Servers.
- **Craft-app packaging**: the bridge template folds in the cursor shim and
  no-guess fonts.

## [0.1.4]

### Release artifacts are named after their platform

The `v0.1.3` release page carried `ACowork_0.1.3_x64-setup.exe`,
`ACowork_0.1.3_x64_en-US.msi`, `ACowork_0.1.3_aarch64.dmg`,
`ACowork_0.1.3_amd64.AppImage`, `ACowork_0.1.3_amd64.deb`,
`ACowork-0.1.3-1.x86_64.rpm` and an unversioned `ACowork.app.tar.gz` next to each
other: three different arch spellings (`x64` / `aarch64` / `amd64`), one file
with no version or arch at all, and nothing saying which OS any of them runs on.
That is Tauri's own naming, and nothing in the pipeline had a reason to change
it.

`dev/common/release_assets.mjs` gained a `rename` mode that runs in the build job
before the updater fragment is written:
`acowork-desktop-0.1.4-windows-x86_64-setup.exe`,
`acowork-desktop-0.1.4-windows-x86_64.msi`,
`acowork-desktop-0.1.4-darwin-aarch64.dmg`,
`acowork-desktop-0.1.4-darwin-aarch64.app.tar.gz`,
`acowork-desktop-0.1.4-linux-x86_64.AppImage` / `.deb` / `.rpm`, each `.sig`
beside it. The platform key is the same string `latest.json` uses, so a name and
its manifest entry cannot drift — the fragment step reads the file name *after*
the rename, so the updater's `url` follows automatically. `acowork-core-<os>-<arch>.tar.gz`
was already platform-named and is unchanged.

The updater reads only `latest.json`, so installed clients see nothing different
except a different download URL.

### Upgrading now updates the bundled agents

`v0.1.3` shipped `com.acowork.senior-engineer.bot` 1.3.6 while the Hub already
served 1.3.7, and an installed `0.1.3` stayed on 1.3.6 forever: the Local tab
seeded its library from the installer's `bot-packages/` **once**, and skipped any
file that already existed (`agent_library.rs`, PRD F14 "target exists → skip").
The bots in an installer only ever get newer, so the seed rule made every
upgraded machine a frozen snapshot of the first installer it ever ran — the
window is `resource_dir`, which the next installer replaces wholesale anyway.

The library is now mirrored on every Local-tab load: same-named bundled files are
overwritten, so a new installer's bots reach an existing installation, and the
row's 升级 button (`upgrade_local_agent`) has the new version to move instances
onto. Files the bundle does not ship — the user's own packages, and publish
artifacts, which are named `{agent_id}-{version}.bot` (D12) — are left untouched.

Accepted consequence: a bundled package deleted by hand comes back on the next
launch. The Local tab has no delete action (PRD §14.6 lists it as P2), so this is
only reachable by deleting files in the file manager.

### The About box reports the version that is actually installed

Settings → About printed `ACowork Desktop v0.1.0` on a `0.1.3` install. The string
was typed into the JSX, and none of the seven declarations `dev/common/version.mjs`
verifies lives in the frontend, so every release shipped the same stale number —
`v0.1.1`, `v0.1.2` and `v0.1.3` all said `0.1.0`. It now reads the running
binary's version through Tauri (`getVersion()` via `desktopVersion()`), with no
number in the source at all.

`./dev/ci.sh redlines` gained a matching red line: a literal
`ACowork Desktop vX.Y.Z` in the desktop sources fails the build, because the next
release would silently go stale the same way.

## [0.1.3]

The first release that publishes. `v0.1.1` and `v0.1.2` are tags that never
produced a release: under `v0.1.1` all three installer jobs failed, and under
`v0.1.2` Windows and Linux went green but macOS did not, so the `Draft GitHub
Release` step never ran and neither tag has a single artifact. Neither tag is
moved or reused.

### macOS: the frontend build gets more heap

`npm run build` (vite) aborted on the macOS arm64 runner with exit 134 and
`FATAL ERROR: Reached heap limit` at 2052 MB — Node 24's default old-space cap
on a runner with that much RAM. The production bundle legitimately needs more
than 2 GB: measured locally, `--max-old-space-size=2048` reproduces the abort
and `4096` builds clean in about ninety seconds. The packaging step now exports
`NODE_OPTIONS=--max-old-space-size=4096` for every platform. The shipped bundle
is unchanged; the previous attempt never got as far as producing one.

## [0.1.2]

Never published, see [0.1.3](#013). Everything below is nonetheless what the
release would have carried, and it is what `v0.1.3` ships.

### Release builds work on all three platforms

`v0.1.1` proved the packaging path only by failing — one bug per platform, each
in code no earlier gate had compiled or run.

- **macOS**: `dev/common/setup_ort.sh` normalised `uname -m` to the Linux
  spelling `aarch64` and then asked GitHub for
  `onnxruntime-osx-aarch64-1.22.0.tgz`. Microsoft publishes Apple Silicon as
  `osx-arm64`, so the download 404'd before the build started.
- **Linux**: the desktop crate did not compile at all. `linux_logind.rs` and
  `linux_screensaver.rs` still imported `zbus::message::MessageType`, which
  zbus 5 renamed to `zbus::message::Type`. The CI `desktop` job runs tsc and
  vitest only, so the release build was the first thing ever to compile that
  module.
- **Windows**: `bundle.targets` is `all`, so the build emits an NSIS
  `-setup.exe` and an MSI, each with its own `.sig`. `release_assets.mjs`
  required exactly one signature and aborted after a successful 40-minute
  build. It now picks the artifact the in-app updater can install — NSIS on
  Windows, AppImage on Linux, `.app.tar.gz` on macOS — and still refuses to
  guess when two unknown signatures are present.

### The e2e suites fit a 4-vCPU runner

`Rust workspace / Tests` failed on master with "user service never became
ready". A 10s startup grace — a production value, sized for an idle laptop —
was applied to fifteen Gateway e2e suites that each boot five services, four at
a time on a four-core runner, and the supervisor's own retry turned a slow boot
into a restart storm. The grace is now overridable with
`ACOWORK_STARTUP_GRACE_SECS` (production still uses the constant, and only the
e2e harnesses set the variable), and a grace timeout now carries the supervised
child's log tail into the Gateway log, which is what identified the second
cause: four services scanning twenty ports each from four fixed base ports
(18081-18084) exhausted the range and died with `Address already in use`. The
scan window is now 200 (`acowork_core::addr::PORT_SCAN_WINDOW`).

## [0.1.1]

The first tag. It never published either — the three installer jobs failed, so
`v0.1.0` was never cut and the tag carries everything since the tree's first
`VERSION` declaration.

### Updates happen in the app, from the GitHub release

Settings → Gateway lists the services and nodes behind a Gateway, so the update
verdict sits on those rows: a badge with the target version, and for the shell a
single button that replaces it. There is no per-service upgrade button, and that
is deliberate — the nine core binaries are one build with one version, and
`dev/common/version.mjs` pins them together; upgrading one row in place can only
produce a Gateway and a Node that disagree about the protocol. MQTT is in-process
inside the Gateway, so it could never be upgraded separately anyway.

What decides "newer" lives once, in `acowork_core::update`, because there was no
version comparison in the repo at all: the panel ranked node versions with
`Array.sort`, which reads `0.10.0` as older than `0.9.0`. `GET /api/updates`
reports the Gateway host and every enrolled Node against the release target; the
shell's own row comes from the Tauri updater instead, since the shell is not
built from this workspace (the Gateway cannot judge it) and the updater is the
only component that can install it.

The install is Rust-side, and stops the local Gateway process tree first. The
installer replaces the very binaries that tree holds open, and on Windows a
locked file turns an upgrade into a half-new installation directory — worse than
no upgrade. The updater's Ed25519 key is therefore unrecoverable by design: lose
it and existing installs must be upgraded by hand forever. `RELEASING.md` §4
carries the one-time setup and the fact that a local `tauri build` now needs it
too.

A remote machine that runs Gateway or Node without the desktop app gets
`acowork-core-<os>-<arch>.tar.gz` from the same release, but **cannot** update
itself yet: nothing there knows how to restart it, and letting a control-plane
message replace its own executable needs signature checks and `auth_enabled`
first. That is its own ADR, not a hidden button.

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

### A package built for another system is no longer installable (ADR-116)

An app package declares the platforms it runs on and the Gateway validates that
list, but the gallery never consulted it: a Windows-only package on macOS
installed, started and stayed blank, and nothing said why. The Extensions view
now asks the host for the same platform token `acowork_core` validates against
(`get_current_platform_token`) instead of trusting a UA string a frame can
rewrite. An incompatible entry is badged *unsupported on this system*, its
install action refuses with the platforms the package does name, and an entry
carrying no platform metadata stays installable — which is what every older
Gallery row is.

An online install got its own state as well. Downloading a package and waiting
on one that had already been fed to the supervisor shared a single "Installing…"
string, so a slow mirror read exactly like a hung process.

### A hosted app that cannot raise its own file dialog gets one from the host (ADR-116)

FigCraft's File ▸ Open did nothing on macOS. The app clicks a hidden
`<input type="file">` from an animation frame, and WKWebView honours a chooser only
while the window still holds the user activation that asked for one; Chromium (and
therefore WebView2) is lenient, so the same package worked on Windows and silently
did nothing here — no dialog, no error, no log line. The host raises the dialog
instead, which needs no activation: the app posts `openRequest{id,accept}`, the
Desktop asks the OS, and `read_host_file_bytes` returns the picked bytes as a raw
IPC payload under that id. The path comes only from that dialog's own result (a
frame has no IPC surface with which to assert one) and `dialog:allow-open` was
already a capability of the main webview, so the channel widens no permission.

The bytes go back **through the input that clicked**, not to a fixed app entry: an
app can own more than one file picker — FigCraft's Open and the colour panel's
Choose image share a single `pick_open_contents` — and only the engine knows which
callback is waiting, so answering every dialog through one entry would turn "pick an
image to fill" into "open a document". The hand-over is negotiated (`hello{bridge:2}`
up, `caps{features}` down), which leaves an older Desktop holding the browser's own
click, and a request the host cannot serve is answered with `openCancelled` at once
rather than left pending.

One more thing had to break for the fix to be visible. An app weaves its bridge into
the HTML it serves, so that page belongs to the running binary rather than to its
URL — and a response carrying only `Last-Modified` is heuristically fresh for hours,
during which a WebView replays its cache without asking. Keying the entry on the
version alone meant a **reinstall under the same version** looked exactly like a
change that had done nothing: the URL is unchanged and the old page is in charge. The
woven page now answers `Cache-Control: no-cache` (hashed assets stay cacheable — their
name is their bytes) and the entry URL carries the install stamp, `v={version}-{installed_at}`.
