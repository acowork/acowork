//! Session control plane over Gateway HTTP (ADR-076 §决策 4).
//!
//! These four operations used to be published as MQTT control commands
//! through the Tauri `mqtt_publish_control` command, which the Desktop
//! sent straight to the broker. That path carries no identity — the broker
//! cannot stamp one — so the Gateway could not authenticate the caller and
//! the Runtime could not record or check a session's owner. They now go
//! through the Gateway's authenticated HTTP API, which forwards the
//! resolved account as a header on the reverse proxy.
//!
//! (`create_session` could not return the new id over MQTT either; the
//! HTTP response carries it. The Desktop still waits for the
//! `session_created` event, so behaviour is unchanged there.)

import { getGatewayUrl } from "./config";
import { with503Retry, WRITE_503_RETRY } from "./httpRetry";
import { log } from "./logger";
import { NOT_AUTHORIZED, permissionMessage } from "./api-error";
// Type-only: the policy shape is owned by the semantic layer (toolInventory),
// and a `import type` edge carries no runtime dependency, so this module keeps
// its one-way "control plane transport" role.
import type { WireSessionToolPolicy } from "./toolInventory";

/**
 * A control-plane call the Gateway refused on authorization grounds
 * (403 `not_authorized`) or because the resource is filtered away from
 * this account (404 — ADR-087 D5 answers 404 rather than 403 so a
 * private agent's existence is not leaked).
 *
 * Carrying the status as a field (instead of only embedding
 * `HTTP 404` in the message) lets callers distinguish "you may not use
 * this agent" from a transient network/503 failure and render a reason
 * instead of an endless loading state.
 */
export class SessionAccessError extends Error {
  constructor(
    readonly status: number,
    readonly agentId: string,
    message: string,
    /** For 403: the capability tier that refused (`use`/`manage`/…). */
    readonly required?: string,
  ) {
    super(message);
    this.name = "SessionAccessError";
  }
}

/** Did this failure mean "the Gateway refused you", not "try again later"? */
export function isAccessDenied(err: unknown): boolean {
  return err instanceof SessionAccessError && (err.status === 403 || err.status === 404);
}

async function controlRequest(
  method: "POST" | "DELETE" | "PUT",
  path: string,
  body?: unknown,
): Promise<void> {
  const resp = await controlFetch(method, path, body);
  if (!resp.ok) await throwControlFailure(resp, path);
}

/**
 * The one transport behind every control-plane call: 503 retry + identity
 * headers. Callers own the response handling, so both the void-returning
 * writers above and the JSON-returning readers below share the same retry and
 * failure mapping.
 */
function controlFetch(
  method: "GET" | "POST" | "DELETE" | "PUT",
  path: string,
  body?: unknown,
): Promise<Response> {
  // Bug B v3: the Runtime's `session manager not ready` window (between
  // Gateway discovering an agent and its HTTP port landing in the reverse
  // proxy) makes every control op 503 for a second or two. Retry inside
  // the shared helper so all six callers recover transparently instead of
  // each logging a hard error.
  return with503Retry(
    () =>
      fetch(`${getGatewayUrl()}${path}`, {
        method,
        headers: body === undefined ? undefined : { "content-type": "application/json" },
        body: body === undefined ? undefined : JSON.stringify(body),
      }),
    { policy: WRITE_503_RETRY, tag: `session-control ${method} ${path}`, logger: log },
  );
}

/** Map a non-2xx control-plane response onto `SessionAccessError` / `Error`. */
async function throwControlFailure(resp: Response, path: string): Promise<never> {
  const text = await resp.text();
  // 401/403 = authenticated but not authorized; 404 = the resource is
  // not visible to this account (ADR-087 D5). Both are terminal for
  // this agent — a retry cannot help.
  if (resp.status === 401 || resp.status === 403 || resp.status === 404) {
    const agentId = path.split("/")[3] ?? "";
    // ADR-087 D5.3: the Gateway denial is a flat JSON body — extract
    // the refusing tier so callers render "需要使用权/管理权" instead
    // of a raw `HTTP 403: {"error":"forbidden",…}` dump.
    let required: string | undefined;
    try {
      const body = JSON.parse(text) as { code?: string; required?: string };
      if (body?.code === NOT_AUTHORIZED && typeof body.required === "string") {
        required = body.required;
      }
    } catch {
      /* non-JSON denial — fall through to the raw text */
    }
    const message =
      resp.status === 403 && required !== undefined
        ? permissionMessage(required)
        : `HTTP ${resp.status}: ${text}`;
    throw new SessionAccessError(resp.status, agentId, message, required);
  }
  throw new Error(`HTTP ${resp.status}: ${text}`);
}

