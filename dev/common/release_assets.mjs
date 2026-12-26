#!/usr/bin/env node
// Everything about a release that is decided by the platform: the installer
// names, the per-OS/arch core bundle (for remote Gateway / Node machines, which
// have no installer) and the `latest.json` the Desktop updater reads.
//
// Why one script with four modes instead of four scripts: the platform key
// (`windows-x86_64`, `darwin-aarch64`, ...) is the one piece of knowledge all of
// them need, and a second copy of it is how a release ends up with a package
// nobody can download. Tauri accepts no other key spelling.
//
//   rename   — give every collected installer a platform-prefixed name, so the
//              release page says which OS an artifact is for
//   core     — tar.gz the staged sidecars (release job, after `package_desktop_*`)
//   core-musl — the static-pie server bundle for the 2.28-class servers
//   fragment — one `latest-fragment-<platform>.json` per updater `.sig` (.sig
//              content, not its URL — the single most common mistake)
//   merge    — fold the fragments into `latest.json` and delete them, so the
//              raw fragments never reach the release page

import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import process from 'node:process';

const OUT = 'release-assets';
const BIN = 'apps/acowork-desktop/src-tauri/bin';

/// Everything the staged `bin/` must contain before it can be published. A
/// remote machine unpacks this bundle over its old install, so a missing piece
/// does not fail at download time — it fails later, one feature at a time.
const REQUIRED = [
  'acowork-gateway',
  'acowork-node',
  'acowork-runtime',
  'acowork-embed',
  'acowork-pm',
  'acowork-doc',
  'acowork-user',
  'acowork-memory',
  'acowork-lsp-relay',
  'acowork-relay',
];

/// Operator-facing files that ride along in the server bundle under `server/`:
/// the installer, the relay deployment runbooks it points the operator at, and
/// the systemd unit it templates. Paths are repo-relative; the staged name is
/// the last path segment.
///
/// They live INSIDE a directory on purpose: `acowork-core/src/update/bundle.rs`
/// `unpack()` moves top-level *files* only and skips directories, so a
/// `self-update` never litters `/usr/local/bin` with documentation.
const SERVER_FILES = [
  'dev/deploy/server/install.sh',
  'dev/deploy/relay/acowork-relay.service',
  'docs/runbooks/relay-selfhost-cn-deploy.md',
  'docs/runbooks/relay-ecs-cloudflare-deploy.md',
  'docs/runbooks/relay-esa-dns-deploy.md',
];

// Tauri's updater target names. Anything else and the platform is silently
// ignored by the client, which looks exactly like "no update available".
//
// `ACOWORK_PLATFORM` overrides the detected key. The release matrix runs one job
// per OS, so CI never needs it; it exists so a developer can replay another
// platform's artifact set on their own machine (`ACOWORK_PLATFORM=darwin-aarch64
// node dev/common/release_assets.mjs rename`) instead of discovering a broken
// name mapping in a 40-minute release run.
function platformKey() {
  const override = process.env.ACOWORK_PLATFORM;
  if (override) {
    if (!/^(windows|darwin|linux)-(x86_64|aarch64)$/.test(override)) {
      throw new Error(`ACOWORK_PLATFORM must look like darwin-aarch64, got ${override}`);
    }
    return override;
  }
  const os = { win32: 'windows', darwin: 'darwin', linux: 'linux' }[process.platform];
  const arch = { x64: 'x86_64', arm64: 'aarch64' }[process.arch];
  if (!os || !arch) throw new Error(`unsupported platform ${process.platform}/${process.arch}`);
  return `${os}-${arch}`;
}

/// Tauri names an installer after the product and its own arch spelling, which
/// is how a release page ends up with `ACowork_0.1.3_x64-setup.exe`,
/// `ACowork_0.1.3_aarch64.dmg`, `ACowork_0.1.3_amd64.AppImage` and a bare
/// `ACowork.app.tar.gz` side by side: three different arch spellings, one of
/// them absent, and nothing that says which OS a file is for. The updater does
/// not read these names (it reads `latest.json`), so the shape is ours to pick.
///
/// Order matters: `-setup.exe` before any bare `.exe`, `.app.tar.gz` before
/// `.tar.gz`. The suffix is kept verbatim — it *is* the artifact kind, dots and
/// case included, which is what keeps `.AppImage` and `.app.tar.gz` still
/// recognisable to `UPDATER_TARGET` below after the rename.
const INSTALLER_SUFFIX = ['-setup.exe', '.msi', '.dmg', '.app.tar.gz', '.AppImage', '.deb', '.rpm'];

/// `acowork-desktop-0.1.4-windows-x86_64-setup.exe` — product, version,
/// platform key, artifact kind. The platform key is the same string as the
/// `latest.json` platform entry, so the file name and the manifest cannot drift.
function desktopName(version, key, suffix) {
  return `acowork-desktop-${version}-${key}${suffix}`;
}

