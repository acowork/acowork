/**
 * The run's place in the mobile chat transcript, after ADR-135 D25 retired the
 * execution block: one DELEGATION BUBBLE per execution session, and the round's
 * pending decision DOCKED above the composer (ADR-106 D3/D4/D5/D8/D9).
 *
 * What the cases pin:
 *
 *   1. the fold — a session's rounds are ONE item anchored at its first row, the
 *      human's own opening row is not painted twice (D3/D4);
 *   2. liveness is positive evidence only (D9): `pending` is the only read that
 *      may say "执行中", a hole is not evidence of work, and a round parked on a
 *      card is waiting for the human instead (D8);
 *   3. the card is the SURFACE's, not the bubble's (D25 N3): the bubble stays
 *      read-only — no fold, no action row, no in-place reply box;
 *   4. the retired shapes stay retired (D8/D12).
 */
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { act } from 'react'
import { renderToStaticMarkup } from 'react-dom/server'
import { createRoot, type Root } from 'react-dom/client'
import { ItemView, RowView, type ItemProps, type RowProps } from '../screens/chat/AgentChatScreen'
import { ChatRunBubble } from '../components/ChatRunBubble'
import { RoundCardDock } from '../components/RoundCardDock'
import { truncateLabel } from '../lib/chatBlocks'
import { activeRoundCard, buildTranscriptItems, type RunBlock } from '../lib/chatTranscriptGroups'
import type { BlockCard, ChatBlockEntry, ChatMessageRow } from '../lib/types'

const store = vi.hoisted(() => ({
  entries: undefined as Record<string, ChatBlockEntry> | undefined,
  useChatBlocks: vi.fn(),
  reload: vi.fn(),
}))

const api = vi.hoisted(() => ({ sendApproval: vi.fn(), sendAnswer: vi.fn() }))

vi.mock('../lib/api', async (importOriginal) => {
  const orig = await importOriginal<typeof import('../lib/api')>()
  return { ...orig, sendApproval: api.sendApproval, sendAnswer: api.sendAnswer }
})

vi.mock('../stores/chatBlockStore', () => ({
  useChatBlocks: (chatId: string, refs: readonly string[]) => store.useChatBlocks(chatId, refs),
  useChatBlockStore: Object.assign(
    (selector: (s: { reload: typeof store.reload }) => unknown) => selector({ reload: store.reload }),
    { getState: () => ({ reload: store.reload }) },
  ),
}))

const REF = 'ag|s1|r1'

function refRow(meta: ChatMessageRow['meta'] = {}): ChatMessageRow {
  return {
    seq: 3,
    ts: 1,
    from: 'ag',
    kind: 'execution_round',
    body: '',
    to: 'u1',
    meta: {
      message_id: 'round:r1',
      agent_instance_id: 'ag',
      agent_session_id: 's1',
      round_id: 'r1',
      ...meta,
    },
  } as ChatMessageRow
}

/** The human's own row that opened a round: folded into the run as its question
 *  line, never painted twice. */
function triggerRow(id: string, body: string, seq = 2): ChatMessageRow {
  return {
    seq,
    ts: 0,
    from: 'u1',
    kind: 'user_message',
    body,
    to: 'ag',
    meta: { message_id: id },
  } as ChatMessageRow
}

function entryOf(over: Partial<ChatBlockEntry> = {}): ChatBlockEntry {
  return {
    ref: REF,
    agent_instance_id: 'ag',
    agent_session_id: 's1',
    round_id: 'r1',
    status: 'ok',
    projection: {
      round_id: 'r1',
      terminal: true,
      status: 'completed',
      answer: { body: '报表已整理好。', ts: '1' },
      card: null,
    },
    ...over,
  }
}

/** The entry a round parked on `card` reads as. */
function parked(card: BlockCard, status: ChatBlockEntry['status'] = 'pending'): ChatBlockEntry {
  return entryOf({
    status,
    projection: { round_id: 'r1', terminal: status !== 'pending', status: 'waiting', card },
  })
}

function seedEntries(entries: Record<string, ChatBlockEntry>): void {
  store.entries = entries
}

