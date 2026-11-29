/**
 * Identity-preservation assertions for store tests.
 *
 * The regression these exist for is invisible to value assertions: a store that
 * rebuilds its map on every write returns state that *looks* right (same
 * contents, `toEqual` passes) while re-rendering the whole shell on every
 * realtime tick. So the assertion has to be on identity and on whether
 * subscribers were notified at all — never on the values.
 */
import { expect } from "vitest";

/** Minimum surface of a zustand vanilla/react store this module needs. */
export interface Subscribable {
  getState(): unknown;
  subscribe(listener: () => void): () => void;
}

/**
 * Assert that `write()` changes nothing a subscriber can observe: the state
 * object is the same one, and no listener ran.
 *
 * Use it on every write path fed by a repeating source — an MQTT heartbeat, a
 * poll timer, a re-delivered event — with the same payload as the previous
 * tick. A failing assertion means that path rebuilds state and re-renders the
 * shell for a value that did not change.
 */
export function expectIdentityPreserving(store: Subscribable, write: () => void): void {
  const before = store.getState();
  let notifications = 0;
  const unsubscribe = store.subscribe(() => {
    notifications += 1;
  });
  try {
    write();
  } finally {
    unsubscribe();
  }
  expect(store.getState()).toBe(before);
  expect(notifications).toBe(0);
}

/**
 * Assert that `write()` is a *real* change: subscribers are notified exactly
 * once, `state.before` and `state.after` differ, and — when `pick` is given —
 * only the field named by `pick` was rebuilt (every other slice keeps its
 * identity, so unrelated subscribers stay silent).
 *
 * Paired with `expectIdentityPreserving` this pins both halves of the contract:
 * a guard that never fires is as wrong as one that always does.
 */
export function expectIdentityChanging<S extends Record<string, unknown>>(
  store: { getState(): S; subscribe(listener: () => void): () => void },
  write: () => void,
  pick?: keyof S,
): void {
  const before = store.getState();
  let notifications = 0;
  const unsubscribe = store.subscribe(() => {
    notifications += 1;
  });
  try {
    write();
  } finally {
    unsubscribe();
  }
  const after = store.getState();
  expect(notifications).toBe(1);
  expect(after).not.toBe(before);
  if (pick !== undefined) {
    expect(after[pick]).not.toBe(before[pick]);
    for (const k of Object.keys(before)) {
      if (k === pick) continue;
      expect(after[k], `field "${k}" must keep its identity`).toBe(before[k]);
    }
  }
}