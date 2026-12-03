// @vitest-environment jsdom
/**
 * `useWorkspaceFileBlob` — the loading-state contract that decides whether a
 * chip paints once or twice.
 *
 * The bug this file exists for: the hook always entered `loading: true` and
 * only left it when a promise resolved, even when the bytes were already in the
 * module LRU. On a session switch the transcript (and the turn's deliverables
 * row inside it) mounts fresh, so every chip painted a placeholder — at least
 * one commit of spinner-then-content — and the reader saw the row "refresh"
 * although its geometry never moved. A warm cache must answer the first frame.
 */
import { renderHook, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";

const peekMock = vi.fn();
const fetchBlobMock = vi.fn();
const fetchUrlMock = vi.fn();

vi.mock("../lib/workspaceFileBlob", () => ({
    peekWorkspaceFileBlob: (...args: unknown[]) => peekMock(...args),
    fetchWorkspaceFileBlob: (...args: unknown[]) => fetchBlobMock(...args),
    fetchWorkspaceFileBlobUrl: (...args: unknown[]) => fetchUrlMock(...args),
}));

import { useWorkspaceFileBlob } from "./useWorkspaceFileBlob";

const REF = { agentId: "agent", workspaceId: "ws", relPath: "docs/ADR-127.md" };
const BYTES = { blob: new Blob(["bytes"]), mime: "text/markdown" };

beforeEach(() => {
    peekMock.mockReset();
    fetchBlobMock.mockReset();
    fetchUrlMock.mockReset();
});

describe("useWorkspaceFileBlob: a warm cache is served on the first frame", () => {
    it("is ready before the first paint, and never calls the async read", () => {
        peekMock.mockReturnValue(BYTES);
        const { result } = renderHook(() => useWorkspaceFileBlob(REF));

        expect(result.current.loading).toBe(false);
        expect(result.current.blob).toBe(BYTES.blob);
        expect(result.current.error).toBeNull();
        expect(fetchBlobMock).not.toHaveBeenCalled();
    });

    it("keeps the state object identical across the mount effect (no extra commit)", () => {
        peekMock.mockReturnValue(BYTES);
        const { result, rerender } = renderHook(() => useWorkspaceFileBlob(REF));
        const first = result.current;
        rerender();
        expect(result.current.blob).toBe(first.blob);
        expect(fetchBlobMock).not.toHaveBeenCalled();
    });

    it("falls back to the asynchronous read on a cold cache", async () => {
        peekMock.mockReturnValue(null);
        fetchBlobMock.mockResolvedValue(BYTES);
        const { result } = renderHook(() => useWorkspaceFileBlob(REF));

        expect(result.current.loading).toBe(true);
        await waitFor(() => expect(result.current.blob).toBe(BYTES.blob));
        expect(result.current.loading).toBe(false);
        expect(fetchBlobMock).toHaveBeenCalledTimes(1);
    });

    it("never seeds `url` mode from the cache: a peeked blob URL may be revoked", async () => {
        peekMock.mockReturnValue(BYTES);
        fetchUrlMock.mockResolvedValue({ blobUrl: "blob:mock/1", mime: "image/png" });
        const { result } = renderHook(() => useWorkspaceFileBlob(REF, { mode: "url" }));

        expect(result.current.blobUrl).toBeNull();
        await waitFor(() => expect(result.current.blobUrl).toBe("blob:mock/1"));
        expect(fetchUrlMock).toHaveBeenCalledTimes(1);
        expect(peekMock).not.toHaveBeenCalled();
    });
});