/**
 * `POST /api/agents/{id}/sessions` — the new session is owned by the caller.
 *
 * `chat_session_id` (ADR-099) binds the session to a Chat session, the same
 * pair the router's `dispatch(new)` stamps. The Runtime checks it against the
 * caller's Gateway-injected Chat membership and skips the binding (never the
 * creation) when the caller is not a member of that chat.
 */
export function createSession(
  agentId: string,
  body: { workspace_id?: string; chat_session_id?: string } = {},
): Promise<void> {
  return controlRequest("POST", `/api/agents/${agentId}/sessions`, body);
}

/** `POST /api/agents/{id}/sessions/{sid}/open` — ADR-038 activation, idempotent. */
export function openSession(agentId: string, sessionId: string): Promise<void> {
  return controlRequest("POST", `/api/agents/${agentId}/sessions/${sessionId}/open`);
}

/**
 * `GET /api/agents/{id}/sessions/{sid}` — is this session still there?
 *
 * Used by the Chat surfaces before a "view run" drill: the message's exec
 * pointer outlives the session it names (design 27 §5.5.5), and opening a
 * deleted session cold would strand the user on an empty exec tab whose
 * every load fails into the retry banner.
 *
 * Only a definitive 404 answers `false`. The Runtime returns 404 exactly
 * when the session has neither persisted meta nor a live snapshot — i.e. it
 * was deleted — while a stopped/booting agent yields 503s and network
 * failures yield none, and those are inconclusive: they answer `true` so a
 * probe hiccup can never block a drill into a session that does exist.
 */
export async function sessionExists(agentId: string, sessionId: string): Promise<boolean> {
  try {
    const resp = await fetch(`${getGatewayUrl()}/api/agents/${agentId}/sessions/${sessionId}`);
    return resp.status !== 404;
  } catch {
    // Inconclusive (no connection / Gateway still booting) — let the jump
    // proceed on the existing best-effort path.
    return true;
  }
}

/**
 * `POST /api/agents/{id}/sessions/{sid}/close` — graceful close.
 *
 * Idempotent on the Runtime side (an already-closed session is a no-op),
 * so callers may fire it unconditionally.
 */
export function closeSession(agentId: string, sessionId: string): Promise<void> {
  return controlRequest("POST", `/api/agents/${agentId}/sessions/${sessionId}/close`);
}

/** `DELETE /api/agents/{id}/sessions/{sid}` — removes the session and its files. */
export function deleteSession(agentId: string, sessionId: string): Promise<void> {
  return controlRequest("DELETE", `/api/agents/${agentId}/sessions/${sessionId}`);
}

/**
 * `DELETE /api/agents/{id}/sessions` — clear every session the caller owns.
 * The Runtime removes each session's meta row (SQLite) and its conversation
 * JSONL file; sessions merely shared with the caller (read-only) survive.
 */
export function clearSessions(agentId: string): Promise<void> {
  return controlRequest("DELETE", `/api/agents/${agentId}/sessions`);
}

/**
 * `PUT /api/agents/{id}/sessions/{sid}/workspace` — switch the session's
 * workspace.
 *
 * ADR-076 §决策 4: replaces the MQTT `workspace_switch` command. This is
 * *not* a `patchSessionConfig({ workspace_id })` call — the config path only
 * rewrites meta, leaving the session's tools pointed at the old directory
 * (see the Runtime-side `route_workspace_switch`).
 */
export function setSessionWorkspace(
  agentId: string,
  sessionId: string,
  workspaceId: string,
): Promise<void> {
  return controlRequest("PUT", `/api/agents/${agentId}/sessions/${sessionId}/workspace`, {
    workspace_id: workspaceId,
  });
}

