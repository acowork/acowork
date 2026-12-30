/**
 * GroupRouteCard — the group's **auto-route switch** and its custom routing
 * notes as a settings card (ADR-137 D1 / D3), sharing the right-panel card
 * grammar (`ListBox` box card + `ExpandableRow` collapsible header) with the
 * sibling members card.
 *
 * Off: an un-addressed human message is archived and only humans reply. On:
 * a one-bot group delivers it straight to that bot; a multi-bot group runs
 * one routing judgement, which only ADVISES — the author gets a card naming a
 * bot, and nothing is delivered until they click (ADR-106 D6). Whether a card
 * is offered at all is the judgement's call, steered by the prompt: a fixed
 * built-in part the group cannot edit, plus the group's own notes, which it
 * can (≤ `ROUTE_PROMPT_MAX_CHARS`). The prompt never changes the output
 * format, the candidate list, or who decides.
 *
 * The facts live on the session row (`acowork-user`, `chat-sessions/{id}/route`)
 * and the STORE validates every write (kind is a group, caller is a
 * participant, caller is owner-or-admin, prompt length). The card mirrors the
 * server's `editable` answer instead of re-deriving the governance rule —
 * one authority, no drift (ADR-098 covenant: read open to every member, write
 * owner-or-admin).
 */
import { useCallback, useEffect, useRef, useState } from "react";
import { Loader2 } from "lucide-react";
import { useTranslation } from "../../i18n/useTranslation";
import { useAuthStore } from "../../stores/authStore";
import { getGatewayUrl } from "../../lib/config";
import { ROUTE_PROMPT_MAX_CHARS } from "../../lib/routePrompt";
import { showToast } from "../common/ToastProvider";
import { ListBox, ExpandableRow } from "../common/list";
import { Switch } from "../common/Switch";

interface RouteResponse {
  auto_route: boolean;
  route_prompt: string | null;
  default_prompt: string;
  editable: boolean;
}

async function loadRoute(sessionId: string): Promise<RouteResponse> {
  const token = useAuthStore.getState().accessToken;
  const resp = await fetch(
    `${getGatewayUrl()}/api/chat-sessions/${encodeURIComponent(sessionId)}/route`,
    {
      headers: token ? { Authorization: `Bearer ${token}` } : {},
    },
  );
  if (!resp.ok) throw new Error(`GET route -> ${resp.status}`);
  return resp.json();
}

/** Whole-value replace: `{"auto_route": bool, "route_prompt": string | null}`. */
async function saveRoute(
  sessionId: string,
  autoRoute: boolean,
  routePrompt: string | null,
): Promise<RouteResponse> {
  const token = useAuthStore.getState().accessToken;
  const resp = await fetch(
    `${getGatewayUrl()}/api/chat-sessions/${encodeURIComponent(sessionId)}/route`,
    {
    method: "PUT",
    headers: {
      "Content-Type": "application/json",
      ...(token ? { Authorization: `Bearer ${token}` } : {}),
    },
    body: JSON.stringify({ auto_route: autoRoute, route_prompt: routePrompt }),
  });
  if (!resp.ok) throw new Error(`PUT route -> ${resp.status}`);
  return resp.json();
}

/** A blank prompt means "the built-in default alone". */
const normalize = (prompt: string): string | null => {
  const trimmed = prompt.trim();
  return trimmed ? trimmed : null;
};

