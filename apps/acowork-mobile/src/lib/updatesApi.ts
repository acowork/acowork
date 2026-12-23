/**
 * Shell self-update for the phone: is a newer APK published, and where.
 *
 * The Desktop asks the Tauri updater (`commands/update.rs`); Android cannot —
 * `tauri-plugin-updater` ships no Android install path — and the phone's shell
 * is not in the Gateway's `/api/updates` payload either, which reports the
 * machines that Gateway supervises, not the app in your hand. So the shell
 * reads the release channel itself: the same GitHub release `latest.json`
 * points at, whose assets carry the signed APK.
 *
 * One difference from Desktop that is not a shortcut: an APK cannot be replaced
 * silently on Android — the system installer always asks. The upgrade is
 * therefore "hand the asset URL to the browser"; the OS does the last step.
 */

/** Same repo the Desktop updater's `latest.json` endpoint lives under. */
const RELEASES_API = 'https://api.github.com/repos/acowork/ACowork/releases/latest'

/** Advisory: a slow network must not stall the settings screen. */
const TIMEOUT_MS = 8000

/** `acowork-mobile-<version>-android-arm64.apk` — the asset `build-android` uploads. */
const APK_ASSET = /^acowork-mobile-.*-android-arm64\.apk$/

export interface MobileUpdate {
  version: string
  /** The release body (changelog); absent on a release with no notes. */
  notes?: string | null
  apkUrl: string
}

/** `v0.1.8` / `0.1.8-rc1` → `[0, 1, 8]`. Unparsable → null, never a guess. */
function parts(v: string): [number, number, number] | null {
  const m = /^v?(\d+)\.(\d+)\.(\d+)/.exec(v.trim())
  if (!m) return null
  return [Number(m[1]), Number(m[2]), Number(m[3])]
}

/**
 * -1 / 0 / 1 per component, numerically: `0.10.0` is newer than `0.9.0`, which
 * a string compare gets backwards. Pre-release suffixes are ignored (a `-rc1`
 * orders as its base version) — ceiling: this only ever compares the tag the
 * release channel publishes with the version baked into this build, and the
 * channel skips prereleases.
 */
export function compareVersions(a: string, b: string): number {
  const x = parts(a)
  const y = parts(b)
  if (!x || !y) return 0
  for (let i = 0; i < 3; i++) {
    const [l, r] = [x[i]!, y[i]!]
    if (l !== r) return l < r ? -1 : 1
  }
  return 0
}

/**
 * Shape guard at the trust boundary: a 200 from a captive portal, a proxy's
 * error page, or a release cut before the Android job existed must not reach
 * the UI as "an update with url undefined".
 */
export function parseRelease(data: unknown): MobileUpdate | null {
  const r = data as { tag_name?: unknown; body?: unknown; assets?: unknown } | null
  if (!r || typeof r.tag_name !== 'string' || !Array.isArray(r.assets)) return null
  for (const a of r.assets as Array<{ name?: unknown; browser_download_url?: unknown }>) {
    if (typeof a?.name !== 'string' || !APK_ASSET.test(a.name)) continue
    if (typeof a.browser_download_url !== 'string') continue
    return {
      version: r.tag_name.replace(/^v/, ''),
      notes: typeof r.body === 'string' ? r.body : null,
      apkUrl: a.browser_download_url,
    }
  }
  return null
}

/**
 * A newer release than `current`, or `null` when this build is current (or the
 * release carries no APK yet). Network / shape failures THROW on purpose: the
 * caller has an explicit "check now" button, and "can't tell" must not be
 * painted as "you're up to date".
 */
export async function checkMobileUpdate(current: string): Promise<MobileUpdate | null> {
  const resp = await fetch(RELEASES_API, {
    headers: { Accept: 'application/vnd.github+json' },
    signal: AbortSignal.timeout(TIMEOUT_MS),
  })
  if (!resp.ok) throw new Error(`HTTP ${resp.status}`)
  const update = parseRelease(await resp.json())
  if (!update || compareVersions(update.version, current) <= 0) return null
  return update
}

/**
 * This shell's own version, or `null` where there is no Tauri host (browser
 * dev, vitest). Read from the runtime, never hardcoded — the Desktop's About
 * panel said "v0.1.0" through three releases because the number was typed in.
 */
export async function appVersion(): Promise<string | null> {
  try {
    const { getVersion } = await import('@tauri-apps/api/app')
    return await getVersion()
  } catch {
    return null
  }
}

/** Hand the APK URL to the system browser (Rust-side, scheme-checked). */
export async function openDownload(url: string): Promise<void> {
  const { invoke } = await import('@tauri-apps/api/core')
  await invoke('open_external_url', { url })
}
