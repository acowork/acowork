import { describe, expect, it } from "vitest";

import { docPathLabel } from "./docLabels";

const PROJECTS = [{ id: "p-66e68d1a", title: "工作台 Dashboard v2" }];

describe("docPathLabel", () => {
  it("replaces the container id segment with the project title", () => {
    expect(docPathLabel("Projects/p-66e68d1a/技术方案/x.md", PROJECTS)).toBe(
      "Projects/工作台 Dashboard v2/技术方案/x.md",
    );
  });

  /** 路径里没有这个容器（别的库、别的目录）：整串原样返回，不动一个字符。 */
  it("leaves a path with no known container untouched", () => {
    const path = "研发/纪要/2026-12-06.md";
    expect(docPathLabel(path, PROJECTS)).toBe(path);
  });

  /**
   * 解析不出来时显示 id，不是空字符串：一个空格子比一串 id 更让人以为文档丢了。
   */
  it("keeps the raw id when the name is not loaded", () => {
    expect(docPathLabel("Projects/p-66e68d1a/x.md", [])).toBe("Projects/p-66e68d1a/x.md");
    expect(docPathLabel("Projects/p-66e68d1a/x.md", [{ id: "p-66e68d1a", title: "  " }])).toBe(
      "Projects/p-66e68d1a/x.md",
    );
  });

  /** 整段匹配：文件名恰好等于 id 时不是容器目录，不该被改名。 */
  it("only matches whole path segments", () => {
    expect(docPathLabel("研发/p-66e68d1a.md", PROJECTS)).toBe("研发/p-66e68d1a.md");
    expect(docPathLabel("研发/xp-66e68d1a/x.md", PROJECTS)).toBe("研发/xp-66e68d1a/x.md");
  });

  /** 名字里的斜杠会让路径凭空多一层，换成全角。 */
  it("flattens slashes inside a title", () => {
    expect(
      docPathLabel("Projects/p-1/x.md", [{ id: "p-1", title: "A/B" }]),
    ).toBe("Projects/A／B/x.md");
  });

  it("maps every occurrence, not just the first", () => {
    expect(
      docPathLabel("Projects/p-1/p-1/x.md", [{ id: "p-1", title: "Alpha" }]),
    ).toBe("Projects/Alpha/Alpha/x.md");
  });
});