function rowProps(over: Partial<RowProps> = {}): RowProps {
  return {
    row: refRow(),
    chatSessionId: 'cs-1',
    isSelf: false,
    selfAvatar: 'me',
    selfName: 'me',
    agentAvatar: 'ag',
    agentName: 'agent',
    onJumpToExec: () => {},
    onOpenAttachment: () => {},
    ...over,
  }
}

function renderRow(row: ChatMessageRow, over: Partial<RowProps> = {}): string {
  return renderToStaticMarkup(<RowView {...rowProps({ row, ...over })} />)
}

/** What the surface paints for a set of rows: the layout folds it, so a run is
 *  always reached through an item. */
function renderRows(rows: ChatMessageRow[], over: Partial<ItemProps> = {}): string {
  const layout = buildTranscriptItems(rows, (r) => `k:${r.meta?.message_id}`)
  return renderToStaticMarkup(
    <>
      {layout.items.map((item) => (
        <ItemView
          key={item.kind === 'run' ? item.anchorRow.seq : item.row.seq}
          item={item}
          entries={store.entries ?? {}}
          {...rowProps(over as Partial<RowProps>)}
          {...over}
        />
      ))}
    </>,
  )
}

/** The single run a set of rows folds into — fails loudly when it is not one. */
function onlyBlock(rows: ChatMessageRow[]): RunBlock {
  const run = buildTranscriptItems(rows, (r) => `k:${r.meta?.message_id}`).items.find(
    (i) => i.kind === 'run',
  )
  if (!run || run.kind !== 'run') throw new Error('expected exactly one run item')
  return run
}

function renderBubble(block: RunBlock, entries: Record<string, ChatBlockEntry>): string {
  return renderToStaticMarkup(
    <ChatRunBubble
      block={block}
      entries={entries}
      showHeaderAvatar="ag"
      agentName="agent"
      onOpen={() => {}}
    />,
  )
}

beforeEach(() => {
  store.entries = undefined
  store.useChatBlocks.mockImplementation(() => store.entries ?? {})
  store.reload.mockClear()
  api.sendApproval.mockReset().mockResolvedValue(undefined)
  api.sendAnswer.mockReset().mockResolvedValue(undefined)
})

describe('the fold: one item per execution session (D3/D4)', () => {
  it('the rounds of ONE session fold into a single item anchored at its first row', () => {
    const rows = [
      triggerRow('u1', '帮我整理报表'),
      refRow({ in_reply_to: 'u1' }),
      triggerRow('u2', '再按月份汇总', 4),
      refRow({ round_id: 'r2', in_reply_to: 'u2', message_id: 'round:r2' }),
    ]
    const items = buildTranscriptItems(rows, (r) => `k:${r.meta?.message_id}`).items
    expect(items.filter((i) => i.kind === 'run')).toHaveLength(1)
    const block = onlyBlock(rows)
    expect(block.rounds.map((r) => r.ref)).toEqual(['ag|s1|r1', 'ag|s1|r2'])
    // The run sits where the session FIRST appeared: a continuation adds a round
    // without moving it, so the exchange keeps reading question-then-answer.
    expect(block.anchorRow.meta?.round_id).toBe('r1')
    seedEntries({
      'ag|s1|r1': entryOf({ ref: 'ag|s1|r1' }),
      'ag|s1|r2': entryOf({
        ref: 'ag|s1|r2',
        round_id: 'r2',
        projection: {
          round_id: 'r2',
          terminal: true,
          status: 'completed',
          answer: { body: '按月汇总好了。', ts: '2' },
        },
      }),
    })
    const html = renderRows(rows)
    // One bubble for two rounds, and the human's own rows are folded inside the
    // run — the transcript holds no second bubble for the same sentence.
    expect(html.match(/data-testid="exec-bubble"/g)).toHaveLength(1)
    expect(html).not.toContain('bubble-raw')
    // The bubble speaks the run's LAST word: the newest round that answered.
    expect(html).toContain('按月汇总好了。')
  })

  it('two execution sessions in one chat stay two bubbles, not one merged run', () => {
    const rows = [
      triggerRow('u1', '任务甲'),
      refRow({ in_reply_to: 'u1' }),
      refRow({ agent_session_id: 's2', round_id: 'r9', in_reply_to: 'u1', message_id: 'round:s2' }),
    ]
    const runs = buildTranscriptItems(rows, (r) => `k:${r.meta?.message_id}`).items.filter(
      (i) => i.kind === 'run',
    ) as RunBlock[]
    expect(runs).toHaveLength(2)
    // The fan-out trigger belongs to the FIRST run; the second must not render
    // the same sentence again.
    expect(runs[0]!.rounds[0]!.showUserLine).toBe(true)
    expect(runs[1]!.rounds[0]!.showUserLine).toBe(false)
  })

  it('an opener round keeps its trigger as its own bubble', () => {
    const rows = [
      triggerRow('u1', '修复分页不满屏', 1),
      refRow({ in_reply_to: 'u1', opened_new: true, assignment_brief: 'Fix the pagination bug' }),
      triggerRow('u2', 'also add tests', 4),
      { ...refRow({ round_id: 'r2', message_id: 'round:r2', in_reply_to: 'u2', opened_new: false }), seq: 5 },
    ]
    const { items, keyOfSeq } = buildTranscriptItems(rows, (r) => `k:${r.meta?.message_id}`)
    // The opener's question stands alone; the continuation stays folded — one
    // bubble, then the run that answers both.
    expect(items.map((i) => i.kind)).toEqual(['row', 'run'])
    const block = items[1] as RunBlock
    const [opener, continuation] = block.rounds
    expect(opener?.questionOnTranscript).toBe(true)
    expect(opener?.showUserLine).toBe(false)
    expect(continuation?.showUserLine).toBe(true)
    // Locate: the opener's seq points at its OWN bubble, the continuation's
    // trigger still points at the run that draws it.
    expect(keyOfSeq.get(1)).toBe('k:u1')
    expect(keyOfSeq.get(4)).toBe(`k:${block.anchorRow.meta?.message_id}`)
  })

  it('a reference row with no coordinates is a hole of its own, not a run', () => {
    const rows = [refRow({ agent_session_id: '' })]
    const items = buildTranscriptItems(rows, (r) => `k:${r.meta?.message_id}`).items
    expect(items.map((i) => i.kind)).toEqual(['row'])
    expect(renderRows(rows)).toContain('本轮执行已不可用')
  })
})

