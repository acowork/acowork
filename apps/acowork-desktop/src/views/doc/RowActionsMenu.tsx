/**
 * RowActionsMenu — one `⋯` trigger that carries a row's whole action set.
 *
 * Why: the library row is a two-line entity row whose name line also holds
 * the child-count badge and the expand chevron. Four icon buttons in the
 * tail took ~110px of a 240px sidebar, so the name truncated to one glyph
 * (「研.」) on every hover. One trigger costs ~22px and the actions move
 * into the menu, where each row has room for its icon AND its label.
 *
 * The panel is the app's menu language, not a new one: `DROPDOWN_PANEL_CLASS`
 * for the surface and `dropdownItemClass` for the rows (see
 * `components/common/dropdownTheme.ts`), positioned through
 * `computeDropdownPlacement` — the same measurement the chat toolbar and the
 * workspace picker use, so it flips above and clamps inside the viewport
 * instead of being cropped by the sidebar's `overflow-hidden`.
 *
 * Portal + `position: fixed` is load-bearing: the sidebar scrolls and the
 * capsule panes clip, so an absolutely-positioned panel inside the row cannot
 * escape them.
 *
 * a11y: the trigger is a `button` with `aria-haspopup="menu"` /
 * `aria-expanded`; the panel is `role="menu"` with `role="menuitem"` rows.
 * Opening moves focus to the first item, `↑`/`↓` walk the items, `Home`/`End`
 * jump, `Escape` closes and returns focus to the trigger, and closing on an
 * outside `mousedown` (capture phase, before the click can land elsewhere)
 * matches every other popup in the app.
 */