/**
 * `PUT /api/agents/{id}/sessions/{sid}/config` — partial config update.
 *
 * ADR-076 §决策 4: replaces the MQTT `model_switch`, `reasoning_effort` and
 * `update_session_title` commands. Field names are the backend's
 * `SessionConfigDelta` names (snake_case `reasoning_effort`, not the
 * frontend's camelCase), and absent fields are left untouched.
 */
export function patchSessionConfig(
  agentId: string,
  sessionId: string,
  patch: {
    model?: string;
    provider?: string;
    /** Multi-account: which API key of the provider (empty = first). */
    account_id?: string;
    reasoning_effort?: string;
    title?: string;
    temperature?: number;
    context_window?: number;
    /** Per-session shell approval override. `""` clears it (inherit the agent). */
    shell_approval_threshold?: string;
  },
): Promise<void> {
  return controlRequest("PUT", `/api/agents/${agentId}/sessions/${sessionId}/config`, patch);
}

/**
 * What the shell command approval actually is for this session, and where it
 * came from.
 *
 * `GET /sessions/{sid}/config` only carries the session's own override, and an
 * untouched session has none — which the menu must not render as "nothing
 * chosen". So a session without an override reads the agent's setting off
 * `GET /api/agents/{id}/config` (the same envelope the Bot Setup panel edits)
 * and shows that, falling back to the runtime default (`high`) when neither
 * layer has an opinion. `overridden` is what the header's reset arrow keys on.
 *
 * Both layers are read: the session's own override first, and only when the
 * session has none the agent's setting off `GET /api/agents/{id}/config` (the
 * same envelope the Bot Setup panel edits), falling back to the runtime default
 * (`high`) when neither has an opinion. `overridden` is what the header's reset
 * arrow keys on.
 *
 * A failed *session* read throws — this is a security-relevant control, and
 * rendering the agent's value or `high` in its place would be a lie about what
 * the run enforces. The agent-level read is best-effort by contrast: its only
 * job is to label the row, and the menu must still open if it fails.
 */
export async function getEffectiveShellApproval(
  agentId: string,
  sessionId: string,
): Promise<{ value: string; overridden: boolean }> {
  const path = `/api/agents/${agentId}/sessions/${sessionId}/config`;
  const resp = await controlFetch("GET", path);
  if (!resp.ok) await throwControlFailure(resp, path);
  const data = (await resp.json()) as { shell_approval_threshold?: string | null };
  if (data.shell_approval_threshold) {
    return { value: data.shell_approval_threshold, overridden: true };
  }
  try {
    const agentResp = await controlFetch("GET", `/api/agents/${agentId}/config`);
    if (agentResp.ok) {
      const envelope = (await agentResp.json()) as {
        config?: { shell_approval_threshold?: string | null };
      };
      const raw = envelope?.config?.shell_approval_threshold;
      if (typeof raw === "string" && raw) return { value: raw, overridden: false };
    }
  } catch {
    /* the row falls back to the runtime default */
  }
  return { value: "high", overridden: false };
}

/**
 * The model a NEW round of this agent starts on, read off the agent's own
 * config (`GET /api/agents/{id}/config` → `default_model` /
 * `default_provider` / `default_reasoning_effort`, ADR-110) — the same
 * envelope the Bot Setup panel edits.
 *
 * Best-effort by contract: a failed or opinion-less read returns `null` and
 * the caller keeps its own fallback chain (a composer must still open when
 * this fails). This replaces the per-agent `GET /api/agents/{id}/model`
 * read, which has been a dead stub since ADR-033 (it answers empty strings
 * unconditionally), so a Chat session with no draft pick never resolved a
 * model — and with it never showed the reasoning control.
 */
