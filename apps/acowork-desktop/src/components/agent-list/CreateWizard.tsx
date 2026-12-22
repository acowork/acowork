//! ADR-104: the Create Agent wizard — six steps, one draft.
//!
//! ## What changed and why
//!
//! The wizard used to be four steps (basic / tools / skills / preview) and
//! silently dropped half of what a manifest can declare: no `[config]`
//! defaults, no `labels`, no `[[mcp_servers]]`, and `skills` were mapped 1:1
//! onto `[capabilities.*]` — a claim that is simply false (ADR-104: a skill is
//! an internal workflow, a capability is an outward contract).
//!
//! Two structural rules replace that:
//!
//! 1. **The preview is not a second implementation.** The old step 4
//!    hand-assembled TOML in TypeScript and began with a `[package]` table the
//!    manifest schema does not have. It now calls `preview_manifest(draft)`,
//!    which runs the same `ManifestDraft::build` that `create_agent` runs, so
//!    what the user reads is byte-identical to what gets written.
//! 2. **All decisions live in [lib/createWizardDraft.ts](src/lib/createWizardDraft.ts).**
//!    This component owns layout and in-flight state only; the mapping
//!    ("" ≠ 0, absent ≠ empty) and the per-step gate are pure functions with
//!    their own tests. A dialog that both decides and draws is untestable.
//!
//! ADR-135 D11: a **specialists** step (after skills) optionally embeds
//! packages under `subagents/` from (1) the Desktop agent-library `.bot`
//! files and (2) Hub-installed local package dirs (`install_path`). That
//! replaces the bare standalone Merge dialog — the host still gets the
//! full Create draft.
//!
//! ## Step contract
//!
//! | step         | declares                                   | may advance when            |
//! |--------------|--------------------------------------------|-----------------------------|
//! | basic        | identity (+ avatar) + `labels`             | id/name valid, ≤12 labels   |
//! | prompt       | `prompts/system.md`                        | always (prefilled default)  |
//! | config       | `[config]` defaults                        | every filled field in range |
//! | tools        | `[[tools]]` + `[[mcp_servers]]`            | always (all optional)        |
//! | skills       | skill ZIPs + `[capabilities.*]`            | zips parsed, actions valid  |
//! | specialists  | optional in-package subagents              | always (all optional)        |
//! | preview      | —                                          | Rust reports no error       |

import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { convertFileSrc, invoke } from "@tauri-apps/api/core";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import { cn } from "../../lib/utils";
import { DIALOG_BACKDROP_CLASS, DIALOG_SHEET_CLASS, DIALOG_TALL_MAX_CLASS } from "../../lib/dialogChrome";
import {
  Sparkles,
  Bot,
  FileText,
  SlidersHorizontal,
  Wrench,
  PackagePlus,
  GitMerge,
  Check,
  ChevronDown,
  ChevronRight,
  Loader2,
  Pencil,
  Plus,
  X as XIcon,
} from "lucide-react";
import { StyledInput, StyledTextarea } from "../common/StyledInput";
import { BUILTIN_ICONS, BUILTIN_ICON_IDS } from "../common/UserAvatar";
import { TagInput } from "../common/TagInput";
import { useEscapeClose } from "../../hooks/useEscapeClose";
import { Switch } from "../common/Switch";
import { ListBox, ListRow, Badge, ExpandableRow } from "../common/list";
import { useTranslation } from "../../i18n/useTranslation";
import { ErrorBox } from "../common/ErrorBox";
import { fetchMcpPresets, groupPresetsByCategory, type McpPreset } from "../../lib/mcpPresets";
import {
  fetchHostedMcpTools,
  isProbeableHostedMcp,
  type HostedMcpTool,
} from "../../lib/hostedMcpTools";
import {
  CAPABILITY_ACTION_RE,
  EMPTY_WIZARD_STATE,
  PLATFORM_HOSTED_MCP,
  defaultBuiltinSelection,
  nextToolWhitelist,
  stepIssues,
  toCreateAgentDraft,
  undeclaredToolDeps,
  type CapabilityInput,
  type McpPick,
  type SkillEntry,
  type SpecialistPick,
  type StepIssue,
  type WizardState,
  type WizardStepKey,
} from "../../lib/createWizardDraft";
import { MAX_LABELS, configFieldError, isValidAgentId, isValidLabel } from "../../lib/manifestRules";
import {
  listLocalAgentPackages,
  type LocalAgentRow,
} from "../../lib/agentHub";
import { useAgentStore } from "../../stores/agentStore";
import { Dropdown } from "../common/Dropdown";
import { usableNodesOf } from "../nodes/nodeAvailability";
import { listRowHover } from "../../lib/ui-styles";
import { OverlayScrollbar } from "../common/OverlayScrollbar";

/** Unified row for the specialists checklist (library `.bot` or installed dir). */
interface SpecialistRow {
  path: string;
  source: "library" | "installed";
  agentId: string;
  displayName: string;
  subtitle: string;
}

interface CreateWizardProps {
  open: boolean;
  onCreated: (agentId: string) => void;
  onClose: () => void;
  /**
   * Preferred install target when the dialog opens (e.g. a node-group
   * entry). The wizard owns the live selection — same ADR-113 rule as
   * AgentLibraryDialog: usable nodes from protocol state, dropdown only
   * when more than one is available.
   */
  initialNodeId?: string | null;
}

interface BuiltinToolInfo {
  name: string;
  description: string;
  group?: string;
  /** Platform default for a new agent (`acowork_core::tools::BuiltinToolInfo`).
   *  The wizard pre-selects exactly these — the fact lives in the Rust catalog,
   *  never in a second list here. */
  default_enabled?: boolean;
}

/** Result of `preview_manifest` (mirrors `ManifestPreview` in Rust). */
interface ManifestPreview {
  toml: string;
  errors: string[];
  warnings: string[];
}

/** One uploaded ZIP while it is being parsed / after a parse failure. */
interface SkillRow {
  uid: string;
  fileName: string;
  status: "parsing" | "ready" | "error";
  error?: string;
  entry?: SkillEntry;
}

type StepIcon = { key: WizardStepKey; icon: React.ElementType; i18nKey: string };
const STEP_ICONS: StepIcon[] = [
  { key: "basic", icon: Bot, i18nKey: "stepBasic" },
  { key: "prompt", icon: FileText, i18nKey: "stepPrompt" },
  { key: "config", icon: SlidersHorizontal, i18nKey: "stepConfig" },
  { key: "tools", icon: Wrench, i18nKey: "stepTools" },
  { key: "skills", icon: PackagePlus, i18nKey: "stepSkills" },
  { key: "specialists", icon: GitMerge, i18nKey: "stepSpecialists" },
  { key: "preview", icon: Check, i18nKey: "stepPreview" },
];

let uidCounter = 0;
/** Local unique id for a React list row (never persisted, never in the manifest). */
function nextUid(prefix: string): string {
  uidCounter += 1;
  return `${prefix}-${uidCounter}`;
}