function rename() {
  const key = platformKey();
  const version = fs.readFileSync('VERSION', 'utf8').trim();
  if (!fs.existsSync(OUT)) throw new Error(`${OUT} missing — nothing was downloaded`);
  let renamed = 0;
  for (const name of fs.readdirSync(OUT)) {
    // A `.sig` travels with its artifact and is renamed in the same step.
    if (name.endsWith('.sig')) continue;
    const suffix = INSTALLER_SUFFIX.find((s) => name.endsWith(s));
    if (!suffix) continue;
    const target = desktopName(version, key, suffix);
    if (name === target) continue; // idempotent: an already-renamed artifact
    if (fs.existsSync(path.join(OUT, target))) {
      // Two bundle dirs with the same artifact (the packaging script copies
      // sidecars into both) — identical content, so dropping the duplicate is
      // right; a *different* artifact mapping onto one name is a bug.
      throw new Error(`refusing to overwrite ${target} while renaming ${name}`);
    }
    fs.renameSync(path.join(OUT, name), path.join(OUT, target));
    const sig = `${name}.sig`;
    if (fs.existsSync(path.join(OUT, sig))) fs.renameSync(path.join(OUT, sig), path.join(OUT, `${target}.sig`));
    console.log(`rename: ${name} -> ${target}`);
    renamed += 1;
  }
  console.log(`renamed ${renamed} installer(s) for ${key} ${version}`);
}

/// Tar `bin` (every member, dirs included) plus the `server/` operator files.
///
/// Stage out of tree so `bin/` (a Tauri resource, bundled into every desktop
/// installer) never grows the operator docs: they ride only in the server
/// bundle. `requireOrt` is false for the musl bundle, which ships no
/// `acowork-embed` at all.
function packCore(bin, out, required, requireOrt) {
  if (!fs.existsSync(bin)) throw new Error(`${bin} missing — run the packaging script first`);
  const members = fs.readdirSync(bin);
  const missing = required.filter((n) => !members.includes(n) && !members.includes(`${n}.exe`));
  if (missing.length) throw new Error(`${bin} is missing ${missing.join(', ')} (found: ${members.join(', ')})`);
  if (requireOrt && !members.some((n) => /^(lib)?onnxruntime\.(dll|so|dylib)$/.test(n))) {
    throw new Error(`${bin} has no ONNX Runtime library — embedding would break after unpacking`);
  }
  fs.mkdirSync(OUT, { recursive: true });

  const stage = fs.mkdtempSync(path.join(os.tmpdir(), 'acowork-core-'));
  try {
    // `bin/` holds a directory too (`lsp_install/`) — the old `tar -C BIN .`
    // carried it along, so the copy has to as well.
    for (const name of members) {
      fs.cpSync(path.join(bin, name), path.join(stage, name), { recursive: true });
    }
    const server = path.join(stage, 'server');
    fs.mkdirSync(server);
    for (const src of SERVER_FILES) {
      if (!fs.existsSync(src)) throw new Error(`${src} missing — the server bundle would ship without it`);
      fs.copyFileSync(src, path.join(server, path.basename(src)));
    }
    // Plain flags only: the Windows runner's `tar` is bsdtar, which rejects
    // GNU-only options like --sort/--owner.
    execFileSync('tar', ['-czf', out, '-C', stage, '.'], { stdio: 'inherit' });
  } finally {
    fs.rmSync(stage, { recursive: true, force: true });
  }
  console.log(`core bundle: ${out} (${members.length} files + ${SERVER_FILES.length} server/ files)`);
}

function core() {
  packCore(BIN, path.join(OUT, `acowork-core-${platformKey()}.tar.gz`), REQUIRED, true);
}

/// The musl static server bundle: same tarball shape, built from
/// `dist/linux-x86_64/bin` (musl static-pie, for the 2.28-class servers — see
/// `dev/deploy/server/build_linux_dist.sh`). Deliberately no `acowork-embed` /
/// ONNX Runtime, and no `.sig`: the in-app self-update always fetches the
/// glibc `acowork-core-<platform>.tar.gz`, so an operator installs this one by
/// hand from the release page.
const MUSL_BIN = 'dist/linux-x86_64/bin';
const MUSL_REQUIRED = [
  'acowork-gateway',
  'acowork-node',
  'acowork-runtime',
  'acowork-relay',
  'acowork-pm',
  'acowork-doc',
  'acowork-user',
  'acowork-memory',
  'acowork-lsp-relay',
  'acowork-sign',
  'acowork-verify',
  'acowork-keygen',
  'acowork-pack',
  'acowork-pack-app',
];

function coreMusl() {
  const key = platformKey();
  // Linux-only artifact: a musl bundle named `…-windows-x86_64-musl` would be a
  // release asset nobody can use.
  if (!key.startsWith('linux-')) throw new Error(`core-musl is Linux-only, got ${key}`);
  packCore(MUSL_BIN, path.join(OUT, `acowork-core-${key}-musl.tar.gz`), MUSL_REQUIRED, false);
}

