import { describe, expect, it } from "vitest";
import { browseTargetFor, browseUsesOsDialog } from "./workspaceBrowse";

const nodes = [
  { node_id: "desk", http_endpoint: "http://127.0.0.1:19900" },
  { node_id: "phone", http_endpoint: "http://192.168.18.40:19900" },
  // A node that advertises loopback. Under a *local* Gateway that can only be
  // this machine (nothing else can reach 127.0.0.1 here); the shape the old
  // shared boolean got wrong — a remote machine reached at loopback — is a
  // remote/relay Gateway, which the first guard already answers.
  { node_id: "tunnel", http_endpoint: "http://127.0.0.1:19901" },
  { node_id: "no-endpoint" },
];

describe("browseTargetFor", () => {
  it("names the agent's node whenever there is one", () => {
    expect(browseTargetFor("desk")).toBe("desk");
    expect(browseTargetFor("phone")).toBe("phone");
    // Reachability never enters this decision — that was the bug.
    expect(browseTargetFor("tunnel")).toBe("tunnel");
    expect(browseTargetFor("unknown-uuid")).toBe("unknown-uuid");
  });

  it("says 'the Gateway's own machine' only when there is no node", () => {
    expect(browseTargetFor(undefined)).toBeUndefined();
    expect(browseTargetFor("local")).toBeUndefined();
  });
});

describe("browseUsesOsDialog", () => {
  it("keeps the OS dialog for a Gateway-local agent on this machine", () => {
    expect(browseUsesOsDialog("local", undefined, nodes)).toBe(true);
    expect(browseUsesOsDialog("local", "local", nodes)).toBe(true);
    expect(browseUsesOsDialog("local", "desk", nodes)).toBe(true);
  });

  it("opens the in-app picker for another machine, whatever its endpoint says", () => {
    expect(browseUsesOsDialog("local", "phone", nodes)).toBe(false);
    expect(browseUsesOsDialog("local", "tunnel", nodes)).toBe(true);
    // Unknown node / missing endpoint: the picker carries the node id, so it
    // is the honest choice when we cannot tell.
    expect(browseUsesOsDialog("local", "unknown-uuid", nodes)).toBe(false);
    expect(browseUsesOsDialog("local", "no-endpoint", nodes)).toBe(false);
  });

  it("never uses the OS dialog when the Gateway is another machine", () => {
    expect(browseUsesOsDialog("remote", undefined, nodes)).toBe(false);
    expect(browseUsesOsDialog("remote", "desk", nodes)).toBe(false);
    expect(browseUsesOsDialog("relay", "desk", nodes)).toBe(false);
  });
});
