import { describe, expect, it, beforeEach } from "vitest";
import {
  clearAllComposerDrafts,
  clearChatComposerDraft,
  clearExecComposerDraft,
  getChatComposerDraft,
  getExecComposerDraft,
  putChatComposerDraft,
  putExecComposerDraft,
  stashPendingAttachments,
} from "./composerDraftCache";
import type { PendingAttachedItem } from "./types";

beforeEach(() => {
  clearAllComposerDrafts();
});

describe("stashPendingAttachments", () => {
  it("keeps success items, asset-protocol localUrl, and drops data:/uploadToken", () => {
    const items: PendingAttachedItem[] = [
      {
        tempId: "u1",
        status: "uploading",
        filename: "a.png",
        uploadToken: "tok",
      },
      {
        tempId: "img",
        status: "success",
        localUrl: "asset://localhost/C:/tmp/clip.png",
        uploadToken: "tok-img",
        filename: "clip.png",
        sizeBytes: 9,
        item: {
          type: "image_upload",
          documentId: "img-1",
          filename: "clip.png",
          format: "png",
          sizeBytes: 9,
        },
      },
      {
        tempId: "ok",
        status: "success",
        localUrl: "data:image/png;base64,xxx",
        uploadToken: "tok2",
        filename: "b.pdf",
        sizeBytes: 12,
        item: {
          type: "file_upload",
          documentId: "doc-1",
          filename: "b.pdf",
          format: "pdf",
          sizeBytes: 12,
        },
      },
      { tempId: "err", status: "error", errorMessage: "nope" },
    ];
    expect(stashPendingAttachments(items)).toEqual([
      {
        tempId: "img",
        status: "success",
        localUrl: "asset://localhost/C:/tmp/clip.png",
        filename: "clip.png",
        sizeBytes: 9,
        item: {
          type: "image_upload",
          documentId: "img-1",
          filename: "clip.png",
          format: "png",
          sizeBytes: 9,
        },
      },
      {
        tempId: "ok",
        status: "success",
        filename: "b.pdf",
        sizeBytes: 12,
        item: {
          type: "file_upload",
          documentId: "doc-1",
          filename: "b.pdf",
          format: "pdf",
          sizeBytes: 12,
        },
      },
    ]);
  });
});

describe("exec composer drafts", () => {
  it("round-trips text, finished attachments and active skill", () => {
    putExecComposerDraft("sess-a", {
      text: "hello",
      attachments: [
        {
          tempId: "1",
          status: "success",
          item: {
            type: "file_upload",
            documentId: "d",
            filename: "f.txt",
            format: "txt",
            sizeBytes: 1,
          },
        },
      ],
      activeSkill: {
        name: "web-search",
        description: "x",
        version: "1",
        author: "a",
        triggers: [],
        tool_deps: [],
        origin: "package",
      },
    });
    const got = getExecComposerDraft("sess-a");
    expect(got?.text).toBe("hello");
    expect(got?.attachments).toHaveLength(1);
    expect(got?.activeSkill?.name).toBe("web-search");
  });

  it("deletes the entry when the draft is emptied", () => {
    putExecComposerDraft("sess-a", {
      text: "x",
      attachments: [],
      activeSkill: null,
    });
    putExecComposerDraft("sess-a", {
      text: "  ",
      attachments: [],
      activeSkill: null,
    });
    expect(getExecComposerDraft("sess-a")).toBeUndefined();
  });

  it("clear removes one session without touching another", () => {
    putExecComposerDraft("a", { text: "1", attachments: [], activeSkill: null });
    putExecComposerDraft("b", { text: "2", attachments: [], activeSkill: null });
    clearExecComposerDraft("a");
    expect(getExecComposerDraft("a")).toBeUndefined();
    expect(getExecComposerDraft("b")?.text).toBe("2");
  });
});

describe("chat composer drafts", () => {
  it("round-trips text and attachment metas", () => {
    putChatComposerDraft("cs-1", {
      text: "hi",
      attachments: [
        { id: "att-1", filename: "a.png", mime: "image/png", size: 9 },
      ],
    });
    expect(getChatComposerDraft("cs-1")).toEqual({
      text: "hi",
      attachments: [
        { id: "att-1", filename: "a.png", mime: "image/png", size: 9 },
      ],
    });
    clearChatComposerDraft("cs-1");
    expect(getChatComposerDraft("cs-1")).toBeUndefined();
  });
});
