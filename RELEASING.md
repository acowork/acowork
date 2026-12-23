# Releasing ACowork

The release contract for maintainers and contributors. Read
[`CONTRIBUTING.md`](CONTRIBUTING.md) first — every merge gate there also
applies to a release commit. Credential procurement and CI secret setup are
maintainer-only operations and are intentionally not part of this document.

**Principles**

- `github.com/acowork/ACowork` is the review and release authority. The Gitee
  remote is a mirror, synced **after** the GitHub Release exists.
- One thing triggers a release: an annotated `v*` tag. Never move or delete a
  published tag — cut a patch release.
- The workflow publishes a **draft**. A maintainer verifies the assets and
  presses Publish; nothing reaches users automatically.
- The tag must point at a `master` commit whose CI is green.
- **The first release is `v0.1.0`.**

---

## 1. Version sources

[`VERSION`](VERSION) is authoritative.
[`dev/common/version.mjs`](dev/common/version.mjs) owns the other seven
declarations: `core/Cargo.toml` plus desktop/mobile `package.json`,
`tauri.conf.json` and `Cargo.toml`.

```bash
node dev/common/version.mjs check          # all declarations agree
node dev/common/version.mjs set 0.1.1       # bump VERSION + 7 declarations
node dev/common/version.mjs assert v0.1.0   # prove a tag matches VERSION
```

`./dev/ci.sh check` and `./dev/ci.sh all` run `check`, so a PR that bumps one
file and forgets the others fails CI.

**Bot packages are versioned independently.** `bots/*/manifest.toml` has
its own `version` and a `runtime_version` compatibility floor. Bump `version`
only for agents you changed, in the same commit as the source edit plus the
rebuilt `.bot`.

---

## 2. Agent packages and the hub mirror

The desktop installer embeds `bots/bot-packages/` as a Tauri resource, so
packages must be rebuilt **before** installers are produced. `build-agent.sh`
pins `SOURCE_DATE_EPOCH` to the last commit that touched the agent directory,
so a release build must come from a **clean, committed** work tree.

```bash
./dev/common/build-agent.sh bots/<name>-bot
cargo run --release --bin acowork-verify -- bots/bot-packages/<id>.bot
```

CI's `packages` job proves the shipped `.bot` matches its source tree. It
only soft-warns about mirror drift; the hard gate lives in the hub's own
publish workflow. One agent change is **two commits, in this order**:

1. Here — edit the agent, bump `version`, rebuild `.bot`, commit.
2. The hub — `dev/common/sync-hub-mirror.sh`, then merge the generated PR.

### Signing baseline

An upgrade is rejected unless the new `.bot`'s signing certificate
fingerprint matches the installed one (`CONTRIBUTING.md` §Signing rules).
`v0.1.0` fixes that baseline: all seven committed packages are signed by

`ceda819f36375e755976fcce1f45c85ba6393a36d3e4ffdd9b16688347501463`

Keep the key that signed them. It lives in the git-ignored
`bots/.signing-keys/`, staged by the maintainer; `build-agent.*` silently
generates a **new** key when `developer.key` is missing, so a fresh clone must
never be the release checkout. Changing this fingerprint later is a documented
uninstall/reinstall migration, not a re-sign.

---

## 3. Release procedure

Run from a clean `master` checkout. Every command is a gate — stop on the first
failure. `VERSION` already says `0.1.0`, so the first release needs no bump.

```bash
git checkout master && git pull github master
git status --porcelain                         # must be empty
node dev/common/version.mjs check
node dev/common/version.mjs assert v0.1.0
./dev/ci.sh all                                # stricter than CI: + frontend smoke
git add -A && git commit -m "chore(release): prepare v0.1.0"
#    Open PR → CI green → maintainer merges into master
git checkout master && git pull github master
# Dry run BEFORE tagging: builds all three installers on the branch and creates
# no release. Tag only when this run is green. A tag is the LAST step of a
# release, never the way to find out that a platform does not build: a tag that
# failed to build cannot be moved or reused, it only burns the next version
# number (v0.1.1 and v0.1.2 were spent like that and had to be deleted).
gh workflow run release.yml --ref master
gh run watch
git tag -a v0.1.0 -m "ACowork v0.1.0"
git push github v0.1.0
```

First release: no previous tag, so release notes fall back to "Initial
release"; validate a **fresh install** only; move
[`CHANGELOG.md`](CHANGELOG.md)'s `[Unreleased]` section to `[0.1.0]`. Later
releases insert `version.mjs set <new>` and add the previous-release upgrade
test.

Pushing the tag starts
[`.github/workflows/release.yml`](.github/workflows/release.yml):

| Job | What it does |
|---|---|
| `verify` | Tag matches `VERSION`, declarations agree, 14 architecture red lines. |
| `build` | Windows / macOS / Ubuntu: nine core binaries → `tauri build` → signed installers (renamed `acowork-desktop-<version>-<os>-<arch><kind>`) + `acowork-core-<os>-<arch>.tar.gz`. |
| `build-android` | Ubuntu + JDK 17 + NDK: `dev/android/build_mobile.sh --release-apk` → `acowork-mobile-<version>-android-arm64.apk`, signature verified with `apksigner` before it is uploaded. |
| `publish` | `latest.json` (updater manifest), `SHA256SUMS.txt`, Conventional-Commit release notes, **draft** Release. |

