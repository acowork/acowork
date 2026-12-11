/**
 * BotDetailCard — the bot's package / runtime facts, on the Setup page.
 *
 * This content used to be the right-click "Details" modal. That menu entry is
 * gone (the menu offers Setup instead), so the same read-only facts live on the
 * page Setup already opens — nothing is lost, one dialog fewer.
 */
import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import type { AgentDetail } from "../../lib/types";
import { getGatewayUrl } from "../../lib/config";
import { useTranslation } from "../../i18n/useTranslation";
import { cn } from "../../lib/utils";
import { SettingsRow, SettingsSection } from "../settings/SettingsSection";

interface AgentModelInfo {
  provider: string;
  model: string;
  available_models: string[];
}

/** Value column: right-aligned, wraps instead of overflowing (install paths
 *  and ISO timestamps are long). */
const VALUE =
  "break-words text-right text-[length:var(--ui-text-chrome)] text-text-primary";

export function BotDetailCard({ agentId }: { agentId: string | null }) {
  const { t } = useTranslation();
  const [detail, setDetail] = useState<AgentDetail | null>(null);
  const [modelInfo, setModelInfo] = useState<AgentModelInfo | null>(null);

  useEffect(() => {
    if (!agentId) return;
    let cancelled = false;
    invoke<AgentDetail>("get_agent_detail", { agentId })
      .then((d) => !cancelled && setDetail(d))
      .catch(() => !cancelled && setDetail(null));
    // The model actually in force may differ from the stored one (provider
    // alias fallback), so it comes from the Gateway, not from the profile.
    fetch(`${getGatewayUrl()}/api/agents/${agentId}/model`)
      .then((resp) => (resp.ok ? (resp.json() as Promise<AgentModelInfo>) : null))
      .then((data) => !cancelled && setModelInfo(data))
      .catch(() => !cancelled && setModelInfo(null));
    return () => {
      cancelled = true;
    };
  }, [agentId]);

  if (!detail) return null;

  const mono = (value: string) => (
    <span className={cn(VALUE, "break-all font-mono text-10")}>{value}</span>
  );

  return (
    <SettingsSection title={t("agentSetup.sectionDetails")}>
      <SettingsRow title={t("agentDetailDialog.labelName")} control={<span className={VALUE}>{detail.name}</span>} />
      <SettingsRow title={t("agentDetailDialog.labelAgentId")} control={mono(detail.agent_id)} />
      <SettingsRow title={t("agentDetailDialog.labelVersion")} control={<span className={VALUE}>{detail.version}</span>} />
      <SettingsRow title={t("agentDetailDialog.labelAuthor")} control={<span className={VALUE}>{detail.author || "—"}</span>} />
      <SettingsRow title={t("agentDetailDialog.labelDescription")} control={<span className={VALUE}>{detail.description || "—"}</span>} />
      <SettingsRow
        title={t("agentDetailDialog.labelStatus")}
        control={
          <span className={cn(VALUE, "flex items-center justify-end gap-1.5")}>
            <span
              className={cn(
                "inline-block h-2 w-2 rounded-full",
                detail.alive ? "bg-[var(--color-accent)]" : "bg-surface-strong",
              )}
            />
            {detail.alive
              ? t("agentDetailDialog.statusRunning")
              : t("agentDetailDialog.statusStopped")}
          </span>
        }
      />
      {detail.pid !== null && (
        <SettingsRow title={t("agentDetailDialog.labelPid")} control={mono(String(detail.pid))} />
      )}
      {detail.started_at && (
        <SettingsRow title={t("agentDetailDialog.labelStartedAt")} control={<span className={VALUE}>{detail.started_at}</span>} />
      )}
      <SettingsRow title={t("agentDetailDialog.labelInstallPath")} control={mono(detail.install_path)} />
      {modelInfo && (
        <SettingsRow
          title={t("agentDetailDialog.labelCurrentModel")}
          control={
            <span className={cn(VALUE, "flex items-center justify-end gap-1.5")}>
              <span className="font-mono text-10" style={{ color: "var(--color-accent)" }}>
                {modelInfo.model}
              </span>
              <span className="text-10 text-text-tertiary">({modelInfo.provider})</span>
            </span>
          }
        />
      )}
    </SettingsSection>
  );
}