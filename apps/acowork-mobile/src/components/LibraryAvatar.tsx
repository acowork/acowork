/**
 * LibraryAvatar — the document library's avatar slot (the mirror of
 * `ProjectIcon`, and of Desktop's `LibraryAvatar`).
 *
 * A library and a project are the same kind of thing in a list — a container
 * you enter — so they wear the same picture-in-a-rounded-square. What differs
 * is where the picture comes from:
 *
 *   with `icon`  → the library's own line glyph on a tinted tile (`.library-tile`)
 *   without      → the docs product artwork (`DEFAULT_LIBRARY_ICON`)
 *
 * The two branches are Desktop's resolution order exactly, so one library
 * shows the same face on both ends. `size` is passed in rather than hard-coded:
 * the row owns the slot (`LIST_AVATAR_SIZE`), so one avatar shape serves the
 * whole list.
 */

import { DEFAULT_LIBRARY_ICON, LIBRARY_ICONS } from '../lib/libraryIcons'

export interface LibraryAvatarProps {
  /** `DirMeta.icon` — a key of `LIBRARY_ICONS`; absent for the artwork default. */
  icon?: string | null
  /** Edge length in px. Must match the row's avatar slot. */
  size: number
}

export function LibraryAvatar({ icon, size }: LibraryAvatarProps) {
  const Glyph = icon ? LIBRARY_ICONS[icon] : undefined
  const style = { width: size, height: size }

  if (Glyph) {
    return (
      <span className="library-tile" style={style}>
        <Glyph
          aria-hidden
          style={{ width: Math.round(size * 0.55), height: Math.round(size * 0.55) }}
        />
      </span>
    )
  }

  return <img src={DEFAULT_LIBRARY_ICON} alt="" draggable={false} className="library-icon" style={style} />
}