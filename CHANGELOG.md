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

No GitHub Release has been published yet. The current tree declares `0.1.0`;
the first released tag will be `v0.1.0`.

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
