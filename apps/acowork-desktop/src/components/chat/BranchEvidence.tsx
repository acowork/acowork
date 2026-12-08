/**
 * ADR-129 §7 — the inside of a branch card: evidence on first open, the
 * archived rows on second.
 *
 * Two rules shape this component, and both are about what it does **not** do:
 *
 * - **Nothing loads until it is opened.** Every request starts on mount of the
 *   expanded body, so a folded card costs no bytes. `VirtualRowList` unmounts
 *   off-viewport rows, which means a card scrolled away and back re-mounts —
 *   hence the per-id cache below rather than a fetch per mount.
 * - **A failure is local.** A card that cannot load shows a retry on that card;
 *   it never escalates to the transcript, which would replace a readable
 *   conversation with an error page over one missing archive.
 *
 * The rows are the archived log lines verbatim (L3), so they are rendered as
 * escaped plain text, never as markdown: this level exists to show exactly what
 * was recorded.
 */
import { useCallback, useEffect, useState } from "react";
import { ChevronDown, ChevronRight, RotateCw } from "lucide-react";
import { useTranslation } from "../../i18n/useTranslation";
import { cn } from "../../lib/utils";
import { OverlayScrollbar } from "../common/OverlayScrollbar";
import {
  fetchBranchDetail,
  fetchBranchRaw,
  type BranchCoords,
  type BranchDetail,
  type BranchRawPage,
} from "../../lib/branchCards";

const BODY_FONT_SIZE = "calc(var(--ui-font-size, 0.875rem) * 0.8)";

/** One L2 read per branch id, and one in-flight promise per id. The address is
 *  part of the key: two sessions of the same agent must not share a card. */
const detailCache = new Map<string, BranchDetail>();
const inFlight = new Map<string, Promise<BranchDetail>>();
/** Bounded: the cache is keyed by session, so an unbounded one would hold every
 *  session the user ever opened. A card scrolled off and back is the case worth
 *  caching, and that never spans more than a screen or two. ponytail: fixed cap,
 *  upgrade path is an explicit per-session drop when the chat unmounts. */
const CACHE_MAX = 50;

function remember(key: string, detail: BranchDetail): void {
  detailCache.set(key, detail);
  while (detailCache.size > CACHE_MAX) {
    const oldest = detailCache.keys().next();
    if (oldest.done) break;
    detailCache.delete(oldest.value);
  }
}

function cacheKey(coords: BranchCoords, id: string): string {
  return `${coords.agentInstanceId}|${coords.sessionId}|${id}`;
}

function loadDetail(coords: BranchCoords, id: string): Promise<BranchDetail> {
  const key = cacheKey(coords, id);
  const hit = detailCache.get(key);
  if (hit) return Promise.resolve(hit);
  const running = inFlight.get(key);
  if (running) return running;
  const p = fetchBranchDetail(coords, id)
    .then((detail) => {
      remember(key, detail);
      return detail;
    })
    .finally(() => inFlight.delete(key));
  inFlight.set(key, p);
  return p;
}

/** Test seam: the cache survives remounts by design, so a suite must clear it. */
export function __resetBranchCaches(): void {
  detailCache.clear();
  inFlight.clear();
}

export interface BranchEvidenceProps {
  branchId: string;
  /** `null` when the row carried no agent-session coordinates: the card then
   *  shows the bubbles it was given and offers no expansion. */
  coords: BranchCoords | null;
  /** Bubbles the Runtime already sent with the notice (the pill line's own
   *  facts), so the first open does not blank while L2 is in flight. */
  goal?: string;
  conclusion?: string;
  /** Indent like `ExploreBlock`'s nested rows. */
  nested?: boolean;
  /** `false` when the card above already drew the bubbles (an archive card's L1
   *  is a bubble pair, so repeating them here would say everything twice). */
  showBubbles?: boolean;
  /** L2 handed in by the caller, so a card whose own tool call already carried
   *  `evidence` needs no request at all. L3 still goes to `/raw`. */
  evidence?: string[];
}

