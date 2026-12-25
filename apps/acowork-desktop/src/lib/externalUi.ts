/**
 * External-track UI degrade registry (design 40 §6).
 *
 * Builtin agents stay on the full chat surface. External agents pick a
 * registered `ui_profile` id; interactive branches go through this table +
 * Profile capabilities — never `if (agentId === "codex")`.
 */

import { getGatewayUrl } from "./config";

/** Registered ui_profile ids — must match Profile `ui.profile` validation. */
export type ExternalUiProfileId =
  | "external_standard"
  | "external_vendor_auth"
  | "external_provider_approval";

export interface ExternalCapabilities {
  model_list: boolean;
  reasoning: boolean;
  cancel: boolean;
  compaction: boolean;
  turn_stream: boolean;
  tool_calls: boolean;
}

export interface ExternalUiFlags {
  profile: ExternalUiProfileId | string;
  show_model_picker: boolean;
  show_reasoning_picker: boolean;
  show_login_card: boolean;
}

/** One row from external-runtime `GET /profiles`. */
export interface ExternalProfileRow {
  id: string;
  display_name: string;
  transport: string;
  engine_kind: string;
  ui_profile: string;
  track?: string;
  capabilities: ExternalCapabilities;
  ui: ExternalUiFlags;
  login_hint_i18n?: string | null;
}

/** Resolved gates the Chat surface consults. */
export interface ExternalUiPolicy {
  track: "external";
  profileId: string;
  uiProfile: ExternalUiProfileId | string;
  engineKind: string;
  showModelPicker: boolean;
  showReasoningPicker: boolean;
  showLoginCard: boolean;
  loginHintI18n: string | null;
  capabilities: ExternalCapabilities;
}

const PROFILE_DEFAULTS: Record<
  ExternalUiProfileId,
  Pick<ExternalUiPolicy, "showLoginCard">
> = {
  external_standard: { showLoginCard: false },
  external_vendor_auth: { showLoginCard: true },
  external_provider_approval: { showLoginCard: false },
};

export function isRegisteredUiProfile(
  id: string,
): id is ExternalUiProfileId {
  return id in PROFILE_DEFAULTS;
}

/**
 * Combine Profile ui flags + capabilities into Chat gates.
 * Unknown ui_profile ids fall back to `external_standard` gates.
 */
export function resolveExternalUiPolicy(
  row: ExternalProfileRow,
): ExternalUiPolicy {
  const uiProfile = isRegisteredUiProfile(row.ui.profile)
    ? row.ui.profile
    : isRegisteredUiProfile(row.ui_profile)
      ? row.ui_profile
      : "external_standard";
  const profileDefaults = PROFILE_DEFAULTS[uiProfile] ?? PROFILE_DEFAULTS.external_standard;
  const caps = row.capabilities;

  return {
    track: "external",
    profileId: row.id,
    uiProfile,
    engineKind: row.engine_kind,
    showModelPicker: row.ui.show_model_picker && caps.model_list,
    showReasoningPicker: row.ui.show_reasoning_picker && caps.reasoning,
    showLoginCard: row.ui.show_login_card || profileDefaults.showLoginCard,
    loginHintI18n: row.login_hint_i18n ?? null,
    capabilities: { ...caps },
  };
}

/**
 * Fetch external profiles via Gateway reverse-proxy.
 * Returns `null` when the agent is not on the external track (404 / error).
 */
export async function fetchExternalProfiles(
  agentId: string,
  gatewayUrl = getGatewayUrl(),
): Promise<ExternalProfileRow[] | null> {
  try {
    const resp = await fetch(
      `${gatewayUrl}/api/agents/${encodeURIComponent(agentId)}/profiles`,
    );
    if (resp.status === 404) return null;
    if (!resp.ok) return null;
    const body = (await resp.json()) as unknown;
    if (!Array.isArray(body)) return null;
    return body as ExternalProfileRow[];
  } catch {
    return null;
  }
}

/** Prefer a row whose engine_kind / id matches, else the first profile. */
export function pickExternalProfile(
  rows: ExternalProfileRow[],
  preferId?: string | null,
): ExternalProfileRow | null {
  if (rows.length === 0) return null;
  if (preferId) {
    const hit = rows.find(
      (r) => r.id === preferId || r.engine_kind === preferId,
    );
    if (hit) return hit;
  }
  return rows[0] ?? null;
}

export async function loadExternalUiPolicy(
  agentId: string,
  preferProfileId?: string | null,
): Promise<ExternalUiPolicy | null> {
  const rows = await fetchExternalProfiles(agentId);
  if (!rows) return null;
  const row = pickExternalProfile(rows, preferProfileId);
  if (!row) return null;
  return resolveExternalUiPolicy(row);
}

/** Build a policy from retained AgentMeta fields when track=external. */
export function policyFromAgentMeta(meta: {
  track?: string | null;
  engine_kind?: string | null;
  ui_profile?: string | null;
  capabilities_json?: string | null;
}): ExternalUiPolicy | null {
  if (meta.track !== "external") return null;
  let caps: ExternalCapabilities = {
    model_list: false,
    reasoning: false,
    cancel: true,
    compaction: false,
    turn_stream: true,
    tool_calls: true,
  };
  if (meta.capabilities_json) {
    try {
      const parsed = JSON.parse(meta.capabilities_json) as Partial<ExternalCapabilities>;
      caps = { ...caps, ...parsed };
    } catch {
      // keep defaults
    }
  }
  const uiProfile = meta.ui_profile || "external_standard";
  const showLoginCard = isRegisteredUiProfile(uiProfile)
    ? PROFILE_DEFAULTS[uiProfile].showLoginCard
    : uiProfile === "external_vendor_auth";
  return {
    track: "external",
    profileId: meta.engine_kind || "external",
    uiProfile,
    engineKind: meta.engine_kind || "",
    showModelPicker: caps.model_list,
    showReasoningPicker: caps.reasoning,
    showLoginCard,
    loginHintI18n: null,
    capabilities: caps,
  };
}
