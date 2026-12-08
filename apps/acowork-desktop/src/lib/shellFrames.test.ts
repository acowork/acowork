/**
 * The shell frame decoder's contract (ADR-130 §13, Desktop row 1).
 *
 * The interesting cases are all *failures*: this decoder sits in front of a
 * live terminal, so anything it wrongly rejects costs the user their session,
 * and anything it wrongly accepts corrupts the screen. Hence "unknown `t` →
 * null, dropped silently", and "`proto` above ours → still usable".
 */
import { describe, expect, it } from "vitest";
import { decodeServerFrame, encodeResize, SHELL_PROTO_VERSION } from "./shellFrames";

describe("decodeServerFrame", () => {
  it("reads a ready frame", () => {
    expect(
      decodeServerFrame(
        JSON.stringify({
          t: "ready",
          session_id: "s-1",
          shell: "pwsh",
          cwd: "C:\\Users\\x",
          proto: 1,
        }),
      ),
    ).toEqual({ t: "ready", session_id: "s-1", shell: "pwsh", cwd: "C:\\Users\\x", proto: 1 });
  });

  it("keeps a newer protocol usable", () => {
    // A newer node adding fields must not lock an older Desktop out.
    const frame = decodeServerFrame(
      JSON.stringify({ t: "ready", session_id: "s", shell: "bash", cwd: "/", proto: 2, extra: 1 }),
    );
    expect(frame?.t).toBe("ready");
    expect(SHELL_PROTO_VERSION).toBe(1);
  });

  it("reads an exit frame with and without a code", () => {
    expect(decodeServerFrame('{"t":"exit","code":0,"reason":"shell_exited"}')).toEqual({
      t: "exit",
      code: 0,
      reason: "shell_exited",
    });
    expect(decodeServerFrame('{"t":"exit","code":null,"reason":"killed"}')).toEqual({
      t: "exit",
      code: null,
      reason: "killed",
    });
  });

  it("collapses an unknown exit reason instead of leaving the window open", () => {
    // A reason the client does not know is still an end-of-session fact.
    expect(decodeServerFrame('{"t":"exit","code":3,"reason":"quota_exceeded"}')).toEqual({
      t: "exit",
      code: 3,
      reason: "shell_exited",
    });
  });

  it("reads error and pong frames", () => {
    expect(decodeServerFrame('{"t":"error","code":"pty_io_error","message":"boom"}')).toEqual({
      t: "error",
      code: "pty_io_error",
      message: "boom",
    });
    expect(decodeServerFrame('{"t":"pong","ts":42}')).toEqual({ t: "pong", ts: 42 });
  });

  it("returns null for anything it cannot use", () => {
    expect(decodeServerFrame("not json")).toBeNull();
    expect(decodeServerFrame("null")).toBeNull();
    expect(decodeServerFrame('"a string"')).toBeNull();
    expect(decodeServerFrame('{"t":"future_thing","x":1}')).toBeNull();
    expect(decodeServerFrame('{"t":"ready","shell":"bash","cwd":"/"}')).toBeNull(); // no session_id
    expect(decodeServerFrame('{"t":"error","code":"x"}')).toBeNull(); // no message
  });
});

describe("encodeResize", () => {
  it("matches the node's `resize` frame shape", () => {
    expect(JSON.parse(encodeResize(120, 40))).toEqual({ t: "resize", cols: 120, rows: 40 });
  });

  it("rounds fractional geometry rather than sending it", () => {
    expect(JSON.parse(encodeResize(80.4, 24.6))).toEqual({ t: "resize", cols: 80, rows: 25 });
  });
});