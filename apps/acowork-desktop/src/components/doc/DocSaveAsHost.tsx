/**
 * app「另存为」的选择器宿主 —— 挂载一次，服务所有会存文件的 app 画布。
 *
 * 只是 `stores/docSaveAsStore` 的 UI 半边：把当前请求喂给 `DocImportTargetDialog`
 * 并把选择结果交回去。放在这里而不是放进某个画布组件，是因为宿主不应当决定
 * 落点策略（那在 `lib/docAppSave`），也不该重复实现一遍选择器。
 *
 * 文件名在这里是**可改的**：另存为要回答「存成什么名字」，只让选目录的话，
 * 用户重复另存为同一份文档就只能得到 `名字 (2).docx`。
 */
import { useEffect, useState } from "react";
import { useDocSaveAsStore } from "../../stores/docSaveAsStore";
import { DocImportTargetDialog } from "./DocImportTargetDialog";
import { useTranslation } from "../../i18n/useTranslation";

export function DocSaveAsHost() {
    const { t } = useTranslation();
    const request = useDocSaveAsStore((s) => s.request);
    const settle = useDocSaveAsStore((s) => s.settle);
    // 一次请求一个初值；用户改过的名字不跨请求留存。
    const [name, setName] = useState("");
    useEffect(() => {
        setName(request?.fileName ?? "");
    }, [request]);

    if (!request) return null;
    return (
        <DocImportTargetDialog
            fileName={request.fileName}
            editableName={{ value: name, onChange: setName }}
            title={t("doc.saveAsTitle")}
            preferredDirId={request.preferredDirId}
            onCancel={() => settle(null)}
            onConfirm={(dirId) => settle({ dirId, fileName: name.trim() })}
        />
    );
}