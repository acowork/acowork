// The oversize-composer policy: where the line sits, how the measure counts,
// and where the spill lands. No IO here — the write/attach half is
// `composerSpillSend.test.ts`.
import { describe, expect, it } from "vitest";
import {
  COMPOSER_SPILL_DIR,
  COMPOSER_TEXT_SPILL_THRESHOLD_BYTES,
  shouldSpillComposerText,
  spillDisplayName,
  spillFileName,
  spillPointerText,
  spillRelPath,
  spillToastText,
  utf8ByteLength,
} from "./composerTextSpill";

describe("utf8ByteLength", () => {
  it("counts UTF-8 bytes, not UTF-16 code units", () => {
    expect(utf8ByteLength("abc")).toBe(3);
    // One CJK character is 3 bytes — `String.length` would say 1, letting an
    // over-threshold message through at a third of its real cost.
    expect(utf8ByteLength("中")).toBe(3);
    expect(utf8ByteLength("🙂")).toBe(4);
  });
});

describe("shouldSpillComposerText", () => {
  it("keeps ordinary typed messages in the composer's own channel", () => {
    expect(shouldSpillComposerText("")).toBe(false);
    expect(shouldSpillComposerText("修一下这个测试")).toBe(false);
    expect(shouldSpillComposerText("a".repeat(COMPOSER_TEXT_SPILL_THRESHOLD_BYTES))).toBe(false);
  });

  it("spills the first byte past the threshold — the boundary is exclusive", () => {
    expect(
      shouldSpillComposerText("a".repeat(COMPOSER_TEXT_SPILL_THRESHOLD_BYTES + 1)),
    ).toBe(true);
  });

  it("measures CJK by bytes, so a few hundred characters are already a spill", () => {
    // Derived from the threshold so the boundary cannot drift from it: 3 bytes
    // per CJK character, one character past the budget spills, one under does not.
    const perChar = 3;
    const fits = COMPOSER_TEXT_SPILL_THRESHOLD_BYTES / perChar;
    expect(shouldSpillComposerText("中".repeat(fits + 1))).toBe(true);
    expect(shouldSpillComposerText("中".repeat(fits))).toBe(false);
  });
});

describe("spillRelPath", () => {
  const at = new Date(2026, 11, 3, 18, 15, 0);

  it("lands under .tmp with a filesystem-safe, self-describing name", () => {
    expect(spillRelPath(at, "a1b2c3")).toBe(
      `${COMPOSER_SPILL_DIR}/chat-input-20261203-181500-a1b2c3.md`,
    );
  });

  it("is a workspace-relative forward-slash path", () => {
    const rel = spillRelPath();
    expect(rel.startsWith(`${COMPOSER_SPILL_DIR}/`)).toBe(true);
    expect(rel).not.toContain("\\");
    expect(rel.endsWith(".md")).toBe(true);
  });

  it("two names in the same second differ — a spill never overwrites an earlier message", () => {
    expect(spillFileName(at, "aaaaaa")).not.toBe(spillFileName(at, "bbbbbb"));
    expect(spillFileName()).not.toBe(spillFileName());
  });

  it("the display name is the file, not the path", () => {
    expect(spillDisplayName(spillRelPath(at, "a1b2c3"))).toBe(
      "chat-input-20261203-181500-a1b2c3.md",
    );
    expect(spillDisplayName("bare.md")).toBe("bare.md");
  });
});

describe("the line the turn says instead of the wall of text", () => {
  const rel = ".tmp/chat-input-20261203-181500-a1b2c3.md";

  it("names the file and its size, and is not the raw text", () => {
    const text = spillPointerText(rel, 2048);
    expect(text).toContain(rel);
    expect(text).toContain("2.0 KB");
  });

  it("reads as an instruction to read the file, not as a bare path", () => {
    // The model must know that opening this file IS the turn; a message that
    // only names a path gets answered with a question about it.
    const text = spillPointerText(rel, 1500);
    expect(text.length).toBeGreaterThan(rel.length + 10);
    expect(spillToastText(rel, 1500)).toContain(rel);
  });
});