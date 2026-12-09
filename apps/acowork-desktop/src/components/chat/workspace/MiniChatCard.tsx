/**
 * MiniChatCard — one chat, one screen, no scrolling (design §4, §12, §13).
 *
 * Three bands, the same three the fullscreen surface has:
 *
 *   header    avatar (double-click → fullscreen) + name / role + the session
 *             title + the shared session dropdown
 *   body      the newest messages, filled to the card's available height and
 *             CLIPPED at the top (`overflow-hidden`, bottom-aligned) — no
 *             scrollbar, no pager; the fullscreen surface is the only way to
 *             read the rest (design §12.1)
 *   foot      a scaled-down twin of the composer
 *
 * What this card deliberately is NOT: a second store, a second cache, or a
 * second transcript renderer. Rows come from `chatSessionStore.windows` (the
 * same window the fullscreen surface reads, mounted read-only), the fold into
 * runs / questions is `useTranscriptLayout` + `activeAsk` (the same projection
 * the group panel uses), and the bubble shape is `bubbleShapeClass` — so the
 * card cannot drift from the surfaces it mirrors.
 *
 * Resource ceiling (design §12.2): at most 30 messages in the DOM
 * (`MINI_FIT_HARD_CAP`), no listener per message (the card is one click
 * target), no scroll measurement, and `content-visibility: auto` so offscreen
 * cards are not laid out at all.
 */
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import {
  ChevronDown,
  Check,
  Loader2,
  Lock,
  Send,
  TriangleAlert,
  Users,
} from "lucide-react";
import { AgentAvatar } from "../../common/AgentAvatar";
import { Tooltip } from "../../common/Tooltip";
import { showToast } from "../../common/ToastProvider";
import { useTranslation } from "../../../i18n/useTranslation";
import { cn } from "../../../lib/utils";
import { listRowHover } from "../../../lib/ui-styles";
import { isProcessing } from "../../../lib/types";
import {
  useChatSessionStore,
  type ChatMessageRow,
} from "../../../stores/chatSessionStore";
import { useChatStore } from "../../../stores/chatStore";
import { useTranscriptLayout } from "../useTranscriptLayout";
import { activeAsk } from "../chatTranscriptGroups";
import { bubbleShapeClass } from "../bubbleShape";
import { SessionListDropdown } from "../SessionTabBar";
import type { ChatWorkspaceEntry } from "./useChatWorkspaceEntries";
import {
  fitMiniMessages,
  shrinkMiniFit,
  type MiniFitLine,
  type MiniFitMetrics,
} from "../../../lib/miniTranscriptFit";

/** One message the card draws. Plain text on purpose: a card is a glance, and
 *  markdown/measurement here is a cost the fullscreen surface already pays. */
interface MiniMessage {
  key: string;
  own: boolean;
  text: string;
}

/** The bubble's own text class — also what the measurement probe wears, so the
 *  line height it reads is the one the bubbles render at. */
const BUBBLE_TEXT_CN = "text-11 leading-[1.45]";
/** `py-1` on the bubble plus the flex gap between bubbles: this component's own
 *  layout constants, not theme facts. */
const BUBBLE_PAD = 8;
const BUBBLE_GAP = 4;

