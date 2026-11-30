/**
 * A project with no icon of its own must not look like a *different* thing on
 * the phone than on the desktop.
 *
 * Why this exists: mobile shipped its own default project artwork (a 256px
 * cream card with a watermark), while Desktop's default is the nav rail's
 * purple PM mark — so the same project had two different faces, and the mobile
 * one carried so much baked-in padding that it read a size smaller than every
 * other tile in the list. Copying the asset is the whole fix; this test is the
 * hand that keeps the copy a copy (`dev/ci` cannot see across apps).
 */
import { describe, expect, it } from 'vitest'
import { existsSync, readFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import { dirname, resolve } from 'node:path'

const __dirname = dirname(fileURLToPath(import.meta.url))
const MOBILE_ASSET = resolve(__dirname, '../assets/project-default-icon.png')
const DESKTOP_ASSET = resolve(__dirname, '../../../acowork-desktop/src/assets/nav-icons/projects.png')

describe('the default project mark', () => {
  it('is the desktop nav rail artwork, byte for byte', () => {
    expect(existsSync(MOBILE_ASSET), 'mobile ships a default project icon').toBe(true)
    expect(existsSync(DESKTOP_ASSET), 'desktop still owns the source artwork').toBe(true)
    expect(readFileSync(MOBILE_ASSET).equals(readFileSync(DESKTOP_ASSET))).toBe(true)
  })
})