export function CreateWizard({ open, onCreated, onClose, initialNodeId = null }: CreateWizardProps) {
  const { t } = useTranslation();
  const STEPS = STEP_ICONS.map((s) => ({ ...s, label: t(`createWizard.${s.i18nKey}`) }));

  const [step, setStep] = useState<WizardStepKey>("basic");
  const [state, setState] = useState<WizardState>({ ...EMPTY_WIZARD_STATE });
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  /** A label the user typed that `manifest::is_valid_label` would refuse. */
  const [labelError, setLabelError] = useState<string | null>(null);
  /** Live install target — seeded from `initialNodeId` / first usable node. */
  const [targetNodeId, setTargetNodeId] = useState<string | null>(null);

  const [builtinTools, setBuiltinTools] = useState<BuiltinToolInfo[]>([]);
  const [presets, setPresets] = useState<McpPreset[]>([]);
  const [presetsError, setPresetsError] = useState<string | null>(null);

  /* ---- step-3 per-tool whitelists for platform-hosted servers ---------- *
   * Keyed by `${kind}:${id}` (the pick's identity). The tool list itself is
   * session-cached inside `hostedMcpTools.ts`; these maps only track this
   * dialog's view of it (loaded / failed / expanded). */
  const [hostedTools, setHostedTools] = useState<Record<string, HostedMcpTool[]>>({});
  const [hostedToolsFailed, setHostedToolsFailed] = useState<Record<string, boolean>>({});
  const [hostedToolsLoading, setHostedToolsLoading] = useState<Record<string, boolean>>({});
  const [openToolPicks, setOpenToolPicks] = useState<Set<string>>(new Set());

  const [skillRows, setSkillRows] = useState<SkillRow[]>([]);
  /** `[capabilities.*]` rows the user expanded the JSON area of. */
  const [openSchema, setOpenSchema] = useState<Set<string>>(new Set());

  const [preview, setPreview] = useState<ManifestPreview | null>(null);
  const [previewError, setPreviewError] = useState<string | null>(null);
  const [previewBusy, setPreviewBusy] = useState(false);

  /** Local library `.bot` rows for the specialists step (ADR-135 D11). */
  const [libraryRows, setLibraryRows] = useState<LocalAgentRow[]>([]);
  const [libraryLoading, setLibraryLoading] = useState(false);
  const [libraryWarning, setLibraryWarning] = useState<string | null>(null);

  /** Installed agents (Hub → Node) — keyed by instance in the store. */
  const installedAgents = useAgentStore((s) => s.agents);
  const nodes = useAgentStore((s) => s.nodes);
  const usableNodes = useMemo(() => usableNodesOf(nodes), [nodes]);
  const noAvailableNode = usableNodes.length === 0;
  const targetNode = usableNodes.find((n) => n.node_id === targetNodeId) ?? null;

  /**
   * Has the user tried to leave this step? The blocking-issue list stays
   * hidden until then: an empty form is not a broken form, and a red box
   * under untouched fields reads as "you already did something wrong".
   * Once the user has tried to advance, the list stays visible and updates
   * live while they fix the fields.
   */
  const [showIssues, setShowIssues] = useState(false);

  /**
   * Has the user touched the builtin-tool checkboxes? The catalog arrives
   * asynchronously, and seeding the platform defaults over a selection the
   * user already made would silently rewrite their draft.
   */
  const toolsTouched = useRef(false);

  /**
   * Has the user edited the Prompt step? The default text arrives
   * asynchronously from Rust (`default_system_prompt`, the same generator
   * `create_agent` falls back to), and it must never overwrite what the user
   * already typed.
   */
  const promptTouched = useRef(false);

  // Reset on open. Every piece of wizard state resets together: leaving one
  // behind (the old code forgot `skills` on a failed create) means the next
  // open shows a draft the user never made.
  useEffect(() => {
    if (!open) return;
    setStep("basic");
    setState({ ...EMPTY_WIZARD_STATE, config: { ...EMPTY_WIZARD_STATE.config } });
    setBusy(false);
    setError(null);
    setLabelError(null);
    setSkillRows([]);
    setOpenSchema(new Set());
    setPreview(null);
    setPreviewError(null);
    setShowIssues(false);
    setHostedTools({});
    setHostedToolsFailed({});
    setHostedToolsLoading({});
    setOpenToolPicks(new Set());
    setLibraryRows([]);
    setLibraryWarning(null);
    setTargetNodeId(null);
    toolsTouched.current = false;
    promptTouched.current = false;
  }, [open]);

  // Seed / repair the install target whenever the dialog opens or topology
  // moves — same contract as AgentLibraryDialog (prefer entry-point node).
  useEffect(() => {
    if (!open) return;
    if (targetNodeId && usableNodes.some((n) => n.node_id === targetNodeId)) return;
    const preferred =
      initialNodeId && usableNodes.some((n) => n.node_id === initialNodeId)
        ? initialNodeId
        : usableNodes.length > 0
          ? usableNodes[0].node_id
          : null;
    setTargetNodeId(preferred);
  }, [open, usableNodes, initialNodeId, targetNodeId]);

  // Local library for the specialists step — load once per open so toggling
  // back does not re-hit disk on every visit.
  useEffect(() => {
    if (!open) return;
    let cancelled = false;
    setLibraryLoading(true);
    void listLocalAgentPackages()
      .then((list) => {
        if (cancelled) return;
        setLibraryRows(list.rows.filter((r) => !r.error && r.path));
        setLibraryWarning(list.warning);
      })
      .catch((e) => {
        if (!cancelled) setLibraryWarning(String(e));
      })
      .finally(() => {
        if (!cancelled) setLibraryLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [open]);

  // The Prompt step opens prefilled with the generated default. Fetched on
  // entry (not on open) because the template interpolates the name and
  // description the user types on step 1.
  useEffect(() => {
    if (!open || step !== "prompt" || promptTouched.current) return;
    let cancelled = false;
    invoke<string>("default_system_prompt", {
      name: state.name,
      description: state.description.trim() === "" ? null : state.description,
    })
      .then((text) => {
        if (cancelled || promptTouched.current) return;
        setState((prev) => (prev.systemPrompt.trim() === "" ? { ...prev, systemPrompt: text } : prev));
      })
      .catch((e) => {
        // A failed prefill must not block authoring: an empty prompt still
        // creates a valid Bot — `create_agent` writes the default itself.
        if (!cancelled) setError(`Failed to load the default prompt: ${e}`);
      });
    return () => {
      cancelled = true;
    };
  }, [open, step, state.name, state.description]);

  // Static catalogs, loaded once per open: the builtin tool list comes from
  // `acowork-core` (shared with the Runtime), the preset registry from the
  // Gateway (shared with every client).
  useEffect(() => {
    if (!open) return;
    let cancelled = false;
    invoke<BuiltinToolInfo[]>("list_builtin_tools")
      .then((list) => {
        if (cancelled) return;
        setBuiltinTools(list);
        // ADR-029 keeps the Runtime opt-in (an undeclared tool starts
        // disabled), so "nothing selected" means "the new agent can call no
        // builtin tool at all". The platform default set is pre-selected here
        // — unless the user already started picking, which must never be
        // overwritten by a late catalog response.
        if (toolsTouched.current) return;
        const defaults = defaultBuiltinSelection(list);
        setState((prev) => (prev.tools.length === 0 ? { ...prev, tools: defaults } : prev));
      })
      .catch((e) => {
        if (!cancelled) setError(`Failed to load builtin tool catalog: ${e}`);
      });
    fetchMcpPresets()
      .then((list) => {
        if (!cancelled) setPresets(list);
      })
      .catch((e: unknown) => {
        // A missing registry must not block authoring: step 3 still offers the
        // platform-hosted servers, which need no catalog entry.
        if (!cancelled) setPresetsError(e instanceof Error ? e.message : String(e));
      });
    return () => {
      cancelled = true;
    };
  }, [open]);

  useEscapeClose(open, onClose, !busy);

  /** Ready skills are the ones the manifest may reference. */
  const skills = useMemo(
    () => skillRows.filter((r): r is SkillRow & { entry: SkillEntry } => r.status === "ready" && !!r.entry).map((r) => r.entry),
    [skillRows],
  );

  /**
   * The state every pure helper sees: `state.skills` is derived from the parsed
   * rows, so a half-uploaded ZIP can never leak into the draft.
   */
  const draftState: WizardState = useMemo(() => ({ ...state, skills }), [state, skills]);

  const issues = stepIssues(step, draftState, {
    // A parse in flight or a failed parse blocks leaving step 4 — the gate
    // lives in `stepIssues`, so the issue list and the advance button can
    // never disagree about what is blocking.
    unparsedSkills: skillRows.filter((r) => r.status !== "ready").length,
  });
  /** Blocking problems on this step. They gate advancing, not the button. */
  const blocked = issues.length > 0;

  const stepIndex = STEPS.findIndex((s) => s.key === step);
  const isLast = stepIndex === STEPS.length - 1;

  const patch = useCallback((p: Partial<WizardState>) => {
    setState((prev) => ({ ...prev, ...p }));
  }, []);

  /* ---- labels ---------------------------------------------------------- */

  const addLabel = (raw: string) => {
    const token = raw.trim().toLowerCase();
    // `manifestRules.isValidLabel` mirrors `manifest::is_valid_label`; a token it
    // refuses would make `validate()` fail at the end of an otherwise fine wizard.
    if (!isValidLabel(token)) {
      setLabelError(t("createWizard.labelInvalid", { label: token }));
      return;
    }
    setLabelError(null);
    setState((prev) =>
      prev.labels.includes(token) || prev.labels.length >= MAX_LABELS
        ? prev
        : { ...prev, labels: [...prev.labels, token] },
    );
  };

  const removeLabel = (index: number) => {
    setLabelError(null);
    setState((prev) => ({ ...prev, labels: prev.labels.filter((_, i) => i !== index) }));
  };

  /* ---- skills ---------------------------------------------------------- */

  /**
   * Parse each dropped ZIP through the backend (`parse_skill_zip_preview`), the
   * same parser `create_agent` uses — so the row's name/description/`tool_deps`
   * cannot disagree with what actually gets installed.
   */
  const addSkillFiles = async (files: File[]) => {
    const rows: SkillRow[] = files.map((f) => ({
      uid: nextUid("skill"),
      fileName: f.name,
      status: "parsing",
    }));
    setSkillRows((prev) => [...prev, ...rows]);

    await Promise.all(
      files.map(async (file, i) => {
        const row = rows[i];
        try {
          const buf = new Uint8Array(await file.arrayBuffer());
          const parsed = await invoke<{ name: string; description: string; tool_deps: string[] }>(
            "parse_skill_zip_preview",
            { zipBytes: Array.from(buf) },
          );
          setSkillRows((prev) => {
            // Two ZIPs with the same SKILL.md name would produce two
            // `skills/<name>/` directories — `create_agent` refuses it, so the
            // row does too instead of failing at the very end.
            const clash = prev.some(
              (r) => r.uid !== row.uid && r.status === "ready" && r.entry?.name === parsed.name,
            );
            return prev.map((r) =>
              r.uid === row.uid
                ? clash
                  ? { ...r, status: "error", error: `Duplicate skill name '${parsed.name}'` }
                  : {
                      ...r,
                      status: "ready",
                      entry: {
                        name: parsed.name,
                        description: parsed.description,
                        toolDeps: parsed.tool_deps ?? [],
                        bytes: Array.from(buf),
                      },
                    }
                : r,
            );
          });
        } catch (e) {
          setSkillRows((prev) =>
            prev.map((r) =>
              r.uid === row.uid ? { ...r, status: "error", error: String(e) } : r,
            ),
          );
        }
      }),
    );
  };

  const removeSkill = (uid: string) => {
    setSkillRows((prev) => prev.filter((r) => r.uid !== uid));
    // A removed skill must not stay linked from a capability: Rust turns a
    // dangling edge into a hard error, and the user would not see why.
    setState((prev) => {
      const remaining = new Set(
        skillRows.filter((r) => r.uid !== uid && r.entry).map((r) => r.entry!.name),
      );
      return {
        ...prev,
        capabilities: prev.capabilities.map((c) => ({
          ...c,
          skills: c.skills.filter((s) => remaining.has(s)),
        })),
      };
    });
  };

  const undeclared = useMemo(() => undeclaredToolDeps(draftState), [draftState]);

  /* ---- capabilities ---------------------------------------------------- */

  const addCapability = () => {
    setState((prev) => ({
      ...prev,
      capabilities: [
        ...prev.capabilities,
        {
          uid: nextUid("cap"),
          action: "",
          description: "",
          skills: [],
          inputSchema: "",
          outputSchema: "",
        },
      ],
    }));
  };

  const patchCapability = (uid: string, p: Partial<CapabilityInput>) => {
    setState((prev) => ({
      ...prev,
      capabilities: prev.capabilities.map((c) => (c.uid === uid ? { ...c, ...p } : c)),
    }));
  };

  const removeCapability = (uid: string) => {
    setState((prev) => ({ ...prev, capabilities: prev.capabilities.filter((c) => c.uid !== uid) }));
  };

  const toggleCapabilitySkill = (uid: string, skill: string) => {
    setState((prev) => ({
      ...prev,
      capabilities: prev.capabilities.map((c) =>
        c.uid === uid
          ? {
              ...c,
              skills: c.skills.includes(skill)
                ? c.skills.filter((s) => s !== skill)
                : [...c.skills, skill],
            }
          : c,
      ),
    }));
  };

  /* ---- builtin tools --------------------------------------------------- */

  const toggleTool = (name: string) => {
    toolsTouched.current = true;
    setState((prev) => ({
      ...prev,
      tools: prev.tools.includes(name)
        ? prev.tools.filter((n) => n !== name)
        : [...prev.tools, name],
    }));
  };

  /* ---- specialists (ADR-135 D11) --------------------------------------- */

  /**
   * Library `.bot` rows + Hub-installed package dirs, deduped by `agent_id`
   * (library wins — a clean archive beats copying a live install tree).
   * Only the create-target node's installs are offered: `install_path` is
   * node-local and Desktop can only read dirs on this machine.
   */
  const specialistRows = useMemo((): SpecialistRow[] => {
    const byAgentId = new Map<string, SpecialistRow>();
    const push = (row: SpecialistRow) => {
      const key = row.agentId || row.path;
      if (!key) return;
      const existing = byAgentId.get(key);
      if (!existing) {
        byAgentId.set(key, row);
        return;
      }
      // Prefer a clean library `.bot` over copying a live install tree.
      if (existing.source === "installed" && row.source === "library") {
        byAgentId.set(key, row);
      }
    };

    for (const row of libraryRows) {
      push({
        path: row.path,
        source: "library",
        agentId: row.agent_id ?? "",
        displayName: row.name || row.agent_id || row.file_name,
        subtitle: row.agent_id || row.file_name,
      });
    }

    for (const storage of Object.values(installedAgents)) {
      const meta = storage.meta;
      const installPath = meta.install_path?.trim() ?? "";
      if (!installPath) continue;
      // Cross-host: only the create-target node's package tree is readable here.
      if (targetNodeId && meta.node_id && meta.node_id !== targetNodeId) continue;
      push({
        path: installPath,
        source: "installed",
        agentId: meta.agent_id,
        displayName: meta.name || meta.agent_id,
        subtitle: meta.agent_id,
      });
    }

    return Array.from(byAgentId.values()).sort((a, b) =>
      a.displayName.localeCompare(b.displayName, undefined, { sensitivity: "base" }),
    );
  }, [libraryRows, installedAgents, targetNodeId]);

  const toggleSpecialist = (row: SpecialistRow) => {
    const pick: SpecialistPick = {
      path: row.path,
      source: row.source,
      agentId: row.agentId,
      displayName: row.displayName,
    };
    setState((prev) => {
      const on = prev.specialists.some((s) => s.path === row.path);
      return {
        ...prev,
        specialists: on
          ? prev.specialists.filter((s) => s.path !== row.path)
          : [...prev.specialists, pick],
      };
    });
  };

  /* ---- MCP picks ------------------------------------------------------- */

  const toggleHosted = (id: string) => {
    setState((prev) => {
      const exists = prev.mcp.some((p) => p.kind === "hosted" && p.id === id);
      return {
        ...prev,
        mcp: exists
          ? prev.mcp.filter((p) => !(p.kind === "hosted" && p.id === id))
          : [
              ...prev.mcp,
              {
                kind: "hosted",
                id,
                why: "",
                required: false,
                // Platform-hosted servers need no user-supplied secret.
                requiredSecrets: [],
                label: hostedLabel(id, t),
              },
            ],
      };
    });
  };

  const togglePreset = (preset: McpPreset) => {
    setState((prev) => {
      const exists = prev.mcp.some((p) => p.kind === "preset" && p.id === preset.id);
      return {
        ...prev,
        mcp: exists
          ? prev.mcp.filter((p) => !(p.kind === "preset" && p.id === preset.id))
          : [
              ...prev.mcp,
              {
                kind: "preset",
                id: preset.id,
                why: "",
                required: false,
                // Secrets are the preset's fact, not the user's input (ADR-090 D4).
                requiredSecrets: [...preset.required_env],
                label: preset.name,
              },
            ],
      };
    });
  };

  const patchPick = (kind: McpPick["kind"], id: string, p: Partial<McpPick>) => {
    setState((prev) => ({
      ...prev,
      mcp: prev.mcp.map((pick) =>
        pick.kind === kind && pick.id === id ? { ...pick, ...p } : pick,
      ),
    }));
  };

  /**
   * Toggle a hosted pick's second-level tool list (same expand contract as
   * the Tools panel's `McpServerCard`). The first expand probes the server's
   * live `tools/list`; a failed probe leaves the pick at its default
   * (everything enabled) and says so — it never blocks creation.
   */
  const toggleToolSection = (pick: McpPick) => {
    const key = `${pick.kind}:${pick.id}`;
    const willOpen = !openToolPicks.has(key);
    setOpenToolPicks((prev) => {
      const next = new Set(prev);
      if (willOpen) next.add(key);
      else next.delete(key);
      return next;
    });
    if (!willOpen || hostedTools[key] || hostedToolsLoading[key]) return;
    setHostedToolsLoading((prev) => ({ ...prev, [key]: true }));
    // Clear a previous attempt's failure: a retry that succeeds must not keep
    // rendering the "unavailable" branch just because the flag was sticky.
    setHostedToolsFailed((prev) => {
      if (!prev[key]) return prev;
      const next = { ...prev };
      delete next[key];
      return next;
    });
    fetchHostedMcpTools(pick.id)
      .then((tools) => setHostedTools((prev) => ({ ...prev, [key]: tools })))
      .catch(() => setHostedToolsFailed((prev) => ({ ...prev, [key]: true })))
      .finally(() =>
        setHostedToolsLoading((prev) => {
          const next = { ...prev };
          delete next[key];
          return next;
        }),
      );
  };

  /** One step-3 tool switch. The whitelist math lives in `nextToolWhitelist`. */
  const togglePickTool = (pick: McpPick, toolName: string, enabled: boolean) => {
    const all = (hostedTools[`${pick.kind}:${pick.id}`] ?? []).map((t) => t.name);
    patchPick(pick.kind, pick.id, {
      tools: nextToolWhitelist(all, pick.tools, toolName, enabled),
    });
  };

  /* ---- preview --------------------------------------------------------- */

  /**
   * Build the preview from the backend on entering step 5 (and after any edit
   * made from it). One request, no debounce: the step is entered once per
   * visit, and `preview_manifest` is pure CPU over an in-memory draft.
   */
  const loadPreview = useCallback(async () => {
    setPreviewBusy(true);
    setPreviewError(null);
    try {
      const result = await invoke<ManifestPreview>("preview_manifest", {
        draft: toCreateAgentDraft(draftState),
      });
      setPreview(result);
    } catch (e) {
      // `build` rejects a draft it cannot turn into a valid manifest, so the
      // blocking problems arrive as one joined message — that IS the error list.
      setPreview(null);
      setPreviewError(String(e));
    } finally {
      setPreviewBusy(false);
    }
  }, [draftState]);

  useEffect(() => {
    if (!open || step !== "preview") return;
    void loadPreview();
  }, [open, step, loadPreview]);

  const handleCreate = async () => {
    if (!targetNodeId || noAvailableNode) {
      setError(t("agentHub.noAvailableNode"));
      return;
    }
    setBusy(true);
    setError(null);
    try {
      const agentId = await invoke<string>("create_agent", {
        draft: toCreateAgentDraft(draftState),
        nodeId: targetNodeId,
      });
      onCreated(agentId);
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  };

  const handleNext = () => {
    if (isLast) {
      void handleCreate();
      return;
    }
    const next = STEPS[stepIndex + 1];
    if (!next) return;
    if (blocked) {
      // First attempt on an invalid step: show what is wrong instead of
      // silently refusing to advance. From here the list stays visible and
      // tracks the fields live.
      setShowIssues(true);
      return;
    }
    setShowIssues(false);
    setStep(next.key);
  };

  const handleBack = () => {
    const prev = STEPS[stepIndex - 1];
    if (!prev) return;
    // Going back re-arms the gate: the next step is a fresh page.
    setShowIssues(false);
    setStep(prev.key);
  };

  if (!open) return null;

  /** Blocking issues for the current step, as translated lines. */
  const issueLines = issues.map((issue) => issueText(issue, t)).filter((s): s is string => !!s);

  return (
    <div className="fixed inset-0 z-50 flex items-center justify-center">
      <div className={DIALOG_BACKDROP_CLASS} onClick={busy ? undefined : onClose} />

      <div className={cn(DIALOG_SHEET_CLASS, DIALOG_TALL_MAX_CLASS, "flex w-full max-w-3xl flex-col")}>
        {/* Header */}
        <div className="flex items-center justify-between border-b border-border-divider px-5 py-3 min-h-[var(--ui-dialog-zone-h)]">
          <div className="flex items-center gap-2">
            <Sparkles className="h-5 w-5 text-text-tertiary" />
            <h2 className="text-sm font-semibold text-text">{t("createWizard.headerTitle")}</h2>
          </div>
          <button
            onClick={busy ? undefined : onClose}
            disabled={busy}
            aria-label={t("agentDetailDialog.ariaLabelClose")}
            className="text-text-tertiary hover:text-text-tertiary disabled:opacity-50"
          >
            <XIcon className="h-4 w-4" />
          </button>
        </div>

        {/* Step rail — seven steps: wrap rather than shrink the chips, so the
            dialog keeps its max-w-3xl width. */}
        <div className="flex flex-wrap items-center gap-y-1 border-b border-border-divider px-5 min-h-[var(--ui-dialog-zone-h)]">
          {STEPS.map((s, i) => {
            const Icon = s.icon;
            const active = s.key === step;
            const passed = i < stepIndex;
            return (
              <div key={s.key} className="flex shrink-0 items-center">
                <div
                  className={cn(
                    "flex items-center gap-1 rounded-full px-1.5 py-1 text-xs font-medium transition-colors",
                    active && "bg-surface-hover text-text",
                    passed && "bg-ok-surface text-ok",
                    !active && !passed && "text-text-tertiary",
                  )}
                >
                  {passed ? <Check className="h-3 w-3 shrink-0" /> : <Icon className="h-3 w-3 shrink-0" />}
                  {s.label}
                </div>
                {i < STEPS.length - 1 && (
                  <div
                    className={cn(
                      "mx-0.5 h-px w-3",
                      i < stepIndex ? "bg-ok/40" : "bg-surface-hover",
                    )}
                  />
                )}
              </div>
            );
          })}
        </div>

        {/* Body — `min-h-0` lets the flex child shrink so `overflow-y-auto` wins
            over pushing the dialog off-screen. */}
        <div className="flex-1 min-h-0 space-y-4 overflow-y-auto px-5 py-4">
          {step === "basic" && (
            <div className="space-y-3">
              <div className="grid grid-cols-[auto_1fr] gap-6">
                <div>
                  <label className="mb-1 block text-xs font-medium text-text-tertiary">
                    {t("createWizard.fieldAvatar")}
                  </label>
                  <AvatarField
                    builtinAvatar={state.builtinAvatar}
                    avatarFile={state.avatarFile}
                    onChange={(next) => patch(next)}
                    disabled={busy}
                  />
                </div>
                <Field label={t("createWizard.fieldAgentId")} required hint={t("createWizard.fieldAgentIdHint")}>
                  <StyledInput
                    type="text"
                    value={state.agentId}
                    onChange={(e) => patch({ agentId: e.target.value })}
                    placeholder="com.example.myagent"
                    aria-label={t("createWizard.fieldAgentId")}
                    aria-invalid={state.agentId.trim() !== "" && !isValidAgentId(state.agentId) || undefined}
                    className={cn(
                      state.agentId.trim() !== "" && !isValidAgentId(state.agentId) && "border-danger-border",
                    )}
                    fontMono
                  />
                </Field>
              </div>
              <div className="grid grid-cols-2 gap-3">
                <Field
                  label={t("createWizard.fieldName")}
                  hint={t("createWizard.fieldNameHint")}
                  required
                >
                  <StyledInput
                    type="text"
                    value={state.name}
                    onChange={(e) => patch({ name: e.target.value })}
                    placeholder={t("createWizard.placeholderAgentName")}
                    aria-label={t("createWizard.fieldName")}
                  />
                </Field>
                <Field label={t("createWizard.fieldRole")}>
                  <StyledInput
                    type="text"
                    value={state.role}
                    onChange={(e) => patch({ role: e.target.value })}
                    placeholder={t("createWizard.fieldRolePlaceholder")}
                    aria-label={t("createWizard.fieldRole")}
                  />
                </Field>
              </div>
              <div className="grid grid-cols-2 gap-3">
                <Field label={t("createWizard.fieldVersion")}>
                  <StyledInput
                    type="text"
                    value={state.version}
                    onChange={(e) => patch({ version: e.target.value })}
                    placeholder="0.1.0"
                    aria-label={t("createWizard.fieldVersion")}
                  />
                </Field>
                <Field label={t("createWizard.fieldAuthor")}>
                  <StyledInput
                    type="text"
                    value={state.author}
                    onChange={(e) => patch({ author: e.target.value })}
                    placeholder={t("createWizard.placeholderYourName")}
                    aria-label={t("createWizard.fieldAuthor")}
                  />
                </Field>
              </div>
              <Field label={t("createWizard.fieldDescription")}>
                <StyledTextarea
                  value={state.description}
                  onChange={(e) => patch({ description: e.target.value })}
                  placeholder={t("createWizard.placeholderDescribe")}
                  rows={2}
                  className="resize-none"
                  aria-label={t("createWizard.fieldDescription")}
                />
              </Field>
              <Field label={t("createWizard.fieldLabels")} hint={t("createWizard.labelsHint")}>
                <TagInput
                  value={state.labels}
                  onAdd={addLabel}
                  onRemove={removeLabel}
                  placeholder={t("createWizard.labelPlaceholder")}
                  removeLabel={t("createWizard.labelRemove")}
                  ariaLabel={t("createWizard.fieldLabels")}
                  disabled={busy}
                  invalid={!!labelError}
                />
                {labelError && <p className="mt-1 text-10 text-danger-icon">{labelError}</p>}
              </Field>
            </div>
          )}

          {step === "prompt" && (
            <div className="space-y-3">
              <p className="text-xs text-text-tertiary">{t("createWizard.promptHint")}</p>
              <Field label={t("createWizard.fieldPrompt")}>
                <StyledTextarea
                  value={state.systemPrompt}
                  onChange={(e) => {
                    promptTouched.current = true;
                    patch({ systemPrompt: e.target.value });
                  }}
                  placeholder={t("createWizard.promptPlaceholder")}
                  rows={16}
                  aria-label={t("createWizard.fieldPrompt")}
                  disabled={busy}
                />
              </Field>
            </div>
          )}

          {step === "config" && (
            <div className="space-y-3">
              <p className="text-xs text-text-tertiary">{t("createWizard.configHint")}</p>
              <ConfigNumberField
                label={t("createWizard.configTemperature")}
                desc={t("createWizard.configTemperatureDesc")}
                fallback="0.3"
                value={state.config.temperature}
                error={configFieldError("temperature", state.config.temperature)}
                onChange={(v) => patch({ config: { ...state.config, temperature: v } })}
                disabled={busy}
              />
              <ConfigNumberField
                label={t("createWizard.configContextWindow")}
                desc={t("createWizard.configContextWindowDesc")}
                fallback="200000"
                value={state.config.context_window}
                error={configFieldError("context_window", state.config.context_window)}
                onChange={(v) => patch({ config: { ...state.config, context_window: v } })}
                disabled={busy}
              />
              <ConfigNumberField
                label={t("createWizard.configMaxOutputTokens")}
                desc={t("createWizard.configMaxOutputTokensDesc")}
                fallback="200000"
                value={state.config.max_output_tokens}
                error={configFieldError("max_output_tokens", state.config.max_output_tokens)}
                onChange={(v) => patch({ config: { ...state.config, max_output_tokens: v } })}
                disabled={busy}
              />
              <ConfigNumberField
                label={t("createWizard.configMaxIterations")}
                desc={t("createWizard.configMaxIterationsDesc")}
                fallback="500"
                value={state.config.max_iterations}
                error={configFieldError("max_iterations", state.config.max_iterations)}
                onChange={(v) => patch({ config: { ...state.config, max_iterations: v } })}
                disabled={busy}
              />
              <ConfigNumberField
                label={t("createWizard.configCompression")}
                desc={t("createWizard.configCompressionDesc")}
                fallback="0.9"
                value={state.config.compression_ratio_threshold}
                error={configFieldError(
                  "compression_ratio_threshold",
                  state.config.compression_ratio_threshold,
                )}
                onChange={(v) =>
                  patch({ config: { ...state.config, compression_ratio_threshold: v } })
                }
                disabled={busy}
              />
            </div>
          )}

          {step === "tools" && (
            <div className="space-y-4">
              <section className="space-y-2">
                <p className="text-xs text-text-tertiary">{t("createWizard.toolsHint")}</p>
                {builtinTools.length === 0 ? (
                  <div className="text-xs text-text-tertiary">{t("common.loading")}</div>
                ) : (
                  <ListBox variant="plain" maxHeight={220}>
                    {builtinTools.map((tool) => {
                      const checked = state.tools.includes(tool.name);
                      return (
                        // The Switch is the only control: a clickable row would
                        // nest its <label> inside the row's <button> and toggle
                        // twice per click (the same reason the right panel's
                        // Builtin Tools list has no row-level onClick).
                        <ListRow
                          key={tool.name}
                          selected={checked}
                          padding="default"
                          trailing={
                            <Switch
                              checked={checked}
                              onChange={() => toggleTool(tool.name)}
                              disabled={busy}
                              size="sm"
                              aria-label={tool.name}
                            />
                          }
                        >
                          <div className="min-w-0 flex-1">
                            <p className="truncate font-mono text-11 font-medium text-text-secondary">
                              {tool.name}
                            </p>
                            <p className="truncate text-10 text-text-tertiary">{tool.description}</p>
                          </div>
                        </ListRow>
                      );
                    })}
                  </ListBox>
                )}
              </section>

              <section className="space-y-2">
                <div>
                  <p className="text-xs font-medium text-text-secondary">{t("createWizard.mcpTitle")}</p>
                  <p className="text-10 text-text-tertiary">{t("createWizard.mcpHint")}</p>
                </div>

                <p className="text-10 font-medium uppercase tracking-wide text-text-tertiary">
                  {t("createWizard.mcpHostedGroup")}
                </p>
                <ListBox variant="plain">
                  {PLATFORM_HOSTED_MCP.map((id) => {
                    const checked = state.mcp.some((p) => p.kind === "hosted" && p.id === id);
                    return (
                      <ListRow
                        key={id}
                        selected={checked}
                        padding="default"
                        trailing={
                          <Switch
                            checked={checked}
                            onChange={() => toggleHosted(id)}
                            disabled={busy}
                            size="sm"
                            aria-label={id}
                          />
                        }
                      >
                        <div className="min-w-0 flex-1">
                          <p className="truncate font-mono text-11 font-medium text-text-secondary">{id}</p>
                          <p className="truncate text-10 text-text-tertiary">{hostedLabel(id, t)}</p>
                        </div>
                      </ListRow>
                    );
                  })}
                </ListBox>

                <p className="text-10 font-medium uppercase tracking-wide text-text-tertiary">
                  {t("createWizard.mcpPresetGroup")}
                </p>
                {presetsError ? (
                  <p className="text-10 text-text-tertiary">{presetsError}</p>
                ) : presets.length === 0 ? (
                  <p className="text-10 text-text-tertiary">{t("common.loading")}</p>
                ) : (
                  groupPresetsByCategory(presets).map(([category, list]) => (
                    <div key={category} className="space-y-1">
                      <p className="text-10 text-text-tertiary">{category}</p>
                      <ListBox variant="plain">
                        {list.map((preset) => {
                          const checked = state.mcp.some(
                            (p) => p.kind === "preset" && p.id === preset.id,
                          );
                          return (
                            <ListRow
                              key={preset.id}
                              selected={checked}
                              padding="default"
                              trailing={
                                <Switch
                                  checked={checked}
                                  onChange={() => togglePreset(preset)}
                                  disabled={busy}
                                  size="sm"
                                  aria-label={preset.name}
                                />
                              }
                            >
                              <div className="min-w-0 flex-1">
                                <p className="truncate text-11 font-medium text-text-secondary">
                                  {preset.name}
                                </p>
                                <p className="truncate text-10 text-text-tertiary">
                                  {preset.description}
                                  {preset.required_env.length > 0 &&
                                    ` · ${preset.required_env.join(", ")}`}
                                </p>
                              </div>
                            </ListRow>
                          );
                        })}
                      </ListBox>
                    </div>
                  ))
                )}

                {state.mcp.length > 0 && (
                  <div className="space-y-2 pt-1">
                    <p className="text-10 font-medium uppercase tracking-wide text-text-tertiary">
                      {t("createWizard.mcpSelectedCount", { count: state.mcp.length })}
                    </p>
                    {/* What "Required" means, stated once for the whole block —
                        per row it was invisible until the switch was flipped. */}
                    <p className="text-10 text-text-tertiary">{t("createWizard.mcpRequiredHint")}</p>
                    {state.mcp.map((pick) => {
                      const key = `${pick.kind}:${pick.id}`;
                      // Second-level tool switches are only possible where the
                      // tool list can actually be read before the agent exists:
                      // platform-hosted servers answer `tools/list` today.
                      const probeable =
                        pick.kind === "hosted" && isProbeableHostedMcp(pick.id);
                      const tools = probeable ? hostedTools[key] : undefined;
                      const enabledNames = pick.tools ?? null;
                      const enabledCount = tools
                        ? enabledNames === null
                          ? tools.length
                          : tools.filter((t) => enabledNames.includes(t.name)).length
                        : 0;
                      const requiredSwitch = (
                        <Switch
                          checked={pick.required}
                          onChange={() =>
                            patchPick(pick.kind, pick.id, { required: !pick.required })
                          }
                          disabled={busy}
                          size="sm"
                          label={t("createWizard.mcpRequiredLabel")}
                          // Material layout so the switch doesn't try to
                          // stretch to the full row width: the default
                          // `labelPosition="left"` applies `w-full`, which
                          // squeezed the MCP name out of the row entirely
                          // (same workaround as RemoteFolderPicker).
                          labelPosition="right"
                        />
                      );
                      return (
                        <div
                          key={key}
                          className="space-y-2 rounded-md border border-border-divider px-3 py-2"
                        >
                          {probeable ? (
                            // Same two-level contract as the Tools panel's
                            // `McpServerCard`: chevron expands the per-tool
                            // list, the activation-style Switch stays in the
                            // header and stops propagation so toggling it
                            // never collapses the row.
                            <ExpandableRow
                              open={openToolPicks.has(key)}
                              onToggle={() => toggleToolSection(pick)}
                              title={
                                <span className="font-mono">
                                  {pick.label}{" "}
                                  <span className="text-text-tertiary">({pick.id})</span>
                                </span>
                              }
                              meta={
                                tools && tools.length > 0 && enabledCount < tools.length ? (
                                  <span className="text-9 text-text-tertiary">
                                    {t("createWizard.mcpToolsEnabled", {
                                      enabled: enabledCount,
                                      total: tools.length,
                                    })}
                                  </span>
                                ) : undefined
                              }
                              trailing={
                                <span onClick={(e) => e.stopPropagation()}>
                                  {requiredSwitch}
                                </span>
                              }
                              ariaLabel={`${pick.id} tools`}
                            >
                              {hostedToolsLoading[key] ? (
                                <p className="flex items-center gap-1 px-3 py-2 text-10 text-text-tertiary">
                                  <Loader2 className="h-3 w-3 animate-spin" />
                                  {t("createWizard.mcpToolsLoading")}
                                </p>
                              ) : !tools || hostedToolsFailed[key] || tools.length === 0 ? (
                                <p className="px-3 py-2 text-10 text-text-tertiary">
                                  {t("createWizard.mcpToolsUnavailable")}
                                </p>
                              ) : (
                                <ListBox variant="plain">
                                  {tools.map((tool) => {
                                    const enabled =
                                      enabledNames === null ||
                                      enabledNames.includes(tool.name);
                                    // The manifest cannot express "zero
                                    // tools" (an empty whitelist means "no
                                    // opinion" = all on), so the last enabled
                                    // switch is refused, not flipped.
                                    const lastEnabled = enabled && enabledCount <= 1;
                                    return (
                                      <ListRow
                                        key={tool.name}
                                        padding="nested"
                                        surface="inset"
                                        trailing={
                                          <Switch
                                            checked={enabled}
                                            onChange={(v) =>
                                              togglePickTool(pick, tool.name, v)
                                            }
                                            disabled={busy || lastEnabled}
                                            size="sm"
                                            aria-label={tool.name}
                                            title={
                                              lastEnabled
                                                ? t("createWizard.mcpToolsLastHint")
                                                : undefined
                                            }
                                          />
                                        }
                                      >
                                        <span className="block truncate font-mono text-11 font-medium text-text-secondary">
                                          {tool.name}
                                        </span>
                                        {tool.description && (
                                          <span className="block truncate text-9 leading-tight text-text-tertiary">
                                            {tool.description}
                                          </span>
                                        )}
                                      </ListRow>
                                    );
                                  })}
                                </ListBox>
                              )}
                            </ExpandableRow>
                          ) : (
                            <div className="flex items-center justify-between gap-2">
                              <span className="min-w-0 flex-1 truncate font-mono text-11 text-text-secondary">
                                {pick.label}
                                <span className="ml-1 text-text-tertiary">({pick.id})</span>
                              </span>
                              {requiredSwitch}
                            </div>
                          )}
                          {/* A labelled field, not a bare placeholder: the author
                              must know this text is spoken to the end user. */}
                          <Field label={t("createWizard.mcpWhyLabel")} hint={t("createWizard.mcpWhyHint")}>
                            <StyledInput
                              type="text"
                              value={pick.why}
                              onChange={(e) => patchPick(pick.kind, pick.id, { why: e.target.value })}
                              placeholder={t("createWizard.mcpWhyPlaceholder")}
                              aria-label={`${t("createWizard.mcpWhyLabel")} ${pick.id}`}
                              disabled={busy}
                            />
                          </Field>
                        </div>
                      );
                    })}
                    <p className="text-10 text-text-tertiary">{t("createWizard.mcpToolsHint")}</p>
                  </div>
                )}
              </section>
            </div>
          )}

          {step === "skills" && (
            <div className="space-y-4">
              <p className="text-xs text-text-tertiary">{t("createWizard.skillsHint")}</p>
              <SkillDropzone
                rows={skillRows}
                onAdd={addSkillFiles}
                onRemove={removeSkill}
                disabled={busy}
                undeclared={undeclared}
              />

              <section className="space-y-2">
                <div className="flex items-start justify-between gap-2">
                  <div>
                    <p className="text-xs font-medium text-text-secondary">
                      {t("createWizard.capabilityTitle")}
                    </p>
                    <p className="text-10 text-text-tertiary">{t("createWizard.capabilityHint")}</p>
                  </div>
                  <button
                    type="button"
                    onClick={addCapability}
                    disabled={busy}
                    className="flex shrink-0 items-center gap-1 rounded border border-border-outer px-2 py-1 text-10 font-medium text-text-secondary hover:bg-[var(--color-accent)]/10 disabled:opacity-50 dark:hover:bg-[var(--color-accent)]/15"
                  >
                    <Plus className="h-3 w-3" />
                    {t("createWizard.capabilityAdd")}
                  </button>
                </div>

                {state.capabilities.length === 0 ? (
                  <p className="text-10 text-text-tertiary">{t("createWizard.capabilityEmpty")}</p>
                ) : (
                  state.capabilities.map((cap) => {
                    const schemaOpen = openSchema.has(cap.uid);
                    const actionInvalid =
                      cap.action.trim() !== "" && !CAPABILITY_ACTION_RE.test(cap.action.trim());
                    return (
                      <div
                        key={cap.uid}
                        className="space-y-2 rounded-md border border-border-divider px-3 py-2"
                      >
                        <div className="flex items-end gap-2">
                          <div className="flex-1">
                            <Field label={t("createWizard.capabilityAction")}>
                              <StyledInput
                                type="text"
                                value={cap.action}
                                onChange={(e) => patchCapability(cap.uid, { action: e.target.value })}
                                placeholder={t("createWizard.capabilityActionPlaceholder")}
                                aria-label={t("createWizard.capabilityAction")}
                                aria-invalid={actionInvalid || undefined}
                                className={cn("font-mono", actionInvalid && "border-danger-border")}
                                disabled={busy}
                              />
                            </Field>
                          </div>
                          <button
                            type="button"
                            aria-label={t("createWizard.capabilityRemove")}
                            onClick={() => removeCapability(cap.uid)}
                            disabled={busy}
                            className="mb-1 p-1 text-text-tertiary hover:text-danger-icon disabled:opacity-50"
                          >
                            <XIcon className="h-3.5 w-3.5" />
                          </button>
                        </div>
                        <Field label={t("createWizard.capabilityDescription")}>
                          <StyledInput
                            type="text"
                            value={cap.description}
                            onChange={(e) =>
                              patchCapability(cap.uid, { description: e.target.value })
                            }
                            placeholder={t("createWizard.capabilityDescriptionPlaceholder")}
                            aria-label={t("createWizard.capabilityDescription")}
                            disabled={busy}
                          />
                        </Field>
                        <Field label={t("createWizard.capabilitySkills")}>
                          {skills.length === 0 ? (
                            <p className="text-10 text-text-tertiary">
                              {t("createWizard.capabilitySkillsEmpty")}
                            </p>
                          ) : (
                            <div className="flex flex-wrap gap-1">
                              {skills.map((skill) => {
                                const on = cap.skills.includes(skill.name);
                                return (
                                  <button
                                    key={skill.name}
                                    type="button"
                                    aria-pressed={on}
                                    onClick={() => toggleCapabilitySkill(cap.uid, skill.name)}
                                    disabled={busy}
                                    className={cn(
                                      "rounded px-1.5 py-0.5 text-10 font-medium",
                                      on
                                        ? "bg-[var(--color-accent)]/15 text-[var(--color-accent)]"
                                        : "bg-surface-hover text-text-tertiary",
                                    )}
                                  >
                                    {skill.name}
                                  </button>
                                );
                              })}
                            </div>
                          )}
                        </Field>
                        <button
                          type="button"
                          onClick={() =>
                            setOpenSchema((prev) => {
                              const next = new Set(prev);
                              if (next.has(cap.uid)) next.delete(cap.uid);
                              else next.add(cap.uid);
                              return next;
                            })
                          }
                          className="flex items-center gap-1 text-10 text-text-tertiary hover:text-text-secondary"
                        >
                          {schemaOpen ? (
                            <ChevronDown className="h-3 w-3" />
                          ) : (
                            <ChevronRight className="h-3 w-3" />
                          )}
                          {t("createWizard.capabilityAdvanced")}
                        </button>
                        {schemaOpen && (
                          <div className="space-y-2">
                            <Field label={t("createWizard.capabilityInputSchema")}>
                              <StyledTextarea
                                value={cap.inputSchema}
                                onChange={(e) =>
                                  patchCapability(cap.uid, { inputSchema: e.target.value })
                                }
                                rows={3}
                                className="resize-none"
                                fontMono
                                aria-label={t("createWizard.capabilityInputSchema")}
                                disabled={busy}
                              />
                            </Field>
                            <Field label={t("createWizard.capabilityOutputSchema")}>
                              <StyledTextarea
                                value={cap.outputSchema}
                                onChange={(e) =>
                                  patchCapability(cap.uid, { outputSchema: e.target.value })
                                }
                                rows={3}
                                className="resize-none"
                                fontMono
                                aria-label={t("createWizard.capabilityOutputSchema")}
                                disabled={busy}
                              />
                            </Field>
                          </div>
                        )}
                      </div>
                    );
                  })
                )}
              </section>
            </div>
          )}

          {step === "specialists" && (
            <div className="space-y-3">
              <p className="text-xs text-text-tertiary">{t("createWizard.specialistsHint")}</p>
              {libraryLoading ? (
                <p className="text-xs text-text-tertiary">{t("createWizard.specialistsLoading")}</p>
              ) : (
                <OverlayScrollbar
                  maxHeight={280}
                  containerClassName="overflow-hidden rounded-md border border-border-divider bg-input-bg"
                  className="px-1.5 py-1.5"
                >
                  {specialistRows.length === 0 ? (
                    <p className="px-2 py-2 text-[length:var(--ui-text-chrome)] text-text-tertiary">
                      {libraryWarning || t("createWizard.specialistsEmpty")}
                    </p>
                  ) : (
                    <ul className="space-y-0.5">
                      {specialistRows.map((row) => {
                        const checked = state.specialists.some((s) => s.path === row.path);
                        return (
                          <li key={`${row.source}:${row.path}`}>
                            <label
                              className={cn(
                                "flex cursor-pointer items-start gap-2 rounded-md px-2 py-1.5",
                                listRowHover,
                                busy && "cursor-not-allowed opacity-60",
                              )}
                            >
                              <input
                                type="checkbox"
                                className="mt-0.5 accent-[var(--color-accent)]"
                                checked={checked}
                                disabled={busy}
                                onChange={() => toggleSpecialist(row)}
                              />
                              <span className="min-w-0 flex-1">
                                <span className="block truncate text-[length:var(--ui-text-size)] text-text">
                                  {row.displayName}
                                </span>
                                <span className="block truncate text-[length:var(--ui-text-chrome)] text-text-tertiary">
                                  {row.subtitle}
                                  {row.source === "installed"
                                    ? ` · ${t("createWizard.specialistsInstalled")}`
                                    : ""}
                                </span>
                              </span>
                            </label>
                          </li>
                        );
                      })}
                    </ul>
                  )}
                </OverlayScrollbar>
              )}
              {state.specialists.length > 0 && (
                <p className="text-[length:var(--ui-text-chrome)] text-text-tertiary">
                  {t("createWizard.specialistsSelected", { count: state.specialists.length })}
                </p>
              )}
            </div>
          )}

          {step === "preview" && (
            <div className="space-y-3">
              {state.specialists.length > 0 && (
                <p className="text-xs text-text-tertiary">
                  {t("createWizard.previewSpecialists", { count: state.specialists.length })}
                </p>
              )}
              <h3 className="text-xs font-medium text-text-secondary">{t("createWizard.previewTitle")}</h3>
              {previewBusy ? (
                <p className="text-xs text-text-tertiary">{t("createWizard.previewLoading")}</p>
              ) : previewError ? (
                <ErrorBox message={previewError} />
              ) : preview ? (
                <>
                  <div className="max-h-[400px] overflow-auto rounded-md bg-surface-subtle px-4 py-3">
                    <pre className="whitespace-pre-wrap font-mono text-xs text-text-secondary">
                      {preview.toml}
                    </pre>
                  </div>
                  {preview.errors.length > 0 && (
                    <IssueList
                      tone="danger"
                      title={t("createWizard.previewErrors", { count: preview.errors.length })}
                      items={preview.errors}
                    />
                  )}
                  {preview.warnings.length > 0 && (
                    <IssueList
                      tone="warning"
                      title={t("createWizard.previewWarnings", { count: preview.warnings.length })}
                      items={preview.warnings}
                    />
                  )}
                  {preview.errors.length === 0 && preview.warnings.length === 0 && (
                    <p className="text-10 text-text-tertiary">{t("createWizard.previewClean")}</p>
                  )}
                </>
              ) : null}
            </div>
          )}

          {/* Step-level blocking issues, in the user's language. Hidden until
              the user tries to advance — see `showIssues`. */}
          {showIssues && issueLines.length > 0 && step !== "preview" && (
            <IssueList tone="danger" title={t("createWizard.previewErrors", { count: issueLines.length })} items={issueLines} />
          )}

          {error && <ErrorBox message={error} onClose={() => setError(null)} />}
        </div>

        {/* Footer — target node (ADR-113) + nav, same install-target rule as Hub. */}
        <div className="flex items-center gap-3 border-t border-border-divider px-5 min-h-[var(--ui-dialog-zone-h)]">
          <button
            onClick={stepIndex === 0 ? onClose : handleBack}
            disabled={busy}
            className="rounded-md px-3 py-1.5 text-xs font-medium text-text-secondary hover:bg-[var(--color-accent)]/10 disabled:opacity-50 dark:hover:bg-[var(--color-accent)]/15"
          >
            {stepIndex === 0 ? t("common.cancel") : t("common.back")}
          </button>

          <div className="flex min-w-0 flex-1 items-center gap-2 text-xs text-text-tertiary">
            <span className="shrink-0">{t("agentHub.targetNode")}</span>
            {usableNodes.length > 1 ? (
              <Dropdown
                value={targetNodeId ?? ""}
                onChange={(v) => setTargetNodeId(v || null)}
                disabled={busy}
                aria-label={t("agentHub.targetNode")}
                size="small"
                className="w-auto rounded-md px-2 py-1 text-xs text-text"
                options={usableNodes.map((node) => ({
                  value: node.node_id,
                  label: node.node_name ?? node.hostname ?? node.node_id,
                }))}
              />
            ) : (
              <span className="truncate text-text-secondary">
                {targetNode
                  ? targetNode.node_name ?? targetNode.hostname ?? targetNode.node_id
                  : t("agentHub.targetNone")}
              </span>
            )}
          </div>

          {/* The Next button stays enabled on an invalid step: clicking it is
              what reveals the problems. Disabling it would leave the user
              with a dead button and no explanation. Create still needs a
              usable target node. */}
          <button
            onClick={handleNext}
            disabled={
              busy ||
              (isLast && (previewBusy || !!previewError || noAvailableNode || !targetNodeId))
            }
            className="flex shrink-0 items-center gap-2 rounded btn-accent px-3 py-1.5 text-xs font-medium disabled:cursor-not-allowed disabled:opacity-50"
          >
            {busy ? (
              <>
                <Loader2 className="h-3.5 w-3.5 animate-spin" />
                {t("createWizard.creating")}
              </>
            ) : isLast ? (
              t("createWizard.buttonCreateAgent")
            ) : (
              t("createWizard.buttonNext")
            )}
          </button>
        </div>
      </div>
    </div>
  );
}

/* -------------------------------------------------------------------------- */
/* Presentation helpers                                                       */
/* -------------------------------------------------------------------------- */

/** Label + optional hint + optional red-asterisk, the shape every field uses. */
function Field({
  label,
  hint,
  required,
  children,
}: {
  label: string;
  hint?: string;
  required?: boolean;
  children: React.ReactNode;
}) {
  return (
    <div>
      <label className="mb-1 block text-xs font-medium text-text-tertiary">
        {label}
        {required && <span className="ml-0.5 text-danger-icon">*</span>}
        {hint && <span className="ml-1 font-normal text-text-tertiary">({hint})</span>}
      </label>
      {children}
    </div>
  );
}

/**
 * Avatar picker for the Basic step.
 *
 * Same interaction as the account avatar in ProfileTab — the avatar is the
 * button, click opens a two-tab popup (custom / builtin) — adapted to the one
 * thing that differs before an agent exists: "custom" is a local image path
 * the wizard carries to `create_agent` (which copies the bytes into the
 * package), not a file already uploaded to the Gateway.
 */
function AvatarField({
  builtinAvatar,
  avatarFile,
  onChange,
  disabled,
}: {
  builtinAvatar: string;
  avatarFile: string;
  onChange: (p: Partial<WizardState>) => void;
  disabled: boolean;
}) {
  const { t } = useTranslation();
  const [popupOpen, setPopupOpen] = useState(false);
  const [tab, setTab] = useState<"custom" | "builtin">(avatarFile ? "custom" : "builtin");
  const [pickerError, setPickerError] = useState<string | null>(null);
  const anchorRef = useRef<HTMLDivElement>(null);
  const [popupPos, setPopupPos] = useState<{ top: number; left: number } | null>(null);

  // The wizard body scrolls (`overflow-y-auto`), which would clip an
  // absolutely positioned popup. ProfileTab portals it to `document.body` for
  // the same reason and keeps it glued to the avatar's measured rect.
  const computePopupPos = useCallback(() => {
    const el = anchorRef.current;
    if (!el) return;
    const rect = el.getBoundingClientRect();
    setPopupPos({ top: rect.bottom + 8, left: rect.left });
  }, []);

  useEffect(() => {
    if (!popupOpen) return;
    computePopupPos();
    window.addEventListener("resize", computePopupPos);
    window.addEventListener("scroll", computePopupPos, true);
    return () => {
      window.removeEventListener("resize", computePopupPos);
      window.removeEventListener("scroll", computePopupPos, true);
    };
  }, [popupOpen, computePopupPos]);

  const pickLocalFile = async () => {
    setPickerError(null);
    try {
      const selected = await openDialog({
        multiple: false,
        directory: false,
        filters: [{ name: "Image", extensions: ["png", "jpg", "jpeg", "gif", "webp", "svg"] }],
      });
      if (!selected || typeof selected !== "string") return;
      // One avatar axis: a picked image clears any builtin icon.
      onChange({ avatarFile: selected, builtinAvatar: "" });
      setPopupOpen(false);
    } catch (e) {
      setPickerError(e instanceof Error ? e.message : String(e));
    }
  };

  const previewSrc = avatarFile
    ? convertFileSrc(avatarFile)
    : builtinAvatar
      ? (BUILTIN_ICONS[builtinAvatar] ?? null)
      : null;

  return (
    <div className="relative" ref={anchorRef}>
      <button
        type="button"
        onClick={() => {
          if (!popupOpen) computePopupPos();
          setPopupOpen((v) => !v);
        }}
        disabled={disabled}
        aria-label={t("createWizard.fieldAvatar")}
        aria-expanded={popupOpen}
        className="relative block h-16 w-16 rounded-full ring-1 ring-border-strong/60 transition hover:ring-border-strong disabled:opacity-50"
      >
        {previewSrc ? (
          <img
            src={previewSrc}
            alt={t("createWizard.fieldAvatar")}
            draggable={false}
            className="h-16 w-16 rounded-full object-cover"
          />
        ) : (
          <span className="flex h-16 w-16 items-center justify-center rounded-full bg-surface-subtle text-text-tertiary">
            <Bot className="h-6 w-6" />
          </span>
        )}
        <span className="absolute -bottom-0.5 -right-0.5 flex h-5 w-5 items-center justify-center rounded-full bg-btn-solid text-white shadow-sm">
          <Pencil className="h-2.5 w-2.5" />
        </span>
      </button>

      {popupOpen &&
        createPortal(
          <>
            <div className="fixed inset-0 z-40" onClick={() => setPopupOpen(false)} />
            <div className="fixed z-50" style={{ top: popupPos?.top ?? 0, left: popupPos?.left ?? 0 }}>
              <div className="w-72 overflow-hidden rounded-lg border border-border-outer bg-modal-surface p-3 shadow-lg">
                <div className="mb-3 flex gap-1 border-b border-border-divider">
                  {(["custom", "builtin"] as const).map((key) => (
                    <button
                      key={key}
                      type="button"
                      onClick={() => setTab(key)}
                      className={cn(
                        "px-3 py-1 text-xs font-medium transition-colors",
                        tab === key ? "border-b-2 border-text text-text" : "text-text-tertiary",
                      )}
                    >
                      {t(key === "custom" ? "createWizard.avatarTabCustom" : "createWizard.avatarTabBuiltin")}
                    </button>
                  ))}
                </div>

                {tab === "custom" ? (
                  <div className="flex items-start gap-2">
                    <button
                      type="button"
                      onClick={pickLocalFile}
                      disabled={disabled}
                      aria-label={t("createWizard.avatarPickFile")}
                      title={t("createWizard.avatarPickFile")}
                      className="flex h-12 w-12 items-center justify-center rounded-full border border-dashed border-border-strong text-text-tertiary transition-colors hover:text-text disabled:opacity-50"
                    >
                      <Plus className="h-4 w-4" />
                    </button>
                    {avatarFile && (
                      <div className="relative">
                        <img
                          src={convertFileSrc(avatarFile)}
                          alt={avatarFile}
                          draggable={false}
                          className="h-12 w-12 rounded-full object-cover ring-2 ring-text"
                        />
                        <button
                          type="button"
                          onClick={() => onChange({ avatarFile: "", builtinAvatar: "" })}
                          disabled={disabled}
                          aria-label={t("createWizard.avatarClear")}
                          className="absolute -right-1 -top-1 flex h-4 w-4 items-center justify-center rounded-full bg-danger-solid/80 text-white"
                        >
                          <XIcon className="h-2.5 w-2.5" />
                        </button>
                      </div>
                    )}
                  </div>
                ) : (
                  <div className="grid max-h-[320px] grid-cols-4 gap-2 overflow-y-auto">
                    {BUILTIN_ICON_IDS.map((iconId) => (
                      <button
                        key={iconId}
                        type="button"
                        onClick={() => {
                          onChange({ builtinAvatar: iconId, avatarFile: "" });
                          setPopupOpen(false);
                        }}
                        disabled={disabled}
                        className={cn(
                          "flex items-center justify-center rounded-md p-1 transition-colors",
                          builtinAvatar === iconId
                            ? "bg-surface-strong"
                            : "hover:bg-[var(--color-accent)]/10 dark:hover:bg-[var(--color-accent)]/15",
                        )}
                        title={iconId}
                      >
                        <img
                          src={BUILTIN_ICONS[iconId] ?? ""}
                          alt={iconId}
                          draggable={false}
                          className="h-12 w-12 rounded-full object-cover"
                        />
                      </button>
                    ))}
                  </div>
                )}

                {pickerError && <p className="mt-2 text-10 text-danger-icon">{pickerError}</p>}
              </div>
            </div>
          </>,
          document.body,
        )}
    </div>
  );
}

/** One `[config]` row: input, the platform fallback, and the range error. */
function ConfigNumberField({
  label,
  desc,
  fallback,
  value,
  error,
  onChange,
  disabled,
}: {
  label: string;
  desc: string;
  fallback: string;
  value: string;
  error: "range" | "integer" | null;
  onChange: (v: string) => void;
  disabled?: boolean;
}) {
  const { t } = useTranslation();
  return (
    <div>
      <div className="flex items-center justify-between gap-3">
        <label className="text-xs font-medium text-text-tertiary">{label}</label>
        <span className="text-10 text-text-tertiary">
          {t("createWizard.configDefault", { value: fallback })}
        </span>
      </div>
      <StyledInput
        type="text"
        inputMode="decimal"
        value={value}
        onChange={(e) => onChange(e.target.value)}
        aria-label={label}
        aria-invalid={!!error || undefined}
        className={cn(error && "border-danger-border")}
        disabled={disabled}
      />
      <p className={cn("mt-1 text-10", error ? "text-danger-icon" : "text-text-tertiary")}>
        {error === "range"
          ? t("createWizard.issueConfigRange")
          : error === "integer"
            ? t("createWizard.issueConfigInteger")
            : desc}
      </p>
    </div>
  );
}

/** Red / yellow block of problems. Never a dialog — these do not interrupt. */
function IssueList({ tone, title, items }: { tone: "danger" | "warning"; title: string; items: string[] }) {
  return (
    <div className="space-y-1">
      <div className="flex items-center gap-1.5">
        <Badge tone={tone}>{title}</Badge>
      </div>
      <ul className="list-disc space-y-0.5 pl-4">
        {items.map((item, i) => (
          <li key={`${i}-${item}`} className="text-10 text-text-tertiary">
            {item}
          </li>
        ))}
      </ul>
    </div>
  );
}

/**
 * Skills drop zone + rows.
 *
 * Split out only for readability: the row shows three things the wizard needs
 * while the user can still act on them — the parsed name, the skill's
 * `tool_deps`, and whether step 3 left one of those deps unreachable.
 */
function SkillDropzone({
  rows,
  onAdd,
  onRemove,
  disabled,
  undeclared,
}: {
  rows: SkillRow[];
  onAdd: (files: File[]) => Promise<void>;
  onRemove: (uid: string) => void;
  disabled?: boolean;
  undeclared: Array<{ skill: string; tool: string }>;
}) {
  const { t } = useTranslation();
  const fileInputRef = useRef<HTMLInputElement>(null);
  const [dragging, setDragging] = useState(false);

  const pick = async (fileList: FileList | null) => {
    const files = Array.from(fileList ?? []).filter((f) => f.name.toLowerCase().endsWith(".zip"));
    if (files.length > 0) await onAdd(files);
  };

  return (
    <div className="space-y-2">
      <div
        role="button"
        tabIndex={0}
        aria-label={t("createWizard.skillsDropzonePrompt")}
        onClick={() => !disabled && fileInputRef.current?.click()}
        onKeyDown={(e) => {
          if ((e.key === "Enter" || e.key === " ") && !disabled) {
            e.preventDefault();
            fileInputRef.current?.click();
          }
        }}
        onDragOver={(e) => {
          e.preventDefault();
          if (!disabled) setDragging(true);
        }}
        onDragLeave={() => setDragging(false)}
        onDrop={async (e) => {
          e.preventDefault();
          setDragging(false);
          if (!disabled) await pick(e.dataTransfer.files);
        }}
        className={cn(
          "flex cursor-pointer items-center justify-center rounded-md border border-dashed px-4 py-6 text-center text-xs",
          dragging
            ? "border-[var(--color-accent)] bg-[var(--color-accent)]/5 text-[var(--color-accent)]"
            : "border-border-outer text-text-tertiary hover:border-[var(--color-accent)]",
          disabled && "cursor-not-allowed opacity-50",
        )}
      >
        {t("createWizard.skillsDropzonePrompt")}
      </div>
      <input
        ref={fileInputRef}
        type="file"
        accept=".zip"
        multiple
        className="hidden"
        onChange={(e) => {
          void pick(e.target.files);
          // Allow re-picking the same file after a failed parse.
          e.target.value = "";
        }}
      />

      {rows.map((row) => {
        const missing = row.entry
          ? undeclared.filter((u) => u.skill === row.entry!.name)
          : [];
        return (
          <div
            key={row.uid}
            className="flex items-start justify-between gap-2 rounded-md border border-border-divider px-3 py-2"
          >
            <div className="min-w-0 flex-1">
              <p className="truncate font-mono text-11 font-medium text-text-secondary">
                {row.entry?.name ?? row.fileName}
                {row.status === "parsing" && (
                  <Loader2 className="ml-1 inline h-3 w-3 animate-spin text-text-tertiary" />
                )}
              </p>
              {row.status === "error" ? (
                <p className="text-10 text-danger-icon">{row.error}</p>
              ) : row.entry ? (
                <>
                  <p className="truncate text-10 text-text-tertiary">{row.entry.description}</p>
                  {row.entry.toolDeps.length > 0 && (
                    <p className="text-10 text-text-tertiary">
                      {t("createWizard.skillDeps", { tools: row.entry.toolDeps.join(" · ") })}
                      {missing.length > 0 && (
                        <span className="ml-1 text-[var(--color-warning)]">
                          {t("createWizard.skillDepsUndeclared")}
                        </span>
                      )}
                    </p>
                  )}
                </>
              ) : null}
            </div>
            <button
              type="button"
              aria-label={t("createWizard.removeSkillAriaLabel")}
              onClick={() => onRemove(row.uid)}
              disabled={disabled}
              className="p-1 text-text-tertiary hover:text-danger-icon disabled:opacity-50"
            >
              <XIcon className="h-3.5 w-3.5" />
            </button>
          </div>
        );
      })}
    </div>
  );
}

/** Display name for a platform-hosted MCP id (`pm` / `doc` / `memory`). */
function hostedLabel(id: string, t: (key: string) => string): string {
  switch (id) {
    case "pm":
      return t("createWizard.mcpHostedPm");
    case "doc":
      return t("createWizard.mcpHostedDoc");
    case "memory":
      return t("createWizard.mcpHostedMemory");
    default:
      return id;
  }
}

/** Translated message for a step gate, or `null` if the code has no copy. */
function issueText(issue: StepIssue, t: (key: string, opts?: Record<string, unknown>) => string): string | null {
  switch (issue) {
    case "agentIdInvalid":
      return t("createWizard.issueAgentIdInvalid");
    case "nameMissing":
      return t("createWizard.issueNameMissing");
    case "tooManyLabels":
      return t("createWizard.issueTooManyLabels", { max: MAX_LABELS });
    case "configRange":
      return t("createWizard.issueConfigRange");
    case "configInteger":
      return t("createWizard.issueConfigInteger");
    case "capabilityActionInvalid":
      return t("createWizard.issueCapabilityActionInvalid");
    case "capabilityActionDuplicate":
      return t("createWizard.issueCapabilityActionDuplicate");
    case "capabilitySchemaInvalid":
      return t("createWizard.issueCapabilitySchemaInvalid");
    case "skillsUnparsed":
      return t("createWizard.issueSkillsUnparsed");
    default:
      return null;
  }
}