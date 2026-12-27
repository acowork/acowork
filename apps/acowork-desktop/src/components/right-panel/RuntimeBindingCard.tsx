/**
 * RuntimeBindingCard — pick builtin vs external engine for this bot instance.
 *
 * Cold switch only: PUT stops the process when running, writes
 * `runtime_binding.json`, then respawns. Refused with 409 when a turn is
 * in flight (busy). See docs/plan/zh/runtime-binding.md.
 *
 * Always renders when an agent is selected — never silently disappear on
 * API failure (a 404 means Gateway/Node was not rebuilt with the binding
 * route; the user still needs to see that).
 *
 * Wave 3 ship gate: only `verified` + `beta` profiles are offered (Pi and
 * other catalog engines stay out of「可用」). Legacy bindings still surface.
 */
import { useCallback, useEffect, useMemo, useState } from "react";
import { getGatewayUrl } from "../../lib/config";
import { httpApiError } from "../../lib/api-error";
import { useTranslation } from "../../i18n/useTranslation";
import { useToast } from "../common/ToastProvider";
import { ConfirmDialog } from "../common/ConfirmDialog";
import { Dropdown } from "../common/Dropdown";
import { SettingsRow, SettingsSection } from "../settings/SettingsSection";
import { CONTROL_SURFACE_CLASS } from "../../lib/ui-styles";
import { cn } from "../../lib/utils";
import { log } from "../../lib/logger";

interface RuntimeBinding {
  track: "builtin" | "external";
  profile_id?: string | null;
}

interface BindingResponse {
  effective: RuntimeBinding;
  instance?: RuntimeBinding | null;
  package_default: RuntimeBinding;
  busy: boolean;
  running: boolean;
}

type ShipTier = "verified" | "beta";

/** Mirrors `platform.ship` on bundled engines (Wave 3). Keep in sync with manifests. */
const EXTERNAL_PROFILES: ReadonlyArray<{
  id: string;
  labelKey: string;
  ship: ShipTier;
}> = [
  { id: "dsh", labelKey: "agentSetup.runtimeProfileDsh", ship: "verified" },
  { id: "codex", labelKey: "agentSetup.runtimeProfileCodex", ship: "verified" },
  { id: "claude", labelKey: "agentSetup.runtimeProfileClaude", ship: "verified" },
  { id: "opencode", labelKey: "agentSetup.runtimeProfileOpencode", ship: "beta" },
  { id: "opencode2", labelKey: "agentSetup.runtimeProfileOpencode2", ship: "beta" },
  { id: "cursor", labelKey: "agentSetup.runtimeProfileCursor", ship: "beta" },
  { id: "gemini", labelKey: "agentSetup.runtimeProfileGemini", ship: "beta" },
  { id: "grok", labelKey: "agentSetup.runtimeProfileGrok", ship: "beta" },
];

function optionValue(b: RuntimeBinding): string {
  if (b.track === "builtin") return "builtin";
  const profile = (b.profile_id ?? "").trim();
  return profile ? `external:${profile}` : "external:dsh";
}

function parseOption(value: string): RuntimeBinding {
  if (value === "builtin") return { track: "builtin" };
  const profile = value.startsWith("external:") ? value.slice("external:".length) : value;
  return { track: "external", profile_id: profile || "dsh" };
}

const ROW_DROPDOWN = "w-full";

