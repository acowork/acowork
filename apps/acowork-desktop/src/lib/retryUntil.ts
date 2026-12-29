/**
 * retryUntil — bounded settle-loop for reads armed by a state flip.
 *
 * `with503Retry` covers the 503 boot window; it cannot cover a read that
 * answers 200 with nothing useful yet — a Runtime that registered its
 * endpoint before its session index loaded, or an agent-config route that
 * cold-answers empty. A one-shot fetch armed on `sessions_ready` therefore
 * stays unresolved until the surface remounts (observed on a manually
 * started external bot: the chat model menu stayed dead until an agent
 * switch re-ran the effects).
 *
 * The loop checks `isSettled` before and after each attempt, so a store
 * that already holds the answer costs zero requests, and a loaded list that
 * simply lacks the row settles as a fact rather than a race. Teardown on
 * cancel (deps change / unmount) clears the pending timer.
 */
export function retryUntil(opts: {
  /** True once the underlying store holds what the read was for. */
  isSettled: () => boolean;
  /** One read; its rejection is swallowed — the settle check decides. */
  attempt: () => Promise<unknown>;
  /** Total tries including the first (default 4). */
  attempts?: number;
  /** Delay between tries, ms (default 2000). */
  delayMs?: number;
}): () => void {
  const max = opts.attempts ?? 4;
  const delay = opts.delayMs ?? 2000;
  let cancelled = false;
  let timer: ReturnType<typeof setTimeout> | undefined;
  const step = async (left: number) => {
    if (cancelled || opts.isSettled()) return;
    try {
      await opts.attempt();
    } catch {
      /* the settle check decides, not the error shape */
    }
    if (cancelled || opts.isSettled() || left <= 1) return;
    timer = setTimeout(() => void step(left - 1), delay);
  };
  void step(max);
  return () => {
    cancelled = true;
    if (timer !== undefined) clearTimeout(timer);
  };
}
