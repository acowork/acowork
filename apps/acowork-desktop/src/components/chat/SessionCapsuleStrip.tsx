/**
 * Shared chrome for a secondary capsule row: back chip + horizontally
 * scrollable closable capsules. Used by execute-session capsules
 * (`ExecSessionCapsuleBar`) and by group → chat Source citations.
 *
 * Visual contract (do not diverge per caller):
 * - solid back chip with ArrowLeft (not the overflow chevron)
 * - active capsule = `bg-accent-strong` + white ink
 * - X on each capsule drops it; click toggles foreground
 */

import { useRef } from "react";
import { ArrowLeft, X } from "lucide-react";
import { cn } from "../../lib/utils";
import {
  ScrollableTabBar,
  type ScrollableTabBarHandle,
} from "../common/ScrollableTabBar";

export type SessionCapsuleItem = {
  /** Stable id within this strip (`agentId::sessionId`, …). */
  id: string;
  label: string;
  title?: string;
};

type Props = {
  items: SessionCapsuleItem[];
  activeId: string | null;
  onBack: () => void;
  /** Select a capsule; pass the same id again to toggle off. */
  onSelect: (id: string) => void;
  onClose: (id: string) => void;
  backLabel: string;
  closeLabel: (label: string) => string;
  /** Root `data-testid` (defaults to `session-capsule-strip`). */
  testId?: string;
  /** Per-capsule `data-testid` (defaults to `session-capsule`). */
  capsuleTestId?: string;
  backTestId?: string;
};

export function SessionCapsuleStrip({
  items,
  activeId,
  onBack,
  onSelect,
  onClose,
  backLabel,
  closeLabel,
  testId = "session-capsule-strip",
  capsuleTestId = "session-capsule",
  backTestId = "session-capsule-back",
}: Props) {
  const scrollableRef = useRef<ScrollableTabBarHandle>(null);

  if (items.length === 0) return null;

  return (
    <div
      className="flex select-none items-center gap-1 border-b border-border-divider bg-chat-body px-2 py-1.5"
      data-testid={testId}
    >
      <button
        type="button"
        className={cn(
          "flex h-6 shrink-0 items-center gap-0.5 rounded-md border border-border-outer bg-surface px-1.5 text-text-tertiary transition-colors",
          "hover:border-accent/40 hover:bg-[var(--color-accent)]/10 hover:text-text-secondary",
          "disabled:cursor-default disabled:opacity-40 disabled:hover:border-border-outer disabled:hover:bg-surface disabled:hover:text-text-tertiary",
        )}
        onClick={onBack}
        disabled={!activeId}
        aria-label={backLabel}
        data-testid={backTestId}
        title={backLabel}
      >
        <ArrowLeft size={12} strokeWidth={2.25} />
      </button>

      <ScrollableTabBar
        ref={scrollableRef}
        activeItemSelector={
          activeId ? `[data-session-capsule-id="${activeId}"]` : undefined
        }
        activeItemId={activeId ?? undefined}
      >
        {items.map((c) => {
          const isActive = activeId === c.id;
          return (
            <button
              key={c.id}
              type="button"
              data-session-capsule-id={c.id}
              data-active={isActive ? "true" : "false"}
              data-testid={capsuleTestId}
              className={cn(
                "group relative flex max-w-[14rem] items-center gap-1 rounded-full border px-2.5 py-0.5 text-xs transition-colors",
                isActive
                  ? "border-transparent bg-accent-strong font-medium text-white"
                  : "border-border-outer bg-surface text-text-tertiary hover:border-accent/40 hover:text-text-secondary",
              )}
              onClick={() => {
                if (scrollableRef.current?.hasMoved.current) return;
                onSelect(c.id);
              }}
              title={c.title ?? c.label}
            >
              <span className="truncate">{c.label}</span>
              <span
                role="button"
                tabIndex={0}
                className={cn(
                  "rounded-full p-0.5 opacity-70 hover:opacity-100",
                  isActive
                    ? "hover:bg-white/20"
                    : "hover:bg-danger/10 hover:text-danger",
                )}
                onClick={(e) => {
                  e.stopPropagation();
                  onClose(c.id);
                }}
                onKeyDown={(e) => {
                  if (e.key === "Enter" || e.key === " ") {
                    e.stopPropagation();
                    onClose(c.id);
                  }
                }}
                aria-label={closeLabel(c.label)}
              >
                <X size={10} />
              </span>
            </button>
          );
        })}
      </ScrollableTabBar>
    </div>
  );
}
