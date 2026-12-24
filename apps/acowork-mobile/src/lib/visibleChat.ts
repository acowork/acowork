/**
 * Which chat transcript is on screen right now.
 *
 * The `chat/changed` doorbell is content-free — the broker has no subscription
 * ACL, so the signal names no session and the listener has to decide what to
 * re-read. On a phone at most ONE transcript is visible, and re-reading one
 * costs a window page plus a block resolution per execution session, so the
 * answer must be "the one on screen" rather than "every chat this process ever
 * opened" — the old rule grew with how long the app had been running and how
 * many bots had been tapped, i.e. the doorbell got more expensive the more the
 * app was used.
 *
 * The nav stack is the authority: a screen the user has navigated away from is
 * not on screen, whatever its store still holds.
 */
import { useNavStore } from '../stores/navStore'
import { useChatStore } from '../stores/chatStore'
import { useProjectGroupStore } from '../stores/projectGroupStore'

/** The transcript on screen. `null` when no chat surface is showing. */
export type VisibleChat =
    | { kind: 'agent'; agentId: string }
    | { kind: 'group'; chatSessionId: string }

export function visibleChat(): VisibleChat | null {
    const nav = useNavStore.getState()
    if (nav.activeTab !== 'chat') return null
    const stack = nav.stacks[nav.activeTab] ?? []
    const route = stack[stack.length - 1]

    if (route === 'chat/agent') {
        const agentId = useChatStore.getState().selectedAgentId
        return agentId ? { kind: 'agent', agentId } : null
    }
    if (route === 'chat/group') {
        const chatSessionId = useProjectGroupStore.getState().activeGroupId
        return chatSessionId ? { kind: 'group', chatSessionId } : null
    }
    return null
}
