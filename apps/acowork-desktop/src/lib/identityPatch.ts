/**
 * Identity-preserving store writes — the middleware between the store data
 * model and the business logic that mutates it.
 *
 * AGENTS.md, "Identity-preserving store updates": a write path whose new
 * content equals what subscribers already hold MUST NOT produce a new object
 * identity.
 *
 * The data model this app's stores share is *a record keyed by id, whose values
 * are records of fields* — `agents`, `perServerLoading`, `migrationProgress`,
 * `chatSessionLists`, `rows`, `policies`, `inFlight`. Business code therefore
 * always writes the same way: spread the map, spread the entry. Done blindly
 * that produces a new map and a new entry on every write, zustand notifies every
 * subscriber, and every subscriber re-renders — including for writes that repeat
 * the value already stored. Fed by a realtime source (an MQTT heartbeat, a poll
 * timer) that is a permanent render loop and, with it, permanent allocation;
 * that is what grew the renderer into its OOM kill (src/lib/perfMeasureGc.ts).
 *
 * So the comparison does not belong to any one store: it belongs here, once, and
 * every keyed patch goes through it. Business logic says *which fields it wants
 * to change*; this module decides whether that is a change at all and how much
 * of the state has to be rebuilt.
 */

/** A record whose whole state is its own enumerable keys — the only shape
 *  `sameValue` may compare member-wise. `Object.create(null)` maps included. */
function isPlainRecord(v: object): boolean {
  const proto = Object.getPrototypeOf(v);
  return proto === Object.prototype || proto === null;
}

/**
 * Structural comparison of the fields a caller is about to write, used to
 * decide whether a patch is a no-op.
 *
 * Two levels are needed, not one: these records are routinely rebuilt from a
 * response (`{...existing.progress, rebuilt: n}`), so members arrive as fresh
 * objects with the same contents. A reference check at the first level would
 * report a change on every poll and the guard would never fire; a comparison
 * that stopped at the first level would still report a change whenever a nested
 * member (`progress`, `meta.…`, `policy`) was rebuilt — the poll case again.
 *
 * So plain objects and arrays are compared member-wise, recursively. These
 * values are small (a handful of fields, no cycles), and both callers are write
 * paths, not render paths. A wrong "changed" verdict only costs the write we had
 * before; a wrong "unchanged" verdict is impossible — equal contents is exactly
 * what "the subscriber already holds this" means.
 *
 * "Impossible" holds only for PLAIN data, which is why anything else is a
 * change by construction. A `Date`, a `Map`, a `Set` or a class instance keeps
 * its state outside its own enumerable keys — two different Dates have zero own
 * keys, so a key-set comparison would call them equal. `mergeIfChanged` used to
 * spread whole patches, where such a miss had to be unanimous to matter; now it
 * spreads only the delta, so a false "equal" silently drops ONE field while its
 * siblings land. Cheap to prevent, so: `Object.is` above settles identity, and
 * a non-plain object below is `false`.
 */
export function sameValue(a: unknown, b: unknown): boolean {
  if (Object.is(a, b)) return true;
  if (typeof a !== "object" || typeof b !== "object" || a === null || b === null) return false;
  if (Array.isArray(a) || Array.isArray(b)) {
    if (!Array.isArray(a) || !Array.isArray(b) || a.length !== b.length) return false;
    return a.every((v, i) => sameValue(v, b[i]));
  }
  if (!isPlainRecord(a) || !isPlainRecord(b)) return false;
  const ak = Object.keys(a);
  const bk = Object.keys(b);
  if (ak.length !== bk.length) return false;
  return ak.every((k) =>
    sameValue((a as Record<string, unknown>)[k], (b as Record<string, unknown>)[k]),
  );
}

/**
 * The subset of `patch` whose fields differ from `base`, or `null` when the
 * patch describes what `base` already holds.
 */
export function changedFields<T extends object>(base: T, patch: Partial<T>): Partial<T> | null {
  const keys = Object.keys(patch) as (keyof T)[];
  const changed = keys.filter((k) => !sameValue(base[k], patch[k]));
  if (changed.length === 0) return null;
  const out: Partial<T> = {};
  for (const k of changed) out[k] = patch[k] as T[keyof T];
  return out;
}

/**
 * `base` merged with `patch`, or `base` **itself** when the patch changes
 * nothing. The identity guarantee is this function's whole contract: `===` on
 * the result is the only thing a caller needs to test.
 *
 * Only fields that actually differ are spread onto `base`. A mixed patch
 * (one real change + nested objects rebuilt with equal contents) must keep
 * the nested references subscribers already hold — spreading the full
 * `patch` would replace them and undercut the identity contract.
 */
export function mergeIfChanged<T extends object>(base: T, patch: Partial<T>): T {
  const delta = changedFields(base, patch);
  return delta ? { ...base, ...delta } : base;
}

/**
 * `map` with `map[key]` merged through `mergeIfChanged`, or `map` **itself**
 * when the entry already holds the patched values (and when it is missing the
 * entry is created — a new key is a real change).
 *
 * Callers gate the write on the identity, which is the point of the abstraction:
 *
 * ```ts
 * set((s) => {
 *   const next = patchEntry(s.perServerLoading, agentId, { [serverName]: true });
 *   return next === s.perServerLoading ? s : { perServerLoading: next };
 * });
 * ```
 *
 * Returning `s` unchanged — not `{ perServerLoading: next }` with the same
 * `next` — is what skips the notification outright rather than merely skipping
 * the re-render.
 */
export function patchEntry<M extends Record<string, object>, K extends keyof M & string>(
  map: M,
  key: K,
  patch: Partial<M[K]>,
): M {
  const existing = map[key];
  if (!existing) return { ...map, [key]: { ...(patch as M[K]) } };
  const merged = mergeIfChanged(existing, patch);
  return merged === existing ? map : { ...map, [key]: merged };
}

/**
 * True when two keyed record maps are indistinguishable to a subscriber: same
 * keys, and every value one-level-equal.
 *
 * The shape a poll-driven refresh produces — a whole map rebuilt from a
 * response on every tick (`migrationProgress`, `agents` after a full list) —
 * where the entries are new objects but carry the same field values.
 */
export function sameRecordMap<M extends Record<string, object>>(a: M, b: M): boolean {
  const ak = Object.keys(a);
  if (ak.length !== Object.keys(b).length) return false;
  return ak.every((k) => {
    const av = a[k];
    const bv = b[k];
    if (!bv) return false;
    return sameValue(av, bv);
  });
}