export function MiniChatCard({
  entry,
  onOpen,
}: {
  entry: ChatWorkspaceEntry;
  /** Leave the grid — the card was clicked, or its dropdown asked for a
   *  session only the fullscreen surface can draw. */
  onOpen: (entry: ChatWorkspaceEntry) => void;
}) {
  const { t } = useTranslation();
  const chatSessionId = entry.chatSessionId;
  const win = useChatSessionStore((s) =>
    chatSessionId ? s.windows[chatSessionId] : undefined,
  );
  const rows = useMemo(() => (win ? [...win.older, ...win.tail] : []), [win]);

  // Mount the session READ-ONLY: the same store calls the fullscreen surface
  // makes (`openAgent` resolves the pair's Chat session, `openGroup` registers
  // the window for the doorbell), never a parallel fetch of our own.
  useEffect(() => {
    const store = useChatSessionStore.getState();
    if (entry.kind === "agent") {
      if (!store.byAgent[entry.id]?.resolved) void store.openAgent(entry.id);
      return;
    }
    if (!store.windows[entry.id]) void store.openGroup(entry.id);
  }, [entry.kind, entry.id]);

  const { items } = useTranscriptLayout(rows, entry.id);
  const ask = useMemo(() => activeAsk(items), [items]);
  const askRow = ask?.pendingAsk ?? null;
  const run = useMemo(() => {
    for (let i = items.length - 1; i >= 0; i--) {
      const it = items[i];
      if (it.kind === "run") return it;
    }
    return null;
  }, [items]);
  const runStatus = useChatStore((s) =>
    run
      ? (s.agentStates?.[run.instanceId]?.sessionStates?.[run.execSessionId]
          ?.sessionStatus ?? null)
      : null,
  );
  const exploring = isProcessing(runStatus);

  const messages = useMemo<MiniMessage[]>(() => {
    const out: MiniMessage[] = [];
    for (const it of items) {
      if (it.kind !== "row") continue;
      const row = it.row;
      if (row.kind !== "user_message" && row.kind !== "agent_message") continue;
      const text = (row.body ?? "").trim();
      if (!text) continue;
      out.push({ key: String(row.seq), own: row.kind === "user_message", text });
    }
    return out;
  }, [items]);

  const [listOpen, setListOpen] = useState(false);
  const [draft, setDraft] = useState("");

  return (
    <article
      data-testid="mini-chat-card"
      data-entry-id={entry.id}
      onClick={() => onOpen(entry)}
      onKeyDown={(e) => {
        if (e.key === "Enter") onOpen(entry);
      }}
      role="button"
      tabIndex={0}
      aria-label={entry.name}
      className={cn(
        // NESTED_PANEL_CN's geometry (14px + hairline) SPELLED OUT: that shell
        // carries `overflow-hidden`, which would clip the header's session
        // dropdown — a popover that has to escape the card. Clipping belongs to
        // the message body alone, which keeps its own `overflow-hidden`.
        "flex h-full min-w-0 cursor-pointer flex-col rounded-[14px]",
        "border border-border-divider",
        "bg-right-panel text-text hover:border-border-strong",
        // Offscreen cards skip layout and paint entirely (design §7.5).
        "[content-visibility:auto] [contain-intrinsic-size:auto_320px_240px]",
      )}
    >
      {/* ── Band 1: header ───────────────────────────────────────────── */}
      <header className="relative flex shrink-0 items-center gap-1.5 px-2 py-1.5">
        {entry.kind === "agent" ? (
          <AgentAvatar
            agentId={entry.id}
            displayName={entry.name}
            avatarUrl={entry.avatar}
            version={entry.version}
            builtinAvatarId={entry.builtinAvatar}
            size={20}
            className="shrink-0"
          />
        ) : (
          <span className="flex h-5 w-5 shrink-0 items-center justify-center rounded-full bg-panel-inset text-text-secondary">
            <Users className="h-3 w-3" aria-hidden />
          </span>
        )}
        <div className="min-w-0 flex-1">
          <div className="flex min-w-0 items-baseline gap-1.5">
            <span className="truncate text-11 font-semibold">{entry.name}</span>
            {entry.role ? (
              <span className="truncate text-10 text-text-tertiary">{entry.role}</span>
            ) : null}
          </div>
          <div className="truncate text-10 text-text-tertiary">
            {entry.sessionTitle?.trim() || t("chatWorkspace.untitledSession")}
          </div>
        </div>
        {entry.kind === "agent" ? (
          <Tooltip content={t("chatWorkspace.switchSession")} variant="plain">
            <button
              type="button"
              aria-label={t("chatWorkspace.switchSession")}
              className={cn(
                "inline-flex h-5 w-5 shrink-0 items-center justify-center rounded text-text-tertiary",
                listOpen ? "bg-surface-hover text-[var(--color-accent)]" : listRowHover,
              )}
              onClick={(e) => {
                e.stopPropagation();
                setListOpen((v) => !v);
              }}
            >
              <ChevronDown className="h-3 w-3" aria-hidden />
            </button>
          </Tooltip>
        ) : null}
        {listOpen && entry.kind === "agent" ? (
          <div onClick={(e) => e.stopPropagation()}>
            <SessionListDropdown
              agentId={entry.id}
              activeSessionId={undefined}
              onClose={() => setListOpen(false)}
              // An execution session cannot be drawn by a mini card (it is a
              // different transcript model), so picking one is the drill into
              // the fullscreen surface rather than a second renderer here.
              onOpened={() => {
                setListOpen(false);
                onOpen(entry);
              }}
            />
          </div>
        ) : null}
      </header>

      {/* ── Band 2: body (never scrolls) ─────────────────────────────── */}
      <MiniBody
        messages={messages}
        run={run ? { exploring, name: runName(run.rounds) } : null}
        hasDecision={!!askRow}
        onHandleDecision={() => onOpen(entry)}
      />

      {/* ── Band 3: composer, scaled down ────────────────────────────── */}
      <footer className="shrink-0 px-2 pb-1.5">
        <div className="flex items-center gap-1 rounded-[14px] border border-chat-input-border bg-chat-input-top px-2 py-1">
          <input
            value={draft}
            onChange={(e) => setDraft(e.target.value)}
            onClick={(e) => e.stopPropagation()}
            onKeyDown={(e) => {
              e.stopPropagation();
              if (e.key === "Enter") {
                showToast({ type: "info", message: t("chatWorkspace.readOnlyToast") });
              }
            }}
            placeholder={t("chatWorkspace.composerHint", { name: entry.name })}
            aria-label={t("chatWorkspace.composerHint", { name: entry.name })}
            className="min-w-0 flex-1 bg-transparent text-11 text-text outline-none placeholder:text-text-tertiary"
          />
          <button
            type="button"
            aria-label={t("chatWorkspace.readOnlyToast")}
            className="inline-flex shrink-0 items-center justify-center rounded text-text-tertiary hover:text-text-secondary"
            onClick={(e) => {
              e.stopPropagation();
              showToast({ type: "info", message: t("chatWorkspace.readOnlyToast") });
            }}
          >
            <Send className="h-3 w-3" aria-hidden />
          </button>
        </div>
        <div className="mt-1 flex items-center gap-1 overflow-hidden whitespace-nowrap text-10 text-text-tertiary">
          <Lock className="h-2.5 w-2.5 shrink-0" aria-hidden />
          <span className="truncate">{t("chatWorkspace.readOnlyHint")}</span>
        </div>
      </footer>
    </article>
  );
}

