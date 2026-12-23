/**
 * The shell's self-update verdict: which release counts as newer, and which
 * asset is the APK.
 *
 * The two ways this goes silently wrong are both covered here: a string
 * compare (which reads `0.10.0` as older than `0.9.0`, and once offered a
 * "downgrade" to every device on 0.10) and a release whose assets carry no
 * Android build — that must read as "no update", not as an update with an
 * undefined URL the download button would then try to open.
 */
import { afterEach, describe, expect, it, vi } from 'vitest'
import { checkMobileUpdate, compareVersions, parseRelease } from '../lib/updatesApi'

const RELEASE = (tag: string, assets: Array<{ name: string; browser_download_url: string }>) => ({
  tag_name: tag,
  body: 'changelog',
  assets,
})

const APK = {
  name: 'acowork-mobile-0.2.0-android-arm64.apk',
  browser_download_url: 'https://github.com/acowork/ACowork/releases/download/v0.2.0/x.apk',
}
const EXE = {
  name: 'ACowork_0.2.0_x64-setup.exe',
  browser_download_url: 'https://github.com/acowork/ACowork/releases/download/v0.2.0/setup.exe',
}

afterEach(() => vi.unstubAllGlobals())

describe('compareVersions', () => {
  it('compares numerically, not as text', () => {
    expect(compareVersions('0.10.0', '0.9.0')).toBe(1)
    expect(compareVersions('0.9.0', '0.10.0')).toBe(-1)
    expect(compareVersions('0.1.7', '0.1.7')).toBe(0)
    expect(compareVersions('0.2', '0.1.9')).toBe(0) // unparsable → no verdict
  })

  it('ignores the tag prefix and a pre-release suffix', () => {
    expect(compareVersions('v0.2.0', '0.1.7')).toBe(1)
    expect(compareVersions('0.2.0-rc1', '0.1.7')).toBe(1)
  })
})

describe('parseRelease', () => {
  it('picks the Android APK out of a mixed asset list', () => {
    const parsed = parseRelease(RELEASE('v0.2.0', [EXE, APK]))
    expect(parsed).toEqual({ version: '0.2.0', notes: 'changelog', apkUrl: APK.browser_download_url })
  })

  it('a release with no APK asset is not an update', () => {
    expect(parseRelease(RELEASE('v0.2.0', [EXE]))).toBeNull()
  })

  it('refuses a payload that is not a release at all', () => {
    expect(parseRelease(null)).toBeNull()
    expect(parseRelease({ message: 'Not Found' })).toBeNull()
    expect(parseRelease(RELEASE('v0.2.0', [{} as never]))).toBeNull()
  })
})

describe('checkMobileUpdate', () => {
  it('answers the newer release, with the URL the phone will open', async () => {
    vi.stubGlobal('fetch', vi.fn(async () => ({ ok: true, status: 200, json: async () => RELEASE('v0.2.0', [APK]) })))
    expect(await checkMobileUpdate('0.1.7')).toMatchObject({ version: '0.2.0' })
  })

  it('is null when this build is already the published version', async () => {
    vi.stubGlobal('fetch', vi.fn(async () => ({ ok: true, status: 200, json: async () => RELEASE('v0.1.7', [APK]) })))
    expect(await checkMobileUpdate('0.1.7')).toBeNull()
  })

  it('throws on a failed request — "cannot tell" is not "up to date"', async () => {
    vi.stubGlobal('fetch', vi.fn(async () => ({ ok: false, status: 403, json: async () => ({}) })))
    await expect(checkMobileUpdate('0.1.7')).rejects.toThrow('HTTP 403')
  })
})