function signatures() {
  if (!fs.existsSync(OUT)) throw new Error(`${OUT} missing — nothing was downloaded`);
  return fs
    .readdirSync(OUT)
    .filter((n) => n.endsWith('.sig'))
    .map((sig) => ({ sig, artifact: sig.slice(0, -'.sig'.length) }));
}

// The artifact the in-app updater can actually install, per platform.
//
// `bundle.targets` is "all", so Windows produces an NSIS `-setup.exe` *and* an
// MSI, each with its own `.sig` — and the updater only knows how to apply the
// NSIS one. Requiring "exactly one .sig" therefore failed every Windows
// release (v0.1.1 died here after a successful 40-minute build); picking
// `found[0]` instead would silently hand users an MSI the plugin cannot run.
// Order matters: NSIS before MSI, AppImage before anything else on Linux.
const UPDATER_TARGET = [
  /-setup\.exe$/, // Windows NSIS — the updater's own installer format
  /\.AppImage$/, // Linux
  /\.app\.tar\.gz$/, // macOS
];

function pickUpdaterArtifact(found, key) {
  for (const re of UPDATER_TARGET) {
    const hits = found.filter((f) => re.test(f.artifact));
    if (hits.length === 1) return hits[0];
    if (hits.length > 1) {
      throw new Error(
        `ambiguous ${key}: ${hits.length} artifacts match ${re}: ${hits.map((h) => h.artifact).join(', ')}`,
      );
    }
  }
  // No known updater target: accept a lone signature (an unusual packaging
  // config), and refuse to guess when there is more than one.
  if (found.length === 1) return found[0];
  throw new Error(`no updater artifact for ${key} among: ${found.map((f) => f.artifact).join(', ')}`);
}

function fragment() {
  const key = platformKey();
  const found = signatures();
  const { sig, artifact } = pickUpdaterArtifact(found, key);
  const body = {
    platform: key,
    url: artifact,
    signature: fs.readFileSync(path.join(OUT, sig), 'utf8').trim(),
    core: fs.existsSync(path.join(OUT, `acowork-core-${key}.tar.gz`)) ? `acowork-core-${key}.tar.gz` : null,
  };
  fs.writeFileSync(path.join(OUT, `latest-fragment-${key}.json`), JSON.stringify(body, null, 2));
  console.log(`fragment ${key}: ${artifact}`);
}

function merge() {
  const version = fs.readFileSync('VERSION', 'utf8').trim();
  const tag = process.env.GITHUB_REF_NAME;
  const repo = process.env.GITHUB_REPOSITORY;
  if (!tag || !repo) throw new Error('GITHUB_REF_NAME / GITHUB_REPOSITORY missing');
  const notes = fs.existsSync('RELEASE_NOTES.md') ? fs.readFileSync('RELEASE_NOTES.md', 'utf8') : '';

  const platforms = {};
  for (const name of fs.readdirSync(OUT).filter((n) => n.startsWith('latest-fragment-') && n.endsWith('.json'))) {
    const f = JSON.parse(fs.readFileSync(path.join(OUT, name), 'utf8'));
    // A download URL pinned to this tag, not `releases/latest/download/…`: that
    // path follows whichever release is currently flagged Latest, and a
    // prerelease's manifest would then hand users another version's bytes.
    platforms[f.platform] = {
      signature: f.signature,
      url: `https://github.com/${repo}/releases/download/${tag}/${encodeURIComponent(f.url)}`,
    };
    fs.rmSync(path.join(OUT, name));
  }
  const missing = ['windows-x86_64', 'darwin-aarch64', 'darwin-x86_64', 'linux-x86_64'].filter((k) => !platforms[k]);
  if (Object.keys(platforms).length === 0) throw new Error('no updater fragments — createUpdaterArtifacts produced no .sig');
  // Not an error: the matrix builds one macOS runner, so only one darwin arch
  // exists. Reported so a missing platform is visible in the release log.
  console.log(`latest.json platforms: ${Object.keys(platforms).join(', ')} (absent: ${missing.join(', ') || 'none'})`);

  fs.writeFileSync(
    path.join(OUT, 'latest.json'),
    JSON.stringify({ version, notes, pub_date: new Date().toISOString(), platforms }, null, 2),
  );
  console.log(fs.readFileSync(path.join(OUT, 'latest.json'), 'utf8'));
}

const mode = process.argv[2];
if (mode === 'rename') rename();
else if (mode === 'core') core();
else if (mode === 'core-musl') coreMusl();
else if (mode === 'fragment') fragment();
else if (mode === 'merge') merge();
else {
  console.error('usage: release_assets.mjs rename|core|core-musl|fragment|merge');
  process.exit(2);
}