export function RuntimeBindingCard({ agentId }: { agentId: string | null }) {
  const { t } = useTranslation();
  const { addToast } = useToast();
  const [binding, setBinding] = useState<BindingResponse | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);
  const [saving, setSaving] = useState(false);
  const [pending, setPending] = useState<RuntimeBinding | null>(null);

  const load = useCallback(async () => {
    if (!agentId) {
      setBinding(null);
      setLoadError(null);
      return;
    }
    setLoading(true);
    try {
      const resp = await fetch(
        `${getGatewayUrl()}/api/agents/${encodeURIComponent(agentId)}/runtime-binding`,
      );
      if (!resp.ok) {
        throw await httpApiError(resp);
      }
      const data = (await resp.json()) as BindingResponse;
      setBinding(data);
      setLoadError(null);
    } catch (e) {
      log.warn("[runtime-binding] load failed:", e);
      setBinding(null);
      setLoadError(e instanceof Error ? e.message : t("agentSetup.runtimeLoadFailed"));
    } finally {
      setLoading(false);
    }
  }, [agentId, t]);

  useEffect(() => {
    void load();
  }, [load]);

  const options = useMemo(() => {
    const rows = [
      { value: "builtin", label: t("agentSetup.runtimeBuiltin") },
      ...EXTERNAL_PROFILES.map((p) => ({
        value: `external:${p.id}`,
        label:
          p.ship === "beta"
            ? `${t(p.labelKey)} (${t("agentSetup.runtimeProfileBeta")})`
            : t(p.labelKey),
      })),
    ];
    // Keep a legacy / catalog binding visible if somehow still selected (e.g. pi).
    if (binding?.effective.track === "external") {
      const id = (binding.effective.profile_id ?? "").trim();
      const value = `external:${id || "dsh"}`;
      if (id && !rows.some((r) => r.value === value)) {
        rows.push({
          value,
          label: `${id} (${t("agentSetup.runtimeProfileCatalog")})`,
        });
      }
    }
    return rows;
  }, [binding, t]);

  const currentValue = binding ? optionValue(binding.effective) : "builtin";

  const apply = useCallback(
    async (next: RuntimeBinding) => {
      if (!agentId) return;
      setSaving(true);
      try {
        const resp = await fetch(
          `${getGatewayUrl()}/api/agents/${encodeURIComponent(agentId)}/runtime-binding`,
          {
            method: "PUT",
            headers: { "Content-Type": "application/json" },
            body: JSON.stringify(next),
          },
        );
        if (resp.status === 409) {
          const body = (await resp.json().catch(() => null)) as { error?: string } | null;
          addToast({
            type: "error",
            message: body?.error || t("agentSetup.runtimeBusy"),
          });
          await load();
          return;
        }
        if (!resp.ok) {
          throw await httpApiError(resp);
        }
        const data = (await resp.json()) as BindingResponse;
        setBinding(data);
        setLoadError(null);
        addToast({ type: "success", message: t("agentSetup.runtimeSaved") });
      } catch (e) {
        log.warn("[runtime-binding] save failed:", e);
        addToast({
          type: "error",
          message: e instanceof Error ? e.message : t("agentSetup.runtimeSaveFailed"),
        });
        await load();
      } finally {
        setSaving(false);
        setPending(null);
      }
    },
    [agentId, addToast, load, t],
  );

  const onChange = (value: string) => {
    if (!binding || saving) return;
    const next = parseOption(value);
    if (optionValue(next) === optionValue(binding.effective)) return;
    if (binding.busy) {
      addToast({ type: "error", message: t("agentSetup.runtimeBusy") });
      return;
    }
    if (binding.running) {
      setPending(next);
      return;
    }
    void apply(next);
  };

  if (!agentId) return null;

  return (
    <>
      <SettingsSection title={t("agentSetup.sectionRuntime")}>
        {loadError ? (
          <p
            className={cn(
              CONTROL_SURFACE_CLASS,
              "rounded-xl px-3 py-2 text-[length:var(--ui-text-chrome)] text-text-secondary",
            )}
          >
            {t("agentSetup.runtimeUnavailable", { error: loadError })}
          </p>
        ) : loading && !binding ? (
          <p className="text-[length:var(--ui-text-chrome)] text-text-tertiary">
            {t("agentSetup.runtimeLoading")}
          </p>
        ) : binding ? (
          <>
            <SettingsRow
              controlGrow
              title={t("agentSetup.runtimeEngine")}
              hint={
                binding.busy
                  ? t("agentSetup.runtimeBusyHint")
                  : t("agentSetup.runtimeEngineDesc")
              }
              control={
                <Dropdown
                  value={currentValue}
                  onChange={onChange}
                  disabled={saving || binding.busy}
                  className={ROW_DROPDOWN}
                  options={options}
                />
              }
            />
            {binding.running && (
              <p
                className={cn(
                  CONTROL_SURFACE_CLASS,
                  "mt-2 rounded-xl px-3 py-2 text-[length:var(--ui-text-chrome)] text-text-secondary",
                )}
              >
                {t("agentSetup.runtimeColdSwitchHint")}
              </p>
            )}
          </>
        ) : null}
      </SettingsSection>

      <ConfirmDialog
        open={pending !== null}
        title={t("agentSetup.runtimeRestartTitle")}
        message={t("agentSetup.runtimeRestartConfirm")}
        confirmLabel={t("agentSetup.runtimeRestartConfirmLabel")}
        onConfirm={() => {
          if (pending) void apply(pending);
        }}
        onCancel={() => setPending(null)}
      />
    </>
  );
}
