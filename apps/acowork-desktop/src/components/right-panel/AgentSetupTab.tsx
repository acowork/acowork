import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { invoke } from "@tauri-apps/api/core";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import { useAgentStore, type AgentProfileSettings } from "../../stores/agentStore";
import { useChatStore } from "../../stores/chatStore";
import { useFileEditorStore } from "../../stores/fileEditorStore";
import { BUILTIN_ICONS, BUILTIN_ICON_IDS } from "../common/UserAvatar";
import { AgentAvatar } from "../common/AgentAvatar";
import { AuthedImage } from "../common/AuthedImage";
import { getGatewayUrl } from "../../lib/config";
import { httpApiError } from "../../lib/api-error";
import { ConfirmDialog } from "../common/ConfirmDialog";
import { useTranslation } from "../../i18n/useTranslation";
import { reasoningLevelsFor } from "../../lib/reasoningEfforts";
import { StyledInput } from "../common/StyledInput";
import { Dropdown } from "../common/Dropdown";
import { fetchProviders } from "../../lib/gateway-api";
import type { VaultKeyEntry } from "../../lib/types";
import {
  fetchAvatarAssets,
  fetchAvatarConfig,
  updateAvatarConfig,
  deleteAvatarFile,
  resolveAgentAvatarFileUrl,
} from "../../lib/avatar";
import type { AvatarAssetEntry, AvatarConfigResponse } from "../../lib/types";
import { log } from "../../lib/logger";
import { useToast } from "../common/ToastProvider";
import { ListBox, ExpandableRow } from "../common/list";
import { flushPendingWrites } from "./agentSetupPendingWrites";
import { buildProfilePatchFromServerConfig } from "./agentSetupConfigSync";
import { resolveEffectiveAvatar } from "./agentSetupAvatar";
import {
  initialCardOpenState,
  type AgentSetupCardId,
} from "./agentSetupCards";
import { PromptsSkillsCard } from "../debug/PromptsSkillsCard";
import { PermissionDialog } from "../agent-list/PermissionDialog";
import { ToolsCards } from "./ToolsCards";
import { OverlayScrollbar } from "../common/OverlayScrollbar";

// ── Helpers ───────────────────────────────────────────────────────────

/** Compute the next available avatar-XX filename (zero-padded to 2 digits). */
function nextAvatarName(assets: AvatarAssetEntry[], ext: string): string {
  const used = new Set<number>();
  for (const a of assets) {
    const fn = a.relative_path.split("/").pop() ?? "";
    const m = fn.match(/^avatar-(\d+)\./i);
    if (m) used.add(parseInt(m[1], 10));
  }
  let n = 1;
  while (used.has(n)) n++;
  return `avatar-${String(n).padStart(2, "0")}.${ext}`;
}

const IMAGE_EXTENSIONS = ["png", "jpg", "jpeg", "gif", "webp", "svg"];

// ── Write-through persistence config (ADR-052 follow-up) ──────────────
//
// Setup panel writes through to the runtime per-field on change. No more
// batched "Apply" step — see `saveField` below. A single 1000ms debounce
// applies to every wired field:
//
//   - Visual feedback (`setProfile`) is synchronous — users see the
//     change instantly, regardless of debounce.
//   - 1000ms is long enough that typing a multi-digit number collapses
//     into a single PUT. At 500ms a user who pauses between digits
//     ("1" → "16" → "160" → "1600" → "16000" in max output tokens)
//     persisted every intermediate value; the runtime's on-disk config
//     then churned once per digit. The write is cheap, so the only cost
//     of the wider window is that `Saving N change(s)...` lingers a
//     beat longer after the last keystroke.
//   - Single value keeps the mental model simple — adding a new wired
//     field doesn't require picking a debounce bucket.
//
// The wire field names mirror `UpdateAgentConfigRequest` in
// `acowork-runtime/src/http/server.rs`; keep these in lockstep when
// adding a new field.

type WiredField =
  | "maxTokens"
  | "maxIterations"
  | "maxSessions"
  | "temperature"
  | "contextWindow"
  | "shellApprovalThreshold"
  | "approvalTimeoutSecs"
  | "compressionRatioThreshold"
  | "sessionLanguage"
  // ADR-094 note: the `skillsAutoLoad` switch was removed from the
  // Agent Setup panel. Skill mode (Progressive vs Manual) is now
  // driven entirely by the `load_skill` tool switch in the Tools
  // panel — see ADR-094 §4 (single source of truth, no drift).
  // ADR-099: Chat Session Router knobs. `chatRouterModel` /
  // `chatRouterProvider` are written together from the model dropdown;
  // empty string clears (fall back to the agent's compact-model chain).
  // The router's kill switch (`chat_router_enabled`) is NOT wired here:
  // the router is always on, so there is no field to write.
  | "chatRouterModel"
  | "chatRouterProvider"
  | "chatRouterTimeoutMs"
  | "chatRouterHistoryMaxTokens"
  // ADR-110: per-agent NEW-session defaults (Model Parameters card).
  // `defaultModel` / `defaultProvider` are written together from the model
  // dropdown, exactly like the router pair above; empty string clears.
  | "defaultModel"
  | "defaultProvider"
  | "defaultReasoningEffort";

const WIRE_FIELD: Record<WiredField, string> = {
  maxTokens: "max_output_tokens",
  maxIterations: "max_iterations",
  maxSessions: "max_sessions",
  temperature: "temperature",
  contextWindow: "context_window",
  shellApprovalThreshold: "shell_approval_threshold",
  approvalTimeoutSecs: "approval_timeout_secs",
  compressionRatioThreshold: "compression_ratio_threshold",
  sessionLanguage: "session_language",
  chatRouterModel: "chat_router_model",
  chatRouterProvider: "chat_router_provider",
  chatRouterTimeoutMs: "chat_router_timeout_ms",
  chatRouterHistoryMaxTokens: "chat_router_history_max_tokens",
  defaultModel: "default_model",
  defaultProvider: "default_provider",
  defaultReasoningEffort: "default_reasoning_effort",
  // ADR-094 note: `skillsAutoLoad` was removed from the
  // `WIRE_FIELD` table. Skill mode lives on the `load_skill`
  // tool entry in `agent_tools.json` (ADR-094 §4) — Toggling it
  // goes through `PUT /agents/{id}/builtin-tools`, not this
  // endpoint.
};

const FIELD_DEBOUNCE_MS = 1000;

const DEBOUNCE_BY_FIELD: Record<WiredField, number> = {
  shellApprovalThreshold: FIELD_DEBOUNCE_MS,
  temperature: FIELD_DEBOUNCE_MS,
  contextWindow: FIELD_DEBOUNCE_MS,
  approvalTimeoutSecs: FIELD_DEBOUNCE_MS,
  maxTokens: FIELD_DEBOUNCE_MS,
  maxIterations: FIELD_DEBOUNCE_MS,
  maxSessions: FIELD_DEBOUNCE_MS,
  compressionRatioThreshold: FIELD_DEBOUNCE_MS,
  sessionLanguage: FIELD_DEBOUNCE_MS,
  chatRouterModel: FIELD_DEBOUNCE_MS,
  chatRouterProvider: FIELD_DEBOUNCE_MS,
  chatRouterTimeoutMs: FIELD_DEBOUNCE_MS,
  chatRouterHistoryMaxTokens: FIELD_DEBOUNCE_MS,
  defaultModel: FIELD_DEBOUNCE_MS,
  defaultProvider: FIELD_DEBOUNCE_MS,
  defaultReasoningEffort: FIELD_DEBOUNCE_MS,
  // ADR-094 note: `skillsAutoLoad` was removed from the debounce
  // table. Skill mode toggling goes through the Builtin Tools card
  // (`load_skill` Switch, below) and uses the built-in tools debounce,
  // not this per-field map.
};

// ── Component ───────────────────────────────────────────────────────────