export async function getAgentModelDefaults(
  agentId: string,
): Promise<{ model: string; provider: string; reasoningEffort?: string } | null> {
  try {
    const resp = await controlFetch("GET", `/api/agents/${agentId}/config`);
    if (!resp.ok) return null;
    const envelope = (await resp.json()) as {
      config?: {
        default_model?: string | null;
        default_provider?: string | null;
        default_reasoning_effort?: string | null;
      } | null;
    };
    const cfg = envelope?.config;
    const model = typeof cfg?.default_model === "string" ? cfg.default_model.trim() : "";
    if (!model) return null;
    const provider =
      typeof cfg?.default_provider === "string" ? cfg.default_provider.trim() : "";
    const reasoningEffort =
      typeof cfg?.default_reasoning_effort === "string" &&
      cfg.default_reasoning_effort.trim()
        ? cfg.default_reasoning_effort.trim().toLowerCase()
        : undefined;
    return { model, provider, reasoningEffort };
  } catch {
    /* the caller falls back to its own chain */
    return null;
  }
}

/**
 * `GET /api/agents/{id}/sessions/{sid}/tool-policy` — the session layer of the
 * two-layer tool switch (ADR-109).
 *
 * Returns the **wire** shape: `null` when the session has never been trimmed
 * (it inherits the agent layer), otherwise the raw JSON, which may carry empty
 * groups or duplicates the store normalises away. Normalisation is the semantic
 * layer's job ([toolInventory](lib/toolInventory.ts)), not the transport's.
 */
export async function getSessionToolPolicy(
  agentId: string,
  sessionId: string,
): Promise<WireSessionToolPolicy | null> {
  const path = `/api/agents/${agentId}/sessions/${sessionId}/tool-policy`;
  const resp = await controlFetch("GET", path);
  if (!resp.ok) await throwControlFailure(resp, path);
  const data = (await resp.json()) as {
    tool_policy?: WireSessionToolPolicy | null;
  };
  return data.tool_policy ?? null;
}

/**
 * `PUT /api/agents/{id}/sessions/{sid}/tool-policy` — replace the session
 * layer. `null` clears it (back to inheriting the agent layer).
 *
 * Replace-not-patch on purpose: the caller sends the complete policy, so a
 * retry of the same body cannot compound, and returning the Runtime's echo
 * (it normalises an all-empty policy back to `null`) lets the caller reconcile.
 */
export async function putSessionToolPolicy(
  agentId: string,
  sessionId: string,
  policy: WireSessionToolPolicy | null,
): Promise<WireSessionToolPolicy | null> {
  const path = `/api/agents/${agentId}/sessions/${sessionId}/tool-policy`;
  const resp = await controlFetch("PUT", path, { tool_policy: policy });
  if (!resp.ok) await throwControlFailure(resp, path);
  const data = (await resp.json()) as {
    tool_policy?: WireSessionToolPolicy | null;
  };
  return data.tool_policy ?? null;
}

/**
 * `PUT /api/agents/{id}/sessions/{sid}/visibility` — share or unshare.
 *
 * `null` clears the field, restoring the public default (ADR-076 §决策 4:
 * absent means public, so an unshared-but-unset session is the same state
 * as a fresh one). Not yet wired to any UI — the toggle is reserved.
 */
export function setSessionVisibility(
  agentId: string,
  sessionId: string,
  visibility: "public" | "private" | null,
): Promise<void> {
  return controlRequest("PUT", `/api/agents/${agentId}/sessions/${sessionId}/visibility`, {
    visibility,
  });
}

// ─────────────────────────────────────────────────────────────────────
// Session *actions* (ADR-076 §决策 4, second wave)
//
// These eight calls used to be `invoke("mqtt_publish_control", …)`, which
// published straight to the broker. That path carries no identity, so
// anyone able to reach the broker could drive another account's session —
// including approving a risky tool call (`approved: true`), which is
// arbitrary command execution. They now go through the Gateway's
// authenticated HTTP API like the lifecycle calls above.
//
// The HTTP response only acknowledges routing (202): the action's outcome
// still arrives on the MQTT event plane, so callers keep treating these as
// fire-and-forget, exactly as before.
// ─────────────────────────────────────────────────────────────────────

/** `CompressType::SUMMARY` — the value the context-usage menu sends. */
export const COMPRESS_SUMMARY = 1;

/** `CompressType::CANCEL` (ADR-083) — abort the in-flight context compaction.
 *  Same endpoint as `SUMMARY`; the Runtime routes the `compress_type` to the
 *  running compaction's cancel handle. */
export const COMPRESS_CANCEL = 3;

