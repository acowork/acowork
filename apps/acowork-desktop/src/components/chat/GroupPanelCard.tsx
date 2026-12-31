/**
 * GroupPanelCard — the group's **多 Bot 协作** (host — participants) settings
 * (ADR-138 D4 / D6), the same right-panel card grammar as its sibling
 * [GroupRouteCard](GroupRouteCard.tsx): a `ListBox` box card with an
 * `ExpandableRow` collapsible header.
 *
 * Off (the default): an `@` naming several bots is the N-way fan-out it has
 * always been. On: the first named bot HOSTS a topic and the rest take part —
 * only the host is delivered to, and it asks the others itself.
 *
 * Three facts: the switch, the **soft** round hint (a number in the host's
 * prompt, never a cap — nothing counts rounds against it) and the group's own
 * collaboration rules (≤ the server's `prompt_max_chars`), appended to the
 * built-in ones.
 *
 * The facts live on the session row (`acowork-user`,
 * `chat-sessions/{id}/panel`) and the STORE validates every write. The card
 * mirrors the server's `editable` answer instead of re-deriving the governance
 * rule — one authority, no drift (ADR-098 covenant: read open to every member,
 * write owner-or-admin).
 */
import { useCallback, useEffect, useRef, useState } from "react";
import { Loader2 } from "lucide-react";
import { useTranslation } from "../../i18n/useTranslation";
import { useAuthStore } from "../../stores/authStore";
import { getGatewayUrl } from "../../lib/config";
import { showToast } from "../common/ToastProvider";
import { ListBox, ExpandableRow } from "../common/list";
import { Switch } from "../common/Switch";

interface PanelResponse {
  panel_enabled: boolean;
  panel_rounds_hint: number;
  panel_prompt: string | null;
  default_rounds_hint: number;
  prompt_max_chars: number;
  editable: boolean;
}

async function loadPanel(sessionId: string): Promise<PanelResponse> {
  const token = useAuthStore.getState().accessToken;
  const resp = await fetch(
    `${getGatewayUrl()}/api/chat-sessions/${encodeURIComponent(sessionId)}/panel`,
    {
      headers: token ? { Authorization: `Bearer ${token}` } : {},
    },
  );
  if (!resp.ok) throw new Error(`GET panel -> ${resp.status}`);
  return resp.json();
}

/** Whole-value replace: `{panel_enabled, panel_rounds_hint, panel_prompt}`. */
async function savePanel(
  sessionId: string,
  panelEnabled: boolean,
  roundsHint: number,
  panelPrompt: string | null,
): Promise<PanelResponse> {
  const token = useAuthStore.getState().accessToken;
  const resp = await fetch(
    `${getGatewayUrl()}/api/chat-sessions/${encodeURIComponent(sessionId)}/panel`,
    {
      method: "PUT",
      headers: {
        "Content-Type": "application/json",
        ...(token ? { Authorization: `Bearer ${token}` } : {}),
      },
      body: JSON.stringify({
        panel_enabled: panelEnabled,
        panel_rounds_hint: roundsHint,
        panel_prompt: panelPrompt,
      }),
    },
  );
  if (!resp.ok) throw new Error(`PUT panel -> ${resp.status}`);
  return resp.json();
}

/** A blank prompt means "the built-in rules alone". */
const normalize = (prompt: string): string | null => {
  const trimmed = prompt.trim();
  return trimmed ? trimmed : null;
};

