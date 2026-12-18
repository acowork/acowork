/**
 * ADR-135 D11: build-time merge — pick local library `.bot` specialists,
 * create a host package with `subagents/<name>/` + `[subagents] enabled`.
 */

import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { GitMerge } from "lucide-react";
import { useTranslation } from "../../i18n/useTranslation";
import { ErrorBox } from "../common/ErrorBox";
import { cn } from "../../lib/utils";
import { DIALOG_BACKDROP_CLASS, DIALOG_SHEET_CLASS } from "../../lib/dialogChrome";
import { StyledInput } from "../common/StyledInput";
import { useEscapeClose } from "../../hooks/useEscapeClose";
import {
  listLocalAgentPackages,
  type LocalAgentRow,
} from "../../lib/agentHub";
import { OverlayScrollbar } from "../common/OverlayScrollbar";

type Props = {
  open: boolean;
  nodeId: string | null;
  onMerged: (agentId: string) => void;
  onClose: () => void;
};

export function MergeSubagentsDialog({ open, nodeId, onMerged, onClose }: Props) {
  const { t } = useTranslation();
  const [hostAgentId, setHostAgentId] = useState("com.example.orchestrator");
  const [hostName, setHostName] = useState("Orchestrator");
  const [rows, setRows] = useState<LocalAgentRow[]>([]);
  const [selected, setSelected] = useState<Record<string, boolean>>({});
  const [loadingList, setLoadingList] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [listWarning, setListWarning] = useState<string | null>(null);

  useEscapeClose(open && !busy, onClose);

  useEffect(() => {
    if (!open) return;
    setError(null);
    setSelected({});
    setLoadingList(true);
    void listLocalAgentPackages()
      .then((list) => {
        setRows(list.rows.filter((r) => !r.error && r.path));
        setListWarning(list.warning);
      })
      .catch((e) => setError(String(e)))
      .finally(() => setLoadingList(false));
  }, [open]);

  const selectedPaths = rows.filter((r) => selected[r.path]).map((r) => r.path);

  const handleMerge = async () => {
    if (!nodeId) {
      setError(t("mergeSubagents.errorNoNode"));
      return;
    }
    const id = hostAgentId.trim();
    const name = hostName.trim();
    if (!id || !name) {
      setError(t("mergeSubagents.errorHostRequired"));
      return;
    }
    if (selectedPaths.length === 0) {
      setError(t("mergeSubagents.errorPickSpecialists"));
      return;
    }
    setBusy(true);
    setError(null);
    try {
      const agentId = await invoke<string>("merge_subagents_package", {
        req: {
          host_agent_id: id,
          host_name: name,
          host_description: t("mergeSubagents.defaultDescription"),
          specialist_paths: selectedPaths,
          specialist_names: [],
          node_id: nodeId,
        },
      });
      onMerged(agentId);
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  };

  if (!open) return null;

  return (
    <div className="fixed inset-0 z-50 flex items-center justify-center">
      <div className={DIALOG_BACKDROP_CLASS} onClick={busy ? undefined : onClose} />
      <div
        className={cn(DIALOG_SHEET_CLASS, "flex w-full max-w-lg flex-col")}
        data-testid="merge-subagents-dialog"
      >
        <div className="flex items-center gap-2 border-b border-border-divider px-5 py-3">
          <GitMerge className="h-5 w-5 text-text-tertiary" />
          <h2 className="text-sm font-semibold text-text">{t("mergeSubagents.title")}</h2>
        </div>

        <div className="flex flex-col gap-3 px-5 py-4">
          <p className="text-xs text-text-tertiary">{t("mergeSubagents.blurb")}</p>

          <label className="block text-xs font-medium text-text-secondary">
            {t("mergeSubagents.hostAgentId")}
            <StyledInput
              className="mt-1"
              value={hostAgentId}
              onChange={(e) => setHostAgentId(e.target.value)}
              disabled={busy}
            />
          </label>
          <label className="block text-xs font-medium text-text-secondary">
            {t("mergeSubagents.hostName")}
            <StyledInput
              className="mt-1"
              value={hostName}
              onChange={(e) => setHostName(e.target.value)}
              disabled={busy}
            />
          </label>

          <div>
            <div className="mb-1.5 text-xs font-medium text-text-secondary">
              {t("mergeSubagents.specialists")}
            </div>
            {loadingList ? (
              <p className="text-xs text-text-tertiary">{t("mergeSubagents.loadingLibrary")}</p>
            ) : (
              <OverlayScrollbar maxHeight={220} className="rounded border border-border">
                {rows.length === 0 ? (
                  <p className="p-3 text-xs text-text-tertiary">
                    {listWarning || t("mergeSubagents.emptyLibrary")}
                  </p>
                ) : (
                  <ul className="divide-y divide-border/60">
                    {rows.map((r) => (
                      <li key={r.path}>
                        <label className="flex cursor-pointer items-start gap-2 px-3 py-2 hover:bg-surface-muted/50">
                          <input
                            type="checkbox"
                            className="mt-0.5"
                            checked={!!selected[r.path]}
                            disabled={busy}
                            onChange={(e) =>
                              setSelected((prev) => ({
                                ...prev,
                                [r.path]: e.target.checked,
                              }))
                            }
                          />
                          <span className="min-w-0 flex-1">
                            <span className="block truncate text-sm text-text">
                              {r.name || r.agent_id || r.file_name}
                            </span>
                            <span className="block truncate text-[10px] text-text-tertiary">
                              {r.agent_id || r.file_name}
                            </span>
                          </span>
                        </label>
                      </li>
                    ))}
                  </ul>
                )}
              </OverlayScrollbar>
            )}
            {selectedPaths.length > 0 && (
              <p className="mt-1 text-[10px] text-text-tertiary">
                {t("mergeSubagents.selectedCount", { count: selectedPaths.length })}
              </p>
            )}
          </div>

          {error && <ErrorBox message={error} />}
        </div>

        <div className="flex justify-end gap-2 border-t border-border-divider px-5 py-3">
          <button
            type="button"
            className="rounded px-3 py-1.5 text-xs text-text-secondary hover:bg-surface-muted"
            disabled={busy}
            onClick={onClose}
          >
            {t("mergeSubagents.cancel")}
          </button>
          <button
            type="button"
            className="rounded bg-accent px-3 py-1.5 text-xs font-medium text-white hover:brightness-95 disabled:opacity-50"
            disabled={busy || !nodeId || selectedPaths.length === 0}
            onClick={() => void handleMerge()}
          >
            {busy ? t("mergeSubagents.merging") : t("mergeSubagents.merge")}
          </button>
        </div>
      </div>
    </div>
  );
}
