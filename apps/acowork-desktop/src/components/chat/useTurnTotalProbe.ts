/**
 * The turn-count probe trigger: one re-probe per exchange, and no other reason.
 *
 * The rail draws one mark per turn over the whole session, so `turn_total` has to
 * be re-learned when the session gains a turn — an exchange opens one. That is
 * the ONLY event this hook fires on: `newestUserRowId` changes when the human
 * writes a row (the optimistic send row, before the HTTP round trip) and does not
 * move while the agent streams rows underneath it.
 *
 * The first version of this trigger was derived from the RENDERED fold — "the
 * last block is a user block" — inside a `useEffect` that also depended on the
 * adapter object. Both halves were wrong in the same direction:
 *
 *   - the fold is republished for reasons that are none of the rail's business
 *     (a stream preview tick, a page landing, the probe's own ledger write), so
 *     the trigger fired on unrelated events; and
 *   - depending on the adapter object meant "anything in this session changed",
 *     so the effect re-ran after every write it caused.
 *
 * Probe → ledger write → new adapter → probe is a self-feeding cycle that only a
 * guard in the middle can stop, and a guard is not a design: what the reader sees
 * is their own message arriving LATE, held back until the first assistant row
 * changes the guard. This hook removes both halves: the trigger is a fact about
 * the data, and the dependency is the per-session action (stable by
 * construction, see `ChatListActions`), never the facade.
 */
import { useEffect } from "react";

/**
 * @param newestUserRowId The id of the newest human row in the loaded window, or
 *   `null` when the window holds none — the edge this hook triggers on.
 * @param ensureTurnTotals A STABLE reference (the adapter's `actions` object
 *   member), not an inline closure: an unstable one re-probes on every render,
 *   which is the very problem this hook exists to prevent.
 */
export function useTurnTotalProbe(
  newestUserRowId: string | null,
  ensureTurnTotals: () => Promise<void>,
): void {
  useEffect(() => {
    if (!newestUserRowId) return;
    void ensureTurnTotals();
  }, [ensureTurnTotals, newestUserRowId]);
}