export function BranchEvidence({
  branchId,
  coords,
  goal: goalProp,
  conclusion: conclusionProp,
  nested = false,
  showBubbles = true,
  evidence: evidenceProp,
}: BranchEvidenceProps) {
  const { t } = useTranslation();
  const [detail, setDetail] = useState<BranchDetail | null>(() =>
    coords ? detailCache.get(cacheKey(coords, branchId)) ?? null : null,
  );
  const [error, setError] = useState(false);
  const [rawOpen, setRawOpen] = useState(false);
  const [raw, setRaw] = useState<BranchRawPage | null>(null);
  const [rawError, setRawError] = useState(false);
  const [rawLoading, setRawLoading] = useState(false);
  const [reload, setReload] = useState(0);

  useEffect(() => {
    if (!coords || detail || evidenceProp?.length) return;
    let live = true;
    setError(false);
    loadDetail(coords, branchId)
      .then((d) => {
        if (live) setDetail(d);
      })
      .catch(() => {
        if (live) setError(true);
      });
    return () => {
      live = false;
    };
  }, [coords, branchId, detail, reload, evidenceProp]);

  const loadRaw = useCallback(
    async (offset: number) => {
      if (!coords || rawLoading) return;
      setRawError(false);
      setRawLoading(true);
      try {
        const page = await fetchBranchRaw(coords, branchId, { offset });
        setRaw((prev) =>
          prev && offset > 0
            ? { rows: [...prev.rows, ...page.rows], offset: page.offset, eof: page.eof }
            : page,
        );
      } catch {
        setRawError(true);
      } finally {
        setRawLoading(false);
      }
    },
    [coords, branchId, rawLoading],
  );

  useEffect(() => {
    if (rawOpen && !raw) void loadRaw(0);
  }, [rawOpen, raw, loadRaw]);

  const goal = detail?.goal ?? goalProp ?? "";
  const conclusion = detail?.conclusion ?? conclusionProp ?? "";
  const evidence = detail?.evidence ?? evidenceProp ?? [];
  const unstructured = detail?.quality === "unstructured";

  return (
    <div
      className={cn(
        "mt-1.5 max-w-[var(--content-max-width)] border-l-2 border-border-outer pl-3 pr-2 py-2",
        nested ? "ml-2 bg-transparent" : "bg-surface-subtle",
      )}
      style={{ fontSize: BODY_FONT_SIZE }}
      data-branch-evidence={branchId}
    >
      {showBubbles && goal ? (
        <p className="mb-1 text-text-secondary" data-branch-goal>
          {goal}
        </p>
      ) : null}
      {showBubbles && conclusion ? (
        <p className="mb-2 text-text-primary" data-branch-conclusion>
          {conclusion}
        </p>
      ) : null}

      {error ? (
        <button
          type="button"
          onClick={() => {
            setError(false);
            setReload((n) => n + 1);
          }}
          className="inline-flex items-center gap-1 text-text-tertiary hover:text-text-secondary"
          data-branch-retry
        >
          <RotateCw className="h-3 w-3" aria-hidden="true" />
          {t("branches.retry")}
        </button>
      ) : null}

      {!error && !detail && coords && !evidenceProp?.length ? (
        <div className="flex flex-col gap-1" aria-busy="true" data-branch-skeleton>
          <span className="h-2 w-2/3 animate-pulse rounded bg-surface-subtle" />
          <span className="h-2 w-1/2 animate-pulse rounded bg-surface-subtle" />
        </div>
      ) : null}

      {unstructured ? (
        <p className="text-text-tertiary">{t("branches.unstructured")}</p>
      ) : null}

      {evidence.length > 0 ? (
        <ul className="mb-1 flex flex-col gap-0.5" data-branch-evidence-list>
          {evidence.map((line, i) => (
            <li key={i} className="truncate font-mono text-text-secondary" title={line}>
              {line}
            </li>
          ))}
        </ul>
      ) : null}

      {coords ? (
        <button
          type="button"
          onClick={() => setRawOpen((v) => !v)}
          className="mt-1 inline-flex items-center gap-1 text-text-tertiary hover:text-text-secondary"
          aria-expanded={rawOpen}
          data-branch-raw-toggle
        >
          {rawOpen ? (
            <ChevronDown className="h-3 w-3" aria-hidden="true" />
          ) : (
            <ChevronRight className="h-3 w-3" aria-hidden="true" />
          )}
          {t("branches.raw")}
        </button>
      ) : null}

      {rawOpen ? (
        <div className="mt-1" data-branch-raw>
          {rawError ? (
            <button
              type="button"
              onClick={() => void loadRaw(raw?.rows.length ?? 0)}
              className="inline-flex items-center gap-1 text-text-tertiary hover:text-text-secondary"
            >
              <RotateCw className="h-3 w-3" aria-hidden="true" />
              {t("branches.retry")}
            </button>
          ) : !raw ? (
            <span className="block h-2 w-full animate-pulse rounded bg-surface-subtle" />
          ) : (
            <>
              <OverlayScrollbar
                maxHeight="18rem"
                containerClassName="rounded bg-surface-subtle"
                className="p-2 font-mono text-text-tertiary"
              >
                <pre className="whitespace-pre-wrap break-all">
                  {raw.rows.join("\n")}
                </pre>
              </OverlayScrollbar>
              {!raw.eof ? (
                <button
                  type="button"
                  onClick={() => void loadRaw(raw.rows.length)}
                  disabled={rawLoading}
                  className="mt-1 text-text-tertiary hover:text-text-secondary disabled:opacity-50"
                >
                  {t("branches.rawMore")}
                </button>
              ) : null}
            </>
          )}
        </div>
      ) : null}
    </div>
  );
}