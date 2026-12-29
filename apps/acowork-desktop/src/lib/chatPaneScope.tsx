//! Which (agent, session) the chat surface in front is talking to.
//!
//! The 1:1 page reads that pair from the global selection: `selectedAgentId`
//! plus that agent's `activeSessionId`. That is ONE slot per agent, and it
//! cannot serve the group chat's tab strip, where the SAME bot can have two
//! execution sessions open side by side — both tabs would claim the slot.
//!
//! So a surface that owns a fixed pair (the group chat's exec tab) wraps its
//! `ChatPanel` in this scope and every reader asks the scope first. With no
//! scope in the tree the answer is the global selection, character for
//! character what it was before: the 1:1 page and its tests go down the old
//! path untouched.
import { createContext, useContext, useEffect, type ReactNode } from "react";
import { useAgentStore } from "../stores/agentStore";
import { useChatStore } from "../stores/chatStore";

export interface ChatPaneScopeValue {
  agentId: string;
  /** The session this pane is pinned to. */
  sessionId: string;
}

const ChatPaneScopeContext = createContext<ChatPaneScopeValue | null>(null);

/** The mounted scope, mirrored for the callers that are not components — the
 *  chat markdown link handler and the workspace watch reporter are reached
 *  from deep inside the surface and read the selection off the store. They read
 *  this instead, so a group exec tab's links and file watches land on the bot
 *  that tab shows. Cleared on unmount: a stale mirror would outlive the tab. */
let mountedScope: ChatPaneScopeValue | null = null;

export function ChatPaneScopeProvider({
  value,
  children,
}: {
  value: ChatPaneScopeValue;
  children: ReactNode;
}) {
  useEffect(() => {
    mountedScope = value;
    return () => {
      if (mountedScope === value) mountedScope = null;
    };
  }, [value]);
  return <ChatPaneScopeContext.Provider value={value}>{children}</ChatPaneScopeContext.Provider>;
}

/** `usePaneAgentId` for code that runs outside React (event handlers, timers,
 *  module-level watchers). */
export function currentPaneAgentId(): string | null {
  return mountedScope?.agentId ?? useAgentStore.getState().selectedAgentId;
}

/** The scope itself, or null outside one. */
export function useChatPaneScope(): ChatPaneScopeValue | null {
  return useContext(ChatPaneScopeContext);
}

/** The pane's agent, else the globally selected one. */
export function usePaneAgentId(): string | null {
  const scope = useContext(ChatPaneScopeContext);
  const global = useAgentStore((s) => s.selectedAgentId);
  return scope?.agentId ?? global;
}

/** The pane's session, else the globally selected agent's active session. */
export function usePaneSessionId(): string | null {
  const scope = useContext(ChatPaneScopeContext);
  const globalAgentId = useAgentStore((s) => s.selectedAgentId);
  const globalSessionId = useChatStore((s) =>
    globalAgentId ? (s.agentStates[globalAgentId]?.activeSessionId ?? null) : null,
  );
  // Both store hooks run unconditionally (rules of hooks); the scope wins.
  return scope ? scope.sessionId : globalSessionId;
}
