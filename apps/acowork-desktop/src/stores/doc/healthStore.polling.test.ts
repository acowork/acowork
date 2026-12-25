import { beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("../../lib/doc-api", () => ({ checkHealth: vi.fn() }));

import { checkHealth } from "../../lib/doc-api";
import { useDocHealthStore } from "./healthStore";

const mockedCheck = vi.mocked(checkHealth);

describe("doc health polling", () => {
  beforeEach(() => {
    vi.useFakeTimers();
    mockedCheck.mockReset();
    mockedCheck.mockResolvedValue(true);
    useDocHealthStore.setState({ healthy: null, consecutiveFailures: 0, checking: false });
  });

  it("ensurePolling 幂等：多个入口挂载也只探一次，并自己每 30s 续上", async () => {
    // 左侧树、右侧面板、Docs 视图都会调它 —— 第一个启动，其余无效。
    useDocHealthStore.getState().ensurePolling();
    useDocHealthStore.getState().ensurePolling();
    await vi.advanceTimersByTimeAsync(0);
    expect(mockedCheck).toHaveBeenCalledTimes(1);
    expect(useDocHealthStore.getState().healthy).toBe(true);

    await vi.advanceTimersByTimeAsync(30_000);
    expect(mockedCheck).toHaveBeenCalledTimes(2);
  });
});
