// L3 case 2 — the execution session's human side is its initiator.
//
// The account is nicholas; the session's initiator is alice. The bubble's name
// is the assertion: it comes from the account directory, resolved at render
// time in a real browser, and must never be the logged-in profile.
import { expect, test } from "@playwright/test";
import { stubGateway } from "./gateway-stub";

const SESSION = "exec-9";
const USER_LINE = "登录页的按钮点不动，帮忙看看";
const AGENT_LINE = "已定位到 onSubmit 被提前 return";
const INITIATOR_NAME = "Alice Chen";
const ME_NAME = "nicholas";

test("the user bubble names the session's initiator, not the logged-in account", async ({
  page,
}) => {
  await stubGateway(page, [
    {
      method: "GET",
      path: /^\/api\/users\/directory/,
      body: {
        users: [
          {
            user_id: "user-alice",
            username: "alice",
            display_name: INITIATOR_NAME,
          },
          { user_id: "user-nicholas", username: ME_NAME, display_name: ME_NAME },
        ],
      },
    },
    {
      method: "GET",
      path: new RegExp(`/sessions/${SESSION}/messages\\?`),
      body: {
        messages: [
          { id: "m1", ts: "2026-01-01T00:00:01Z", role: "user", content: USER_LINE },
          { id: "m2", ts: "2026-01-01T00:00:02Z", role: "assistant", content: AGENT_LINE },
        ],
        offset: 0,
        limit: 50,
        total: 2,
        grouped: true,
      },
    },
    {
      method: "GET",
      path: new RegExp(`/sessions/${SESSION}/turns\\?`),
      body: {
        turn_total: 1,
        message_total: 2,
        turns: [
          {
            turn_index: 0,
            turn_key: "m1",
            start: 0,
            end: 2,
            message_count: 2,
            complete: true,
            preview: { user: USER_LINE },
          },
        ],
      },
    },
    { method: "POST", path: /\/open$/ },
    { method: "GET", path: /\/rounds\?/, body: { rounds: [] } },
    { method: "GET", path: /\/api\/agents\/[^/]+\/sessions\/[^/]+$/ },
  ]);

  await page.addInitScript({ path: "e2e/shim/tauri-globals.js" });
  await page.goto("/e2e/l3.html?case=2");

  await expect(page.getByText(AGENT_LINE)).toBeVisible({ timeout: 10_000 });
  await expect(page.getByText(INITIATOR_NAME)).toBeVisible();
  // The bug: the bubble wore the logged-in account's name.
  await expect(page.getByText(ME_NAME, { exact: true })).toHaveCount(0);
});
