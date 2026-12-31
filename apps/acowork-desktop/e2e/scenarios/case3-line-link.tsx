// L3 case 3 — markdown 文件链接带行号，首次点击就能定位到行 (matrix row 18).
//
// The first click is the hard one: the editor panel mounts lazily and Monaco
// finishes bootstrapping AFTER the file content arrives, so the jump that was
// queued behind the spinner used to be dropped and the file opened at line 1
// (a second click worked because the model was bound by then). Only a real
// Monaco in a real layout shows whether line 120 made it into the viewport.
import { ChatMarkdown } from "../../src/components/chat/ChatMarkdown";
import { FileEditorPanel } from "../../src/components/editor/FileEditorPanel";
import { initMonaco } from "../../src/lib/monacoBootstrap";
import { useAgentStore } from "../../src/stores/agentStore";
import { useChatStore } from "../../src/stores/chatStore";
import { useWorkspaceStore } from "../../src/stores/workspaceStore";
import { mount, stubGatewayOrigin } from "./mount";

export const AGENT = "com.acowork.senior-engineer";
export const SESSION = "exec-3";
export const WORKSPACE = "ws-1";
export const REL_PATH = "src/app.ts";
/** 1-based line the link names, and the text that lives there. */
export const TARGET_LINE = 120;
export const MARKER = "MARKER_LINE_120";

export const CHAT_CONTENT = `构建挂在这一行：[src/app.ts:120](src/app.ts#L${TARGET_LINE})`;

export function run(): void {
  stubGatewayOrigin();
  initMonaco();

  useAgentStore.setState({
    selectedAgentId: AGENT,
    agents: {
      [AGENT]: {
        meta: { name: "Builder", role: "engineer", alive: true, ready: true },
        sessions: [],
        pagination: { currentPage: 1, totalPages: 1, totalCount: 0, pageSize: 20 },
        isLoading: false,
        sessionTitle: null,
      },
    } as never,
  } as never);
  useChatStore.setState({
    agentStates: { [AGENT]: { activeSessionId: SESSION } },
  } as never);
  useWorkspaceStore.setState({
    workspaces: [{ id: WORKSPACE, path: "/ws" }],
    sessionWorkspaceMap: { [SESSION]: WORKSPACE },
  } as never);

  mount(
    <div style={{ display: "flex", height: "100%", minHeight: 0 }}>
      <div id="transcript" style={{ width: 420, padding: 16 }}>
        <ChatMarkdown content={CHAT_CONTENT} />
      </div>
      <div id="editor" style={{ flex: 1, minWidth: 0, height: 320 }}>
        <FileEditorPanel width={800} />
      </div>
    </div>,
  );
}
