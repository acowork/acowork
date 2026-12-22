/**
 * DocVectorIndexCard — background vector-index progress in Doc Settings.
 *
 * Polls `GET /vector-index/status` while the settings panel is open.
 * Scope follows `focusedLibraryId` when set; otherwise whole-tree coverage.
 */

import { useCallback, useEffect, useState } from "react";
import { Loader2, RefreshCw, Sparkles } from "lucide-react";
import { useTranslation } from "../../i18n/useTranslation";
import { cn } from "../../lib/utils";
import { interactiveHover } from "../../lib/ui-styles";
import {
  fetchVectorIndexStatus,
  triggerVectorIndexCatchUp,
} from "../../lib/doc-api";
import type { VectorIndexStatus } from "../../lib/doc-types";
import { useDocTreeStore } from "../../stores/doc/treeStore";
import { useDocHealthStore } from "../../stores/doc/healthStore";
import {
  SettingsBlock,
  SettingsSection,
} from "../../components/settings/SettingsSection";

const POLL_MS = 2000;

export function DocVectorIndexCard() {
  const { t } = useTranslation();
  const healthy = useDocHealthStore((s) => s.healthy);
  const focusedLibraryId = useDocTreeStore((s) => s.focusedLibraryId);
  const [status, setStatus] = useState<VectorIndexStatus | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [triggering, setTriggering] = useState(false);

  const refresh = useCallback(async (signal?: AbortSignal) => {
    if (healthy === false) return;
    try {
      const snap = await fetchVectorIndexStatus(focusedLibraryId, signal);
      if (signal?.aborted) return;
      setStatus(snap);
      setError(null);
    } catch (e) {
      if (signal?.aborted) return;
      setError(e instanceof Error ? e.message : String(e));
    }
  }, [focusedLibraryId, healthy]);

  useEffect(() => {
    const controller = new AbortController();
    void refresh(controller.signal);
    const timer = window.setInterval(() => {
      void refresh(controller.signal);
    }, POLL_MS);
    return () => {
      controller.abort();
      window.clearInterval(timer);
    };
  }, [refresh]);

  const onCatchUp = async () => {
    if (healthy === false || triggering) return;
    setTriggering(true);
    try {
      await triggerVectorIndexCatchUp(focusedLibraryId);
      await refresh();
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setTriggering(false);
    }
  };

  const running = status?.state === "running";
  const errored = status?.state === "error";
  const passTotal = status?.pass_total ?? 0;
  const passDone = status?.pass_done ?? 0;
  const passPct =
    running && passTotal > 0
      ? Math.min(100, Math.round((passDone / passTotal) * 100))
      : null;
  const coveragePct =
    status && status.markdown_docs > 0
      ? Math.min(
          100,
          Math.round((status.indexed_docs / status.markdown_docs) * 100),
        )
      : status && status.markdown_docs === 0
        ? 100
        : null;

  const stateLabel = !status
    ? t("doc.settingsPanel.vectorLoading")
    : running
      ? t("doc.settingsPanel.vectorRunning")
      : errored
        ? t("doc.settingsPanel.vectorError")
        : t("doc.settingsPanel.vectorIdle");

  return (
    <SettingsSection title={t("doc.settingsPanel.vectorTitle")}>
      <SettingsBlock>
        <div className="flex flex-col gap-2.5 px-3 py-2.5">
          <div className="flex items-start gap-2">
            <Sparkles
              className={cn(
                "mt-0.5 h-3.5 w-3.5 shrink-0",
                running ? "text-[var(--color-accent)]" : "text-text-tertiary",
              )}
              strokeWidth={1.5}
              aria-hidden
            />
            <div className="min-w-0 flex-1">
              <div className="flex items-center gap-1.5 text-xs text-text-primary">
                <span className="font-medium">{stateLabel}</span>
                {running && (
                  <Loader2
                    className="h-3 w-3 animate-spin text-text-tertiary"
                    aria-hidden
                  />
                )}
              </div>
              <p className="mt-0.5 text-11 text-text-tertiary">
                {focusedLibraryId
                  ? t("doc.settingsPanel.vectorScopeLibrary")
                  : t("doc.settingsPanel.vectorScopeAll")}
              </p>
            </div>
            <button
              type="button"
              disabled={healthy === false || triggering || running}
              onClick={() => void onCatchUp()}
              title={t("doc.settingsPanel.vectorCatchUp")}
              aria-label={t("doc.settingsPanel.vectorCatchUp")}
              className={cn(
                "flex h-7 w-7 shrink-0 items-center justify-center rounded-lg text-text-secondary transition-colors hover:text-text-primary disabled:cursor-not-allowed disabled:opacity-40",
                interactiveHover,
              )}
            >
              <RefreshCw
                className={cn("h-3.5 w-3.5", triggering && "animate-spin")}
                strokeWidth={1.5}
                aria-hidden
              />
            </button>
          </div>

          {status && (
            <div className="grid grid-cols-2 gap-x-3 gap-y-1 text-11 text-text-secondary">
              <span>{t("doc.settingsPanel.vectorIndexedDocs")}</span>
              <span className="text-right tabular-nums text-text-primary">
                {status.indexed_docs}
                {status.markdown_docs > 0
                  ? ` / ${status.markdown_docs}`
                  : ""}
                {coveragePct != null && status.markdown_docs > 0
                  ? ` (${coveragePct}%)`
                  : ""}
              </span>
              <span>{t("doc.settingsPanel.vectorChunks")}</span>
              <span className="text-right tabular-nums text-text-primary">
                {status.indexed_chunks}
              </span>
              <span>{t("doc.settingsPanel.vectorRuntime")}</span>
              <span
                className="truncate text-right text-text-primary"
                title={
                  status.compiled_eps
                    ? `${t("doc.settingsPanel.vectorCompiled")}: ${status.compiled_eps}`
                    : undefined
                }
              >
                {status.execution_provider
                  ?? (status.embed_status === "no_model"
                    ? t("doc.settingsPanel.vectorRuntimeNoModel")
                    : status.embed_status === "unreachable"
                      ? t("doc.settingsPanel.vectorRuntimeUnknown")
                      : status.compiled_eps
                        ? status.compiled_eps
                        : t("doc.settingsPanel.vectorRuntimeUnknown"))}
              </span>
              {running && passTotal > 0 && (
                <>
                  <span>{t("doc.settingsPanel.vectorPass")}</span>
                  <span className="text-right tabular-nums text-text-primary">
                    {passDone} / {passTotal}
                    {passPct != null ? ` (${passPct}%)` : ""}
                  </span>
                </>
              )}
            </div>
          )}

          {(passPct != null || (coveragePct != null && !running)) && (
            <div
              className="h-1 overflow-hidden rounded-full bg-black/[0.06] dark:bg-white/[0.08]"
              role="progressbar"
              aria-valuenow={passPct ?? coveragePct ?? 0}
              aria-valuemin={0}
              aria-valuemax={100}
            >
              <div
                className={cn(
                  "h-full rounded-full transition-[width] duration-300",
                  errored
                    ? "bg-danger-solid"
                    : "bg-[var(--color-accent)]",
                )}
                style={{ width: `${passPct ?? coveragePct ?? 0}%` }}
              />
            </div>
          )}

          {(error || (errored && status?.last_error)) && (
            <p className="truncate text-11 text-danger-solid" title={error || status?.last_error || undefined}>
              {error || status?.last_error}
            </p>
          )}
        </div>
      </SettingsBlock>
    </SettingsSection>
  );
}
