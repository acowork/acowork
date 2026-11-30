/**
 * LibraryIcon — shared glyph / custom-upload / default rendering for
 * document libraries **and** PM/workflow builtin tiles that reuse the same
 * catalogue (`LIBRARY_ICONS`).
 *
 * Lives under `components/common` (not `views/doc`) so ProjectAvatar /
 * ProjectIconPicker do not depend on a Doc view module.
 *
 * Value domain:
 * 1. `LIBRARY_ICONS` line glyphs (Builtin)
 * 2. Custom upload path (`{dir_id}/icon/icon-NN.ext`) — doc `icon-file`
 *    endpoint, bearer required → `AuthedImage`
 * 3. Missing / unknown key → nav-rail docs product artwork
 *
 * Glyphs use `currentColor` so selected rows that paint text white also
 * paint the icon white.
 */

import {
  LIBRARY_DEFAULT_ICON_SRC,
  LIBRARY_ICONS,
  isLibraryCustomIcon,
} from "../../lib/libraryIcons";
import { resolveLibraryIconUrl } from "../../lib/doc-api";
import { cn } from "../../lib/utils";
import { AuthedImage } from "./AuthedImage";

/**
 * Whether the icon is a line glyph (needs a rounded-square cradle) vs a
 * finished bitmap (default artwork or custom upload) that already has its
 * own shape.
 */
export function libraryIconIsGlyph(icon?: string | null): boolean {
  return !!icon && !isLibraryCustomIcon(icon) && !!LIBRARY_ICONS[icon];
}

/** Extract the owning `dir_id` from a custom icon relative path. */
function customIconDirId(path: string): string | null {
  const slash = path.indexOf("/");
  return slash > 0 ? path.slice(0, slash) : null;
}

export function LibraryIcon({
  icon,
  size = 18,
  className,
}: {
  icon?: string | null;
  size?: number;
  className?: string;
}) {
  if (isLibraryCustomIcon(icon)) {
    const dirId = customIconDirId(icon!);
    if (dirId) {
      return (
        <AuthedImage
          src={resolveLibraryIconUrl(dirId, icon!)}
          alt=""
          className={cn("shrink-0 object-cover rounded-[22%]", className)}
          style={{ width: size, height: size }}
          fallback={
            <img
              src={LIBRARY_DEFAULT_ICON_SRC}
              alt=""
              draggable={false}
              width={size}
              height={size}
              style={{ width: size, height: size }}
              className={cn("shrink-0 object-contain", className)}
            />
          }
        />
      );
    }
  }

  const Glyph = icon && !isLibraryCustomIcon(icon) ? LIBRARY_ICONS[icon] : undefined;
  if (Glyph) {
    return (
      <Glyph
        aria-hidden
        style={{ width: size, height: size }}
        className={cn("shrink-0", className)}
      />
    );
  }
  return (
    <img
      src={LIBRARY_DEFAULT_ICON_SRC}
      alt=""
      draggable={false}
      width={size}
      height={size}
      style={{ width: size, height: size }}
      className={cn("shrink-0 object-contain", className)}
    />
  );
}
