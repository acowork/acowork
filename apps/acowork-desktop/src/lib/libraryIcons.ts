/**
 * Library icon catalogue.
 *
 * A **library's** icon is not an avatar. `BUILTIN_ICONS` (`icon-XX`) is the
 * portrait set the agent/user installers pick from — faces, palettes,
 * illustrations — and putting those on a document library reads as "a bot
 * lives here", which is exactly the wrong metaphor. This module is the
 * document-shaped catalogue instead: monochrome line glyphs that inherit
 * `currentColor` (so a row can turn them white when selected) plus the docs
 * product artwork from the left nav rail as the default identity.
 *
 * Two families, in picker order, because a real tree needs both:
 * - **document glyphs** (`book-open` … `library-big`): the container metaphor —
 *   books, notebooks, stacks, folders. Enough variants that a workspace with
 *   five libraries does not end up with five identical icons.
 * - **subject glyphs** (`beaker` … `clipboard-list`): one per kind of library
 *   people actually create — 研发 / 设计 / 测试 / 质量 / 市场调研 / 项目 /
 *   项目管理. Still line glyphs, still no faces: the subject is the material,
 *   not a persona.
 * - **identity glyphs** (`user-round` … `user-cog`): a deliberately small third
 *   set for libraries *about people* (用户 / 成员 / 权限). A line glyph of a
 *   person is not the same thing as `BUILTIN_ICONS`: that set is illustrated
 *   portraiture with its own colour and framing, while these are the same
 *   monochrome stroke weight as the rest of the catalogue, so an "用户" library
 *   reads as a subject, not as somebody's avatar.
 *
 * Storage contract: `DirMeta.icon` holds one of these keys (`"book-open"`),
 * a custom upload path (`"{dir_id}/icon/icon-01.png"`), or `None` for the
 * default. The doc service treats the value as an opaque string (see
 * `validate_library_icon`), so the key set can grow without a migration —
 * an unknown glyph key simply renders as the default.
 */

/** Custom upload path: contains `/` (builtin keys are single kebab tokens). */
export function isLibraryCustomIcon(icon?: string | null): boolean {
  return !!icon && icon.includes("/");
}

import type { LucideIcon } from "lucide-react";
import {
  Archive,
  Beaker,
  BookCopy,
  BookMarked,
  BookOpen,
  BookText,
  Boxes,
  Briefcase,
  ChartColumn,
  ClipboardList,
  Contact,
  FileStack,
  FileText,
  Files,
  Folder,
  FolderOpen,
  FolderTree,
  GraduationCap,
  IdCard,
  Layers,
  Library,
  LibraryBig,
  Notebook,
  NotebookPen,
  Palette,
  Scroll,
  ScrollText,
  ShieldCheck,
  UserCog,
  UserRound,
  Users,
} from "lucide-react";
import docsNavIcon from "../assets/nav-icons/docs.png";

/**
 * The default library identity: the same artwork the nav rail uses for the
 * docs surface. A library with no icon of its own should look like "documents",
 * not like a generic glyph — and it needs no stored value to do it.
 */
export const LIBRARY_DEFAULT_ICON_SRC: string = docsNavIcon;

/**
 * Document-flavoured glyphs, in picker order.
 *
 * Keys are kebab-case lucide names, which is also what the picker shows as the
 * tile's accessible name — so keep a key readable, and never reuse a key for a
 * different glyph (the stored value is the key, not the artwork).
 */
export const LIBRARY_ICONS: Record<string, LucideIcon> = {
  // ── The container: books, notebooks, stacks, folders ────────────────
  "book-open": BookOpen,
  "book-marked": BookMarked,
  "book-text": BookText,
  "book-copy": BookCopy,
  notebook: Notebook,
  "notebook-pen": NotebookPen,
  "file-text": FileText,
  files: Files,
  "file-stack": FileStack,
  scroll: Scroll,
  "scroll-text": ScrollText,
  library: Library,
  "library-big": LibraryBig,
  folder: Folder,
  "folder-open": FolderOpen,
  "folder-tree": FolderTree,
  layers: Layers,
  boxes: Boxes,
  archive: Archive,
  // ── The subject: what the library is about ──────────────────────────
  "graduation-cap": GraduationCap,
  beaker: Beaker,
  palette: Palette,
  "shield-check": ShieldCheck,
  "chart-column": ChartColumn,
  briefcase: Briefcase,
  "clipboard-list": ClipboardList,
  // ── The audience: libraries about people ────────────────────────────
  "user-round": UserRound,
  users: Users,
  "id-card": IdCard,
  contact: Contact,
  "user-cog": UserCog,
};

/** Stable key list (insertion order = picker order). */
export const LIBRARY_ICON_IDS: readonly string[] = Object.keys(LIBRARY_ICONS);