import { useCallback, useEffect, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { createPortal } from "react-dom";
import { Ellipsis } from "lucide-react";
import { useTranslation } from "../../i18n/useTranslation";
import { cn } from "../../lib/utils";
import {
  computeDropdownPlacement,
  DROPDOWN_EDGE_GAP,
} from "../../lib/dropdownPosition";
import {
  DROPDOWN_PANEL_CLASS,
  dropdownItemClass,
} from "../../components/common/dropdownTheme";

export interface RowAction {
  key: string;
  icon: ReactNode;
  label: string;
  onSelect: () => void;
  /** Destructive actions read as danger-tinted rows, as elsewhere in menus. */
  danger?: boolean;
  disabled?: boolean;
}

interface RowActionsMenuProps {
  /** Accessible name of the trigger (the menu itself has no title). */
  ariaLabel?: string;
  actions: RowAction[];
  /** Disables the trigger — the doc service is offline. */
  disabled?: boolean;
  /** Panel width in px. The menu is text-labelled, so it needs a floor. */
  width?: number;
}

export function RowActionsMenu({
  ariaLabel,
  actions,
  disabled,
  width = 180,
}: RowActionsMenuProps) {
  const { t } = useTranslation();
  const label = ariaLabel ?? t("doc.rowActions");

  const [open, setOpen] = useState(false);
  const [pos, setPos] = useState<{ top: number; left: number } | null>(null);
  const triggerRef = useRef<HTMLButtonElement>(null);
  const panelRef = useRef<HTMLDivElement>(null);
  const itemRefs = useRef<(HTMLButtonElement | null)[]>([]);

  const measure = useCallback(() => {
    const anchorEl = triggerRef.current;
    const panelEl = panelRef.current;
    if (!anchorEl || !panelEl) return;
    const r = anchorEl.getBoundingClientRect();
    const direction =
      window.innerHeight - r.bottom >= panelEl.offsetHeight + DROPDOWN_EDGE_GAP ||
      r.top < panelEl.offsetHeight + DROPDOWN_EDGE_GAP
        ? "down"
        : "up";
    const placement = computeDropdownPlacement({
      anchor: { left: r.left, right: r.right, top: r.top, bottom: r.bottom },
      menuWidth: panelEl.offsetWidth,
      menuHeight: panelEl.offsetHeight,
      viewportWidth: window.innerWidth,
      viewportHeight: window.innerHeight,
      direction,
      // The row sits in the LEFT pane; growing left would leave the window.
      align: "left",
    });
    setPos({ top: placement.top, left: placement.left });
  }, []);

  // First frame must already be placed: an unmeasured panel would flash at
  // (0,0). `visibility: hidden` until `pos` exists covers that.
  useLayoutEffect(() => {
    if (open) measure();
  }, [open, measure, actions.length]);

  useEffect(() => {
    if (!open) return;
    const onResize = () => measure();
    window.addEventListener("resize", onResize);
    window.addEventListener("scroll", onResize, true);
    return () => {
      window.removeEventListener("resize", onResize);
      window.removeEventListener("scroll", onResize, true);
    };
  }, [open, measure]);

  // Open → focus the first enabled item, so the keyboard path continues
  // inside the menu instead of stopping on the trigger.
  useEffect(() => {
    if (!open) return;
    const idx = actions.findIndex((a) => !a.disabled);
    (itemRefs.current[idx >= 0 ? idx : 0] ?? panelRef.current)?.focus();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open]);

  const close = useCallback((restoreFocus: boolean) => {
    setOpen(false);
    setPos(null);
    if (restoreFocus) triggerRef.current?.focus();
  }, []);

  useEffect(() => {
    if (!open) return;
    const onPointerDown = (e: MouseEvent) => {
      const target = e.target as Node;
      if (panelRef.current?.contains(target)) return;
      if (triggerRef.current?.contains(target)) return;
      close(false);
    };
    document.addEventListener("mousedown", onPointerDown, true);
    return () => document.removeEventListener("mousedown", onPointerDown, true);
  }, [open, close]);

  const onKeyDown = (e: React.KeyboardEvent) => {
    if (e.key === "Escape") {
      e.stopPropagation();
      close(true);
      return;
    }
    const enabled = actions.map((a, i) => ({ a, i })).filter(({ a }) => !a.disabled);
    if (enabled.length === 0) return;
    const current = enabled.findIndex(({ i }) => itemRefs.current[i] === document.activeElement);
    const step = e.key === "ArrowDown" ? 1 : e.key === "ArrowUp" ? -1 : 0;
    if (step !== 0) {
      e.preventDefault();
      const next = enabled[(current + step + enabled.length) % enabled.length];
      itemRefs.current[next.i]?.focus();
      return;
    }
    if (e.key === "Home" || e.key === "End") {
      e.preventDefault();
      itemRefs.current[(e.key === "Home" ? enabled[0] : enabled[enabled.length - 1]).i]?.focus();
    }
  };

  return (
    <>
      <button
        ref={triggerRef}
        type="button"
        aria-label={label}
        title={label}
        aria-haspopup="menu"
        aria-expanded={open}
        disabled={disabled}
        onClick={(e) => {
          e.stopPropagation();
          setOpen((v) => !v);
        }}
        onKeyDown={(e) => {
          // The trigger lives inside a row whose own key handler reacts to
          // Enter/Space; stop them from also toggling the row underneath.
          if (e.key === "Enter" || e.key === " ") e.stopPropagation();
        }}
        className={cn(
          "rounded p-1 text-text-tertiary transition-colors hover:bg-[var(--color-accent)]/10 focus-visible:bg-nav-item-hover focus-visible:text-text-secondary disabled:opacity-30 dark:focus-visible:text-text",
          open && "row-menu-open bg-[var(--color-accent)]/10 text-text-secondary",
        )}
      >
        <Ellipsis className="h-3 w-3" />
      </button>

      {open &&
        createPortal(
          <div
            ref={panelRef}
            role="menu"
            aria-label={label}
            tabIndex={-1}
            onKeyDown={onKeyDown}
            className={cn(DROPDOWN_PANEL_CLASS, "bg-modal-surface")}
            style={{
              position: "fixed",
              top: pos?.top ?? -9999,
              left: pos?.left ?? -9999,
              width,
              visibility: pos ? "visible" : "hidden",
            }}
          >
            {actions.map((action, i) => (
              <button
                key={action.key}
                ref={(el) => {
                  itemRefs.current[i] = el;
                }}
                type="button"
                role="menuitem"
                disabled={action.disabled}
                onClick={(e) => {
                  e.stopPropagation();
                  close(false);
                  action.onSelect();
                }}
                className={cn(
                  dropdownItemClass(false),
                  "gap-2 px-2.5 py-1.5 text-text",
                  action.danger && "text-danger-quiet hover:text-danger-quiet",
                  action.disabled && "cursor-not-allowed hover:bg-transparent",
                )}
              >
                <span className="flex h-3.5 w-3.5 shrink-0 items-center justify-center" aria-hidden>
                  {action.icon}
                </span>
                <span className="min-w-0 flex-1 truncate">{action.label}</span>
              </button>
            ))}
          </div>,
          document.body,
        )}
    </>
  );
}