describe('the bubble: state word and latest answer (D9/D25)', () => {
  it('a settled run says 已完成 and shows its answer', () => {
    seedEntries({ [REF]: entryOf() })
    const html = renderBubble(onlyBlock([refRow()]), store.entries!)
    expect(html).toContain('data-testid="exec-bubble"')
    expect(html).toContain('data-status="idle"')
    expect(html).toContain('已完成')
    expect(html).toContain('报表已整理好。')
  })

  it('pending is the one read that may say 执行中, and it is the surface live line', () => {
    const running = entryOf({
      status: 'pending',
      projection: { round_id: 'r1', terminal: false, status: 'in_progress' },
    })
    const html = renderBubble(onlyBlock([refRow()]), { [REF]: running })
    expect(html).toContain('data-status="running"')
    expect(html).toContain('执行中')
  })

  it('a round parked on a card is waiting for the human, not running (D8)', () => {
    const card: BlockCard = { kind: 'approval', request_id: 'rq-1', prompt: '允许执行 bash？' }
    const html = renderBubble(onlyBlock([refRow()]), { [REF]: parked(card) })
    expect(html).toContain('data-status="waiting_approval"')
    expect(html).toContain('等待你回复')
    expect(html).not.toContain('执行中')
  })

  it('an unread round invents nothing (D9): no answer, no running word', () => {
    const html = renderBubble(onlyBlock([refRow()]), {})
    expect(html).toContain('data-status="idle"')
    expect(html).not.toContain('执行中')
  })

  it('a hole is worded as a fault, not as work in flight (D5)', () => {
    const html = renderBubble(onlyBlock([refRow()]), {
      [REF]: entryOf({ status: 'unreachable', projection: undefined }),
    })
    expect(html).toContain('data-status="failed"')
    expect(html).toContain('本轮执行失败')
    expect(html).not.toContain('执行中')
  })

  it('the newest answer survives a newer round that has not spoken yet', () => {
    const rows = [
      triggerRow('u1', '帮我整理报表'),
      refRow({ in_reply_to: 'u1' }),
      triggerRow('u2', '再按月份汇总', 4),
      refRow({ round_id: 'r2', in_reply_to: 'u2', message_id: 'round:r2' }),
    ]
    const html = renderBubble(onlyBlock(rows), {
      'ag|s1|r1': entryOf({ ref: 'ag|s1|r1' }),
      'ag|s1|r2': entryOf({
        ref: 'ag|s1|r2',
        round_id: 'r2',
        status: 'pending',
        projection: { round_id: 'r2', terminal: false, status: 'in_progress' },
      }),
    })
    // The run is live (the newest round is pending) and still shows the last
    // answer it actually gave.
    expect(html).toContain('data-status="running"')
    expect(html).toContain('报表已整理好。')
  })

  it('the bubble is where a locate lands, and the card is not drawn in it (D25 N3)', () => {
    const card: BlockCard = { kind: 'approval', request_id: 'rq-1', prompt: '允许执行 bash？' }
    seedEntries({ [REF]: parked(card) })
    const html = renderRows([refRow()])
    // The locate ("去续投", a source chip) scrolls to `data-session`.
    expect(html).toContain('data-session="ag|s1"')
    // The retired block's grammar: no fold, no action row, no in-place reply box
    // — and the decision is NOT in the bubble, it is the dock's.
    expect(html).not.toContain('explore-toggle')
    expect(html).not.toContain('chat-run-actions')
    expect(html).not.toContain('chat-block-reply')
    expect(html).not.toContain('data-testid="block-card-open"')
    expect(html).not.toContain('允许执行 bash？')
  })

  it('tapping the bubble opens the execution session that holds the work', () => {
    const host = document.createElement('div')
    document.body.append(host)
    ;(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true
    const root = createRoot(host)
    const onJumpToExec = vi.fn()
    act(() =>
      root.render(
        <ItemView
          item={onlyBlock([refRow()])}
          entries={{ [REF]: entryOf() }}
          {...rowProps({ onJumpToExec })}
        />,
      ),
    )
    act(() => {
      host.querySelector<HTMLButtonElement>('.delegation-bubble')!.click()
    })
    expect(onJumpToExec).toHaveBeenCalledWith('ag', 's1')
    act(() => root.unmount())
    host.remove()
  })
})

describe('the dock owns the decision (D25 N3)', () => {
  let host: HTMLDivElement
  let root: Root

  beforeEach(() => {
    ;(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true
    host = document.createElement('div')
    document.body.append(host)
    root = createRoot(host)
  })

  afterEach(() => {
    act(() => root.unmount())
    host.remove()
  })

  const APPROVAL: BlockCard = { kind: 'approval', request_id: 'rq-1', prompt: '允许执行 bash？' }

  function mountDock(entries: Record<string, ChatBlockEntry>, over: { canAnswer?: boolean } = {}) {
    const items = buildTranscriptItems([refRow()], (r) => `k:${r.meta?.message_id}`).items
    const docked = activeRoundCard(items, entries)
    const onReplyToRound = vi.fn()
    act(() =>
      root.render(
        <RoundCardDock
          docked={docked}
          chatSessionId="cs-1"
          {...(over.canAnswer === undefined ? {} : { canAnswer: over.canAnswer })}
          onReplyToRound={onReplyToRound}
        />,
      ),
    )
    return { onReplyToRound }
  }

  it('an approval is one line that opens the sheet, and the sheet decides it', async () => {
    mountDock({ [REF]: parked(APPROVAL) })
    expect(host.querySelector('[data-testid="chat-round-card-dock"]')).not.toBeNull()
    expect(host.innerHTML).toContain('需要审批')
    expect(host.innerHTML).toContain('允许执行 bash？')
    // The buttons are one tap further: the line opens a bottom sheet.
    const opener = host.querySelector<HTMLButtonElement>('[data-testid="block-card-open"]')!
    act(() => opener.click())
    expect(host.querySelector('[role="dialog"]')).not.toBeNull()
    const approve = Array.from(host.querySelectorAll<HTMLButtonElement>('.chat-sheet-option')).find(
      (b) => b.textContent === '批准',
    )!
    await act(async () => {
      approve.click()
    })
    expect(api.sendApproval).toHaveBeenCalledWith('ag', 's1', 'rq-1', true)
    // The answered round is re-read on the decision, not on a later projection.
    expect(store.reload).toHaveBeenCalledWith('cs-1', [REF])
  })

  it('an ask_question offers its labels plus free text', async () => {
    const card: BlockCard = {
      kind: 'ask_question',
      request_id: 'rq-2',
      prompt: '选哪个格式？',
      options: ['CSV', 'XLSX'],
    }
    mountDock({ [REF]: parked(card) })
    act(() => host.querySelector<HTMLButtonElement>('[data-testid="block-card-open"]')!.click())
    const xlsx = Array.from(host.querySelectorAll<HTMLButtonElement>('.chat-sheet-option')).find(
      (b) => b.textContent === 'XLSX',
    )!
    await act(async () => {
      xlsx.click()
    })
    expect(api.sendAnswer).toHaveBeenCalledWith('ag', 's1', 'rq-2', 'XLSX')
  })

  it('a pause is answered by the composer, so it addresses the round (D6 level 1)', () => {
    const card: BlockCard = { kind: 'pause', request_id: 'rq-3', prompt: '下一步要改配置' }
    const { onReplyToRound } = mountDock({ [REF]: parked(card) })
    expect(host.innerHTML).toContain('继续执行')
    expect(host.querySelector('[data-testid="block-card-open"]')).toBeNull()
    act(() => host.querySelector<HTMLButtonElement>('[data-testid="block-reply"]')!.click())
    expect(onReplyToRound).toHaveBeenCalledWith('round:r1', '下一步要改配置')
  })

  it('a viewer who is not the round answerer gets the question, not the buttons (D10)', () => {
    mountDock({ [REF]: parked(APPROVAL) }, { canAnswer: false })
    expect(host.querySelector('[data-testid="block-card-open"]')).toBeNull()
    expect(host.innerHTML).toContain('允许执行 bash？')
    expect(host.innerHTML).toContain('只有发起本轮的人可以回复')
  })

  it('nothing to decide → nothing to dock, and a settled round is not docked either', () => {
    mountDock({ [REF]: entryOf() })
    expect(host.innerHTML).toBe('')
    mountDock({})
    expect(host.innerHTML).toBe('')
  })

  it('the NEWEST parked round wins: an older card is history, not the question', () => {
    const rows = [
      triggerRow('u1', '帮我整理报表'),
      refRow({ in_reply_to: 'u1' }),
      triggerRow('u2', '再按月份汇总', 4),
      { ...refRow({ round_id: 'r2', in_reply_to: 'u2', message_id: 'round:r2' }), seq: 5 },
    ]
    const items = buildTranscriptItems(rows, (r) => `k:${r.meta?.message_id}`).items
    const older = parked({ kind: 'approval', request_id: 'rq-old', prompt: '旧的' })
    // (the rows above carry distinct seqs: 2, 3, 4, 5)
    const newer = parked({ kind: 'ask_question', request_id: 'rq-new', prompt: '新的' })
    const docked = activeRoundCard(items, {
      'ag|s1|r1': older,
      'ag|s1|r2': { ...newer, ref: 'ag|s1|r2', round_id: 'r2' },
    })
    expect(docked?.card.request_id).toBe('rq-new')
    expect(docked?.block.execSessionId).toBe('s1')
  })
})

describe('truncateLabel', () => {
  it('collapses whitespace and bounds one line', () => {
    expect(truncateLabel('  a\n b  ')).toBe('a b')
    expect(truncateLabel('')).toBe('')
    expect(truncateLabel('x'.repeat(80), 34)).toBe(`${'x'.repeat(34)}…`)
  })
})

describe('the retired shapes stay retired (D8/D12)', () => {
  it('a legacy card row paints nothing — the decision is the dock own', () => {
    const row = {
      seq: 5,
      ts: 3,
      from: 'ag',
      kind: 'interaction_request',
      body: '',
      to: 'u1',
      meta: { message_id: 'm2' },
    } as ChatMessageRow
    expect(renderRow(row)).toBe('')
  })

  it('a bodyless Router answer says so instead of collapsing into an empty bubble', () => {
    const row = {
      seq: 5,
      ts: 3,
      from: 'ag',
      kind: 'agent_message',
      body: '',
      to: 'u1',
      meta: { message_id: 'm2' },
    } as ChatMessageRow
    expect(renderRow(row)).toContain('（无内容）')
  })
})

