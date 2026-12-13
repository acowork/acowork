// @vitest-environment jsdom
/**
 * useSessionScope — todos collapse + composer draft park/restore across
 * session switches.
 */
import { act, renderHook } from "@testing-library/react";
import { beforeEach, describe, expect, it } from "vitest";
import {
  clearAllComposerDrafts,
  putExecComposerDraft,
} from "../../lib/composerDraftCache";
import { useSkillStore } from "../../stores/skillStore";
import { useSessionScope } from "./useSessionScope";
import type { SkillListEntry } from "../../lib/types";

beforeEach(() => {
  clearAllComposerDrafts();
  useSkillStore.setState({ activeSkill: null });
});

describe("useSessionScope collapse state", () => {
  it("starts to-dos collapsed", () => {
    const { result } = renderHook(() => useSessionScope("s1"));
    expect(result.current.todosCollapsed).toBe(true);
  });

  it("re-collapses on session change", () => {
    const { result, rerender } = renderHook(({ id }) => useSessionScope(id), {
      initialProps: { id: "s1" },
    });
    act(() => {
      result.current.setTodosCollapsed(false);
    });
    expect(result.current.todosCollapsed).toBe(false);

    rerender({ id: "s2" });
    expect(result.current.todosCollapsed).toBe(true);
  });
});

describe("useSessionScope composer draft", () => {
  const skill = (name: string): SkillListEntry => ({
    name,
    description: "",
    version: "1",
    author: "a",
    triggers: [],
    tool_deps: [],
    origin: "package",
  });

  it("restores text, finished attachments and active skill when returning", () => {
    const { result, rerender } = renderHook(({ id }) => useSessionScope(id), {
      initialProps: { id: "s1" },
    });

    act(() => {
      result.current.setInputValue("draft for s1");
      result.current.setPendingAttachedItems([
        {
          tempId: "t1",
          status: "success",
          localUrl: "asset://localhost/C:/tmp/a.png",
          filename: "a.png",
          sizeBytes: 3,
          item: {
            type: "image_upload",
            documentId: "d1",
            filename: "a.png",
            format: "png",
            sizeBytes: 3,
          },
        },
        { tempId: "up", status: "uploading", filename: "b.bin" },
      ]);
      useSkillStore.getState().setActiveSkill(skill("web-search"));
    });

    rerender({ id: "s2" });
    expect(result.current.inputValue).toBe("");
    expect(result.current.pendingAttachedItems).toEqual([]);
    expect(useSkillStore.getState().activeSkill).toBeNull();

    rerender({ id: "s1" });
    expect(result.current.inputValue).toBe("draft for s1");
    expect(result.current.pendingAttachedItems).toEqual([
      {
        tempId: "t1",
        status: "success",
        localUrl: "asset://localhost/C:/tmp/a.png",
        filename: "a.png",
        sizeBytes: 3,
        item: {
          type: "image_upload",
          documentId: "d1",
          filename: "a.png",
          format: "png",
          sizeBytes: 3,
        },
      },
    ]);
    expect(useSkillStore.getState().activeSkill?.name).toBe("web-search");
  });

  it("clearComposerDraft drops the parked entry so a return stays empty", () => {
    const { result, unmount } = renderHook(({ id }) => useSessionScope(id), {
      initialProps: { id: "s1" },
    });

    act(() => {
      result.current.setInputValue("gone");
      useSkillStore.getState().setActiveSkill(skill("x"));
    });
    act(() => {
      result.current.clearComposerDraft();
    });

    unmount();
    const again = renderHook(() => useSessionScope("s1"));
    expect(again.result.current.inputValue).toBe("");
    expect(useSkillStore.getState().activeSkill).toBeNull();
  });

  it("seeds React state from the parked draft on mount (StrictMode-safe)", () => {
    putExecComposerDraft("s1", {
      text: "parked before mount",
      attachments: [
        {
          tempId: "md-0",
          status: "success",
          filename: "a.md",
          sizeBytes: 1,
          item: {
            type: "file_upload",
            documentId: "d0",
            filename: "a.md",
            format: "md",
            sizeBytes: 1,
          },
        },
      ],
      activeSkill: null,
    });
    const { result } = renderHook(() => useSessionScope("s1"));
    expect(result.current.inputValue).toBe("parked before mount");
    expect(result.current.pendingAttachedItems).toHaveLength(1);
    expect(result.current.pendingAttachedItems[0]?.item).toMatchObject({
      type: "file_upload",
      filename: "a.md",
    });
  });

  it("restores a finished markdown upload chip after leave and return", () => {
    const { result, rerender, unmount } = renderHook(
      ({ id }) => useSessionScope(id),
      { initialProps: { id: "s1" } },
    );

    act(() => {
      result.current.setPendingAttachedItems([
        {
          tempId: "md-1",
          status: "success",
          filename: "notes.md",
          sizeBytes: 42,
          item: {
            type: "file_upload",
            documentId: "doc-md",
            filename: "notes.md",
            format: "md",
            sizeBytes: 42,
          },
        },
      ]);
    });

    // Switch away (same ChatPanel instance) then back.
    rerender({ id: "s2" });
    expect(result.current.pendingAttachedItems).toEqual([]);
    rerender({ id: "s1" });
    expect(result.current.pendingAttachedItems).toEqual([
      {
        tempId: "md-1",
        status: "success",
        filename: "notes.md",
        sizeBytes: 42,
        item: {
          type: "file_upload",
          documentId: "doc-md",
          filename: "notes.md",
          format: "md",
          sizeBytes: 42,
        },
      },
    ]);

    // Remount (bot / pane switch) must still see the chip — write-through
    // keeps the cache warm even if leave cleanup races the new mount.
    unmount();
    const again = renderHook(() => useSessionScope("s1"));
    expect(again.result.current.pendingAttachedItems).toHaveLength(1);
    expect(again.result.current.pendingAttachedItems[0]?.item).toMatchObject({
      type: "file_upload",
      filename: "notes.md",
      format: "md",
    });
  });
});


