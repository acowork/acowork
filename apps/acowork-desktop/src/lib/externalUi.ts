/**
 * External-track UI degrade registry (design 40 §6).
 *
 * Builtin agents stay on the full chat surface. External agents pick a
 * registered `ui_profile` id; interactive branches go through this table +
 * Profile capabilities — never `if (agentId === "codex")`.
 *
 * Engines declare booleans in `engines/<id>/manifest.toml` only. Desktop maps
 * those bits onto composer / Bot Setup surfaces here once; Codex and peers
 * should not need React changes.
 */

import { getGatewayUrl } from "./config";

/** Registered ui_profile ids — must match Profile `ui.profile` validation. */
export type ExternalUiProfileId =
  | "external_standard"
  | "external_vendor_auth"
  | "external_provider_approval";

/**
 * Full Profile capability map. Missing keys from JSON / older runtimes
 * default to `false` (design 40).
 */
export interface ExternalCapabilities {
  model_list: boolean;
  reasoning: boolean;
  cancel: boolean;
  compaction: boolean;
  turn_stream: boolean;
  tool_calls: boolean;
  session_resume: boolean;
  ask_question: boolean;
  rewind: boolean;
  fork: boolean;
  usage: boolean;
  mcp: boolean;
  image_prompts: boolean;
  steering: boolean;
  thread_goal: boolean;
  shared_tool_process: boolean;
  skills: boolean;
  builtin_tools: boolean;
  shell_approval: boolean;
  schedules: boolean;
  host_llm: boolean;
  host_prompts: boolean;
}

export const EMPTY_EXTERNAL_CAPABILITIES: ExternalCapabilities = {
  model_list: false,
  reasoning: false,
  cancel: false,
  compaction: false,
  turn_stream: false,
  tool_calls: false,
  session_resume: false,
  ask_question: false,
  rewind: false,
  fork: false,
  usage: false,
  mcp: false,
  image_prompts: false,
  steering: false,
  thread_goal: false,
  shared_tool_process: false,
  skills: false,
  builtin_tools: false,
  shell_approval: false,
  schedules: false,
  host_llm: false,
  host_prompts: false,
};

/**
 * Composer `+` / Bot Setup surface gates derived from capabilities.
 * `true` = show; `false` = hide (prefer hide over disable for unsupported
 * Host product surfaces — a grayed switch implies the Host write would work).
 */
export interface ExternalUiSurfaces {
  skills: boolean;
  mcp: boolean;
  builtinTools: boolean;
  shellApproval: boolean;
  attachments: boolean;
  usage: boolean;
  schedules: boolean;
  /** Session / model / chat-router Host LLM pages. */
  hostLlm: boolean;
  /** Setup → Prompts & Skills package editor. */
  promptsSkills: boolean;
}

export interface ExternalUiFlags {
  profile: ExternalUiProfileId | string;
  show_model_picker: boolean;
  show_reasoning_picker: boolean;
  show_login_card: boolean;
  /** Server-gated: CLI missing / below floor / PATH repair available. */
  show_install_card?: boolean;
}

/** Live install probe from external-runtime `GET /profiles`. */
export interface ExternalInstallReport {
  state: "found" | "missing" | "below_minimum" | string;
  resolved_path?: string | null;
  path_on_user_path: boolean;
  can_repair_path: boolean;
  can_install: boolean;
  detail?: string | null;
  install_root?: string | null;
}

/** Vendor login help from external-runtime `GET /profiles` (design 40 G4). */
export interface ExternalLoginGuide {
  mode: "cli" | "env_key" | "manual" | string;
  can_launch: boolean;
  command?: string | null;
  env_var?: string | null;
  detail?: string | null;
}

/** One row from external-runtime `GET /profiles`. */
export interface ExternalProfileRow {
  id: string;
  display_name: string;
  transport: string;
  engine_kind: string;
  ui_profile: string;
  track?: string;
  capabilities: Partial<ExternalCapabilities>;
  ui: ExternalUiFlags;
  login_hint_i18n?: string | null;
  install?: ExternalInstallReport | null;
  login?: ExternalLoginGuide | null;
}