Every artifact name carries the platform, because Tauri's own names do not:
`ACowork_0.1.3_x64-setup.exe`, `ACowork_0.1.3_aarch64.dmg`, `ACowork_0.1.3_amd64.AppImage`
and an unversioned `ACowork.app.tar.gz` spell the arch three different ways and
never name the OS. `release_assets.mjs rename` rewrites them to
`acowork-desktop-<version>-<os>-<arch><kind>`
(`acowork-desktop-0.1.4-windows-x86_64-setup.exe`,
`acowork-desktop-0.1.4-darwin-aarch64.app.tar.gz`,
`acowork-desktop-0.1.4-linux-x86_64.AppImage`, …) and the `.sig` files follow
their artifact. It runs before the fragment step, so `latest.json`'s `url` — the
same string — cannot point at a name that no longer exists. The updater itself
reads only `latest.json`, so the change is invisible to clients except in the
release page and inside the download URL.

Then: verify the asset list and one SHA256, install fresh, press **Publish**,
mirror the tag to Gitee (`git push origin v0.1.0`), and confirm the hub mirror
PR merged if agents changed.

---

## 4. Hotfix, rollback, and known gaps

- Never delete or move a published tag. Fix on `master`, bump the patch, cut a
  new tag. A broken draft can be discarded and rebuilt on the same tag.
- Gitee sync, hub mirror merge and the iOS submission are manual.
- **Android ships as a release asset**, built by `build-android`; iOS has no
  equivalent and only reaches a device through the App Store. The APK is signed
  with the maintainer's keystore, which lives in four secrets (an unsigned
  release APK is refused by every phone, so the job fails fast without them):

  ```bash
  # values come from dev/android/sign_release.ps1's output on the maintainer
  # machine: $HOME/acowork-mobile.keystore + $HOME/.gradle/gradle.properties
  base64 -i acowork-mobile.keystore | tr -d '\n'   # → ANDROID_KEYSTORE_BASE64
  # → ANDROID_KEYSTORE_PASSWORD, ANDROID_KEY_ALIAS, ANDROID_KEY_PASSWORD
  ```

  Same keystore forever: a re-signed APK with a different key is refused as an
  upgrade, so the phone has to be uninstalled first. It is independent of the
  desktop installer signing and of `.bot` package signing.
- **App updates are wired** (`createUpdaterArtifacts` + `latest.json`), and that
  makes one key unrecoverable-by-design: the updater's Ed25519 private key.
  Generate it once, offline, and keep it two places:

  ```bash
  npm run tauri signer generate            # writes two files yourself
  # → GitHub secrets: TAURI_SIGNING_PRIVATE_KEY (the file's content),
  #   TAURI_SIGNING_PRIVATE_KEY_PASSWORD; and an offline backup.
  # → commit the .pub content into tauri.conf.json plugins.updater.pubkey.
  ```

  Lose it and every existing install must be upgraded by hand forever; the
  `build` job fails fast when the secret is absent. It is independent of the
  OS-level installer signing and of `.bot` package signing.
- A **local** bundle build now needs that key too (`createUpdaterArtifacts`
  signs every installer). Keep the file and point at it:

  ```bash
  export TAURI_SIGNING_PRIVATE_KEY_PATH=~/.tauri/acowork-updater.key
  ./dev/desktop/windows/package_desktop_windows.ps1      # or macos / linux
  ```

  `tauri dev` is unaffected.
- `latest.json` is written by `dev/common/release_assets.mjs merge` from the
  per-platform fragments the build job produced, so a new platform only needs a
  matrix entry. `releases/latest/download/latest.json` follows the Published
  Release only: a draft is invisible and a prerelease is skipped, which is what
  makes the existing draft → Publish flow double as staged rollout.
- **A machine without the desktop app upgrades from
  `acowork-core-<os>-<arch>.tar.gz`**, which the build job signs with the same
  Ed25519 key as the shell (`TAURI_SIGNING_PRIVATE_KEY`, one trust anchor for
  every artifact). The signature is checked against the key in
  `tauri.conf.json` (`acowork-core`, module `update::bundle`), so a mirror may
  serve the bytes — it cannot forge them.

  ```bash
  acowork-gateway self-update --version 0.1.5     # defaults to the release channel
  acowork-node self-update --version 0.1.5
  ```

  The target comes from `[update].target_version` when an operator pinned one,
  and otherwise from the release channel's `latest.json` — the same manifest the
  shell updater reads, so the Gateway and the Desktop can never be told about
  two different releases. That lookup is cached for 30 minutes, and
  `ACOWORK_UPDATE_CHANNEL_URL` points it at a mirror (or a fixture server) where
  GitHub is not reachable.

  From the Desktop panel it is the **Update now** button on the Gateway row
  (`POST /api/updates/apply`, admin-only) or on a node row behind the release
  target (`POST /api/updates/nodes/{node_id}/apply`, dispatched over MQTT as the
  `self_update` node command). Nothing restarts itself: the replaced binaries
  take effect at the next start, because a Gateway or Node that exits on a host
  with no supervisor is an outage rather than an upgrade. A binary inside a
  macOS `.app` is refused outright — swapping files there breaks the bundle
  seal, and the shell updater is the only thing that can re-seal it.
- The updater points at `github.com`. In a network where that host is slow or
  blocked, `endpoints` needs a mirror added (it falls through only on a non-2xx
  answer, not on a timeout).
- `acowork-core-<os>-<arch>.tar.gz` is published for machines that run Gateway
  or Node **without** the desktop app, and the self-update path above is its
  installer. Two limits are deliberate: the restart stays manual (no process
  manager is assumed), and the release bundle carries every sidecar, so an
  upgrade replaces embed / pm / doc / user / memory / runtime / lsp-relay too.
- Windows installer signing needs a decision before the first signed release.
  OS-level installer signing and `.bot` package signing are independent;
  v0.1.0 can ship unsigned installers without affecting package upgrades.
- The install path is updater-only: `commands/update.rs` stops the local Gateway
  process tree before handing the install directory to the installer. A Gateway
  started outside the app keeps its files locked and the install fails loudly
  instead of half-replacing the directory.
