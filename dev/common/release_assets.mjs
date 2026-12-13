#!/usr/bin/env node
// Release assets that are not Tauri installers: the per-OS/arch core bundle
// (for remote Gateway / Node machines, which have no installer) and the
// `latest.json` the Desktop updater reads.
//
// Why one script with three modes instead of three scripts: the platform key
// (`windows-x86_64`, `darwin-aarch64`, ...) is the one piece of knowledge all
// three need, and a second copy of it is how a release ends up with a package
// nobody can download. Tauri accepts no other key spelling.
//
//   core     — tar.gz the staged sidecars (release job, after `package_desktop_*`)
//   fragment — one `latest-fragment-<platform>.json` per updater `.sig` (.sig
//              content, not its URL — the single most common mistake)
//   merge    — fold the fragments into `latest.json` and delete them, so the
//              raw fragments never reach the release page

import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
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
];

// Tauri's updater target names. Anything else and the platform is silently
// ignored by the client, which looks exactly like "no update available".
function platformKey() {
  const os = { win32: 'windows', darwin: 'darwin', linux: 'linux' }[process.platform];
  const arch = { x64: 'x86_64', arm64: 'aarch64' }[process.arch];
  if (!os || !arch) throw new Error(`unsupported platform ${process.platform}/${process.arch}`);
  return `${os}-${arch}`;
}

function core() {
  if (!fs.existsSync(BIN)) throw new Error(`${BIN} missing — run the packaging script first`);
  const members = fs.readdirSync(BIN);
  const missing = REQUIRED.filter((n) => !members.includes(n) && !members.includes(`${n}.exe`));
  if (missing.length) throw new Error(`${BIN} is missing ${missing.join(', ')} (found: ${members.join(', ')})`);
  if (!members.some((n) => /^(lib)?onnxruntime\.(dll|so|dylib)$/.test(n))) {
    throw new Error(`${BIN} has no ONNX Runtime library — embedding would break after unpacking`);
  }
  const out = path.join(OUT, `acowork-core-${platformKey()}.tar.gz`);
  fs.mkdirSync(OUT, { recursive: true });
  // Plain flags only: the Windows runner's `tar` is bsdtar, which rejects
  // GNU-only options like --sort/--owner.
  execFileSync('tar', ['-czf', out, '-C', BIN, '.'], { stdio: 'inherit' });
  console.log(`core bundle: ${out} (${members.length} files)`);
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
if (mode === 'core') core();
else if (mode === 'fragment') fragment();
else if (mode === 'merge') merge();
else {
  console.error('usage: release_assets.mjs core|fragment|merge');
  process.exit(2);
}