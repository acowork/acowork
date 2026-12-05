/**
 * 「待我审批」判定的自检。
 *
 * 两条容易写错的规则各钉一句：
 * - 只有 `submitted` 才在等人验收（`review_status` 单看会多算）；
 * - 审批人由服务端派生（`reviewer`），前端只比相等，不自己推。
 */
import { describe, expect, it } from "vitest";
import { approvalsForMe, isPendingApproval } from "./pm-approvals";

const ME = "babea202-6daf-48ae-9a64-a7db095ce9f9";
const OTHER = "22063a06-fbdb-436f-bbf7-3e9c5e4d29eb";

function task(over: Partial<Record<string, unknown>> = {}) {
  return {
    id: "t-1",
    status: "submitted",
    review_status: "pending",
    reviewer: ME,
    ...over,
  } as never;
}

describe("isPendingApproval", () => {
  it("submitted + review_status=pending = 有人要批", () => {
    expect(isPendingApproval({ status: "submitted", review_status: "pending" })).toBe(true);
  });

  it("还在干活的不算（老口径把「新建等批准开工」也算等人验收，那道闸已经拆了）", () => {
    expect(isPendingApproval({ status: "pending", review_status: "pending" })).toBe(false);
    expect(isPendingApproval({ status: "in_progress", review_status: "pending" })).toBe(false);
  });

  it("已经批过的不算", () => {
    expect(isPendingApproval({ status: "submitted", review_status: "approved" })).toBe(false);
    expect(isPendingApproval({ status: "submitted", review_status: "rejected" })).toBe(false);
  });
});

describe("approvalsForMe", () => {
  it("只留生效审批人是我、且在等人验收的", () => {
    const list = [
      task({ id: "a" }),
      task({ id: "b", reviewer: OTHER }),
      task({ id: "c", status: "in_progress" }),
    ];
    expect(approvalsForMe(list, ME).map((t) => t.id)).toEqual(["a"]);
  });

  it("没有审批人（容器没 owner）时不归任何人", () => {
    expect(approvalsForMe([task({ reviewer: null })], ME)).toEqual([]);
  });

  it("没有身份就一张都不给", () => {
    expect(approvalsForMe([task()], "")).toEqual([]);
  });
});