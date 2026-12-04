/**
 * 左栏单独打开的 app 画布（不是编辑器 tab 里的预览）。
 *
 * 它唯一负责的事：**这个画布保存到哪**。app 交回字节时不带位置，画布自己知道
 * 「我已经存成哪个条目」—— 记在这个组件的 ref 里，随 **会话挂载** 一起生灭：
 * 显式退出 / LRU 淘汰才卸；切到聊天等导航 **不**卸（见 `aliveHostedAppIds`）。
 *
 * DOC 投递的文档走 `hostedAppDocumentStore`：带 `openFile` + 预绑 doc 条目，
 * 单文档替换（脏确认在投递方 / 退出方）。
 *
 * 保存语义（`lib/docAppSave`）：
 * - Save（第一次）：静默新建在 `我的文档`，不弹框。
 * - Save（之后）：原地覆盖绑定条目。
 * - Save As：走 doc 目录选择器并重新绑定。
 */
import { useCallback, useEffect, useMemo, useRef } from "react";
import { useTranslation } from "../../i18n/useTranslation";
import { NO_USER_DOCS_HOME, saveAppFileToDoc } from "../../lib/docAppSave";
import type { DocAppBinding } from "../../lib/docAppSave";
import { openDocSaveAs } from "../../stores/docSaveAsStore";
import { useHostedAppDocumentStore } from "../../stores/hostedAppDocumentStore";
import type { AppDto } from "../../lib/apps-api";
import { AppFrame, type AppFrameSaveFile } from "./AppFrame";

export function HostedAppCanvas({ app }: { app: AppDto }) {
    const { t } = useTranslation();
    const boundRef = useRef<DocAppBinding | null>(null);
    const handoff = useHostedAppDocumentStore((s) => s.byAppId[app.id] ?? null);
    const getBytes = useHostedAppDocumentStore((s) => s.getBytes);
    const setDirtyFromApp = useHostedAppDocumentStore((s) => s.setDirtyFromApp);
    const markSaved = useHostedAppDocumentStore((s) => s.markSaved);

    // DOC (or other) handoff pre-binds the save target for this document.
    // Slot clear lives in `quitHostedApp` / LRU — do not clear on canvas effect
    // teardown (that wiped handoffs while the keep-alive session was still up).
    useEffect(() => {
        if (handoff?.binding) boundRef.current = handoff.binding;
    }, [handoff?.seq, handoff?.binding]);

    const onSaveFile = useCallback(
        async ({ name, bytes, saveAs }: AppFrameSaveFile) => {
            try {
                const { binding, docName } = await saveAppFileToDoc({
                    binding: boundRef.current,
                    name,
                    bytes,
                    saveAs,
                    pickDir: openDocSaveAs,
                });
                boundRef.current = binding;
                markSaved(app.id);
                return { name: docName };
            } catch (e) {
                if (e instanceof Error && e.message.startsWith(NO_USER_DOCS_HOME)) {
                    throw new Error(t("doc.saveNoAccount"));
                }
                throw e;
            }
        },
        [app.id, markSaved, t],
    );

    const onDirtyChange = useCallback(
        (dirty: boolean) => {
            setDirtyFromApp(app.id, dirty);
        },
        [app.id, setDirtyFromApp],
    );

    const openFile = useMemo(() => {
        if (!handoff) return null;
        const bytes = getBytes(app.id);
        if (!bytes) return null;
        // seq in deps so a replace re-pushes even when name stays similar.
        void handoff.seq;
        return { name: handoff.name, getBytes: () => getBytes(app.id) ?? bytes };
    }, [app.id, handoff, getBytes]);

    return (
        <AppFrame
            app={app}
            openFile={openFile}
            onSaveFile={onSaveFile}
            onDirtyChange={onDirtyChange}
        />
    );
}