export function GroupRouteCard({ sessionId }: { sessionId: string }) {
  const { t } = useTranslation();
  const [autoRoute, setAutoRoute] = useState(false);
  const [routePrompt, setRoutePrompt] = useState<string | null>(null);
  const [defaultPrompt, setDefaultPrompt] = useState("");
  const [editable, setEditable] = useState(false);
  const [loading, setLoading] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [open, setOpen] = useState(true);
  const [showDefault, setShowDefault] = useState(false);
  /** The textarea's live text; saved only by the explicit save. */
  const [draft, setDraft] = useState("");
  /** The load the panel is on: a response from an earlier group (or an earlier
   *  retry) lands only while it is still the current one. */
  const loadSeq = useRef(0);

  const adopt = useCallback((data: RouteResponse) => {
    setAutoRoute(!!data.auto_route);
    setRoutePrompt(data.route_prompt ?? null);
    setDefaultPrompt(data.default_prompt ?? "");
    setDraft(data.route_prompt ?? "");
  }, []);

  const load = useCallback(async () => {
    if (!sessionId) return;
    const seq = ++loadSeq.current;
    setLoading(true);
    setError(null);
    // Drop the previous group's answer before the new GET lands, so a slow
    // response never shows one group's switch (or rights) on another.
    setAutoRoute(false);
    setEditable(false);
    try {
      const data = await loadRoute(sessionId);
      if (seq !== loadSeq.current) return;
      adopt(data);
      setEditable(!!data.editable);
    } catch (cause) {
      if (seq !== loadSeq.current) return;
      setError(cause instanceof Error ? cause.message : String(cause));
    } finally {
      if (seq === loadSeq.current) setLoading(false);
    }
  }, [sessionId, adopt]);

  useEffect(() => {
    void load();
    // A group switched away mid-flight must not adopt the late answer.
    return () => {
      loadSeq.current += 1;
    };
  }, [load]);

  const write = async (nextRoute: boolean, nextPrompt: string | null) => {
    setBusy(true);
    try {
      const data = await saveRoute(sessionId, nextRoute, nextPrompt);
      adopt(data);
      showToast({ type: "success", message: t("groupRoute.saved") });
    } catch (cause) {
      // Keep the server's answer: a refused write must not leave the panel
      // claiming the change landed.
      showToast({
        type: "error",
        message: `${t("groupRoute.saveFailed")} (${
          cause instanceof Error ? cause.message : String(cause)
        })`,
      });
      await load();
    } finally {
      setBusy(false);
    }
  };

  const dirty = normalize(draft) !== routePrompt;
  const tooLong = draft.length > ROUTE_PROMPT_MAX_CHARS;
  const canEdit = editable && !busy && !loading;

  return (
    <ListBox dividers={false} className="mt-3" data-testid="group-route">
      <ExpandableRow
        open={open}
        onToggle={() => setOpen((v) => !v)}
        title={t("groupRoute.title")}
        ariaLabel={t("groupRoute.title")}
        meta={
          loading || error ? null : (
            <span
              className="shrink-0 rounded-full bg-panel-inset px-1.5 py-0.5 text-10 text-text-tertiary"
              data-testid="group-route-state"
            >
              {t(autoRoute ? "groupRoute.stateOn" : "groupRoute.stateOff")}
            </span>
          )
        }
        bodyClassName="rounded-b-md border-t border-border-divider bg-panel-inset px-3 py-3"
      >
        {loading ? (
          <div className="flex items-center justify-center py-4 text-text-tertiary">
            <Loader2 className="h-3.5 w-3.5 animate-spin" />
          </div>
        ) : error ? (
          <p className="text-10 text-danger-icon">{error}</p>
        ) : (
          <div className="space-y-2">
            <Switch
              size="sm"
              checked={autoRoute}
              disabled={!canEdit}
              onChange={(on) => void write(on, routePrompt)}
              aria-label={t("groupRoute.switchLabel")}
              data-testid="group-route-switch"
            />
            <p className="text-10 leading-relaxed text-text-tertiary">
              {t(
                editable
                  ? autoRoute
                    ? "groupRoute.hintOn"
                    : "groupRoute.hintOff"
                  : "groupRoute.readOnlyHint",
              )}
            </p>
            {autoRoute && (
              <div className="space-y-1.5 pt-1">
                <div className="flex items-center justify-between gap-2">
                  <span className="text-10 font-medium text-text-secondary">
                    {t("groupRoute.promptLabel")}
                  </span>
                  <button
                    type="button"
                    disabled={!canEdit}
                    onClick={() => setShowDefault((v) => !v)}
                    className="rounded px-1 py-0.5 text-10 text-text-tertiary transition-colors hover:bg-[var(--color-accent)]/10 hover:text-text-secondary disabled:cursor-default disabled:opacity-50"
                  >
                    {t(showDefault ? "groupRoute.hideDefault" : "groupRoute.showDefault")}
                  </button>
                </div>
                <textarea
                  value={draft}
                  disabled={!canEdit}
                  maxLength={ROUTE_PROMPT_MAX_CHARS + 1}
                  rows={3}
                  onChange={(e) => setDraft(e.target.value)}
                  aria-label={t("groupRoute.promptLabel")}
                  data-testid="group-route-prompt"
                  className="w-full resize-y rounded border border-border-divider bg-surface px-2 py-1.5 text-11 text-text outline-none transition-colors focus:border-[var(--color-accent)] disabled:cursor-default disabled:opacity-60"
                />
                {showDefault && (
                  <pre
                    data-testid="group-route-default-prompt"
                    className="whitespace-pre-wrap rounded border border-border-divider bg-surface px-2 py-1.5 font-mono text-10 leading-relaxed text-text-tertiary"
                  >
                    {defaultPrompt}
                  </pre>
                )}
                <p className="text-10 leading-relaxed text-text-tertiary">
                  {t("groupRoute.promptHint")} ({draft.length}/{ROUTE_PROMPT_MAX_CHARS})
                </p>
                {tooLong && (
                  <p className="text-10 text-danger-icon">{t("groupRoute.tooLong")}</p>
                )}
                <div className="flex items-center justify-end gap-2 pt-0.5">
                  {dirty && (
                    <button
                      type="button"
                      disabled={!canEdit}
                      onClick={() => setDraft(routePrompt ?? "")}
                      className="rounded px-2 py-0.5 text-10 text-text-secondary transition-colors hover:bg-[var(--color-accent)]/10 disabled:opacity-50"
                    >
                      {t("groupRoute.cancel")}
                    </button>
                  )}
                  {dirty && !tooLong && (
                    <button
                      type="button"
                      disabled={!canEdit}
                      onClick={() => void write(true, normalize(draft))}
                      data-testid="group-route-save"
                      className="rounded bg-[var(--color-accent)] px-2 py-0.5 text-10 text-white transition-opacity hover:opacity-90 disabled:opacity-50"
                    >
                      {t("groupRoute.save")}
                    </button>
                  )}
                  {routePrompt && !dirty && (
                    <button
                      type="button"
                      disabled={!canEdit}
                      onClick={() => void write(true, null)}
                      data-testid="group-route-restore"
                      title={t("groupRoute.restoreTitle")}
                      className="rounded px-2 py-0.5 text-10 text-text-secondary transition-colors hover:bg-[var(--color-accent)]/10 disabled:opacity-50"
                    >
                      {t("groupRoute.restoreDefault")}
                    </button>
                  )}
                </div>
              </div>
            )}
            {/* ADR-137 D11: the disclosure sits by the switch and is shown
                before the switch is ever flipped — the switch writes on
                change, so a notice that only appears once on comes too late. */}
            <p className="text-10 leading-relaxed text-text-tertiary">
              {t("groupRoute.privacy")}
            </p>
          </div>
        )}
      </ExpandableRow>
    </ListBox>
  );
}
