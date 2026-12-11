/**
 * `useTurnTotalProbe` — the regression test for "a send must not re-probe".
 *
 * The measured defect: after `POST /messages` the client issued
 * `GET /turns?limit=30` between ~26 and ~30 times a second for as long as the
 * first assistant row had not landed (65–69 requests in a single send), and the
 * human's own bubble appeared only when that row landed. The requests came from
 * this trigger, which fired on a render output and depended on the adapter
 * object — so its own ledger write re-armed it.
 *
 * These tests pin the two properties that make the cycle impossible rather than
 * merely unlikely: the trigger is the data edge, and the dependency is stable.
 */
import { renderHook } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { useTurnTotalProbe } from "./useTurnTotalProbe";

describe("useTurnTotalProbe", () => {
  it("probes once for one exchange, however many times the surface re-renders", () => {
    const ensureTurnTotals = vi.fn(async () => {});
    const { rerender } = renderHook(
      ({ id }: { id: string | null }) => useTurnTotalProbe(id, ensureTurnTotals),
      { initialProps: { id: "u1" as string | null } },
    );
    expect(ensureTurnTotals).toHaveBeenCalledTimes(1);

    // 30 re-renders with the same human row at the tail: a fold that keeps being
    // republished (assistant rows streaming in, a turn window landing) must not
    // reach the probe at all.
    for (let i = 0; i < 30; i++) rerender({ id: "u1" });
    expect(ensureTurnTotals).toHaveBeenCalledTimes(1);
  });

  it("probes nothing before the session holds a human row", () => {
    const ensureTurnTotals = vi.fn(async () => {});
    const { rerender } = renderHook(
      ({ id }: { id: string | null }) => useTurnTotalProbe(id, ensureTurnTotals),
      { initialProps: { id: null as string | null } },
    );
    expect(ensureTurnTotals).not.toHaveBeenCalled();

    // The optimistic send row is written — `sendMessage` does this BEFORE the
    // HTTP round trip, which is what lets the bubble paint immediately.
    rerender({ id: "u1" });
    expect(ensureTurnTotals).toHaveBeenCalledTimes(1);
  });

  it("probes once per exchange, across a conversation", () => {
    const ensureTurnTotals = vi.fn(async () => {});
    const { rerender } = renderHook(
      ({ id }: { id: string | null }) => useTurnTotalProbe(id, ensureTurnTotals),
      { initialProps: { id: "u1" as string | null } },
    );
    // exchange 1: rows stream in under the same human row
    rerender({ id: "u1" });
    rerender({ id: "u1" });
    // exchange 2
    rerender({ id: "u2" });
    rerender({ id: "u2" });
    // exchange 3
    rerender({ id: "u3" });
    expect(ensureTurnTotals).toHaveBeenCalledTimes(3);
  });

  it("a re-mounted probe re-establishes the count exactly once", () => {
    // Session switch: the count is per session and lives with the ledger, so a
    // fresh mount asks again — once.
    const ensureTurnTotals = vi.fn(async () => {});
    const first = renderHook(() => useTurnTotalProbe("u1", ensureTurnTotals));
    first.unmount();
    renderHook(() => useTurnTotalProbe("u1", ensureTurnTotals));
    expect(ensureTurnTotals).toHaveBeenCalledTimes(2);
  });
});
