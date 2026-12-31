// L3 case 1 — 群聊点「查看执行」: the exec tab paints its transcript.
//
// What only a real browser can see: the tab strip, the panel swap and the
// transcript all settle in the same frame budget, against stores that are
// running their real async open sequence. jsdom's zero-size viewport renders
// none of the transcript rows (VirtualRowList reads 0 as "hidden pane").
import { expect, test } from "@playwright/test";
import { stubGateway } from "./gateway-stub";

const EXEC_SESSION = "exec-7";
const EXEC_ANSWER = "构建挂了是因为 lockfile 里钉的是旧版本";

test("group run bubble opens the execution session and paints its transcript", async ({
  page,
}) => {
  await stubGateway(page, [
    {
      method: "GET",
      path: /^\/api\/agents\/[^/]+\/sessions\?/,
      body: {
        sessions: [
          {
            session_id: EXEC_SESSION,
            title: "Fix the build",
            created_at: "2026-01-01T00:00:00Z",
            can_write: false,
            is_active: false,
          },
        ],
        total_count: 1,
        total_pages: 1,
      },
    },
    {
      method: "GET",
      path: new RegExp(`^/api/agents/[^/]+/sessions/${EXEC_SESSION}/messages\\?`),
      body: {
        messages: [
          { id: "m1", ts: "2026-01-01T00:00:01Z", role: "user", content: "为什么构建挂了" },
          { id: "m2", ts: "2026-01-01T00:00:02Z", role: "assistant", content: EXEC_ANSWER },
        ],
        offset: 0,
        limit: 50,
        total: 2,
      },
    },
    // The rail's turn index: one turn over the two rows above (`rows=false`
    // asks for the spans only — the bodies come from `/messages`).
    {
      method: "GET",
      path: new RegExp(`^/api/agents/[^/]+/sessions/${EXEC_SESSION}/turns\\?`),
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
            preview: { user: "为什么构建挂了" },
          },
        ],
      },
    },
    { method: "GET", path: /^\/api\/agents\/[^/]+\/sessions\/[^/]+\/rounds\?/, body: { rounds: [] } },
    { method: "POST", path: /^\/api\/agents\/[^/]+\/sessions\/[^/]+\/open$/ },
    { method: "GET", path: new RegExp(`^/api/agents/[^/]+/sessions/${EXEC_SESSION}$`) },
  ]);

  await page.addInitScript({ path: "e2e/shim/tauri-globals.js" });
  await page.goto("/e2e/l3.html?case=1");

  // The run bubble is the 查看执行 entry on the group surface.
  const bubble = page.getByTestId("subagent-light-bubble");
  await expect(bubble).toBeVisible();
  await bubble.click();

  // The exec tab exists and its transcript is on screen — the bug was a tab
  // that opened and then sat on a spinner forever.
  await expect(page.locator(`[data-group-session-id="${EXEC_SESSION}"]`)).toBeVisible();
  await expect(page.getByText(EXEC_ANSWER)).toBeVisible({ timeout: 10_000 });
});