/** The newest round's one-line name — the "latest step" the collapsed explore
 *  row reports (design §4: one step, never the step list). */
function runName(rounds: { roundRow: ChatMessageRow }[]): string {
  const row = rounds[rounds.length - 1]?.roundRow;
  return row?.meta?.round_name ?? row?.meta?.assignment_brief ?? "";
}

/**
 * Height measurement plus the two-pass fill (design §13).
 *
 * Pass 1 (`fitMiniMessages`) estimates from text length against the measured
 * column; pass 2 reads the real `scrollHeight` and hands the difference back
 * through `shrinkMiniFit`. Both are pure and live in `lib/miniTranscriptFit`
 * with the test; this component only measures and draws.
 */
function MiniBody({
  messages,
  run,
  hasDecision,
  onHandleDecision,
}: {
  messages: MiniMessage[];
  run: { exploring: boolean; name: string } | null;
  hasDecision: boolean;
  onHandleDecision: () => void;
}) {
  const { t } = useTranslation();
  const bodyRef = useRef<HTMLDivElement | null>(null);
  const [metrics, setMetrics] = useState<MiniFitMetrics | null>(null);
  /** Measured overrun, accumulated: the fill is shrunk by exactly what the
   *  browser says it overran, so an estimation error can never eat into the
   *  newest message. */
  const [overflow, setOverflow] = useState(0);
  const [passes, setPasses] = useState(0);

  useLayoutEffect(() => {
    const el = bodyRef.current;
    if (!el) return;
    const measure = () => {
      if (!el.clientWidth || !el.clientHeight) return;
      const probe = document.createElement("span");
      probe.className = BUBBLE_TEXT_CN;
      probe.style.cssText =
        "position:absolute;visibility:hidden;white-space:pre;pointer-events:none";
      probe.textContent = "中文abc123中文abc123";
      el.appendChild(probe);
      const rect = probe.getBoundingClientRect();
      probe.remove();
      const charW = rect.width / 16;
      if (!charW || !rect.height) return;
      // Rows that are never clipped (explore line, decision block) are taken
      // out of the message column's budget before it is filled.
      const pinned = Array.from(
        el.querySelectorAll<HTMLElement>("[data-mini-pinned]"),
      ).reduce((sum, node) => sum + node.offsetHeight, 0);
      setMetrics({
        available: Math.max(0, el.clientHeight - pinned - 2 * BUBBLE_GAP),
        lineHeight: rect.height,
        charsPerLine: Math.max(6, Math.floor((el.clientWidth - 16) / charW)),
        bubblePadding: BUBBLE_PAD,
        gap: BUBBLE_GAP,
      });
    };
    measure();
    const ro = new ResizeObserver(measure);
    ro.observe(el);
    return () => ro.disconnect();
  }, [messages.length, !!run, hasDecision]);

  // A new measurement (card resized, conversation changed) starts pass 2 over.
  useEffect(() => {
    setOverflow(0);
    setPasses(0);
  }, [metrics]);

  const fitted = useMemo<MiniFitLine[]>(() => {
    if (!metrics) return [];
    const fit = fitMiniMessages(messages, metrics);
    return overflow > 0 ? shrinkMiniFit(fit, overflow, metrics.lineHeight) : fit;
  }, [messages, metrics, overflow]);

  // Pass 2, bounded: each round only ever shrinks the fill.
  useLayoutEffect(() => {
    const el = bodyRef.current;
    if (!el || !metrics || passes > 3) return;
    const over = el.scrollHeight - el.clientHeight;
    if (over > 0) {
      setOverflow((prev) => prev + over);
      setPasses((p) => p + 1);
    }
  }, [fitted, metrics, passes]);

  return (
    <div
      ref={bodyRef}
      data-testid="mini-card-body"
      className="mx-2 mb-1 flex min-h-0 flex-1 flex-col justify-end gap-1 overflow-hidden"
    >
      {fitted.length === 0 && messages.length === 0 ? (
        <div className="py-2 text-center text-10 text-text-tertiary">
          {t("chatWorkspace.noMessages")}
        </div>
      ) : null}
      {fitted.map((line) => {
        const m = messages[line.index];
        const clamped = line.lines < line.naturalLines;
        return (
          <div
            key={m.key}
            className={cn("flex w-full", m.own ? "justify-end" : "justify-start")}
          >
            <div
              className={cn(
                "max-w-full whitespace-pre-wrap break-words px-1.5 py-1",
                m.own
                  ? cn(bubbleShapeClass("own"), "bg-chat-user text-chat-user-text")
                  : cn(bubbleShapeClass("peer"), "bg-chat-bubble text-text"),
                BUBBLE_TEXT_CN,
                clamped && "overflow-hidden",
              )}
              style={
                clamped
                  ? ({
                      display: "-webkit-box",
                      WebkitBoxOrient: "vertical",
                      WebkitLineClamp: line.lines,
                    } as React.CSSProperties)
                  : undefined
              }
            >
              {m.text}
            </div>
          </div>
        );
      })}
      {run ? <ExploreLine exploring={run.exploring} name={run.name} /> : null}
      {hasDecision ? <DecisionBlock onHandle={onHandleDecision} /> : null}
    </div>
  );
}

