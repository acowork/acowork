/**
 * The round's pending decision — approval / ask_question / pause — docked on
 * the PARENT surface (ADR-135 D25 N3: the write entry never lives inside the
 * delegation bubble).
 *
 * ADR-106 D8: the decision is answered against the EXECUTION session.
 * `request_id` is an unguessable capability the projection only hands to a
 * participant, which is why no chat-side copy is needed to close it.
 *
 * Moved here from the retired `ChatExecutionBlock`, whose round used to host
 * the same card; `RoundCardDock` (ChatAskDock.tsx) is the one caller.
 */
import { useState } from "react";
import { MessageCircleQuestion, Pause, ShieldCheck } from "lucide-react";
import { useTranslation } from "../../i18n/useTranslation";
import type { BlockCard } from "../../lib/chatBlocks";
import { useChatStore } from "../../stores/chatStore";
import { sendAnswer, sendApproval } from "../../lib/session-control";
import { cardButtonAccent, cardButtonNeutral } from "../../lib/ui-styles";
import { ChatMarkdown } from "./ChatMarkdown";
import { InteractionCardShell } from "./InteractionCardShell";
import { QuestionAnswerForm } from "./QuestionAnswerForm";

interface BlockCardActionsProps {
  card: BlockCard;
  canAnswer: boolean;
  instanceId: string;
  execSid: string;
  /** Re-read this round after an answer, whatever the answer's status says. */
  reloadRound: () => void;
  /** The reference row's own id — the coordinate a continuation addresses (D6
   *  level 1). */
  rowId: string;
  onReplyToRound?: (rowId: string, quote: string) => void;
  onContinueRound?: (instanceId: string, execSessionId: string) => void;
}
/**
 * The round's pending decision, answered against the EXECUTION session (D8).
 *  `request_id` is an unguessable capability the projection only hands to a
 *  participant, which is why no chat-side copy is needed to close it.
 *
 *  The chrome is the shared `InteractionCardShell` + `QuestionAnswerForm` —
 *  the same components `AskQuestionCard` wears on the execution surface, so
 *  one question does not change costume between surfaces. (This function used
 *  to re-invent that: a bare title row, full-width option buttons whose first
 *  was accent-washed, and an unstyled `<input>` next to a small button —
 *  labels that did not read as labels, buttons that did not read as buttons.)
 */
