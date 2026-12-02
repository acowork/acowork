// SPDX-License-Identifier: Apache-2.0
// Copyright the ACowork project contributors.
//
// 「这个文件用哪个 viewer」的唯一一张表。
//
// 右侧工作区的编辑器 tab 和文档库里的导入文件预览必须长得一样、行为一样 ——
// 它们读的是同一批组件、同一份字节。所以分派只有这一处：两个调用方各自传
// (agentId, workspaceId, relPath, fileName)，由这里决定挂哪个组件。
//
// 为什么不是「抽一个 PreivewSwitch 组件」：分派结果是一个 ReactNode，调用方
// 的 `<Suspense>` 边界、tab 状态、聊天投递都在自己那一层，包成组件只会多一层
// 包装而没有共享任何东西。共享的是那张表，不是一个壳。
//
// 文档库那条路复用它时传的是一组 `__doc__` 哨兵坐标（见
// `lib/docFileBlob.ts::docFileRef`，条目形状出自 `lib/docEntry.ts`），viewer
// 完全不知道字节来自文档服务。
//
// Office (docx / xlsx / pptx / legacy doc·ppt·xls) 没有内置转换预览：没有
// 对应 craft app 时走 `CraftInstallPanel`，有 app 时由调用方在分派之前挂
// `VisualAppPreview`。PDF 仍用内置 PdfViewer；CSV 仍用 SheetViewer。

import { lazy } from "react";
import type { ReactNode } from "react";
import type { PdfChatProps } from "./PdfViewer";
import { CraftInstallPanel } from "./CraftInstallPanel";
import { requiredCraftAppId } from "./filePreview";

const PdfViewer = lazy(() => import("./PdfViewer"));
const SheetViewer = lazy(() => import("./SheetViewer"));
const UnsupportedDocViewer = lazy(() => import("./UnsupportedDocViewer"));

/** Everything a document viewer needs to fetch the bytes it renders. */
export interface DocumentViewerTarget {
    agentId: string;
    workspaceId: string;
    relPath: string;
    fileName: string;
    /** Bumped to force a re-read after the file changed on disk. */
    previewSeq?: number;
}

/**
 * Pick the viewer component for one document. `docChat` is the "send this to the
 * agent" hand-off — an empty object is legitimate: a surface without a composer
 * (the doc-library preview) mounts the same viewers with the pins disabled.
 */
export function renderDocumentViewer(
    file: DocumentViewerTarget,
    docChat: PdfChatProps,
): ReactNode {
    const viewerFile = {
        agentId: file.agentId,
        workspaceId: file.workspaceId,
        relPath: file.relPath,
        fileName: file.fileName,
        previewSeq: file.previewSeq,
    };
    if (/\.pdf$/i.test(file.fileName)) return <PdfViewer {...viewerFile} {...docChat} />;
    if (/\.csv$/i.test(file.fileName)) return <SheetViewer {...viewerFile} />;
    // Office formats that need a craft app — install panel, never convert.
    if (requiredCraftAppId(file.fileName)) {
        return <CraftInstallPanel fileName={file.fileName} />;
    }
    // Anything else in the document set (nothing today) keeps the card.
    return <UnsupportedDocViewer {...viewerFile} />;
}
