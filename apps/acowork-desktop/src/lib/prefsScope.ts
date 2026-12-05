/**
 * Per-account namespace for user-level preferences (ADR-076).
 *
 * A preference is *user-level* when changing it should not change the
 * experience of the next person to sign in on this machine: theme, accent
 * color, font size, content width, window opacity, UI language. Before this
 * module those lived under one flat localStorage key shared by every account,
 * so signing in as a second user inherited the first one's appearance.
 *
 * Machine-level settings are deliberately NOT scoped — gateway URL, URL
 * history, relay flag, log level / file size / count, auto-start-local-node.
 * Those describe the deployment, not the person, and a login screen still
 * needs to know which Gateway to reach before anyone has signed in.
 *
 * The scope is resolved **synchronously** from the persisted access token,
 * because `settingsStore` is imported at the top of `main.tsx` to apply the
 * theme before first paint — long before `authStore.init()` resolves the
 * account over HTTP. The token's `sub` claim IS the `user_id`
 * (`acowork-core/src/auth/claims.rs`), and reading it is the same
 * unverified-decode trick `lib/session/tokens.ts` already uses to schedule
 * rotation: it authenticates nothing, it only picks a storage key. A forged
 * `sub` could at worst aim a browser at another account's *appearance*
 * settings on the same machine, which the attacker already has physical
 * access to.
 *
 * With no token (not logged in) the scope stays `null` and every key
 * resolves to its original unscoped name.
 *
 * One exception on the *read* side, so signing out does not restyle the login
 * screen: the last account that was signed in on this machine is remembered
 * under a machine-level key, and an anonymous read falls back to that
 * account's value before the unscoped one. Anonymously the app is only ever
 * the login screen, so this leaks nothing between accounts — the next sign-in
 * re-scopes and re-reads its own values.
 */

import { decodeJwtPayload } from "./jwt";

const TOKEN_STORAGE_KEY = "acowork.auth.tokens";

/** Machine-level: the last account whose preferences this machine rendered.
 *  Not scoped — it is what an anonymous (login-screen) read falls back to. */
const LAST_SCOPE_KEY = "acowork.prefs.lastScope";

/** The account whose preferences we are reading and writing, or `null` when
 *  nobody is signed in. */
let scope: string | null = null;

/** Listeners re-read their persisted values when the scope changes — the
 *  login path does not reload the page, so a store initialized under the
 *  pre-login scope has to be told to pick up the account's own values. */
const listeners = new Set<(scope: string | null) => void>();

/** Read `user_id` out of the persisted access token without waiting for
 *  `authStore`. Returns `null` when there is no session or the token is not
 *  JWT-shaped. */
function subFromStoredToken(): string | null {
  try {
    const raw = localStorage.getItem(TOKEN_STORAGE_KEY);
    if (!raw) return null;
    const parsed = JSON.parse(raw) as { accessToken?: string };
    if (!parsed.accessToken) return null;
    const sub = decodeJwtPayload(parsed.accessToken)?.sub;
    return typeof sub === "string" && sub ? sub : null;
  } catch {
    return null;
  }
}

// Seed at import so the very first `prefKey()` of the boot sequence is
// already account-correct.
scope = subFromStoredToken();
if (scope !== null) rememberScope(scope);

/** Remember the account on disk, so the login screen after sign-out can keep
 *  showing its appearance instead of snapping back to defaults. */
function rememberScope(userId: string): void {
  try {
    localStorage.setItem(LAST_SCOPE_KEY, userId);
  } catch {
    // Storage unavailable — the login screen just falls back to its defaults.
  }
}

/**
 * The scoped localStorage name for a logical key.
 *
 * Unscoped when there is no account. Callers that need to fall back to a
 * legacy unscoped value should use `readPref` rather than this.
 */
export function prefKey(base: string): string {
  return scope === null ? base : `${base}:${scope}`;
}

/** Current scope, for logging and tests. */
export function currentScope(): string | null {
  return scope;
}

/**
 * Read a preference, falling back to the legacy unscoped key once.
 *
 * The fallback is what makes the upgrade invisible: an existing single-user
 * install keeps its theme and accent the first time it signs in, because the
 * scoped key does not exist yet and the old one still answers. From the first
 * write onward the account has its own copy and the two diverge.
 */
export function readPref(base: string): string | null {
  try {
    // Signed out: this is the login screen after a sign-out reload, and the
    // last account is the only freshest source. The unscoped key is a
    // pre-upgrade artifact (and can hold a stale value that would repaint the
    // login screen), so it is consulted last.
    if (scope === null) {
      const last = lastScope();
      const remembered = last === null ? null : localStorage.getItem(`${base}:${last}`);
      return remembered !== null ? remembered : localStorage.getItem(base);
    }
    const scoped = localStorage.getItem(prefKey(base));
    if (scoped !== null) return scoped;
    return localStorage.getItem(base);
  } catch {
    return null;
  }
}

function lastScope(): string | null {
  try {
    return localStorage.getItem(LAST_SCOPE_KEY);
  } catch {
    return null;
  }
}

/** Write a preference under the current account scope. */
export function writePref(base: string, value: string): void {
  try {
    localStorage.setItem(prefKey(base), value);
  } catch {
    // Storage full / privacy mode — the in-memory value still stands.
  }
}

/**
 * Move the scope to another account (or to `null` on sign-out).
 *
 * No-ops when the scope is unchanged, which is the common case: the boot-time
 * seed already read the same `sub` that `/api/auth/me` later reports, so this
 * fires only on a real account change.
 */
export function setPrefScope(next: string | null): void {
  if (next === scope) return;
  scope = next;
  if (next !== null) rememberScope(next);
  for (const cb of listeners) cb(next);
}

/** Subscribe to scope changes. Returns an unsubscribe function. */
export function onScopeChange(cb: (scope: string | null) => void): () => void {
  listeners.add(cb);
  return () => listeners.delete(cb);
}