export function BlockCardActions({
  card,
  canAnswer,
  instanceId,
  execSid,
  reloadRound,
  rowId,
  onReplyToRound,
  onContinueRound,
}: BlockCardActionsProps) {
  const { t } = useTranslation();
  const [busy, setBusy] = useState(false);
  const [failed, setFailed] = useState(false);
  // A Continue is a state transition, not a message: once sent, this pause is
  // over as far as this surface is concerned — a second click would ask the
  // execution session to resume a pause it has already left. Keyed by
  // `request_id`, so a genuinely new pause on the same row gets a live button.
  const [sentFor, setSentFor] = useState<string | undefined>(undefined);

  const kind = card.kind ?? "ask_question";
  const Icon =
    kind === "approval" ? ShieldCheck : kind === "pause" ? Pause : MessageCircleQuestion;
  const titleKey =
    kind === "approval"
      ? "chatView.cardApproval"
      : kind === "pause"
        ? "chatView.cardPause"
        : "chatView.cardAsk";

  const post = async (run: () => Promise<void>) => {
    setBusy(true);
    setFailed(false);
    try {
      await run();
      // The execution surface keeps its own copy of the pending request, and
      // the MQTT clear signal (a zero-byte retained publish) is unreliable for
      // already-connected subscribers under rumqttd — so dismiss it locally too
      // rather than leaving a live card next to an answered block.
      useChatStore
        .getState()
        .resolveQuestion(instanceId, card.request_id, execSid);
    } catch {
      // The card stays open: the round is still parked on the question, and a
      // silent failure would strand the human with a button that did nothing.
      setFailed(true);
    } finally {
      setBusy(false);
      // Re-read the round in both outcomes. `POST /answer` queues the message
      // and answers `202` — it does not, and cannot, tell a live request from
      // one whose timeout already fired (the turn then drops the answer). So
      // the click's own status is not evidence about the card: the projection
      // is. Dropping a card only locally meant a dead question stayed on screen
      // looking clickable until a newer row pushed it out of view.
      reloadRound();
    }
  };

  const failedNote = failed ? (
    <span className="text-danger-icon">{t("chatView.block.answerFailed")}</span>
  ) : undefined;

  // A viewer who is not a round's answerer (D10): the question shows, the
  // controls do not — the click is the speaker's, and a dead button would
  // promise a decision this surface cannot make.
  const notYours = (
    <p className="text-text-tertiary">{t("chatView.block.answeredByOwner")}</p>
  );

  // A pause has no execution-side request to resolve: the turn already ended
  // `waiting`, and the human's reply IS the next turn of this round (D6
  // level 1) — so it rides the composer, addressed to the reference row.
  if (kind === "pause") {
    return (
      <InteractionCardShell icon={Icon} title={t(titleKey)}>
        {card.prompt ? (
          <div className="mb-2">
            <ChatMarkdown content={card.prompt} />
          </div>
        ) : null}
        {canAnswer && (onContinueRound || onReplyToRound) ? (
          <button
            type="button"
            className={cardButtonAccent}
            style={{ backgroundColor: "var(--color-accent-strong)" }}
            // Continue is a control signal for the execution session's loop,
            // not a chat message: it goes to the execution session's own
            // write endpoint — the same request the execution composer makes
            // when a human types "Continue". The chat send path never sees
            // it, so no user bubble lands in the transcript and the Chat
            // Router cannot hijack it into a new session. Without an
            // execution id on the projection, fall back to the composer.
            disabled={sentFor === card.request_id}
            onClick={() => {
              setSentFor(card.request_id);
              if (execSid && onContinueRound) onContinueRound(instanceId, execSid);
              else onReplyToRound?.(rowId, card.prompt ?? "");
            }}
          >
            {t("chatView.cardContinue")}
          </button>
        ) : (
          notYours
        )}
      </InteractionCardShell>
    );
  }

  if (kind === "approval") {
    return (
      <InteractionCardShell icon={Icon} title={t(titleKey)}>
        {card.prompt ? <ChatMarkdown content={card.prompt} /> : null}
        {canAnswer ? (
          <div className="mt-2 flex items-center gap-1.5">
            <button
              type="button"
              disabled={busy}
              className={cardButtonNeutral}
              onClick={() =>
                post(() =>
                  sendApproval(instanceId, execSid, {
                    request_id: card.request_id,
                    approved: false,
                  }),
                )
              }
            >
              {t("chatView.cardReject")}
            </button>
            <button
              type="button"
              disabled={busy}
              className={cardButtonAccent}
              style={{ backgroundColor: "var(--color-accent-strong)" }}
              onClick={() =>
                post(() =>
                  sendApproval(instanceId, execSid, {
                    request_id: card.request_id,
                    approved: true,
                  }),
                )
              }
            >
              {t("chatView.cardApprove")}
            </button>
            {failedNote}
          </div>
        ) : (
          <div className="mt-2">{notYours}</div>
        )}
      </InteractionCardShell>
    );
  }

  // `ask_question`: the execution card's own body — radio list, "Other"
  // textarea, one submit. The options of an `ask_question` are sentences a
  // model wrote, not labels, and the form wraps them instead of breaking
  // them mid-phrase in a button row.
  return (
    <InteractionCardShell icon={Icon} title={t(titleKey)}>
      {card.prompt ? <ChatMarkdown content={card.prompt} /> : null}
      {canAnswer ? (
        <div className="mt-2">
          <QuestionAnswerForm
            name={card.request_id}
            options={(card.options ?? []).map((label) => ({ label }))}
            disabled={busy}
            note={failedNote}
            onSubmit={(answer) =>
              post(() =>
                sendAnswer(instanceId, execSid, {
                  request_id: card.request_id,
                  answer,
                }),
              )
            }
          />
        </div>
      ) : (
        <div className="mt-2">{notYours}</div>
      )}
    </InteractionCardShell>
  );
}
