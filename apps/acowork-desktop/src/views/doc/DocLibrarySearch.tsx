/**
 * Doc library search bar — filename / content / vector modes.
 *
 * Mounted above `DocTreeSidebar` (left Docs L1 + right explorer Docs source).
 * Scoped to `focusedLibraryId`; ACL filtering is enforced server-side.
 */

import { useCallback, useEffect, useRef, useState } from "react";
import {
  Search,
  X,
  FileSearch,
  TextSearch,
  CaseSensitive,
  WholeWord,
  Sparkles,
} from "lucide-react";
import { useTranslation } from "../../i18n/useTranslation";
import { cn } from "../../lib/utils";
import { searchDocs } from "../../lib/doc-api";
import { OverlayScrollTarget } from "../../components/common/OverlayScrollbar";
import {
  OVERLAY_SCROLL_HOST_CLASS,
  OVERLAY_SCROLL_VIEWPORT_CLASS,
} from "../../components/common/overlayScrollThumb";
import type { DocSearchMode, SearchHit } from "../../lib/doc-types";
import { useDocTreeStore } from "../../stores/doc/treeStore";
import { useDocEditorStore } from "../../stores/doc/editorStore";
import { useFileEditorStore } from "../../stores/fileEditorStore";
import { docEntryFromMeta } from "../../lib/docEntry";
import { rememberLibraryForDoc } from "./docNav";

function searchToggleClass(active: boolean, disabled = false): string {
  return cn(
    "flex h-6 w-6 shrink-0 items-center justify-center rounded transition-colors",
    disabled
      ? "text-text-disabled hover:text-text-disabled"
      : active
        ? "bg-[var(--color-accent)]/15 text-text-secondary"
        : "text-text-tertiary hover:text-text-secondary",
  );
}

const MODES: Array<{
  mode: DocSearchMode;
  Icon: typeof FileSearch;
  labelKey: string;
}> = [
  { mode: "title", Icon: FileSearch, labelKey: "doc.search.modeTitle" },
  { mode: "content", Icon: TextSearch, labelKey: "doc.search.modeContent" },
  { mode: "vector", Icon: Sparkles, labelKey: "doc.search.modeVector" },
];