export function AgentSetupTab() {
  const { t } = useTranslation();
  const { addToast } = useToast();
  const { agents, selectedAgentId, applyAgentIdentity } = useAgentStore();
  const { getProfile, setProfile, resetProfile } = useAgentStore();

  const storage = selectedAgentId ? agents[selectedAgentId] : null;
  const selectedAgent = storage?.meta ?? null;
  const profile = selectedAgentId ? getProfile(selectedAgentId) : null;

  // Fetch agent runtime config from Gateway API on mount
  const [_configLoading, setConfigLoading] = useState(false);
  const [showResetConfirm, setShowResetConfirm] = useState(false);

  // Track edits from the instant they change through the debounce window and PUT.
  const [pendingFields, setPendingFields] = useState<ReadonlySet<string>>(
    () => new Set(),
  );
  const [savingFields, setSavingFields] = useState<ReadonlySet<string>>(
    () => new Set(),
  );
  const debounceTimersRef = useRef<Map<string, ReturnType<typeof setTimeout>>>(
    new Map(),
  );
  const pendingValuesRef = useRef<
    Map<string, { agentId: string; field: WiredField; value: unknown; version: number }>
  >(new Map());
  const fieldVersionsRef = useRef<Map<string, number>>(new Map());
  const inFlightCountsRef = useRef<Map<string, number>>(new Map());
  const writeChainsRef = useRef<Map<string, Promise<void>>>(new Map());
  const prevValuesRef = useRef<Map<string, unknown>>(new Map());

  // Avatar picker state (ADR-017)
  const [avatarTab, setAvatarTab] = useState<"custom" | "builtin">("custom");
  const [avatarPopupOpen, setAvatarPopupOpen] = useState(false);
  const [avatarAssets, setAvatarAssets] = useState<AvatarAssetEntry[]>([]);
  const [avatarConfig, setAvatarConfig] = useState<AvatarConfigResponse | null>(null);
  const [avatarBusy, setAvatarBusy] = useState(false);

  /**
   * Ordering guard for the two pieces of state the avatar popup shows.
   *
   * `avatarConfig` and `avatarAssets` are each the answer of a *read*, and
   * each is also overwritten by a *write* (pick, upload, delete). Nothing
   * ordered them, so a read still in flight when the user picked landed
   * afterwards and repainted the pre-pick state — the "first pick after
   * opening the panel does nothing, the next one works" report. The same
   * holds for the assets list (the panel's mount read can land after an
   * upload and drop the just-uploaded tile).
   *
   * So one rule, applied to both: **an answer applies only while it is
   * still the newest request**. Every read batch and every confirmed write
   * bumps the sequence; an older answer is dropped. This is the same
   * last-write-wins discipline the settings fields above already keep in
   * `fieldVersionsRef`, not a second mechanism.
   */
  const avatarSeqRef = useRef(0);

  /**
   * What the header avatar paints *right now*.
   *
   * Seeded from the store's `AgentInfo` — already effective, because the
   * Gateway resolves `avatar` / `builtin_avatar` with the same
   * override-first rule as the runtime avatar-config endpoint — so the
   * first paint is correct and the async response only refines it.
   * Reading `avatarConfig` alone made the header flash a builtin icon
   * for one round-trip on every panel open; see `agentSetupAvatar.ts`.
   */
  const effectiveAvatar = resolveEffectiveAvatar(selectedAgent, avatarConfig);
  /** In-flight rename draft; `null` = show the server value. */
  const [nameDraft, setNameDraft] = useState<string | null>(null);

  // ── Avatar picker popup positioning ─────────────────────────────
  // The picker popup used to be `absolute` inside the avatar button's
  // `.relative` wrapper. Once the setup panel became a set of
  // collapsible `ListBox` cards (each `overflow-hidden`), that absolute
  // popup got clipped by the card. Fix mirrors the Tooltip /
  // ContextMenu pattern: render the popup through `createPortal` to
  // `document.body` with `position: fixed`, anchored to the avatar
  // button's measured rect.
  //   - `avatarAnchorRef`   → the `.relative` wrapper around the button
  //   - `avatarPopupPos`    → { top, left } viewport coords for the popup
  //   - Position is computed synchronously on open (no first-frame
  //     flash) and re-computed on window resize / any scroll so the
  //     popup tracks the button when the panel or page scrolls.
  const avatarAnchorRef = useRef<HTMLDivElement>(null);
  const [avatarPopupPos, setAvatarPopupPos] = useState<{ top: number; left: number } | null>(null);

  const computeAvatarPopupPos = useCallback(() => {
    const el = avatarAnchorRef.current;
    if (!el) return;
    const rect = el.getBoundingClientRect();
    // 8px gap below the avatar button — same visual as the old
    // `absolute left-0 top-full mt-2` placement.
    setAvatarPopupPos({ top: rect.bottom + 8, left: rect.left });
  }, []);

  useEffect(() => {
    if (!avatarPopupOpen) return;
    computeAvatarPopupPos();
    window.addEventListener("resize", computeAvatarPopupPos);
    // Capture-phase scroll: catches scrolling of the right-panel /
    // card containers, not just the window, so the fixed popup stays
    // glued to the avatar button.
    window.addEventListener("scroll", computeAvatarPopupPos, true);
    return () => {
      window.removeEventListener("resize", computeAvatarPopupPos);
      window.removeEventListener("scroll", computeAvatarPopupPos, true);
    };
  }, [avatarPopupOpen, computeAvatarPopupPos]);

  // ── Section collapse state ──────────────────────────────────────
  // Seven level-1 collapsible cards, all on the one box-card grammar the
  // Status / Memory panels use. The list got this long when the Tools
  // panel's Builtin / MCP cards and the Debug panel's Prompts & Skills
  // card moved in, so the panel shows only the FIRST card expanded and starts
  // the rest collapsed — one rule, stated once in `agentSetupCards.ts`,
  // which also owns the render order. The user can open every card; only
  // the initial value comes from there.
  const [openCards, setOpenCards] = useState<Record<AgentSetupCardId, boolean>>(
    initialCardOpenState,
  );
  const toggleCard = useCallback((id: AgentSetupCardId) => {
    setOpenCards((prev) => ({ ...prev, [id]: !prev[id] }));
  }, []);

  // Draft text of the router's history-budget input while it is focused.
  // Committing per keystroke would clamp "8" into "1000" and turn the next
  // digit into "10000"; the field therefore keeps the raw text and commits
  // the clamped value on blur (same pattern as the agent-name input).
  const [routerHistoryDraft, setRouterHistoryDraft] = useState<string | null>(
    null,
  );

  // ADR-099: (provider, model) options for the router-model dropdown.
  // Same source as the Harness compact-model card and the distiller
  // model picker: vault keys define the selectable pairs, `/api/models`
  // supplies human-readable provider names.
  const [routerModelOptions, setRouterModelOptions] = useState<
    { key: string; providerId: string; modelId: string }[]
  >([]);
  const [routerProviderNames, setRouterProviderNames] = useState<
    Map<string, string>
  >(new Map());

  useEffect(() => {
    let cancelled = false;
    (async () => {
      try {
        const providers = await fetchProviders();
        if (cancelled) return;
        const nameMap = new Map<string, string>();
        for (const p of providers) nameMap.set(p.id, p.name);
        setRouterProviderNames(nameMap);
      } catch {
        // Gateway unreachable — fall back to raw provider ids in labels.
      }
      try {
        const keys = await invoke<VaultKeyEntry[]>("list_keys");
        if (cancelled) return;
        const opts: { key: string; providerId: string; modelId: string }[] =
          [];
        const seen = new Set<string>();
        for (const k of keys) {
          const modelIds =
            k.models && k.models.length > 0
              ? k.models
              : k.default_model
                ? [k.default_model]
                : [];
          for (const modelId of modelIds) {
            const key = `${k.provider}::${modelId}`;
            if (seen.has(key)) continue;
            seen.add(key);
            opts.push({ key, providerId: k.provider, modelId });
          }
        }
        setRouterModelOptions(opts);
      } catch {
        // Tauri bridge unavailable (web preview) — dropdown stays empty;
        // any persisted router model still shows via the stale fallback.
      }
    })();
    return () => {
      cancelled = true;
    };
  }, []);

  // Load avatar config + assets on mount and agent switch
  useEffect(() => {
    if (!selectedAgentId) return;
    let cancelled = false;
    setAvatarAssets([]);
    setAvatarConfig(null);
    const seq = ++avatarSeqRef.current;

    // Both reads answer "the state as of when I was issued". A write
    // answered meanwhile bumps the sequence and makes them stale
    // (see `avatarSeqRef`).
    fetchAvatarConfig(selectedAgentId)
      .then((cfg) => { if (!cancelled && seq === avatarSeqRef.current) setAvatarConfig(cfg); })
      .catch((err) => { if (!cancelled) log.debug("[AgentSetup] Avatar config fetch failed:", err); });

    fetchAvatarAssets(selectedAgentId)
      .then((resp) => { if (!cancelled && seq === avatarSeqRef.current) setAvatarAssets(resp.assets); })
      .catch((err) => { if (!cancelled) log.debug("[AgentSetup] Avatar assets fetch failed:", err); });

    return () => { cancelled = true; };
  }, [selectedAgentId]);

  // Fetch agent runtime config on mount
  useEffect(() => {
    if (!selectedAgentId) return;
    let cancelled = false;
    setConfigLoading(true);
    fetch(`${getGatewayUrl()}/api/agents/${selectedAgentId}/config`)
      .then((res) => (res.ok ? res.json() : null))
      .then((data) => {
        if (cancelled || !data) return;
        // ADR-052 follow-up: the unwrap + patch-build logic lives
        // in `buildProfilePatchFromServerConfig` (single source of
        // truth, shared with the refresh-event listener below).
        // Do NOT inline another cfg-cast here — the drift between
        // two such blocks is exactly how fields used to get missed.
        const patch = buildProfilePatchFromServerConfig(data);
        setProfile(selectedAgentId, patch);
      })
      .catch((err) => {
        if (!cancelled) log.debug("[AgentSetup] Agent not ready:", err);
      })
      .finally(() => { if (!cancelled) setConfigLoading(false); });
    return () => { cancelled = true; };
  }, [selectedAgentId]);

  // The router-budget draft belongs to one agent: switching agents must not
  // carry a half-typed number into the next agent's field.
  useEffect(() => {
    setRouterHistoryDraft(null);
  }, [selectedAgentId]);

  // Listen for global resource refresh events
  useEffect(() => {
    if (!selectedAgentId) return;
    const handler = (e: Event) => {
      const ce = e as CustomEvent<{ agentId: string }>;
      if (ce.detail?.agentId === selectedAgentId) {
        fetch(`${getGatewayUrl()}/api/agents/${selectedAgentId}/config`)
          .then((res) => (res.ok ? res.json() : null))
          .then((data) => {
            if (!data) return;
            // Same single-source-of-truth helper as the mount effect.
            // The retained-MQTT snapshot fires this refresh *after*
            // every successful PUT, so the clobber-to-undefined path
            // is closed by the typeof-guard inside the helper.
            const patch = buildProfilePatchFromServerConfig(data);
            setProfile(selectedAgentId, patch);
          })
          .catch(() => { });
      }
    };
    window.addEventListener('acowork:refresh-agent-config', handler);
    return () => window.removeEventListener('acowork:refresh-agent-config', handler);
  }, [selectedAgentId]);

  // ── Write-through persistence (ADR-052 follow-up) ──────────────────
  //
  // Replaces the old batched `handleApply` / "Apply" button. Every field
  // mutation now flows through `saveField`:
  //
  //   1. Optimistic local update (`setProfile`) so the UI reflects the
  //      change instantly.
  //   2. Schedule a PUT to `/api/agents/{id}/config` carrying only the
  //      changed field. Debounced per field type (see
  //      `DEBOUNCE_BY_FIELD`), so "1" → "12" → "123" collapses to one PUT.
  //   3. The runtime's `UpdateAgentConfigRequest` is a partial-PUT DTO
  //      (each field `Option<serde_json::Value>`, missing = leave alone),
  //      so per-field PUTs compose cleanly and never clobber unrelated
  //      on-disk values.
  //
  // The race window that used to lose a Switch click (load effect's
  // `?? undefined` overwriting the user's intent before Apply could
  // persist it) is now closed two ways:
  //   - local updates land before the next debounced PUT fires, so the
  //     PUT body always carries the user's intent.
  //   - the load effect / refresh handler only overwrite fields the
  //     server actually returned (typeof-guard, see above).

  const putField = useCallback(
    async (
      agentId: string,
      field: WiredField,
      value: unknown,
      version: number,
    ) => {
      const key = `${agentId}:${field}`;
      inFlightCountsRef.current.set(
        key,
        (inFlightCountsRef.current.get(key) ?? 0) + 1,
      );
      setSavingFields((prev) => new Set(prev).add(key));
      let succeeded = false;
      try {
        const previousWrite = writeChainsRef.current.get(key) ?? Promise.resolve();
        const write = previousWrite.catch(() => {}).then(async () => {
          const res = await fetch(
            `${getGatewayUrl()}/api/agents/${agentId}/config`,
            {
              method: "PUT",
              headers: { "Content-Type": "application/json" },
              // `undefined` -> `null` so the runtime's partial-PUT DTO
              // sees an explicit clear (`FieldPatch::Clear`) instead of
              // an absent field (`skip`).
              body: JSON.stringify({ [WIRE_FIELD[field]]: value ?? null }),
            },
          );
          if (!res.ok) {
            log.warn("[AgentSetup] Field save failed:", field, res.status);
            const err = await httpApiError(res);
            addToast({
              type: "error",
              message:
                err.status === 403
                  ? err.message
                  : t("agentSetup.saveFailed", {
                      field: WIRE_FIELD[field],
                      status: res.status,
                    }),
            });
          } else {
            succeeded = true;
          }
        });
        writeChainsRef.current.set(key, write);
        await write;
        if (writeChainsRef.current.get(key) === write) {
          writeChainsRef.current.delete(key);
        }
      } catch (err) {
        log.warn("[AgentSetup] Field save error:", field, err);
        addToast({
          type: "error",
          message: t("agentSetup.saveFailed", {
            field: WIRE_FIELD[field],
            status: "network",
          }),
        });
      } finally {
        const inFlight = (inFlightCountsRef.current.get(key) ?? 1) - 1;
        if (inFlight > 0) inFlightCountsRef.current.set(key, inFlight);
        else inFlightCountsRef.current.delete(key);

        if (fieldVersionsRef.current.get(key) === version) {
          if (succeeded) {
            prevValuesRef.current.delete(key);
          } else if (!pendingValuesRef.current.has(key)) {
            if (prevValuesRef.current.has(key)) {
              useAgentStore.getState().setProfile(agentId, {
                [field]: prevValuesRef.current.get(key),
              } as Partial<AgentProfileSettings>);
            }
            prevValuesRef.current.delete(key);
          }
        }
        if (inFlight === 0 && !pendingValuesRef.current.has(key)) {
          setSavingFields((prev) => {
            if (!prev.has(key)) return prev;
            const next = new Set(prev);
            next.delete(key);
            return next;
          });
        }
      }
    },
    [t, addToast],
  );

  const saveField = useCallback(
    (field: WiredField, value: unknown) => {
      if (!selectedAgentId) return;
      const agentId = selectedAgentId;
      const key = `${agentId}:${field}`;
      if (!prevValuesRef.current.has(key)) {
        prevValuesRef.current.set(key, getProfile(agentId)[field]);
      }
      const version = (fieldVersionsRef.current.get(key) ?? 0) + 1;
      fieldVersionsRef.current.set(key, version);
      setProfile(agentId, { [field]: value } as Partial<AgentProfileSettings>);
      pendingValuesRef.current.set(key, { agentId, field, value, version });
      setPendingFields((prev) => new Set(prev).add(key));

      const existing = debounceTimersRef.current.get(key);
      if (existing) clearTimeout(existing);
      const timer = setTimeout(() => {
        debounceTimersRef.current.delete(key);
        const pending = pendingValuesRef.current.get(key);
        pendingValuesRef.current.delete(key);
        setPendingFields((prev) => {
          if (!prev.has(key)) return prev;
          const next = new Set(prev);
          next.delete(key);
          return next;
        });
        if (pending) {
          void putField(
            pending.agentId,
            pending.field,
            pending.value,
            pending.version,
          );
        }
      }, DEBOUNCE_BY_FIELD[field]);
      debounceTimersRef.current.set(key, timer);
    },
    [selectedAgentId, setProfile, getProfile, putField],
  );

  // Flush pending writes when the setup tab unmounts or the selected
  // agent changes; never cancel an optimistic edit without persisting it.
  useEffect(() => {
    return () => {
      if (!selectedAgentId) return;
      const flushedKeys = flushPendingWrites(
        selectedAgentId,
        debounceTimersRef.current,
        pendingValuesRef.current,
        (pending) => {
          void putField(
            pending.agentId,
            pending.field,
            pending.value,
            pending.version,
          );
        },
      );
      setPendingFields((prev) => {
        const next = new Set(prev);
        flushedKeys.forEach((key) => next.delete(key));
        return next;
      });
      setSavingFields((prev) => {
        const next = new Set(prev);
        for (const key of next) {
          if (key.startsWith(`${selectedAgentId}:`)) next.delete(key);
        }
        return next;
      });
    };
  }, [selectedAgentId, putField]);

  // ── ADR-094 note: `handleSkillsAutoLoadToggle` was removed. The
  //    skill mode (Progressive vs Manual) toggle now lives in the
  //    Builtin Tools card as the `load_skill` Switch and goes through
  //    `PUT /agents/{id}/builtin-tools` like every other tool.

  // Sync the new temperature into the chat store so the RightPanel
  // status tab shows the updated value right away, without waiting for
  // the next WebSocket session_state event (which may be delayed if the
  // agent is mid-streaming). Lifted out of the old `handleApply` and
  // driven directly off `profile.temperature` so write-through updates
  // trigger it too.
  useEffect(() => {
    if (!selectedAgentId) return;
    const newTemp = profile?.temperature ?? null;
    const chatStore = useChatStore.getState();
    const agentState = chatStore.agentStates[selectedAgentId];
    if (!agentState?.activeSessionId) return;
    const sessionState =
      agentState.sessionStates[agentState.activeSessionId] ?? {};
    if (sessionState.temperature === newTemp) return;
    useChatStore.setState({
      agentStates: {
        ...chatStore.agentStates,
        [selectedAgentId]: {
          ...agentState,
          sessionStates: {
            ...agentState.sessionStates,
            [agentState.activeSessionId]: {
              ...sessionState,
              temperature: newTemp,
            },
          },
        },
      },
    });
  }, [selectedAgentId, profile?.temperature]);

  // ── Avatar selection handlers ──────────────────────────────────────

  /**
   * Push a just-confirmed `avatar-config` response into the agent list.
   *
   * The Runtime answers this route because it owns `agent_config.json`, so
   * its response is the effective identity — not a draft to be validated by
   * a second read. The list view reaches the same facts on a *different*,
   * asynchronous path (the Node re-reads the file, republishes its
   * inventory, the Gateway upserts, `acowork/desktop/inventory` fires and
   * `AgentList` refetches on `inventoryVersion`). Refetching here instead
   * would race that round-trip and, on a clean run, repaint the previous
   * avatar in between — the flash this helper exists to remove.
   *
   * So the confirmed value is written now (sidebar and every transcript
   * agree immediately) and the inventory signal's refetch becomes a
   * convergence check that finds nothing to change.
   *
   * Every field the response owns is passed explicitly, including "none":
   * the two avatar slots are mutually exclusive upstream, so a partial patch
   * would leave the slot that was just cleared on screen.
   */
  const applyConfirmedIdentity = (cfg: AvatarConfigResponse) => {
    if (!selectedAgentId) return;
    applyAgentIdentity(selectedAgentId, {
      name: cfg.name,
      avatar: cfg.avatar ?? undefined,
      builtin_avatar: cfg.builtin_avatar ?? undefined,
    });
  };

  // ── Name handler ──────────────────────────────────────────────────
  //
  // Committed on blur / Enter: the Runtime persists it into the instance's
  // own `agent_config.json` and the node republishes its inventory, which is
  // what refreshes the sidebar. `nameDraft === null` means "show the server
  // value".
  const commitAgentName = async () => {
    if (!selectedAgentId || !selectedAgent || nameDraft === null) return;
    const next = nameDraft.trim();
    setNameDraft(null);
    const current = selectedAgent.name;
    if (next === current) return;
    try {
      const cfg = await updateAvatarConfig(selectedAgentId, { name: next });
      applyConfirmedIdentity(cfg);
    } catch (err) {
      log.warn("[AgentSetup] Rename agent failed:", err);
    }
  };

  const handleSelectCustom = async (relativePath: string) => {
    if (!selectedAgentId) return;
    setAvatarBusy(true);
    try {
      // Committed: this write outranks any avatar read still in flight
      // (`avatarSeqRef`), including one answered while the PUT is pending.
      avatarSeqRef.current += 1;
      const cfg = await updateAvatarConfig(selectedAgentId, { avatar: relativePath, builtin_avatar: "" });
      setAvatarConfig(cfg);
      applyConfirmedIdentity(cfg);
    } catch (err) {
      log.warn("[AgentSetup] Select custom avatar failed:", err);
    } finally {
      setAvatarBusy(false);
      setAvatarPopupOpen(false);
    }
  };

  const handleSelectBuiltin = async (iconId: string) => {
    if (!selectedAgentId) return;
    setAvatarBusy(true);
    try {
      // Committed: this write outranks any avatar read still in flight
      // (`avatarSeqRef`), including one answered while the PUT is pending.
      avatarSeqRef.current += 1;
      const cfg = await updateAvatarConfig(selectedAgentId, { avatar: "", builtin_avatar: iconId });
      setAvatarConfig(cfg);
      applyConfirmedIdentity(cfg);
    } catch (err) {
      log.warn("[AgentSetup] Select builtin avatar failed:", err);
    } finally {
      setAvatarBusy(false);
      setAvatarPopupOpen(false);
    }
  };

  // ── Avatar upload (does NOT auto-select) ──────────────────────────

  const handleUploadClick = async () => {
    if (!selectedAgentId) return;
    const selected = await openDialog({
      multiple: false,
      filters: [{ name: "Images", extensions: IMAGE_EXTENSIONS }],
    });
    if (!selected || typeof selected !== "string") return;

    const ext = selected.split(".").pop()?.toLowerCase() ?? "png";
    if (!IMAGE_EXTENSIONS.includes(ext)) return;

    setAvatarBusy(true);
    try {
      // Name the new file from the server's list, not the local copy: a
      // stale list can name a file that already exists, and the upload
      // would then overwrite the user's avatar in place — same path, so the
      // picker keeps painting the old bytes and the pick looks ignored.
      avatarSeqRef.current += 1;
      const { assets } = await fetchAvatarAssets(selectedAgentId);
      setAvatarAssets(assets);
      const relative = `assets/${nextAvatarName(assets, ext)}`;
      await invoke("upload_agent_file", {
        agentId: selectedAgentId,
        relativePath: relative,
        filePath: selected,
      });
      // Refresh assets list — user manually selects afterwards
      const resp = await fetchAvatarAssets(selectedAgentId);
      setAvatarAssets(resp.assets);
    } catch (err) {
      log.warn("[AgentSetup] Avatar upload failed:", err);
    } finally {
      setAvatarBusy(false);
    }
  };

  // ── Avatar delete ──────────────────────────────────────────────────

  const handleDeleteAvatar = async (relativePath: string) => {
    if (!selectedAgentId) return;
    setAvatarBusy(true);
    try {
      // The reference the delete route is about to clear outranks the
      // panel's still-in-flight mount read (`avatarSeqRef`).
      avatarSeqRef.current += 1;
      await deleteAvatarFile(selectedAgentId, relativePath);
      // Refresh both — backend clears avatar field if deleted file was current
      const [assetsResp, cfg] = await Promise.all([
        fetchAvatarAssets(selectedAgentId),
        fetchAvatarConfig(selectedAgentId),
      ]);
      setAvatarAssets(assetsResp.assets);
      setAvatarConfig(cfg);
      // The delete route clears the reference server-side, so the re-read
      // config is the confirmation for the list view too.
      applyConfirmedIdentity(cfg);
    } catch (err) {
      log.warn("[AgentSetup] Delete avatar failed:", err);
    } finally {
      setAvatarBusy(false);
      setAvatarPopupOpen(false);
    }
  };

  if (!selectedAgentId || !selectedAgent || !profile) {
    return (
      <div className="flex flex-1 items-center justify-center bg-right-panel p-6">
        <span className="text-xs text-text-tertiary ">{t("agentSetup.noAgentSelected")}</span>
      </div>
    );
  }

  // The agent's name lives on the server (the instance's
  // `agent_config.json`, mirrored into the Gateway's list view), so it is
  // read from the agent meta — never from a local profile override.
  const agentName = selectedAgent.name || selectedAgentId;

  // Derived once so the slider thumb and the numeric badge can never
  // disagree (bug: previously the slider used `?? 0.9` while the badge
  // used strict `!== undefined`, so a freshly loaded agent whose runtime
  // config omitted `compression_ratio_threshold` showed thumb-at-90%
  // with a "—" badge until the user dragged — see ADR-061 §16).
  const ratioPct = Math.round((profile.compressionRatioThreshold ?? 0.9) * 100);

  // ADR-099: Chat Router model dropdown option list. `""` is the "auto"
  // entry (fall back to the agent's compact-model chain). A persisted
  // model that is not (yet) in the vault-derived list is added as a
  // synthetic option so the current selection never renders blank.
  const routerModelDropdownOptions = useMemo(() => {
    const opts: { value: string; label: string }[] = [
      { value: "", label: t("agentSetup.chatRouterModelAuto") },
    ];
    const seen = new Set<string>();
    for (const o of routerModelOptions) {
      const providerName = routerProviderNames.get(o.providerId) ?? o.providerId;
      opts.push({
        value: o.key,
        label: `${providerName} · ${o.modelId}`,
      });
      seen.add(o.key);
    }
    // Show a configured-but-unlisted model (stale vault entry, or the
    // list is still loading) so the select reflects the real value.
    const cur = profile.chatRouterModel;
    if (cur) {
      const curKey = `${profile.chatRouterProvider ?? ""}::${cur}`;
      if (!seen.has(curKey)) {
        opts.unshift({ value: curKey, label: cur });
      }
    }
    return opts;
  }, [routerModelOptions, routerProviderNames, profile.chatRouterModel, profile.chatRouterProvider, t]);

  // ADR-099: selected model value — prefer an exact provider+model match,
  // else fall back to a model-id-only match (provider-agnostic entries).
  const routerModelValue = useMemo(() => {
    const m = profile.chatRouterModel;
    if (!m) return "";
    const p = profile.chatRouterProvider;
    const exact = routerModelOptions.find(
      (o) => o.modelId === m && (!p || o.providerId === p),
    );
    if (exact) return exact.key;
    return p ? `${p}::${m}` : m;
  }, [routerModelOptions, profile.chatRouterModel, profile.chatRouterProvider]);

  const handleRouterModelChange = (value: string) => {
    if (value === "") {
      // Auto: clear both model and provider → compact-model chain.
      saveField("chatRouterModel", "");
      saveField("chatRouterProvider", "");
      return;
    }
    const opt = routerModelOptions.find((o) => o.key === value);
    if (opt) {
      saveField("chatRouterModel", opt.modelId);
      saveField("chatRouterProvider", opt.providerId);
    }
  };

  // ── ADR-110: per-agent NEW-session defaults ────────────────────────
  //
  // The option lists are the composer's own, not a parallel inventory:
  // `availableModels` is exactly what the chat input's `ModelMenu`
  // renders (provider + model pair, same vault/provider source), and the
  // effort levels come from `reasoningLevelsFor` over that model's
  // declared support set — the same helper the composer's effort menu
  // uses. A user therefore sees the same choices in both places, with the
  // only difference being the scope (per-agent default vs per-session).
  const availableModels = useChatStore((s) => s.availableModels);

  /** `provider::model` → the pair, and the value the dropdown writes. */
  const defaultModelValue = useMemo(() => {
    const m = profile.defaultModel;
    if (!m) return "";
    const p = profile.defaultProvider;
    const exact = availableModels.find(
      (x) => x.name === m && (!p || x.provider === p),
    );
    // A configured-but-unlisted model (stale entry, list still loading)
    // still has to render as the current selection, not as blank.
    return exact ? `${exact.provider}::${exact.name}` : `${p ?? ""}::${m}`;
  }, [availableModels, profile.defaultModel, profile.defaultProvider]);

  const defaultModelDropdownOptions = useMemo(() => {
    const opts: { value: string; label: string }[] = [
      { value: "", label: t("agentSetup.defaultModelInherit") },
    ];
    const seen = new Set<string>();
    for (const m of availableModels) {
      const key = `${m.provider}::${m.name}`;
      if (seen.has(key)) continue;
      seen.add(key);
      const providerName = routerProviderNames.get(m.provider) ?? m.provider;
      opts.push({ value: key, label: `${providerName} · ${m.name}` });
    }
    // Keep a persisted pick visible even when the inventory does not list
    // it (provider removed from the vault, list still loading).
    if (defaultModelValue && !seen.has(defaultModelValue)) {
      opts.unshift({ value: defaultModelValue, label: profile.defaultModel ?? "" });
    }
    return opts;
  }, [
    availableModels,
    routerProviderNames,
    profile.defaultModel,
    defaultModelValue,
    t,
  ]);

  const handleDefaultModelChange = (value: string) => {
    if (value === "") {
      // "No per-agent default": clear both halves — a provider without a
      // model is not a state the runtime honours (ADR-110 §resolution).
      saveField("defaultModel", "");
      saveField("defaultProvider", "");
      return;
    }
    const m = availableModels.find(
      (x) => `${x.provider}::${x.name}` === value,
    );
    if (m) {
      saveField("defaultModel", m.name);
      saveField("defaultProvider", m.provider);
      return;
    }
    // Unlisted persisted pair — keep model + provider as they are on the
    // key so a re-selection cannot half-apply.
    const [provider, ...rest] = value.split("::");
    saveField("defaultModel", rest.join("::"));
    saveField("defaultProvider", provider);
  };

  /** Depth levels the per-agent default model declares.
   *
   *  `undefined` = the model is unknown (custom / not in the catalog, or no
   *  default model pinned at all) → `reasoningLevelsFor` then returns the
   *  generic set, exactly like the composer does for a model it cannot
   *  classify. When no default is pinned we genuinely cannot know which model
   *  a new session will inherit (it is whatever the last active session used,
   *  a runtime-side fact this panel does not receive), so offering the generic
   *  set is the honest answer. Note the generic set is what the composer also
   *  offers for an unclassifiable model, so the two surfaces stay aligned —
   *  no clamping happens downstream, and an unsupported level is the
   *  provider's to reject, exactly as it already is for a per-session pick. */
  const defaultReasoningLevels = useMemo(() => {
    const m = profile.defaultModel;
    const p = profile.defaultProvider;
    if (!m) return undefined;
    return availableModels.find(
      (x) => x.name === m && (!p || x.provider === p),
    )?.reasoning_efforts;
  }, [availableModels, profile.defaultModel, profile.defaultProvider]);

  const defaultEffortDropdownOptions = useMemo(() => {
    // No explicit `auto` entry. An earlier revision offered one beside
    // 「自动（跟随模型默认）」, which put the same word in one list twice and left
    // the user to work out that "" and "auto" are different facts ("" = no
    // opinion, so the model's own `default_reasoning_effort` decides; "auto" =
    // an explicit value that suppresses it and sends no reasoning parameter).
    // Two options cannot share one name, and the one worth keeping is the
    // honest one: this is a SEED for new sessions, and "no opinion" is what
    // the runtime already does when the field is absent. The per-session
    // composer still offers 自动, where forcing it is a per-plan choice.
    const opts: { value: string; label: string }[] = [
      { value: "", label: t("agentSetup.defaultReasoningInherit") },
      { value: "off", label: t("chatPanel.reasoningOff") },
    ];
    for (const level of reasoningLevelsFor(defaultReasoningLevels)) {
      opts.push({
        value: level,
        label: t(
          `chatPanel.reasoning${level[0].toUpperCase()}${level.slice(1)}`,
        ),
      });
    }
    // A persisted level the current model does not declare (user changed the
    // model after picking) stays selectable so the select never renders a
    // value that is not in its option list.
    //
    // `auto` falls in this bucket now that it is no longer offered: configs
    // written before the option was removed still carry it, and the runtime
    // still honours it (persisted `auto` wins at the first level of
    // `resolve_effective_reasoning_effort` → `ReasoningEffort::Auto`). It
    // keeps a localized label rather than surfacing the raw wire token; one
    // pick of 「自动（跟随模型默认）」 moves the config onto the state the panel
    // actually offers, and the extra row disappears for good.
    const cur = profile.defaultReasoningEffort;
    if (cur && !opts.some((o) => o.value === cur)) {
      opts.push({
        value: cur,
        label: cur === "auto" ? t("chatPanel.reasoningAuto") : cur,
      });
    }
    return opts;
  }, [defaultReasoningLevels, profile.defaultReasoningEffort, t]);

  return (
    <OverlayScrollbar dataTabScroll className="flex-1 bg-right-panel p-3">
      {/* ADR-087: view-only caller — say so up front instead of letting
          each write fail one toast at a time. `can_manage === false` is
          server-computed; `undefined` (Local mode / pre-087 Gateway)
          means manageable. */}
      {selectedAgent?.can_manage === false && (
        <div
          role="note"
          className="mb-2 rounded-md border border-[var(--color-warning)]/40 bg-[var(--color-warning)]/10 px-3 py-2 text-11 text-text-secondary"
        >
          {t("apiError.readOnlyBanner")}
        </div>
      )}
      {/* ── Card 1: Agent Info ────────────────────────────────
          Avatar picker + display name. Level-1 collapsible card
          matching the Status-tab Session/Agent Status and
          Setup-panel Builtin/Web Search/MCP cards grammar (same
          body chrome via `bg-panel-inset` + border-t hairline).
          Default open so the previous always-visible behavior
          is preserved. */}
      <ListBox dividers={false}>
        <ExpandableRow
          open={openCards.agentInfo}
          onToggle={() => toggleCard("agentInfo")}
          title={t("agentSetup.sectionAgentInfo")}
          ariaLabel={t("agentSetup.sectionAgentInfo")}
          bodyClassName="rounded-b-md border-t border-border-divider bg-panel-inset px-3 py-3"
        >
          <div className="space-y-3">
    {/* Avatar preview — click to open picker popup */}
          <div className="flex items-center gap-3">
            <div className="relative" ref={avatarAnchorRef}>
              <button
                onClick={() => {
                  if (!avatarPopupOpen) computeAvatarPopupPos();
                  setAvatarPopupOpen((v) => !v);
                }}
                className="fixed-radius relative block rounded-full ring-1 ring-border-strong/60 transition hover:ring-border-strong"
              >
                <AgentAvatar
                  agentId={selectedAgentId}
                  avatarUrl={effectiveAvatar.avatarUrl}
                  builtinAvatarId={effectiveAvatar.builtinAvatarId}
                  version={selectedAgent.version}
                  size={64}
                />
                {/* Pencil badge */}
                <span className="absolute -bottom-0.5 -right-0.5 flex h-5 w-5 items-center justify-center rounded-full bg-btn-solid text-white shadow-sm">
                  <svg viewBox="0 0 16 16" className="h-3 w-3 fill-current" xmlns="http://www.w3.org/2000/svg">
                    <path d="M11.013 1.427a1.75 1.75 0 0 1 2.474 0l1.086 1.086a1.75 1.75 0 0 1 0 2.474l-8.61 8.61c-.21.21-.47.364-.756.445l-3.251.93a.75.75 0 0 1-.927-.928l.929-3.25c.081-.286.235-.547.445-.758l8.61-8.61Zm.176 4.823L11.5 7l-3-3-.31.31a.75.75 0 0 0-.177.764l.93 3.251a.75.75 0 0 1-.927.928l-3.251-.93Z" />
                  </svg>
                </span>
              </button>

              {/* Avatar picker popup — rendered via createPortal to
                  document.body so the ListBox card's overflow-hidden
                  does not clip it (same pattern as Tooltip/ContextMenu).
                  `position: fixed` anchors to the avatar button's
                  measured viewport coords (avatarPopupPos). */}
              {avatarPopupOpen &&
                createPortal(
                  <>
                    {/* Click-outside overlay */}
                    <div
                      className="fixed inset-0 z-40"
                      onClick={() => setAvatarPopupOpen(false)}
                    />
                    <div
                      className="fixed z-50 w-72 rounded-lg border border-border-outer bg-modal-surface p-3 shadow-lg max-h-[min(calc(100vh-120px),460px)] overflow-y-auto overscroll-contain"
                      style={{ top: avatarPopupPos?.top ?? 0, left: avatarPopupPos?.left ?? 0 }}
                    >
                    {/* Tabs */}
                    <div className="mb-3 flex gap-1 border-b border-border-divider">
                      <button
                        onClick={() => setAvatarTab("custom")}
                        className={`px-3 py-1 text-xs font-medium transition-colors ${avatarTab === "custom"
                          ? "border-b-2 border-text text-text "
                          : "text-text-tertiary hover:text-text-tertiary "
                          }`}
                      >
                        Custom
                      </button>
                      <button
                        onClick={() => setAvatarTab("builtin")}
                        className={`px-3 py-1 text-xs font-medium transition-colors ${avatarTab === "builtin"
                          ? "border-b-2 border-text text-text "
                          : "text-text-tertiary hover:text-text-tertiary "
                          }`}
                      >
                        Builtin
                      </button>
                    </div>

                    {/* Custom tab */}
                    {avatarTab === "custom" && (
                      <div className="grid grid-cols-4 gap-2">
                        <button
                          onClick={handleUploadClick}
                          disabled={avatarBusy}
                          className="flex aspect-square items-center justify-center rounded-full border border-dashed border-border-strong text-text-tertiary transition-colors hover:border-border-strong hover:text-text-tertiary disabled:opacity-50 "
                        >
                          <span className="text-lg">+</span>
                        </button>
                        {avatarAssets.map((asset) => {
                          const isSelected = avatarConfig?.avatar === asset.relative_path;
                          return (
                            <div
                              key={asset.relative_path}
                              className={`group relative aspect-square overflow-hidden rounded-full border-2 transition-colors ${isSelected
                                ? "border-text"
                                : "border-transparent hover:border-border-strong"
                                }`}
                            >
                              <AuthedImage
                                src={resolveAgentAvatarFileUrl(selectedAgentId, asset.relative_path)}
                                alt={asset.relative_path}
                                className="h-full w-full cursor-pointer object-cover"
                                onClick={() => handleSelectCustom(asset.relative_path)}
                              />
                              <button
                                onClick={(e) => {
                                  e.stopPropagation();
                                  handleDeleteAvatar(asset.relative_path);
                                }}
                                disabled={avatarBusy}
                                className="absolute right-0.5 top-0.5 flex h-4 w-4 items-center justify-center rounded bg-danger-solid/80 text-[8px] text-white opacity-0 transition-opacity group-hover:opacity-100"
                              >
                                ×
                              </button>
                            </div>
                          );
                        })}
                      </div>
                    )}

                    {/* Builtin tab */}
                    {avatarTab === "builtin" && (
                      <div className="grid grid-cols-4 gap-2">
                        {BUILTIN_ICON_IDS.map((iconId) => {
                          const isSelected = avatarConfig?.builtin_avatar === iconId;
                          return (
                            <button
                              key={iconId}
                              onClick={() => handleSelectBuiltin(iconId)}
                              disabled={avatarBusy}
                              className={`flex items-center justify-center rounded-md p-1 transition-colors ${isSelected
                                ? "bg-surface-strong"
                                : "hover:bg-[var(--color-accent)]/10 dark:hover:bg-[var(--color-accent)]/15"
                                }`}
                            >
                              <img
                                src={BUILTIN_ICONS[iconId] ?? ""}
                                alt={iconId}
                                draggable={false}
                                className="h-12 w-12 rounded-full object-cover"
                              />
                            </button>
                          );
                        })}
                      </div>
                    )}
                  </div>
                  </>,
                  document.body,
                )}
            </div>
            <div className="min-w-0 flex-1">
              <p className="truncate text-sm font-medium text-text ">
                {agentName}
              </p>
              {selectedAgent.role && (
                <p className="mt-1.5 truncate text-10 text-text-tertiary ">
                  {selectedAgent.role}
                </p>
              )}
              <p className="truncate text-10 text-text-tertiary ">
                {selectedAgentId}
              </p>
            </div>
          </div>

    {/* Agent Name */}
          <div className="space-y-1">
            <label className="block text-10 font-medium text-text-tertiary ">
              {t("agentSetup.agentName")}
            </label>
            <StyledInput
              type="text"
              value={nameDraft ?? selectedAgent.name ?? ""}
              onChange={(e) => setNameDraft(e.target.value)}
              onBlur={() => void commitAgentName()}
              onKeyDown={(e) => {
                if (e.key === "Enter") void commitAgentName();
              }}
              placeholder={selectedAgent.name ?? "Agent name"}
              className="rounded-md bg-panel-block"
            />
          </div>
          </div>
        </ExpandableRow>
      </ListBox>

      {/* Divider — full panel-width hairline separating the
          Agent Info card (above) from the Permissions card (below). */}
      <div className="-mx-3 my-2 border-t border-border-divider" />

      {/* ── Card 2: Permissions ────────────────────────────────
          The right-click "Permissions" dialog, hosted inline: same
          component (`inline` only swaps the modal chrome for this card's
          ExpandableRow), so the two surfaces cannot drift. Owner / guests /
          visibility / 自启动 all come from the one Gateway row. */}
      <ListBox dividers={false}>
        <ExpandableRow
          open={openCards.permissions}
          onToggle={() => toggleCard("permissions")}
          title={t("agentSetup.sectionPermissions")}
          ariaLabel={t("agentSetup.sectionPermissions")}
          bodyClassName="rounded-b-md border-t border-border-divider bg-panel-inset px-3 py-3"
        >
          {/* `open` + a no-op `onClose`: the card cannot be dismissed, and the
              form only calls it from the (absent) Cancel / post-save path. */}
          <PermissionDialog
            inline
            open
            target={{
              kind: "agent",
              id: selectedAgentId,
              name: selectedAgent.name,
            }}
            onClose={() => {}}
          />
        </ExpandableRow>
      </ListBox>

      <div className="-mx-3 my-2 border-t border-border-divider" />

      {/* ── Card 3: Session Parameters ─────────────────────────
          Iteration / session-count / approval /
          shell-approval / compression-ratio knobs. Same
          level-1 collapsible grammar as Card 1. */}
      <ListBox dividers={false}>
        <ExpandableRow
          open={openCards.sessionParams}
          onToggle={() => toggleCard("sessionParams")}
          title={t("agentSetup.sectionSessionParams")}
          ariaLabel={t("agentSetup.sectionSessionParams")}
          bodyClassName="rounded-b-md border-t border-border-divider bg-panel-inset px-3 py-3"
        >
          <div className="space-y-3">
    {/* Session Language (per-agent LLM language override).
        Empty value = "follow global UserProfile.language" (the
        existing default behaviour). The empty option triggers a
        `null` PUT body thanks to the `value ?? null` shim in
        `putField`, which the runtime maps to `FieldPatch::Clear`. */}
          <div className="space-y-1">
            <label className="block text-10 font-medium text-text-tertiary ">
              {t("agentSetup.sessionLanguage")}
            </label>
            <Dropdown
              value={profile.sessionLanguage ?? ""}
              onChange={(v) => saveField("sessionLanguage", v === "" ? undefined : v)}
              options={[
                { value: "", label: t("agentSetup.sessionLanguageFollow") },
                { value: "zh-CN", label: t("language.zhCN") },
                { value: "zh-TW", label: t("language.zhTW") },
                { value: "en", label: t("language.en") },
                { value: "ja", label: t("language.ja") },
                { value: "ko", label: t("language.ko") },
              ]}
            />
            <p className="text-9 text-text-tertiary ">
              {t("agentSetup.sessionLanguageDesc")}
            </p>
          </div>

    {/* Max Iterations */}
          <div className="space-y-1">
            <label className="block text-10 font-medium text-text-tertiary ">
              {t("agentSetup.maxIterations")}
            </label>
            <StyledInput
              type="number"
              min={0}
              max={500}
              value={profile.maxIterations && profile.maxIterations > 0 ? profile.maxIterations : ""}
              onChange={(e) => {
                const v = e.target.value;
                saveField(
                  "maxIterations",
                  v === "" ? undefined : Math.max(0, parseInt(v, 10) || 0),
                );
              }}
              placeholder={t("agentSetup.defaultIterations")}
              className="rounded-md"
            />
          </div>

    {/* Max Sessions (ADR-024) */}
          <div className="space-y-1">
            <label className="block text-10 font-medium text-text-tertiary ">
              {t("agentSetup.maxSessions")}
            </label>
            <StyledInput
              type="number"
              min={0}
              max={10000}
              value={profile.maxSessions && profile.maxSessions > 0 ? profile.maxSessions : ""}
              onChange={(e) => {
                const v = e.target.value;
                saveField(
                  "maxSessions",
                  v === "" ? undefined : Math.max(0, parseInt(v, 10) || 0),
                );
              }}
              placeholder="2000 (default)"
              className="rounded-md"
            />
            <p className="text-9 text-text-tertiary ">
              {t("agentSetup.maxSessionsDesc")}
            </p>
          </div>

    {/* Approval Timeout */}
          <div className="space-y-1">
            <label className="block text-10 font-medium text-text-tertiary ">
              {t("agentSetup.approvalTimeout")}
            </label>
            <StyledInput
              type="number"
              min={0}
              max={3600}
              step={30}
              value={profile.approvalTimeoutSecs && profile.approvalTimeoutSecs > 0 ? profile.approvalTimeoutSecs : ""}
              onChange={(e) => {
                const v = e.target.value;
                saveField(
                  "approvalTimeoutSecs",
                  v === "" ? undefined : Math.max(0, parseInt(v, 10) || 0),
                );
              }}
              placeholder="300 (5 min)"
              className="rounded-md"
            />
            <p className="text-9 text-text-tertiary ">
              {t("agentSetup.approvalTimeoutDesc")}
            </p>
          </div>


    {/* Shell Command Approval Threshold */}
          <div className="space-y-1">
            <label className="block text-10 font-medium text-text-tertiary ">
              {t("agentSetup.shellCommandApproval")}
            </label>
            <Dropdown
              value={
                // Legacy "never" (pre-rename) is normalized to "auto_approve" so
                // profiles saved before the rename still show the right option.
                profile.shellApprovalThreshold === "never"
                  ? "auto_approve"
                  : (profile.shellApprovalThreshold ?? "high")
              }
              onChange={(v) => saveField("shellApprovalThreshold", v)}
              options={[
                { value: "medium", label: t("agentSetup.approvalMedium") },
                { value: "low", label: t("agentSetup.approvalLow") },
                { value: "high", label: t("agentSetup.approvalHigh") },
                { value: "auto_approve", label: t("agentSetup.approvalAutoApprove") },
              ]}
            />
            <p className="text-9 text-text-tertiary ">
              {t("agentSetup.approvalDesc")}
            </p>
            <button
              onClick={async () => {
                if (!selectedAgentId) return;
                const url = `${getGatewayUrl()}/api/agents/${selectedAgentId}/shell-risk-rules`;
                try {
                  const resp = await fetch(url);
                  if (!resp.ok) {
                    log.error("[AgentSetupTab] Failed to fetch shell risk rules:", resp.status);
                    return;
                  }
                  const data = (await resp.json()) as { content: string; has_user_override: boolean };
                  useFileEditorStore.getState().openFileWithContent(
                    selectedAgentId,
                    "__agent_home__",
                    "config/shell_risk_rules.toml",
                    data.content,
                    "ini", // TOML is mapped to "ini" language in the editor
                  );
                } catch (e) {
                  log.error("[AgentSetupTab] Error opening shell risk rules:", e);
                }
              }}
              className="mt-1 text-9 text-text-tertiary hover:text-text-tertiary underline underline-offset-2 transition-colors"
            >
              {t("agentSetup.editRiskRules")}
            </button>
          </div>

    {/* Compression Ratio Threshold (ADR-061) */}
          <div className="space-y-1">
            <label className="block text-10 font-medium text-text-tertiary ">
              {t("agentSetup.compressionRatioThreshold")}
            </label>
            <div className="flex items-center gap-3">
              <input
                type="range"
                min={50}
                max={95}
                step={5}
                value={ratioPct}
                onChange={(e) => {
                  saveField(
                    "compressionRatioThreshold",
                    parseFloat(e.target.value) / 100,
                  );
                }}
                className="flex-1 h-1.5 rounded-full appearance-none cursor-pointer
                  bg-surface-hover
                  accent-text-disabled"
              />
              <span className="w-10 text-right text-xs text-text-secondary  tabular-nums">
                {ratioPct}%
              </span>
            </div>
            <p className="text-9 text-text-tertiary ">
              {t("agentSetup.compressionRatioThresholdDesc")}
            </p>
          </div>

    {/* ADR-094 note: the `skillsAutoLoad` Switch + label block was
        removed from the Session Parameters card. Skill mode now
        toggles via the `load_skill` Switch in the Builtin Tools
        card below — see ADR-094 §4. */}
          </div>
        </ExpandableRow>
      </ListBox>

      {/* Divider — full panel-width hairline separating the
          Session Parameters card (above) from the Model
          Parameters card (below). */}
      <div className="-mx-3 my-2 border-t border-border-divider" />

      {/* ── Card 3: Model Parameters ───────────────────────────
          default_model / default_reasoning_effort (ADR-110) plus
          max_output_tokens / context_window / temperature.
          Same level-1 collapsible grammar as Cards 1 and 2. */}
      <ListBox dividers={false}>
        <ExpandableRow
          open={openCards.modelParams}
          onToggle={() => toggleCard("modelParams")}
          title={t("agentSetup.sectionModelParams")}
          ariaLabel={t("agentSetup.sectionModelParams")}
          bodyClassName="rounded-b-md border-t border-border-divider bg-panel-inset px-3 py-3"
        >
          <div className="space-y-3">
            {/* Default model for NEW sessions (ADR-110) — the same option
                list as the composer's model menu, scoped to the agent
                instead of to one session. */}
            <div className="space-y-1">
              <label className="block text-10 font-medium text-text-tertiary ">
                {t("agentSetup.defaultModel")}
              </label>
              <Dropdown
                value={defaultModelValue}
                onChange={handleDefaultModelChange}
                options={defaultModelDropdownOptions}
              />
              <p className="text-9 text-text-tertiary ">
                {t("agentSetup.defaultModelDesc")}
              </p>
            </div>

            {/* Default reasoning effort for NEW sessions (ADR-110) */}
            <div className="space-y-1">
              <label className="block text-10 font-medium text-text-tertiary ">
                {t("agentSetup.defaultReasoningEffort")}
              </label>
              <Dropdown
                value={profile.defaultReasoningEffort ?? ""}
                onChange={(value) =>
                  saveField(
                    "defaultReasoningEffort",
                    value === "" ? undefined : value,
                  )
                }
                options={defaultEffortDropdownOptions}
              />
              <p className="text-9 text-text-tertiary ">
                {t("agentSetup.defaultReasoningEffortDesc")}
              </p>
            </div>

            {/* Max Output Tokens */}
          <div className="space-y-1">
            <label className="block text-10 font-medium text-text-tertiary ">
              {t("agentSetup.maxOutputTokens")}
            </label>
            <StyledInput
              type="number"
              min={0}
              max={131072}
              step={1024}
              value={profile.maxTokens && profile.maxTokens > 0 ? profile.maxTokens : ""}
              onChange={(e) => {
                const v = e.target.value;
                // Empty input → omit the field on the wire (don't clobber
                // the on-disk value). 0 / non-numeric collapses to 0 by
                // input convention, which is also omitted by the
                // `> 0` gate in the old handleApply and matches
                // the pre-write-through behavior.
                saveField(
                  "maxTokens",
                  v === "" ? undefined : Math.max(0, parseInt(v, 10) || 0),
                );
              }}
              placeholder={`${profile.globalMaxTokens ?? 16384} ${t("agentSetup.defaultModelLimit")}`}
              className="rounded-md"
            />
            <p className="text-9 text-text-tertiary ">
              {t("agentSetup.leaveEmptyDefault")}
            </p>
          </div>

    {/* Context Window */}
          <div className="space-y-1">
            <label className="block text-10 font-medium text-text-tertiary ">
              {t("agentSetup.contextWindow")}
            </label>
            <div className="flex items-center gap-3">
              <StyledInput
                type="number"
                min={0}
                max={1000000}
                step={1000}
                value={profile.contextWindow ?? ""}
                placeholder={t("agentSetup.contextWindowPlaceholder")}
                onChange={(e) => {
                  const raw = e.target.value;
                  if (raw === "" || raw === "0") {
                    // 0 = no limit (use model's full window)
                    saveField("contextWindow", 0);
                  } else {
                    const n = parseInt(raw, 10);
                    if (!isNaN(n) && n >= 0) {
                      saveField("contextWindow", n);
                    }
                  }
                }}
                className="w-32 rounded-md"
              />
              <span className="text-10 text-text-tertiary ">
                {t("agentSetup.tokens")}
              </span>
            </div>
            <p className="text-9 text-text-tertiary ">
              {t("agentSetup.contextWindowDesc")}
            </p>
          </div>

    {/* Temperature slider */}
          <div className="space-y-1">
            <label className="block text-10 font-medium text-text-tertiary ">
              {t("agentSetup.temperature")}
            </label>
            <div className="flex items-center gap-3">
              <input
                type="range"
                min={0}
                max={2}
                step={0.05}
                value={profile.temperature ?? 0.3}
                onChange={(e) => {
                  saveField("temperature", parseFloat(e.target.value));
                }}
                className="flex-1 h-1.5 rounded-full appearance-none cursor-pointer
                  bg-surface-hover
                  accent-text-disabled"
              />
              <span className="w-10 text-right text-xs text-text-secondary  tabular-nums">
                {profile.temperature !== undefined ? profile.temperature.toFixed(2) : "—"}
              </span>
            </div>
            <p className="text-9 text-text-tertiary ">
              {t("agentSetup.temperatureDesc")}
            </p>
          </div>
          </div>
        </ExpandableRow>
      </ListBox>
<div className="-mx-3 my-2 border-t border-border-divider" />

      {/* ── Card 4: Chat Session Router (ADR-099) ───────────────
          Model override for the router LLM turn. The router does NOT
          follow the session's chat-model selection — by design it uses
          the agent's compact-model chain. This card lets the user pin
          an explicit (provider, model) for it, the call timeout, and the
          chat-history context budget (tokens — how much of the
          conversation the router reads before deciding).

          The router is always on (ADR-099 D1: `chat_router.enabled`
          defaults to enabled and the kill switch is not exposed as a
          product control) — so there is no switch here. The same
          `chat_router.history_max_tokens` value is edited from the
          Chat surface's usage popover; both write the one field. */}
      <ListBox dividers={false}>
        <ExpandableRow
          open={openCards.chatRouter}
          onToggle={() => toggleCard("chatRouter")}
          title={t("agentSetup.sectionChatRouter")}
          ariaLabel={t("agentSetup.sectionChatRouter")}
          bodyClassName="rounded-b-md border-t border-border-divider bg-panel-inset px-3 py-3"
        >
          <div className="space-y-3">
    {/* Router model (auto = compact-model chain) */}
            <div className="space-y-1">
              <label className="block text-10 font-medium text-text-tertiary ">
                {t("agentSetup.chatRouterModel")}
              </label>
              <Dropdown
                value={routerModelValue}
                onChange={handleRouterModelChange}
                options={routerModelDropdownOptions}
              />
              <p className="text-9 text-text-tertiary ">
                {t("agentSetup.chatRouterModelDesc")}
              </p>
            </div>

    {/* Router call timeout */}
            <div className="space-y-1">
              <label className="block text-10 font-medium text-text-tertiary ">
                {t("agentSetup.chatRouterTimeoutMs")}
              </label>
              <StyledInput
                type="number"
                min={1000}
                max={300000}
                step={500}
                value={profile.chatRouterTimeoutMs && profile.chatRouterTimeoutMs > 0 ? profile.chatRouterTimeoutMs : ""}
                onChange={(e) => {
                  const v = e.target.value;
                  saveField(
                    "chatRouterTimeoutMs",
                    v === "" ? undefined : Math.min(300000, Math.max(1000, parseInt(v, 10) || 0)),
                  );
                }}
                placeholder="60000 (default)"
                className="rounded-md"
              />
              <p className="text-9 text-text-tertiary ">
                {t("agentSetup.chatRouterTimeoutMsDesc")}
              </p>
            </div>

    {/* Chat history context budget — how much conversation the router reads */}
            <div className="space-y-1">
              <label className="block text-10 font-medium text-text-tertiary ">
                {t("agentSetup.chatRouterHistoryMaxTokens")}
              </label>
              <div className="flex items-center gap-3">
                <StyledInput
                  type="number"
                  min={1000}
                  max={64000}
                  step={1000}
                  value={routerHistoryDraft ?? (profile.chatRouterHistoryMaxTokens ?? "")}
                  onFocus={() =>
                    setRouterHistoryDraft(
                      String(profile.chatRouterHistoryMaxTokens ?? ""),
                    )
                  }
                  onChange={(e) => setRouterHistoryDraft(e.target.value)}
                  onBlur={() => {
                    const raw = routerHistoryDraft;
                    setRouterHistoryDraft(null);
                    if (raw === null) return;
                    const trimmed = raw.trim();
                    // Empty -> omit the field (= runtime default). Same
                    // clamp as `ChatRouterConfig::history_max_tokens`, so
                    // the value committed is the value applied.
                    const next =
                      trimmed === ""
                        ? undefined
                        : Math.min(
                            64000,
                            Math.max(1000, parseInt(trimmed, 10) || 1000),
                          );
                    if (next !== profile.chatRouterHistoryMaxTokens) {
                      saveField("chatRouterHistoryMaxTokens", next);
                    }
                  }}
                  placeholder="8000"
                  className="w-32 rounded-md"
                />
                <span className="text-10 text-text-tertiary ">
                  {t("agentSetup.tokens")}
                </span>
              </div>
              <p className="text-9 text-text-tertiary ">
                {t("agentSetup.chatRouterHistoryMaxTokensDesc")}
              </p>
            </div>
          </div>
        </ExpandableRow>
      </ListBox>
<div className="-mx-3 my-2 border-t border-border-divider" />

      {/* ── Card 5: Prompts & Skills ───────────────────────────
          Moved in from the Debug tab (ADR-063 §3.7), unchanged: the Debug
          rail entry now carries only the debug switch and the context
          snapshots, so the package prompt / skill browser lives here with
          the rest of the agent's own settings. Its card chrome comes from
          PromptsSkillsCard itself (`ListBox` + `ExpandableRow`), so it
          needs no separator/wrapper of its own — only the initial expand
          state, which the panel owns (`openCards`, position 5 → collapsed). */}
      <PromptsSkillsCard defaultOpen={openCards.promptsSkills} />

      <div className="-mx-3 my-2 border-t border-border-divider" />

      {/* ── Cards 6 + 7: Builtin Tools / MCP Servers ───────────
          Moved in from the (since removed) Tools panel (ADR-029 / ADR-069 / ADR-090 /
          ADR-104), which lost its rail entry. Both cards keep their own
          content, requests and collapse state; only the initial value is
          injected (positions 6 and 7 → collapsed). The MCP-recommendation
          group stays between them, as it was in the Tools panel: installing
          a recommendation moves a row into the switch list below it. */}
      <ToolsCards
        builtinDefaultOpen={openCards.builtinTools}
        mcpDefaultOpen={openCards.mcpServers}
      />

<div className="-mx-3 my-2 border-t border-border-divider" />

      {/* Footer: saving indicator + reset (ADR-052 follow-up) */}
      <div className="flex items-center gap-3">
        <span
          className="flex-1 text-10 tabular-nums text-text-tertiary "
          aria-live="polite"
        >
          {pendingFields.size > 0
            ? t("agentSetup.changesNotSaved", { count: pendingFields.size })
            : savingFields.size > 0
              ? t("agentSetup.savingChanges", { count: savingFields.size })
              : t("agentSetup.allChangesSaved")}
        </span>
        <button
          onClick={() => setShowResetConfirm(true)}
          className="rounded btn-solid px-3 py-1.5 text-xs font-medium"
        >
          {t("agentSetup.resetToDefaults")}
        </button>
      </div>

      <ConfirmDialog
        open={showResetConfirm}
        title={t("agentSetup.resetAgentSetup")}
        message={t("agentSetup.resetConfirm")}
        confirmLabel={t("agentSetup.reset")}
        destructive
        onConfirm={async () => {
          setShowResetConfirm(false);
          if (!selectedAgentId) return;
          // Discard pending debounced edits and invalidate their requests
          // before sending the reset, so stale values cannot be retried.
          const prefix = `${selectedAgentId}:`;
          for (const [key, timer] of debounceTimersRef.current) {
            if (key.startsWith(prefix)) {
              clearTimeout(timer);
              debounceTimersRef.current.delete(key);
            }
          }
          for (const key of pendingValuesRef.current.keys()) {
            if (key.startsWith(prefix)) pendingValuesRef.current.delete(key);
          }
          setPendingFields((prev) => new Set(
            [...prev].filter((key) => !key.startsWith(prefix)),
          ));
          for (const field of Object.keys(WIRE_FIELD) as WiredField[]) {
            const key = `${selectedAgentId}:${field}`;
            fieldVersionsRef.current.set(key, (fieldVersionsRef.current.get(key) ?? 0) + 1);
            prevValuesRef.current.delete(key);
          }
          // Finish any PUT already in flight before the reset request, so
          // an older write cannot land after the clear.
          await Promise.all(
            [...writeChainsRef.current]
              .filter(([key]) => key.startsWith(prefix))
              .map(([, write]) => write.catch(() => {})),
          );
          // Clear local state first so the UI updates immediately.
          resetProfile(selectedAgentId);
          // Push all wired fields as JSON-null → runtime maps null to
          // `FieldPatch::Clear` for each, which drops the on-disk
          // entry (`skip_serializing_if = Option::is_none`). Next
          // boot falls through to the runtime defaults:
          //   max_output_tokens → manifest / global default
          //   max_iterations    → global default
          //   max_sessions      → 1000
          //   temperature       → 0.3
          //   context_window    → 200K
          //   shell_approval_threshold → manifest default
          //   approval_timeout_secs     → 300
          try {
            setSavingFields((prev) => {
              const next = new Set(prev);
              next.add("__reset__");
              return next;
            });
            const res = await fetch(
              `${getGatewayUrl()}/api/agents/${selectedAgentId}/config`,
              {
                method: "PUT",
                headers: { "Content-Type": "application/json" },
                body: JSON.stringify({
                  max_output_tokens: null,
                  max_iterations: null,
                  max_sessions: null,
                  temperature: null,
                  context_window: null,
                  shell_approval_threshold: null,
                  approval_timeout_secs: null,
                  session_language: null,
                }),
              },
            );
            if (!res.ok) {
              log.warn("[AgentSetup] Reset PUT failed:", res.status);
            }
          } catch (err) {
            log.warn("[AgentSetup] Reset PUT error:", err);
          } finally {
            setSavingFields((prev) => {
              const next = new Set(prev);
              next.delete("__reset__");
              return next;
            });
          }
        }}
        onCancel={() => setShowResetConfirm(false)}
      />
    </OverlayScrollbar>
  );
}

