/**
 * useWorkspaceFileBlob — React data-fetching hook over
 * `lib/workspaceFileBlob.ts` for the editor preview renderers.
 *
 * Owns the three states every viewer needs (loading / error-with-retry /
 * ready), the AbortController teardown on unmount, and the `reloadSeq`
 * re-fetch trigger wired to the editor store's fs-watch invalidation
 * (see `OpenFile.previewSeq`). Components stay fetch-free.
 *
 * `mode` picks which half of the cached entry is exposed:
 *   - "url"  → `blobUrl` for `<iframe>` / `<img>` sources (PDF native
 *     viewer, image preview);
 *   - "blob" → `Blob` for parsers that need `arrayBuffer()` (SheetJS,
 *     docx-preview, JSZip).
 * Both modes hit the same LRU, so an image tab and a "save as" on the
 * same file share one download.
 */
import { useCallback, useEffect, useState } from "react";
import {
    fetchWorkspaceFileBlob,
    peekWorkspaceFileBlob,
    fetchWorkspaceFileBlobUrl,
    type WorkspaceFileBytes,
    type WorkspaceFileUrl,
} from "../lib/workspaceFileBlob";

/** The file to read — the same triple the tab is identified by. */
export interface WorkspaceFileBlobRef {
    agentId: string;
    workspaceId: string;
    relPath: string;
}

export interface WorkspaceFileBlobState {
    /** Set when `mode === "blob"`. */
    blob: Blob | null;
    /** Set when `mode === "url"`. Revocable by the LRU — treat as valid
     *  only while this hook holds it (component mounted). */
    blobUrl: string | null;
    mime: string | null;
    loading: boolean;
    /** Error message when the last attempt failed; `retry()` clears it. */
    error: string | null;
    /** Re-run the fetch (cache may still serve it — cheap). */
    retry: () => void;
}

const IDLE: WorkspaceFileBlobState = {
    blob: null,
    blobUrl: null,
    mime: null,
    loading: false,
    error: null,
    retry: () => {},
};

export function useWorkspaceFileBlob(
    fileRef: WorkspaceFileBlobRef | null,
    opts?: { mode?: "blob" | "url"; reloadSeq?: number; enabled?: boolean },
): WorkspaceFileBlobState {
    const mode = opts?.mode ?? "blob";
    const enabled = opts?.enabled !== false;
    const { agentId, workspaceId, relPath } = fileRef ?? {};
    // A warm cache answers the FIRST frame: seeding the initial state is what
    // keeps a re-mounted chip from painting a placeholder before its content.
    // (`url` mode cannot be seeded — see peekWorkspaceFileBlob.)
    const [state, setState] = useState<WorkspaceFileBlobState>(() => {
        if (!enabled || mode !== "blob" || agentId === undefined || workspaceId === undefined || relPath === undefined) {
            return IDLE;
        }
        const warm = peekWorkspaceFileBlob(agentId, workspaceId, relPath);
        return warm === null ? IDLE : { ...IDLE, ...warm, retry: () => {} };
    });
    // Bumped by retry(); part of the effect deps so a failed read can be
    // re-attempted without remounting the component.
    const [nonce, setNonce] = useState(0);
    const retry = useCallback(() => setNonce((n) => n + 1), []);

    useEffect(() => {
        if (!enabled || agentId === undefined || workspaceId === undefined || relPath === undefined) {
            setState(IDLE);
            return;
        }
        // The cache is authoritative for the bytes it holds: serve them without
        // a loading commit and without a round trip, so the mounted component
        // never downgrades to a placeholder on a re-mount. Identity-preserving
        // (AGENTS.md store rule): an unchanged blob must not produce a new state
        // object, or the row re-renders for nothing on every parent commit.
        if (mode === "blob") {
            const warm = peekWorkspaceFileBlob(agentId, workspaceId, relPath);
            if (warm !== null) {
                setState((prev) =>
                    prev.blob === warm.blob && prev.loading === false && prev.error === null
                        ? prev
                        : { ...IDLE, ...warm, loading: false, error: null, retry: prev.retry },
                );
                return;
            }
        }
        const ctrl = new AbortController();
        let cancelled = false;
        setState((prev) => ({ ...IDLE, retry: prev.retry, loading: true }));
        const read = mode === "url" ? fetchWorkspaceFileBlobUrl : fetchWorkspaceFileBlob;
        read(agentId, workspaceId, relPath, { signal: ctrl.signal }).then(
            (res) => {
                if (cancelled) return;
                setState({
                    blob: mode === "blob" ? (res as WorkspaceFileBytes).blob : null,
                    blobUrl: mode === "url" ? (res as WorkspaceFileUrl).blobUrl : null,
                    mime: res.mime,
                    loading: false,
                    error: null,
                    retry,
                });
            },
            (e) => {
                if (cancelled) return;
                // An abort during a quick unmount is expected teardown,
                // not a user-visible failure — keep the idle state.
                if (ctrl.signal.aborted) {
                    setState(IDLE);
                    return;
                }
                setState({ blob: null, blobUrl: null, mime: null, loading: false, error: String(e), retry });
            },
        );
        return () => {
            cancelled = true;
            ctrl.abort();
        };
        // reloadSeq: the store bumps it when an fs event invalidates the
        // cache; nonce: retry(). Everything else is the file identity.
        // eslint-disable-next-line react-hooks/exhaustive-deps
    }, [agentId, workspaceId, relPath, mode, enabled, opts?.reloadSeq, nonce]);

    return state;
}