export function DocLibrarySearch({
  /** Open hits into FileEditorPanel (right-rail) vs Docs workbench. */
  openInEditorPanel = false,
}: {
  openInEditorPanel?: boolean;
}) {
  const { t } = useTranslation();
  const libraryId = useDocTreeStore((s) => s.focusedLibraryId);
  const [query, setQuery] = useState("");
  const [mode, setMode] = useState<DocSearchMode>("title");
  const [caseSensitive, setCaseSensitive] = useState(false);
  const [wholeWord, setWholeWord] = useState(false);
  const [focused, setFocused] = useState(false);
  const [focusedIdx, setFocusedIdx] = useState(0);
  const [loading, setLoading] = useState(false);
  const [results, setResults] = useState<SearchHit[]>([]);
  const inputRef = useRef<HTMLInputElement>(null);
  const listRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (!query.trim() || !libraryId) {
      setResults([]);
      setLoading(false);
      return;
    }
    const controller = new AbortController();
    setLoading(true);
    const timer = setTimeout(() => {
      void searchDocs(query, {
        limit: 50,
        libraryId,
        mode,
        caseSensitive: mode === "content" ? caseSensitive : false,
        wholeWord: mode === "content" ? wholeWord : false,
        signal: controller.signal,
      })
        .then((hits) => {
          if (controller.signal.aborted) return;
          setResults(hits);
          setLoading(false);
        })
        .catch(() => {
          if (controller.signal.aborted) return;
          setResults([]);
          setLoading(false);
        });
    }, 150);
    return () => {
      clearTimeout(timer);
      controller.abort();
    };
  }, [query, mode, caseSensitive, wholeWord, libraryId]);

  useEffect(() => {
    setFocusedIdx((i) => (i >= results.length ? 0 : i));
  }, [query, results.length]);

  const openHit = useCallback(
    async (hit: SearchHit) => {
      rememberLibraryForDoc(hit.doc_id);
      const line = hit.line;
      if (openInEditorPanel) {
        const entry = docEntryFromMeta(
          {
            doc_id: hit.doc_id,
            name: hit.name,
            version: 1,
            created_at: new Date(0).toISOString(),
            updated_at: new Date(0).toISOString(),
            deleted: false,
          },
          hit.path,
        );
        useFileEditorStore.getState().openDocEntry(entry, {
          line,
          matchText: hit.match_text,
        });
      } else {
        await useDocEditorStore.getState().requestOpen(hit.doc_id, {
          line,
          matchText: hit.match_text,
        });
      }
      setQuery("");
      setFocused(false);
      inputRef.current?.blur();
    },
    [openInEditorPanel],
  );

  const onKeyDown = useCallback(
    (e: React.KeyboardEvent<HTMLInputElement>) => {
      if (e.key === "Escape") {
        e.preventDefault();
        setQuery("");
        setFocused(false);
        inputRef.current?.blur();
      } else if (e.key === "ArrowDown") {
        e.preventDefault();
        setFocusedIdx((i) => Math.min(i + 1, results.length - 1));
      } else if (e.key === "ArrowUp") {
        e.preventDefault();
        setFocusedIdx((i) => Math.max(i - 1, 0));
      } else if (e.key === "Enter") {
        e.preventDefault();
        const hit = results[focusedIdx];
        if (hit) void openHit(hit);
      }
    },
    [results, focusedIdx, openHit],
  );

  const showDropdown = focused && query.trim().length > 0;
  const flagsEnabled = mode === "content";
  // Always focusable (match workspace explorer search). Scope is still
  // `focusedLibraryId` — without a library the query is accepted but the
  // request is skipped and the dropdown tells the user to pick one.
  const placeholder = !libraryId
    ? t("doc.search.needLibrary")
    : mode === "content"
      ? t("doc.search.contentPlaceholder")
      : mode === "vector"
        ? t("doc.search.vectorPlaceholder")
        : t("doc.search.titlePlaceholder");
  const emptyHint = !libraryId
    ? t("doc.search.needLibrary")
    : loading
      ? t("doc.search.searching")
      : t("doc.search.noResults");

  return (
    <div className="relative px-2 pb-1.5 pt-1">
      <div className="flex min-h-[2rem] items-center gap-1.5 rounded-full bg-transparent px-2.5 py-1 transition-colors hover:bg-black/[0.045] focus-within:bg-black/[0.045] dark:hover:bg-white/[0.08] dark:focus-within:bg-white/[0.08]">
        <Search className="h-3.5 w-3.5 shrink-0 text-text-tertiary" strokeWidth={1.5} />
        <input
          ref={inputRef}
          type="text"
          value={query}
          onChange={(e) => setQuery(e.target.value)}
          onFocus={() => setFocused(true)}
          onBlur={() => setTimeout(() => setFocused(false), 150)}
          onKeyDown={onKeyDown}
          placeholder={placeholder}
          className="min-w-0 flex-1 bg-transparent text-xs text-text-secondary outline-none placeholder:text-text-tertiary"
          data-testid="doc-library-search"
        />
        <div className="flex shrink-0 items-center gap-px">
          <div
            role="radiogroup"
            aria-label={t("doc.search.mode")}
            className="flex items-center gap-px"
          >
            {MODES.map(({ mode: m, Icon, labelKey }) => (
              <button
                key={m}
                type="button"
                role="radio"
                aria-checked={mode === m}
                aria-label={t(labelKey)}
                title={t(labelKey)}
                onMouseDown={(e) => e.preventDefault()}
                onClick={() => {
                  setMode(m);
                  inputRef.current?.focus();
                }}
                className={searchToggleClass(mode === m)}
              >
                <Icon className="h-4 w-4 shrink-0" strokeWidth={1.5} />
              </button>
            ))}
          </div>
          {[
            {
              Icon: CaseSensitive,
              labelKey: "doc.search.matchCase",
              on: caseSensitive,
              set: setCaseSensitive,
            },
            {
              Icon: WholeWord,
              labelKey: "doc.search.matchWholeWord",
              on: wholeWord,
              set: setWholeWord,
            },
          ].map(({ Icon, labelKey, on, set }) => (
            <button
              key={labelKey}
              type="button"
              aria-pressed={on}
              aria-label={t(labelKey)}
              title={t(labelKey)}
              disabled={!flagsEnabled}
              onMouseDown={(e) => e.preventDefault()}
              onClick={() => set(!on)}
              className={searchToggleClass(on, !flagsEnabled)}
            >
              <Icon className="h-4 w-4 shrink-0" strokeWidth={1.5} />
            </button>
          ))}
        </div>
        {query && (
          <button
            type="button"
            onClick={() => {
              setQuery("");
              inputRef.current?.focus();
            }}
            className="text-10 text-text-tertiary hover:text-text-tertiary"
            title={t("workspace.ariaLabelClearSearch")}
          >
            <X className="h-4 w-4" strokeWidth={1.5} />
          </button>
        )}
      </div>

      {showDropdown && (
        <div className="absolute left-0 right-0 top-full z-50 mt-1 overflow-hidden rounded-xl border border-border-outer bg-modal-surface shadow-[0_16px_48px_rgba(0,0,0,0.18)]">
          <div className="flex items-center justify-between border-b border-black/[0.04] px-3 py-1.5 text-11 text-text-tertiary dark:border-white/[0.06]">
            {!libraryId ? (
              <span>{t("doc.search.needLibrary")}</span>
            ) : loading ? (
              <span>{t("doc.search.searching")}</span>
            ) : results.length > 0 ? (
              <span>
                {t("doc.search.resultCount", { count: results.length })}
              </span>
            ) : (
              <span>{t("doc.search.noResults")}</span>
            )}
          </div>
          {/* The dropdown floats over the tree, so the scroller is hosted
              (positioned wrapper + hover reveal) and the floating thumb is
              attached to the list itself — same form as GoToFilePalette. */}
          <div className={OVERLAY_SCROLL_HOST_CLASS}>
          <div
            ref={listRef}
            className={cn(OVERLAY_SCROLL_VIEWPORT_CLASS, "max-h-80 overflow-y-auto py-1")}
          >
            {results.length === 0 ? (
              <div className="px-3 py-4 text-center text-xs text-text-tertiary">
                {emptyHint}
              </div>
            ) : (
              results.map((hit, i) => (
                <button
                  key={`${hit.doc_id}:${hit.line ?? 0}:${i}`}
                  type="button"
                  onMouseDown={(e) => e.preventDefault()}
                  onClick={() => void openHit(hit)}
                  className={cn(
                    "flex w-full flex-col gap-0.5 px-3 py-1.5 text-left transition-colors",
                    i === focusedIdx
                      ? "bg-[var(--color-accent)]/12"
                      : "hover:bg-black/[0.04] dark:hover:bg-white/[0.06]",
                  )}
                >
                  <div className="flex items-baseline gap-2">
                    <span className="truncate text-xs font-medium text-text-primary">
                      {hit.name}
                    </span>
                    {hit.line != null && (
                      <span className="shrink-0 text-10 text-text-tertiary">
                        :{hit.line}
                      </span>
                    )}
                  </div>
                  {(hit.match_text || hit.snippet) && (
                    <span className="truncate text-11 text-text-tertiary">
                      {hit.match_text || hit.snippet}
                    </span>
                  )}
                  <span className="truncate text-10 text-text-disabled">{hit.path}</span>
                </button>
              ))
            )}
          </div>
          <OverlayScrollTarget targetRef={listRef} />
          </div>
        </div>
      )}
    </div>
  );
}
