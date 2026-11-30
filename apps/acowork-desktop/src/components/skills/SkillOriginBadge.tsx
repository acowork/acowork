import type { SkillOrigin } from "../../lib/types";
import { useTranslation } from "../../i18n/useTranslation";
import { cn } from "../../lib/utils";

/**
 * Which layer a skill came from (ADR-124 D5 / D10): `package` ships inside the
 * `.bot` (read-only, replaced on upgrade), `instance` was installed into the
 * agent's own writable layer (survives an upgrade, uninstallable).
 *
 * The Desktop reads the backend's `origin` field **verbatim**. It never infers
 * the layer from a path, an author or a name — that would be business logic in
 * the presentation layer, and both layers can hold the same skill name (the
 * instance one wins, which is exactly the case the badge exists to show).
 *
 * `undefined` — a Runtime that predates the two-layer merge — renders nothing:
 * an absent field is not evidence of either layer, and a wrong "包内" on a
 * self-installed skill is worse than no badge.
 */
export function SkillOriginBadge({
  origin,
  className,
}: {
  origin?: SkillOrigin;
  className?: string;
}) {
  const { t } = useTranslation();
  if (origin !== "package" && origin !== "instance") return null;
  const label =
    origin === "package" ? t("skillsPanel.originPackage") : t("skillsPanel.originInstance");
  return (
    <span
      className={cn(
        "shrink-0 rounded border px-1.5 py-0.5 text-10 font-medium whitespace-nowrap",
        origin === "package"
          ? "border-border-divider bg-surface text-text-tertiary"
          : "border-[var(--color-accent)] bg-[color-mix(in_srgb,var(--color-accent)_10%,transparent)] text-[var(--color-accent)]",
        className,
      )}
      title={label}
      data-skill-origin={origin}
    >
      {label}
    </span>
  );
}