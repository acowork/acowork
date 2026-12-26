/**
 * The group chat's panel sheets (Desktop's right rail, mobile's menu).
 *
 * Pinned here:
 *   1. the menu prints exactly the entries the group's kind has — a self-made
 *      group never gets a 任务 row that could only open an empty panel;
 *   2. the members sheet keeps the governance line (membership is edited on
 *      Desktop) and tags agents;
 *   3. the tasks panel lists the project's tasks with the shared status
 *      vocabulary, and a row hands off to the task detail screen;
 *   4. the workflow panel shows the RUNNING round only, and says so plainly
 *      when there is none — an empty list must not read as "the workflow has
 *      no steps".
 */
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { renderToStaticMarkup } from 'react-dom/server'
import {
  GroupMembersSheet,
  GroupPanelMenu,
  GroupTasksSheet,
  GroupWorkflowSheet,
} from '../components/GroupPanelSheets'
import { setAuthBridge } from '../lib/api'
import { usePmStore } from '../stores/pmStore'

;(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true

let routes: string[] = []
let host: HTMLDivElement
let root: Root
let fetchMock: ReturnType<typeof vi.fn>

/** Answer `GET path` from a table; anything else 404s loudly. */
function stubFetch(byPath: Record<string, unknown>) {
  fetchMock = vi.fn(
    async (
      url: string,
    ): Promise<{ ok: boolean; status: number; text: () => Promise<string> }> => {
    const path = String(url).replace(/^https?:\/\/[^/]+/, '')
    // 列表接口现在带 `?limit=&offset=` 查询串：两边都去掉 query 再比路径。
    const bare = (u: string) => u.split('?')[0]
    const hit = Object.entries(byPath).find(([p]) => bare(path) === bare(p))
    if (!hit) return { ok: false, status: 404, text: async () => 'no route' }
    return {
      ok: true,
      status: 200,
      text: async () => JSON.stringify(hit[1]),
    }
  })
  ;(globalThis as unknown as { fetch: unknown }).fetch = fetchMock
}

beforeEach(() => {
  routes = []
  setAuthBridge({
    baseUrl: () => 'http://gw:19876',
    accessToken: () => 't',
    refresh: async () => null,
    sessionExpired: () => {},
  })
  host = document.createElement('div')
  document.body.appendChild(host)
  root = createRoot(host)
})

afterEach(() => {
  root.unmount()
  host.remove()
  vi.unstubAllGlobals?.()
})

/** Let queued promises (the panel's fetch) settle inside act. */
async function settle() {
  await act(async () => {
    await Promise.resolve()
    await Promise.resolve()
  })
}

describe('GroupPanelMenu', () => {
  it('prints one labelled row per entry, in the order the rule gives', () => {
    const html = renderToStaticMarkup(
      <GroupPanelMenu
        panels={['members', 'docs', 'tasks']}
        title="Alpha"
        onPick={() => {}}
        onClose={() => {}}
      />,
    )
    expect(html).toContain('成员')
    expect(html).toContain('文档')
    expect(html).toContain('任务')
    expect(html).not.toContain('工作流')
    expect(html.indexOf('成员')).toBeLessThan(html.indexOf('文档'))
    expect(html.indexOf('文档')).toBeLessThan(html.indexOf('任务'))
  })
})

describe('GroupMembersSheet', () => {
  it('names each participant, tags agents, and keeps the governance line', () => {
    const html = renderToStaticMarkup(
      <GroupMembersSheet
        loading={false}
        onClose={() => {}}
        rows={[
          { id: 'ag-1', name: '小助手', isAgent: true },
          { id: 'u1', name: '我', isAgent: false, isMe: true },
        ]}
      />,
    )
    expect(html).toContain('小助手')
    expect(html).toContain('group-mention-tag')
    expect(html).toContain('群成员随项目成员同步')
    expect(html).toContain('成员 · 2')
  })
})

describe('GroupTasksSheet', () => {
  const base = {
    project_id: 'p-1',
    created_by: 'u1',
    created_at: '2026-12-01T00:00:00Z',
    priority: 'normal',
    depth: 0,
  }
  /** Four cards, one per board column, plus a child task that must NOT become
   *  its own card (it belongs under its parent's detail screen). */
  const TASKS = [
    { ...base, id: 't-pending', title: '写设计稿', status: 'pending', review_status: 'pending', updated_at: '2026-12-05T00:00:00Z' },
    { ...base, id: 't-run', title: '画图标', status: 'in_progress', review_status: 'not_required', updated_at: '2026-12-04T00:00:00Z' },
    { ...base, id: 't-submit', title: '接接口', status: 'submitted', review_status: 'not_required', updated_at: '2026-12-06T00:00:00Z' },
    { ...base, id: 't-done', title: '发版本', status: 'done', review_status: 'not_required', updated_at: '2026-12-03T00:00:00Z' },
    { ...base, id: 't-child', parent_id: 't-run', title: '子任务', status: 'in_progress', review_status: 'not_required', updated_at: '2026-12-07T00:00:00Z' },
    { ...base, id: 't-dead', title: '废弃方案', status: 'cancelled', review_status: 'not_required', updated_at: '2026-12-02T00:00:00Z' },
  ]
  const ROUTE = '/api/pm/projects/p-1/tasks'
  /** 服务端列表信封（`ListPage`）：条目在 `items`，`has_more` 由服务端给。 */
  const page = <T,>(items: T[]) => ({
    items,
    total: items.length,
    offset: 0,
    limit: 200,
    returned: items.length,
    has_more: false,
  })
  /** The group transcript: one round row naming t-submit's session. */
  const MESSAGES = {
    messages: [
      {
        seq: 9,
        ts: 1,
        from: 'ag-1',
        kind: 'execution_round',
        body: '',
        to: 'ag-2',
        meta: { task_id: 't-submit', agent_instance_id: 'ag-2', agent_session_id: 'es-77' },
      },
    ],
    total: 1,
    offset: 0,
    limit: 200,
  }

  const render = async (props: Partial<Parameters<typeof GroupTasksSheet>[0]> = {}) => {
    let closed = false
    const execTargets: Array<{ agentInstanceId: string; execSessionId: string }> = []
    act(() => {
      root.render(
        <GroupTasksSheet
          projectId="p-1"
          chatSessionId="cs-1"
          onClose={() => {
            closed = true
          }}
          onOpenExec={(target) => execTargets.push(target)}
          {...props}
        />,
      )
    })
    await settle()
    return { closed: () => closed, execTargets }
  }

  const click = async (el: Element) => {
    await act(async () => {
      el.dispatchEvent(new MouseEvent('click', { bubbles: true }))
      await Promise.resolve()
      await Promise.resolve()
    })
  }
  /** Buttons are scoped to one card: two columns can both be open and both ask
   *  for a decision, and a panel-wide search would hit whichever came first. */
  const cardButton = (title: string, text: string) => {
    const card = [...host.querySelectorAll('.pm-card')].find((c) => c.textContent?.includes(title))
    expect(card, `card ${title}`).toBeTruthy()
    const btn = [...card!.querySelectorAll('button')].find((b) => b.textContent?.includes(text))
    expect(btn, `${text} on ${title}`).toBeTruthy()
    return btn!
  }

  it('shows the four board columns with counts, cards only for root tasks', async () => {
    stubFetch({ [ROUTE]: page(TASKS) })
    await render()
    for (const label of ['待处理', '进行中', '待审核', '已完成']) {
      expect(host.textContent).toContain(label)
    }
    // cancelled is not a column; a child is not a card.
    expect(host.textContent).not.toContain('废弃方案')
    expect(host.textContent).not.toContain('子任务')
    expect(host.querySelectorAll('.task-column')).toHaveLength(4)
    expect([...host.querySelectorAll('.task-column-count')].map((n) => n.textContent)).toEqual([
      '1',
      '1',
      '1',
      '1',
    ])
  })

  it('opens the columns that wait on a human and collapses the rest', async () => {
    stubFetch({ [ROUTE]: page(TASKS) })
    await render()
    // t-submit (submitted) and t-pending (pending + review pending) both ask
    // something of the human: their columns are open, the others are not.
    expect(host.textContent).toContain('接接口')
    expect(host.textContent).toContain('写设计稿')
    expect(host.textContent).not.toContain('画图标')
    expect(cardButton('接接口', '查看执行')).toBeTruthy()
    // A collapsed header opens on tap and the pin survives a re-render.
    const header = (label: string) =>
      [...host.querySelectorAll<HTMLButtonElement>('.task-column-head')].find((b) =>
        b.textContent?.includes(label),
      )!
    await click(header('进行中'))
    expect(host.textContent).toContain('画图标')
    await click(header('进行中'))
    expect(host.textContent).not.toContain('画图标')
  })

  it('approves a delivered task through the review endpoint and re-reads', async () => {
    stubFetch({ [ROUTE]: page(TASKS), '/api/pm/tasks/t-submit/review': { ...TASKS[2], status: 'done' } })
    await render()
    await click(cardButton('接接口', '通过'))
    const call = fetchMock.mock.calls.find(([u]) => String(u).endsWith('/tasks/t-submit/review'))
    expect(call).toBeTruthy()
    expect(JSON.parse(String((call![1] as RequestInit).body))).toEqual({ approved: true })
  })

  it('approves an agent-created task to let it start', async () => {
    stubFetch({ [ROUTE]: page(TASKS), '/api/pm/tasks/t-pending/review': { ...TASKS[0], review_status: 'approved' } })
    await render()
    // The pending card is the other one the gate is on — same strip, and the
    // hint says which decision it is (start, not accept).
    expect(host.textContent).toContain('等待批准开工')
    await click(cardButton('写设计稿', '通过'))
    expect(fetchMock.mock.calls.some(([u]) => String(u).endsWith('/tasks/t-pending/review'))).toBe(true)
  })

  it('rejects with an optional reason carried as _comment', async () => {
    stubFetch({ [ROUTE]: page(TASKS), '/api/pm/tasks/t-submit/review': { ...TASKS[2], status: 'in_progress' } })
    await render()
    await click(cardButton('接接口', '驳回'))
    const box = host.querySelector('.pm-card-reason') as HTMLTextAreaElement
    expect(box).toBeTruthy()
    await act(async () => {
      // React's value tracker ignores a bare `.value =` write; the native
      // setter is what the repo's other textarea tests use.
      const setter = Object.getOwnPropertyDescriptor(window.HTMLTextAreaElement.prototype, 'value')!.set!
      setter.call(box, '缺少测试')
      box.dispatchEvent(new Event('input', { bubbles: true }))
    })
    await click(cardButton('接接口', '确认驳回'))
    const call = fetchMock.mock.calls.find(([u]) => String(u).endsWith('/tasks/t-submit/review'))
    expect(JSON.parse(String((call![1] as RequestInit).body))).toEqual({
      approved: false,
      _comment: '缺少测试',
    })
  })

  it('jumps to the round the task ran, and says so when it cannot find one', async () => {
    stubFetch({ [ROUTE]: page(TASKS), '/api/chat-sessions/cs-1/messages?offset=0&limit=200': MESSAGES })
    const { closed, execTargets } = await render()
    await click(cardButton('接接口', '查看执行'))
    expect(execTargets).toEqual([{ agentInstanceId: 'ag-2', execSessionId: 'es-77' }])
    // The sheet gets out of the way — a panel over a transcript is a dead end.
    expect(closed()).toBe(true)

    stubFetch({ [ROUTE]: page(TASKS), '/api/chat-sessions/cs-1/messages?offset=0&limit=200': { ...MESSAGES, messages: [] } })
    const second = document.createElement('div')
    document.body.appendChild(second)
    const r2 = createRoot(second)
    act(() => {
      r2.render(
        <GroupTasksSheet
          projectId="p-1"
          chatSessionId="cs-1"
          onClose={() => {}}
          onOpenExec={() => {}}
        />,
      )
    })
    await act(async () => {
      await Promise.resolve()
      await Promise.resolve()
    })
    const btn = [...second.querySelectorAll('button')].find((b) => b.textContent?.includes('查看执行'))!
    await act(async () => {
      btn.dispatchEvent(new MouseEvent('click', { bubbles: true }))
      await Promise.resolve()
      await Promise.resolve()
    })
    expect(second.textContent).toContain('未找到执行会话')
    r2.unmount()
    second.remove()
  })

  it('hands a card title to the task detail screen', async () => {
    stubFetch({ [ROUTE]: page(TASKS), '/api/pm/tasks/t-submit': TASKS[2] })
    const { closed } = await render()
    await click(cardButton('接接口', '接接口'))
    expect(closed()).toBe(true)
    expect(routes).toContain('projects/task')
    expect(usePmStore.getState().activeTask?.id).toBe('t-submit')
  })

  it('says so when the project has no tasks yet', async () => {
    stubFetch({ [ROUTE]: page([]) })
    await render()
    expect(host.textContent).toContain('这个项目还没有任务')
  })
})

describe('GroupWorkflowSheet', () => {
  const RUN = {
    id: 'r-1',
    workflow_id: 'w-1',
    status: 'running',
    definition_snapshot: { nodes: [{ id: 'n1', approval: 'auto' }, { id: 'n2', approval: 'human' }] },
  }
  const DETAIL = {
    ...RUN,
    tasks: [
      { node_id: 'n1', task_id: 't-1', title: '起草', status: 'submitted', assignee: 'ag-1' },
      { node_id: 'n2', task_id: 't-2', title: '评审', status: 'in_progress', assignee: 'u1' },
    ],
  }

  it('shows the running round, and reads an auto-approved step as done', async () => {
    stubFetch({
      '/api/pm/workflows/w-1/runs': [RUN, { ...RUN, id: 'r-0', status: 'done' }],
      '/api/pm/workflows/w-1/runs/r-1': DETAIL,
    })
    act(() => {
      root.render(<GroupWorkflowSheet workflowId="w-1" onClose={() => {}} />)
    })
    await settle()
    expect(host.textContent).toContain('起草')
    // n1 auto-approves → 已完成, not 待审核; n2 waits for a human → 进行中.
    const rows = [...host.querySelectorAll('button')].filter((b) => b.textContent?.match(/起草|评审/))
    expect(rows).toHaveLength(2)
    expect(rows[0]!.textContent).toContain('已完成')
    expect(rows[1]!.textContent).toContain('进行中')
    // Only the running round was fetched — history is the PM run view's.
    expect(fetchMock.mock.calls.some((c) => String(c[0]).includes('runs/r-1'))).toBe(true)
    expect(fetchMock.mock.calls.some((c) => String(c[0]).includes('runs/r-0'))).toBe(false)
  })

  it('says there is no running round instead of an empty list', async () => {
    stubFetch({ '/api/pm/workflows/w-1/runs': [{ ...RUN, id: 'r-9', status: 'done' }] })
    act(() => {
      root.render(<GroupWorkflowSheet workflowId="w-1" onClose={() => {}} />)
    })
    await settle()
    expect(host.textContent).toContain('当前没有运行中的一轮')
  })
})

// The panels hand off through the nav store; capture pushes without a router.
vi.mock('../stores/navStore', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../stores/navStore')>()
  return {
    ...actual,
    useNavStore: (sel: (s: { push: (r: string) => void }) => unknown) =>
      sel({ push: (r: string) => routes.push(r) }),
  }
})