/** `POST .../sessions/{sid}/messages` — send a user chat message. */
export function sendMessage(
  agentId: string,
  sessionId: string,
  body: {
    content: string;
    message_id: string;
    /** ADR-106 revision (2026-11-16): the id of the Chat row this surface has
     *  already written with the same words (the execution composer's mirror
     *  of a bound session's FIRST message). The Runtime honors it only for
     *  the first round of a chat-bound session; a round without the claim —
     *  or without a mirror — stays unthreaded, exactly as before. */
    chat_trigger_row_id?: string;
    /** Slash-command *name* only; the Runtime resolves the instructions. */
    command?: string;
    /** Opaque JSON string (not an object) — the Runtime parses it. */
    params_json?: string;
    /** One-step send: this message was typed into a surface that was showing a
     *  running turn, and it should take effect now instead of after that turn
     *  finishes. The Runtime hands the message over FIRST and only then aborts
     *  the turn that was running when the message arrived, so the message
     *  itself is never the casualty. Omitted = the plain "becomes the next
     *  turn" semantic (mobile and every older client). */
    interrupt?: boolean;
  },
): Promise<void> {
  return controlRequest("POST", `/api/agents/${agentId}/sessions/${sessionId}/messages`, body);
}

/** `POST .../sessions/{sid}/stop` — interrupt the current generation. */
export function stopSession(
  agentId: string,
  sessionId: string,
  reason = "user_requested",
): Promise<void> {
  return controlRequest("POST", `/api/agents/${agentId}/sessions/${sessionId}/stop`, { reason });
}

/** `POST .../sessions/{sid}/continue` — resume after an iteration-limit pause. */
export function continueSession(
  agentId: string,
  sessionId: string,
  reason = "user_requested",
): Promise<void> {
  return controlRequest("POST", `/api/agents/${agentId}/sessions/${sessionId}/continue`, {
    reason,
  });
}

/**
 * `POST .../sessions/{sid}/approval` — the user's tool-risk decision.
 *
 * This is the call that used to be spoofable over MQTT.
 */
export function sendApproval(
  agentId: string,
  sessionId: string,
  body: {
    request_id: string;
    approved: boolean;
    allow_all_session?: boolean;
    reason?: string;
  },
): Promise<void> {
  return controlRequest("POST", `/api/agents/${agentId}/sessions/${sessionId}/approval`, body);
}

/** `POST .../sessions/{sid}/answer` — answer an `ask_user_question` prompt. */
export function sendAnswer(
  agentId: string,
  sessionId: string,
  body: { request_id: string; answer: string },
): Promise<void> {
  return controlRequest("POST", `/api/agents/${agentId}/sessions/${sessionId}/answer`, body);
}

/**
 * `POST .../sessions/{sid}/cancel-tool` — ADR-045: abort a single in-flight
 * tool. The surrounding iteration continues; an unknown `tool_call_id` is a
 * no-op (race against natural completion).
 */
export function cancelTool(
  agentId: string,
  sessionId: string,
  toolCallId: string,
): Promise<void> {
  return controlRequest("POST", `/api/agents/${agentId}/sessions/${sessionId}/cancel-tool`, {
    tool_call_id: toolCallId,
  });
}

/**
 * `POST .../sessions/{sid}/retry` — re-run the last turn in place.
 *
 * Body-less on purpose: the words and `message_id` come from the Runtime's own
 * transcript, so this cannot become a second, different question. Changing the
 * model first is a separate `PUT .../config`; the two facts stay independent,
 * which is why the error banner can offer "Retry" and "Switch model" as two
 * buttons instead of one ambiguous one.
 */
export function retryTurn(agentId: string, sessionId: string): Promise<void> {
  return controlRequest("POST", `/api/agents/${agentId}/sessions/${sessionId}/retry`);
}

/** `POST .../sessions/{sid}/compress` — user-initiated context compression. */
export function compressSession(
  agentId: string,
  sessionId: string,
  compressType: number = COMPRESS_SUMMARY,
): Promise<void> {
  return controlRequest("POST", `/api/agents/${agentId}/sessions/${sessionId}/compress`, {
    compress_type: compressType,
  });
}