/** Resolved gates the Chat / Setup surfaces consult. */
export interface ExternalUiPolicy {
  track: "external";
  profileId: string;
  uiProfile: ExternalUiProfileId | string;
  engineKind: string;
  showModelPicker: boolean;
  showReasoningPicker: boolean;
  showLoginCard: boolean;
  showInstallCard: boolean;
  loginHintI18n: string | null;
  install: ExternalInstallReport | null;
  login: ExternalLoginGuide | null;
  capabilities: ExternalCapabilities;
  surfaces: ExternalUiSurfaces;
}

/**
 * Profile defaults for *picker* gates only. Login card is never defaulted
 * on here — design 40 §6 shows it only when vendor `login_detect` fails,
 * which `GET /profiles` already folds into `ui.show_login_card`.
 */
const PROFILE_DEFAULTS: Record<
  ExternalUiProfileId,
  Pick<ExternalUiPolicy, "showLoginCard">
> = {
  external_standard: { showLoginCard: false },
  // Optimistic hide until `/profiles` reports NeedsLogin.
  external_vendor_auth: { showLoginCard: false },
  external_provider_approval: { showLoginCard: false },
};

export function isRegisteredUiProfile(
  id: string,
): id is ExternalUiProfileId {
  return id in PROFILE_DEFAULTS;
}

export function normalizeExternalCapabilities(
  partial?: Partial<ExternalCapabilities> | null,
): ExternalCapabilities {
  return { ...EMPTY_EXTERNAL_CAPABILITIES, ...(partial ?? {}) };
}

