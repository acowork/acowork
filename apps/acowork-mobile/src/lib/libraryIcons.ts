/**
 * Library icon catalogue — the document-shaped glyph set, ported from Desktop
 * (`apps/acowork-desktop/src/lib/libraryIcons.ts`).
 *
 * Why not `BUILTIN_ICONS`: that is the bot / user portrait set (illustrations
 * and faces), and a library wearing one reads as "a bot lives here". A
 * library's icons are monochrome line glyphs that inherit `currentColor`, so
 * one component serves both the plain row and any future tinted variant.
 *
 * Storage contract: `DirMeta.icon` holds one of these keys (`"book-open"`) or
 * is absent. The doc service treats the value as an opaque string
 * (`validate_library_icon`), so an unknown key must render as the default,
 * never throw — hence the `undefined` lookup plus fallback in `LibraryAvatar`.
 *
 * Default identity: `DEFAULT_LIBRARY_ICON`, the same docs artwork Desktop falls
 * back to. A library with no icon of its own should look like "documents", not
 * like a generic glyph.
 */

import type { LucideIcon } from 'lucide-react'
import {
  Archive,
  BookMarked,
  BookOpen,
  Boxes,
  FileText,
  Folder,
  FolderTree,
  GraduationCap,
  Layers,
  Library,
  Notebook,
  Scroll,
} from 'lucide-react'
import libraryDefaultIconUrl from '../assets/library-default-icon.png'

/** Default library artwork (Vite resolves it to a hashed static URL). */
export const DEFAULT_LIBRARY_ICON: string = libraryDefaultIconUrl

/** Document-flavoured glyphs, in picker order (mirrors Desktop). */
export const LIBRARY_ICONS: Record<string, LucideIcon> = {
  'book-open': BookOpen,
  'book-marked': BookMarked,
  notebook: Notebook,
  'file-text': FileText,
  scroll: Scroll,
  library: Library,
  folder: Folder,
  'folder-tree': FolderTree,
  layers: Layers,
  boxes: Boxes,
  archive: Archive,
  'graduation-cap': GraduationCap,
}
