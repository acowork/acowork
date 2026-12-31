import { describe, expect, it } from "vitest";
import { resolveMentions } from "./GroupChatPanel";

describe("resolveMentions", () => {
  const agents = [
    { id: "a-eng", name: "Senior Engineer" },
    { id: "a-eng2", name: "Engineer" },
    { id: "a-bob", name: "Bob" },
  ];

  it("matches @name tokens against agent participants", () => {
    expect(resolveMentions("@Bob take a look", agents)).toEqual(["a-bob"]);
  });

  it("prefers the longest name so 'Engineer' does not shadow 'Senior Engineer'", () => {
    expect(resolveMentions("@Senior Engineer go", agents)).toEqual(["a-eng"]);
  });

  it("dedupes repeated mentions and reports each target once", () => {
    expect(resolveMentions("@Bob @Bob @Engineer", agents)).toEqual(["a-bob", "a-eng2"]);
  });

  it("reports targets in the order the human typed them — that order picks the host", () => {
    // The group panel's host is `mentions[0]`; a longer name typed second must
    // not be promoted to host just because it sorts first.
    const group = [
      { id: "a-dev", name: "Ponytail.TB.Dev" },
      { id: "a-rel", name: "Ponytail.TB.Rel" },
      { id: "a-arch", name: "Architect.TB" },
    ];
    expect(
      resolveMentions("@Architect.TB @Ponytail.TB.Dev @Ponytail.TB.Rel ，讨论一下", group),
    ).toEqual(["a-arch", "a-dev", "a-rel"]);
  });

  it("returns nothing when no agent is mentioned", () => {
    expect(resolveMentions("plain message", agents)).toEqual([]);
  });
});
