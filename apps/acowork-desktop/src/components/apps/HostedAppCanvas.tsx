/**
 * 左栏单独打开的 app 画布（不是编辑器 tab 里的预览）。
 *
 * 它唯一负责的事：**这个画布保存到哪**。app 交回字节时不带位置，画布自己知道
 * 「我已经存成哪个条目」—— 记在这个组件的 ref 里，随 **会话挂载** 一起生灭：
 * 显式退出 / LRU 淘汰 / 换到另一个 keep-alive 实例才卸；切到聊天等导航
 * **不**卸（见 `aliveHostedAppIds`）。否则「保存」会静默盖掉一个用户没在看的文件。
 *
 * 保存语义（`lib/docAppSave`）：
 * - Save（第一次）：静默新建在 `我的文档`，不弹框 —— 保存不是另存为，没有要问
 *   的东西；新建文件默认落点就是这里。
 * - Save（之后）：原地覆盖刚建的那个条目，不再新建、不报重名、不问目录。
 * - Save As（app 明确 `saveAs`）：走 doc 目录选择器（`DocSaveAsHost`），新建，
 *   并重新绑定。宿主不从文件名推断另存为 —— `gridcraft` 的桥要靠自己报上来。
 */
import { useCallback, useRef } from "react";
import { useTranslation } from "../../i18n/useTranslation";
import { NO_USER_DOCS_HOME, saveAppFileToDoc } from "../../lib/docAppSave";
import type { DocAppBinding } from "../../lib/docAppSave";
import { openDocSaveAs } from "../../stores/docSaveAsStore";
import type { AppDto } from "../../lib/apps-api";
import { AppFrame, type AppFrameSaveFile } from "./AppFrame";

export function HostedAppCanvas({ app }: { app: AppDto }) {
    const { t } = useTranslation();
    const boundRef = useRef<DocAppBinding | null>(null);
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
                // 绑定 = 画布现在拥有的文档；覆盖时它是同一个条目（名字也没变）。
                boundRef.current = binding;
                // 回执带上条目真正的名字：Save As 之后 app 要改自己的标题栏，
                // 否则它还显示另存为之前的那个文档。
                return { name: docName };
            } catch (e) {
                // 「没有账号」是唯一需要本地化措辞的失败：剩下的原样交给 app，
                // 它自己决定怎么显示（`AppFrame` 会把 message 回给 iframe）。
                if (e instanceof Error && e.message.startsWith(NO_USER_DOCS_HOME)) {
                    throw new Error(t("doc.saveNoAccount"));
                }
                throw e;
            }
        },
        [t],
    );
    // Quit lives on the left-nav icon (no chrome row over the app ribbon).
    return <AppFrame app={app} onSaveFile={onSaveFile} />;
}