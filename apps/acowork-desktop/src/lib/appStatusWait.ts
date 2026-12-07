/**
 * App readiness as a poll, not a snapshot.
 *
 * `app_status` in the Gateway is the live state of a spawned process
 * (`registry::app_status`), so an `/api/apps` read taken the instant an install
 * job settles answers "starting" for the second or two the app needs to answer
 * its health check. A surface that renders that single snapshot keeps painting
 * "starting" — and a disabled Open app — long after the Gateway reports ready
 * (`app process ready` in its log). Every post-install refresh path waits here
 * instead of freezing the first answer.
 */
import { listApps, type AppDto } from "./apps-api";

export interface WaitForAppReadyOptions {
    /** Polls to spend before giving up. `attempts * intervalMs` is the budget. */
    attempts?: number;
    intervalMs?: number;
    signal?: AbortSignal;
    /** Injected for tests; defaults to the real `/api/apps` read. */
    list?: () => Promise<AppDto[]>;
}

const DEFAULT_ATTEMPTS = 20;
const DEFAULT_INTERVAL_MS = 500;

function sleep(ms: number): Promise<void> {
    return new Promise((resolve) => setTimeout(resolve, ms));
}

/**
 * Resolve true once `appId` reports `status === "ready"`.
 *
 * Checks immediately, so a caller that arrives after the process is already up
 * pays one read and no delay. A missing app (uninstalled meanwhile) resolves
 * false at once — waiting cannot bring it back; a transient `/api/apps` failure
 * just spends one attempt.
 */
export async function waitForAppReady(
    appId: string,
    opts: WaitForAppReadyOptions = {},
): Promise<boolean> {
    const attempts = Math.max(1, opts.attempts ?? DEFAULT_ATTEMPTS);
    const intervalMs = opts.intervalMs ?? DEFAULT_INTERVAL_MS;
    const list = opts.list ?? listApps;
    for (let attempt = 0; attempt < attempts; attempt += 1) {
        if (opts.signal?.aborted) return false;
        try {
            const app = (await list()).find((a) => a.id === appId);
            if (!app) return false;
            if (app.status === "ready") return true;
        } catch {
            /* transient read failure — spend the attempt and retry */
        }
        if (attempt + 1 < attempts) await sleep(intervalMs);
    }
    return false;
}