/** Collapsed forever: the card reports the newest step and never expands a run
 *  (design §4/§5). The lock says so instead of offering a dead chevron. */
function ExploreLine({ exploring, name }: { exploring: boolean; name: string }) {
  const { t } = useTranslation();
  return (
    <div
      data-mini-pinned
      data-testid="mini-card-explore"
      className="flex shrink-0 items-center gap-1 px-0.5 text-10 text-text-tertiary"
    >
      {exploring ? (
        <Loader2 className="h-2.5 w-2.5 shrink-0 animate-spin" aria-hidden />
      ) : (
        <Check className="h-2.5 w-2.5 shrink-0" aria-hidden />
      )}
      <span className="min-w-0 flex-1 truncate">
        {exploring ? t("chatWorkspace.exploring") : t("chatWorkspace.explored")}
        {name ? ` · ${name}` : ""}
      </span>
      <Lock className="h-2.5 w-2.5 shrink-0" aria-hidden />
    </div>
  );
}

/**
 * The one block that must never be clipped (design §12.3): a pending decision,
 * pinned as the body's LAST child so top-clipping can never reach it.
 *
 * It hands the decision to the fullscreen surface instead of answering inline.
 * That is the design's own degradation rule — "卡内只显示「需要确认」摘要 + 一个
 * 「打开处理」按钮（跳全屏处理），不允许出现看得到但点不到的按钮" — and the only
 * shape that does not fork the answer path (`fetchCardAnswer` → `answerWithChoice`
 * → `sendText`) into a second surface, which this task leaves alone.
 */
function DecisionBlock({ onHandle }: { onHandle: () => void }) {
  const { t } = useTranslation();
  return (
    <div
      data-mini-pinned
      data-testid="mini-card-decision"
      className="flex shrink-0 items-center gap-1.5 rounded-md border border-chat-border bg-chat-title px-1.5 py-1"
    >
      <TriangleAlert className="h-3 w-3 shrink-0 text-warning" aria-hidden />
      <span className="min-w-0 flex-1 truncate text-10 text-text-secondary">
        {t("chatWorkspace.needsDecision")}
      </span>
      <button
        type="button"
        className="shrink-0 rounded border border-chat-border px-1.5 py-0.5 text-10 text-text hover:border-[var(--color-accent)] hover:text-[var(--color-accent)]"
        onClick={(e) => {
          e.stopPropagation();
          onHandle();
        }}
      >
        {t("chatWorkspace.handleDecision")}
      </button>
    </div>
  );
}