/** Map Profile capabilities → UI surface visibility. */
export function surfacesFromCapabilities(
  caps: ExternalCapabilities,
): ExternalUiSurfaces {
  return {
    skills: caps.skills,
    mcp: caps.mcp,
    builtinTools: caps.builtin_tools,
    shellApproval: caps.shell_approval,
    attachments: caps.image_prompts,
    usage: caps.usage,
    schedules: caps.schedules,
    hostLlm: caps.host_llm,
    promptsSkills: caps.host_prompts,
  };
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
  const caps = normalizeExternalCapabilities(row.capabilities);

  return {
    track: "external",
    profileId: row.id,
    uiProfile,
    engineKind: row.engine_kind,
    showModelPicker: row.ui.show_model_picker && caps.model_list,
    showReasoningPicker: row.ui.show_reasoning_picker && caps.reasoning,
    // Trust `/profiles`: runtime already ANDs applicability with live detect.
    showLoginCard: row.ui.show_login_card,
    showInstallCard: Boolean(row.ui.show_install_card),
    loginHintI18n: row.login_hint_i18n ?? null,
    install: row.install ?? null,
    login: row.login ?? null,
    capabilities: caps,
    surfaces: surfacesFromCapabilities(caps),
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

export class VendorCliError extends Error {
  constructor(message: string) {
    super(message);
    this.name = "VendorCliError";
  }
}

async function readVendorCliError(resp: Response): Promise<string> {
  // A Gateway/Runtime rejection can be plain text (an axum extractor rejection,
  // for one: 400 with "Failed to deserialize the JSON body…"), not `{ error }`.
  // Read it once as text so the toast says why it failed instead of a bare
  // "HTTP 400"; the JSON shape still wins when it is there.
  const raw = await resp.text().catch(() => "");
  try {
    const body = JSON.parse(raw) as { error?: string };
    if (body?.error) return body.error;
  } catch {
    // not JSON — fall through to the raw text
  }
  return raw.trim().slice(0, 200) || `HTTP ${resp.status}`;
}

async function postVendorCli(
  agentId: string,
  action: "ensure" | "repair-path",
  gatewayUrl = getGatewayUrl(),
): Promise<ExternalInstallReport> {
  const resp = await fetch(
    `${gatewayUrl}/api/agents/${encodeURIComponent(agentId)}/vendor-cli/${action}`,
    { method: "POST" },
  );
  if (!resp.ok) {
    throw new VendorCliError(await readVendorCliError(resp));
  }
  return (await resp.json()) as ExternalInstallReport;
}

/** One-click install into Host vendor CLI root (`D:\\acowork-vendor-cli` …). */
export async function ensureVendorCli(
  agentId: string,
  gatewayUrl = getGatewayUrl(),
): Promise<ExternalInstallReport> {
  return postVendorCli(agentId, "ensure", gatewayUrl);
}

/** Add the resolved CLI directory to the User PATH. */
export async function repairVendorCliPath(
  agentId: string,
  gatewayUrl = getGatewayUrl(),
): Promise<ExternalInstallReport> {
  return postVendorCli(agentId, "repair-path", gatewayUrl);
}

/** Spawn vendor login CLI on the Runtime host (local Node only — remote uses copy/guide). */
export async function launchVendorCliLogin(
  agentId: string,
  gatewayUrl = getGatewayUrl(),
): Promise<{ launched: boolean; guide?: ExternalLoginGuide }> {
  const resp = await fetch(
    `${gatewayUrl}/api/agents/${encodeURIComponent(agentId)}/vendor-cli/login`,
    {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      // Explicit launch — server defaults to guide-only without this.
      body: JSON.stringify({ launch: true }),
    },
  );
  if (!resp.ok) {
    throw new VendorCliError(await readVendorCliError(resp));
  }
  return (await resp.json()) as { launched: boolean; guide?: ExternalLoginGuide };
}

const loginDismissKey = (agentId: string) =>
  `acowork.externalLoginDismissed.${agentId}`;

/** Persist vendor-login card dismiss for this Desktop process session. */
export function isExternalLoginCardDismissed(agentId: string): boolean {
  try {
    return sessionStorage.getItem(loginDismissKey(agentId)) === "1";
  } catch {
    return false;
  }
}

export function dismissExternalLoginCard(agentId: string): void {
  try {
    sessionStorage.setItem(loginDismissKey(agentId), "1");
  } catch {
    // ignore quota / private mode
  }
}

/**
 * design 40: is this agent on the external track?
 * Prefer MQTT `track` / engine_kind / ui_profile. Legacy fallback: package
 * `agent_id` containing `.external.` (pre-binding samples). New role packages
 * (e.g. `com.acowork.sample.harness`) must publish `track` via meta — agent_id
 * no longer encodes the engine.
 */
export function isExternalAgent(meta: {
  track?: string | null;
  engine_kind?: string | null;
  ui_profile?: string | null;
  agent_id?: string | null;
} | null | undefined): boolean {
  if (!meta) return false;
  if (meta.track === "external") return true;
  if (meta.engine_kind?.startsWith("external.")) return true;
  if (meta.ui_profile?.startsWith("external_")) return true;
  if (meta.agent_id?.includes(".external.")) return true;
  return false;
}

/** Optimistic caps before `/profiles` lands — stream/cancel/tools on, Host product surfaces off. */
const META_DEFAULT_CAPS: ExternalCapabilities = {
  ...EMPTY_EXTERNAL_CAPABILITIES,
  cancel: true,
  turn_stream: true,
  tool_calls: true,
};

/** Build a policy from retained AgentMeta fields when track=external. */
export function policyFromAgentMeta(meta: {
  track?: string | null;
  engine_kind?: string | null;
  ui_profile?: string | null;
  capabilities_json?: string | null;
  agent_id?: string | null;
}): ExternalUiPolicy | null {
  if (!isExternalAgent(meta)) return null;
  let caps = { ...META_DEFAULT_CAPS };
  if (meta.capabilities_json) {
    try {
      const parsed = JSON.parse(meta.capabilities_json) as Partial<ExternalCapabilities>;
      caps = normalizeExternalCapabilities({ ...META_DEFAULT_CAPS, ...parsed });
    } catch {
      // keep defaults
    }
  }
  const uiProfile = meta.ui_profile || "external_standard";
  // Meta has no live detect — keep the card off until `/profiles` lands.
  const showLoginCard = isRegisteredUiProfile(uiProfile)
    ? PROFILE_DEFAULTS[uiProfile].showLoginCard
    : false;
  return {
    track: "external",
    profileId: meta.engine_kind || "external",
    uiProfile,
    engineKind: meta.engine_kind || "",
    showModelPicker: caps.model_list,
    showReasoningPicker: caps.reasoning,
    showLoginCard,
    // Meta has no live detect — install / login guides stay off until `/profiles`.
    showInstallCard: false,
    loginHintI18n: null,
    install: null,
    login: null,
    capabilities: caps,
    surfaces: surfacesFromCapabilities(caps),
  };
}