export function GroupPanelCard({ sessionId }: { sessionId: string }) {
  const { t } = useTranslation();
  const [enabled, setEnabled] = useState(false);
  const [roundsHint, setRoundsHint] = useState(0);
  const [panelPrompt, setPanelPrompt] = useState<string | null>(null);
  const [defaultRounds, setDefaultRounds] = useState(0);
  const [maxChars, setMaxChars] = useState(0);
  const [editable, setEditable] = useState(false);
  const [loading, setLoading] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [open, setOpen] = useState(true);
  /** The textarea's live text and the hint's live number; saved only by the
   *  explicit save, so half-typed input never rewrites the group. */
  const [draft, setDraft] = useState("");
  const [hintDraft, setHintDraft] = useState("");
  /** The load the panel is on: a response from an earlier group (or an earlier
   *  retry) lands only while it is still the current one. */
  const loadSeq = useRef(0);

  const adopt = useCallback((data: PanelResponse) => {
    setEnabled(!!data.panel_enabled);
    setRoundsHint(data.panel_rounds_hint ?? 0);
    setPanelPrompt(data.panel_prompt ?? null);
    setDefaultRounds(data.default_rounds_hint ?? 0);
    setMaxChars(data.prompt_max_chars ?? 0);
    setDraft(data.panel_prompt ?? "");
    setHintDraft(String(data.panel_rounds_hint ?? data.default_rounds_hint ?? ""));
  }, []);

  const load = useCallback(async () => {
    if (!sessionId) return;
    const seq = ++loadSeq.current;
    setLoading(true);
    setError(null);
    // Drop the previous group's answer before the new GET lands, so a slow
    // response never shows one group's switch (or rights) on another.
    setEnabled(false);
    setEditable(false);
    try {
      const data = await loadPanel(sessionId);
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

  const write = async (
    nextEnabled: boolean,
    nextHint: number,
    nextPrompt: string | null,
  ) => {
    setBusy(true);
    try {
      const data = await savePanel(sessionId, nextEnabled, nextHint, nextPrompt);
      adopt(data);
      showToast({ type: "success", message: t("groupPanel.saved") });
    } catch (cause) {
      // Keep the server's answer: a refused write must not leave the panel
      // claiming the change landed.
      showToast({
        type: "error",
        message: `${t("groupPanel.saveFailed")} (${
          cause instanceof Error ? cause.message : String(cause)
        })`,
      });
      await load();
    } finally {
      setBusy(false);
    }
  };

  // The hint is a soft number, so the field takes any positive whole number:
  // zero is the server's own spelling of "use the default", which an empty or
  // unparsable field means here too.
  const parsedHint = Number.parseInt(hintDraft, 10);
  const nextHint = Number.isFinite(parsedHint) && parsedHint > 0 ? parsedHint : 0;
  const dirty = normalize(draft) !== panelPrompt || nextHint !== roundsHint;
  const tooLong = maxChars > 0 && draft.length > maxChars;
  const canEdit = editable && !busy && !loading;

  return (
    <ListBox dividers={false} className="mt-3" data-testid="group-panel">
      <ExpandableRow
        open={open}
        onToggle={() => setOpen((v) => !v)}
        title={t("groupPanel.title")}
        ariaLabel={t("groupPanel.title")}
        meta={
          loading || error ? null : (
            <span
              className="shrink-0 rounded-full bg-panel-inset px-1.5 py-0.5 text-10 text-text-tertiary"
              data-testid="group-panel-state"
            >
              {t(enabled ? "groupPanel.stateOn" : "groupPanel.stateOff")}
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
              checked={enabled}
              disabled={!canEdit}
              onChange={(on) => void write(on, roundsHint, panelPrompt)}
              aria-label={t("groupPanel.switchLabel")}
              data-testid="group-panel-switch"
            />
            <p className="text-10 leading-relaxed text-text-tertiary">
              {t(
                editable
                  ? enabled
                    ? "groupPanel.hintOn"
                    : "groupPanel.hintOff"
                  : "groupPanel.readOnlyHint",
              )}
            </p>
            {enabled && (
              <div className="space-y-1.5 pt-1">
                <div className="flex items-center justify-between gap-2">
                  <label
                    htmlFor="group-panel-rounds"
                    className="text-10 font-medium text-text-secondary"
                  >
                    {t("groupPanel.roundsLabel")}
                  </label>
                  <input
                    id="group-panel-rounds"
                    type="number"
                    min={1}
                    step={1}
                    value={hintDraft}
                    disabled={!canEdit}
                    onChange={(e) => setHintDraft(e.target.value)}
                    data-testid="group-panel-rounds"
                    className="w-16 rounded border border-border-divider bg-surface px-1.5 py-0.5 text-10 text-text outline-none transition-colors focus:border-[var(--color-accent)] disabled:cursor-default disabled:opacity-60"
                  />
                </div>
                <p className="text-10 leading-relaxed text-text-tertiary">
                  {t("groupPanel.roundsHint", { round: defaultRounds })}
                </p>
                <div className="pt-1">
                  <span className="text-10 font-medium text-text-secondary">
                    {t("groupPanel.promptLabel")}
                  </span>
                </div>
                <textarea
                  value={draft}
                  disabled={!canEdit}
                  maxLength={maxChars + 1}
                  rows={3}
                  onChange={(e) => setDraft(e.target.value)}
                  aria-label={t("groupPanel.promptLabel")}
                  data-testid="group-panel-prompt"
                  className="w-full resize-y rounded border border-border-divider bg-surface px-2 py-1.5 text-11 text-text outline-none transition-colors focus:border-[var(--color-accent)] disabled:cursor-default disabled:opacity-60"
                />
                <p className="text-10 leading-relaxed text-text-tertiary">
                  {t("groupPanel.promptHint")} ({draft.length}/{maxChars})
                </p>
                {tooLong && (
                  <p className="text-10 text-danger-icon">
                    {t("groupPanel.tooLong", { max: maxChars })}
                  </p>
                )}
                <div className="flex items-center justify-end gap-2 pt-0.5">
                  {dirty && (
                    <button
                      type="button"
                      disabled={!canEdit}
                      onClick={() => {
                        setDraft(panelPrompt ?? "");
                        setHintDraft(String(roundsHint));
                      }}
                      className="rounded px-2 py-0.5 text-10 text-text-secondary transition-colors hover:bg-[var(--color-accent)]/10 disabled:opacity-50"
                    >
                      {t("groupPanel.cancel")}
                    </button>
                  )}
                  {dirty && !tooLong && (
                    <button
                      type="button"
                      disabled={!canEdit}
                      onClick={() => void write(enabled, nextHint, normalize(draft))}
                      data-testid="group-panel-save"
                      className="rounded bg-[var(--color-accent)] px-2 py-0.5 text-10 text-white transition-opacity hover:opacity-90 disabled:opacity-50"
                    >
                      {t("groupPanel.save")}
                    </button>
                  )}
                  {panelPrompt && !dirty && (
                    <button
                      type="button"
                      disabled={!canEdit}
                      onClick={() => void write(enabled, roundsHint, null)}
                      data-testid="group-panel-restore"
                      title={t("groupPanel.restoreTitle")}
                      className="rounded px-2 py-0.5 text-10 text-text-secondary transition-colors hover:bg-[var(--color-accent)]/10 disabled:opacity-50"
                    >
                      {t("groupPanel.restoreDefault")}
                    </button>
                  )}
                </div>
              </div>
            )}
          </div>
        )}
      </ExpandableRow>
    </ListBox>
  );
}
