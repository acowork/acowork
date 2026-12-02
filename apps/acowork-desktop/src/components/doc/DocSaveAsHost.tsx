/**
 * app「另存为」的目录选择器宿主 —— 挂载一次，服务所有会存文件的 app 画布。
 *
 * 只是 `stores/docSaveAsStore` 的 UI 半边：把当前请求喂给 `DocImportTargetDialog`
 * 并把选择结果交回去。放在这里而不是放进某个画布组件，是因为宿主不应当决定
 * 落点策略（那在 `lib/docAppSave`），也不该重复实现一遍选择器。
 */
import { useDocSaveAsStore } from "../../stores/docSaveAsStore";
import { DocImportTargetDialog } from "./DocImportTargetDialog";
import { useTranslation } from "../../i18n/useTranslation";

export function DocSaveAsHost() {
    const { t } = useTranslation();
    const request = useDocSaveAsStore((s) => s.request);
    const settle = useDocSaveAsStore((s) => s.settle);
    if (!request) return null;
    return (
        <DocImportTargetDialog
            fileName={request.fileName}
            title={t("doc.saveAsTitle")}
            preferredDirId={request.preferredDirId}
            onCancel={() => settle(null)}
            onConfirm={(dirId) => settle(dirId)}
        />
    );
}