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
 * The catalogue is exactly `LIBRARY_ICON_PAGES × LIBRARY_ICON_PAGE_SIZE` keys
 * (90), laid out one page at a time by `LibraryIconGrid` (5 columns × 6 rows):
 * - **page 1 — container + people**: books, notebooks, stacks, folders
 *   (`book-open` … `archive`), then the small identity set for libraries
 *   *about people* (`user-round` … `user-cog`). A line glyph of a person is not
 *   the same thing as `BUILTIN_ICONS`: that set is illustrated portraiture with
 *   its own colour and framing, while these are the same monochrome stroke
 *   weight as the rest of the catalogue, so an "用户" library reads as a
 *   subject, not as somebody's avatar.
 * - **page 2 — robotics / AI / tech**: `bot`, `cpu`, `circuit-board`,
 *   `server`, `radar`, `rocket` … the material of an engineering library.
 * - **page 3 — medical + industry verticals**: `stethoscope`, `dna`,
 *   `factory`, `hard-hat`, `wheat`, `truck` … one per line of business.
 * Still line glyphs, still no faces: the subject is the material, not a persona.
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
  Activity,
  Archive,
  Atom,
  Bandage,
  Beaker,
  Binary,
  Blocks,
  Bone,
  BookCopy,
  BookMarked,
  BookOpen,
  BookText,
  Bookmark,
  Bot,
  BotMessageSquare,
  Boxes,
  Brain,
  BrainCircuit,
  Briefcase,
  Bug,
  Cable,
  ChartColumn,
  CircuitBoard,
  ClipboardList,
  Cloud,
  Code,
  Contact,
  Cpu,
  Database,
  Dna,
  Factory,
  FileSearch,
  FileStack,
  FileText,
  Files,
  FlaskConical,
  Folder,
  FolderClosed,
  FolderOpen,
  FolderTree,
  GraduationCap,
  Hammer,
  HardDrive,
  HardHat,
  HeartPulse,
  Hospital,
  IdCard,
  Landmark,
  Layers,
  Leaf,
  Library,
  LibraryBig,
  MemoryStick,
  Microchip,
  Microscope,
  Network,
  Notebook,
  NotebookPen,
  NotebookTabs,
  Palette,
  Pill,
  Plane,
  Radar,
  Recycle,
  Rocket,
  Router,
  Satellite,
  SatelliteDish,
  Scale,
  Scroll,
  ScrollText,
  Server,
  ShieldCheck,
  Ship,
  Stethoscope,
  Store,
  Syringe,
  Telescope,
  Terminal,
  Thermometer,
  Tractor,
  Truck,
  UserCog,
  UserRound,
  Users,
  Webhook,
  Wheat,
  Wifi,
  Wrench,
  Zap,
} from "lucide-react";
import docsNavIcon from "../assets/nav-icons/docs.png";

/**
 * The default library identity: the same artwork the nav rail uses for the
 * docs surface. A library with no icon of its own should look like "documents",
 * not like a generic glyph — and it needs no stored value to do it.
 */
export const LIBRARY_DEFAULT_ICON_SRC: string = docsNavIcon;

/** Glyphs per picker page — 5 columns × 6 rows. */
export const LIBRARY_ICON_PAGE_SIZE = 30;

/** Pages the picker shows; the catalogue must fill them exactly. */
export const LIBRARY_ICON_PAGES = 3;

/**
 * Monochrome line glyphs, in picker order (declaration order = page order).
 *
 * Keys are kebab-case lucide names, which is also what the picker shows as the
 * tile's accessible name — so keep a key readable, and never reuse a key for a
 * different glyph (the stored value is the key, not the artwork).
 */
export const LIBRARY_ICONS: Record<string, LucideIcon> = {
  // ── Page 1: the container, then the audience ────────────────────────
  "book-open": BookOpen,
  "book-marked": BookMarked,
  "book-text": BookText,
  "book-copy": BookCopy,
  notebook: Notebook,
  "notebook-pen": NotebookPen,
  "notebook-tabs": NotebookTabs,
  bookmark: Bookmark,
  "file-text": FileText,
  files: Files,
  "file-stack": FileStack,
  "file-search": FileSearch,
  scroll: Scroll,
  "scroll-text": ScrollText,
  library: Library,
  "library-big": LibraryBig,
  folder: Folder,
  "folder-open": FolderOpen,
  "folder-tree": FolderTree,
  "folder-closed": FolderClosed,
  layers: Layers,
  boxes: Boxes,
  archive: Archive,
  "clipboard-list": ClipboardList,
  "user-round": UserRound,
  users: Users,
  "id-card": IdCard,
  contact: Contact,
  "user-cog": UserCog,
  "graduation-cap": GraduationCap,
  // ── Page 2: robotics, AI, hardware, networks ────────────────────────
  beaker: Beaker,
  bot: Bot,
  "bot-message-square": BotMessageSquare,
  "brain-circuit": BrainCircuit,
  "flask-conical": FlaskConical,
  cpu: Cpu,
  "circuit-board": CircuitBoard,
  microchip: Microchip,
  "memory-stick": MemoryStick,
  "hard-drive": HardDrive,
  server: Server,
  database: Database,
  network: Network,
  wifi: Wifi,
  router: Router,
  cloud: Cloud,
  code: Code,
  terminal: Terminal,
  bug: Bug,
  binary: Binary,
  webhook: Webhook,
  cable: Cable,
  radar: Radar,
  satellite: Satellite,
  "satellite-dish": SatelliteDish,
  rocket: Rocket,
  telescope: Telescope,
  atom: Atom,
  zap: Zap,
  blocks: Blocks,
  // ── Page 3: medical, then industry verticals ────────────────────────
  pill: Pill,
  stethoscope: Stethoscope,
  syringe: Syringe,
  "heart-pulse": HeartPulse,
  dna: Dna,
  microscope: Microscope,
  hospital: Hospital,
  activity: Activity,
  bone: Bone,
  thermometer: Thermometer,
  brain: Brain,
  bandage: Bandage,
  palette: Palette,
  "shield-check": ShieldCheck,
  "chart-column": ChartColumn,
  briefcase: Briefcase,
  factory: Factory,
  hammer: Hammer,
  wrench: Wrench,
  "hard-hat": HardHat,
  tractor: Tractor,
  wheat: Wheat,
  truck: Truck,
  ship: Ship,
  plane: Plane,
  store: Store,
  landmark: Landmark,
  scale: Scale,
  leaf: Leaf,
  recycle: Recycle,
};

/** Stable key list (insertion order = picker order). */
export const LIBRARY_ICON_IDS: readonly string[] = Object.keys(LIBRARY_ICONS);
