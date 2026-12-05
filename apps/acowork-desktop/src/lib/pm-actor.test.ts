/**
 * 「我是谁」的自检：多用户模式用账号 id，local 模式退回 human 哨兵。
 *
 * 这个 id 同时是三件事的身份：PM 的 `X-Actor`、任务 `assignee` 里的人类
 * instance id、容器的默认审批人（`owner_id ?? created_by`）—— 所以它错了，
 * 「该我审批的」那张卡片就会空掉。
 */
import { describe, expect, it } from "vitest";
import { LOCAL_ACTOR, myActorId } from "./pm-actor";

describe("myActorId", () => {
  it("登录后用账号 id（= task.assignee 里的 instance id）", () => {
    expect(myActorId("babea202-6daf-48ae-9a64-a7db095ce9f9")).toBe(
      "babea202-6daf-48ae-9a64-a7db095ce9f9",
    );
  });

  it("local 模式没有账号 → human 哨兵", () => {
    expect(myActorId(null)).toBe(LOCAL_ACTOR);
    expect(myActorId(undefined)).toBe(LOCAL_ACTOR);
  });
});
