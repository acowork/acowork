/**
 * Chat/group composer draft — survives unmount and comes back with the
 * same session id.
 */
import { describe, expect, it, beforeEach } from "vitest";
import { act, renderHook } from "@testing-library/react";
import { clearAllComposerDrafts } from "../lib/composerDraftCache";
import { usePersistedChatComposerDraft } from "./usePersistedChatComposerDraft";

beforeEach(() => {
  clearAllComposerDrafts();
});

describe("usePersistedChatComposerDraft", () => {
  it("restores text and attachments after unmount of the same session", () => {
    const first = renderHook(() => usePersistedChatComposerDraft("cs-1"));
    act(() => {
      first.result.current.setText("hello");
      first.result.current.setAttachments([
        { id: "a1", filename: "x.png", mime: "image/png", size: 4 },
      ]);
    });
    first.unmount();

    const second = renderHook(() => usePersistedChatComposerDraft("cs-1"));
    expect(second.result.current.text).toBe("hello");
    expect(second.result.current.attachments).toEqual([
      { id: "a1", filename: "x.png", mime: "image/png", size: 4 },
    ]);
  });

  it("clearDraft prevents a later mount from resurrecting the text", () => {
    const first = renderHook(() => usePersistedChatComposerDraft("cs-1"));
    act(() => {
      first.result.current.setText("bye");
    });
    act(() => {
      first.result.current.clearDraft();
    });
    first.unmount();

    const second = renderHook(() => usePersistedChatComposerDraft("cs-1"));
    expect(second.result.current.text).toBe("");
  });

  it("keeps drafts for different sessions independent", () => {
    const { result, rerender } = renderHook(
      ({ id }) => usePersistedChatComposerDraft(id),
      { initialProps: { id: "cs-a" } },
    );
    act(() => {
      result.current.setText("from A");
    });
    rerender({ id: "cs-b" });
    expect(result.current.text).toBe("");
    act(() => {
      result.current.setText("from B");
    });
    rerender({ id: "cs-a" });
    expect(result.current.text).toBe("from A");
  });

  it("restores a finished markdown upload after remount", () => {
    const first = renderHook(() => usePersistedChatComposerDraft("cs-md"));
    act(() => {
      first.result.current.setAttachments([
        {
          id: "att-md",
          filename: "readme.md",
          mime: "text/markdown",
          size: 20,
        },
      ]);
    });
    first.unmount();

    const second = renderHook(() => usePersistedChatComposerDraft("cs-md"));
    expect(second.result.current.attachments).toEqual([
      {
        id: "att-md",
        filename: "readme.md",
        mime: "text/markdown",
        size: 20,
      },
    ]);
  });
});

