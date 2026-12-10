/**
 * DocFilePreview — 文档库里「导入文件」条目的预览面板。
 *
 * 预览方式与右侧工作区**完全一致**，因为这根本就是同一段代码：
 * `components/editor/documentViewer.tsx::renderDocumentViewer` 决定挂哪个
 * viewer（PdfViewer / SheetViewer / CraftInstallPanel /
 * UnsupportedDocViewer），图片用工作区那个 ImageViewer（缩放 + 像素坐标）。
 * 桥接点只有一个：`docFileRef()` 把文档条目映射成 viewers 要的
 * `(agentId, workspaceId, relPath)` 三元组，`__doc__` 哨兵让 URL 构造器指向
 * `GET /api/doc/docs/{id}/file`。所以这里没有任何一个 viewer 需要被改动。
 *
 * 「用哪个渲染器」也和工作区同一条规则、同一个顺序：先问装了的 craft app
 * （wordcraft / deckcraft / gridcraft / pdfcraft 这类声明了 docx / xlsx / pptx
 * / pdf 的），命中则**投递到左侧导航保活 iframe**（单文档替换 + 脏确认），
 * 不再在 DOC 栏内嵌 `VisualAppPreview`——chat 工作区预览仍用原组件。没命中
 * 才回落到内置 viewer 或安装引导。`pickVisualApp` + `useHostedApps` 共用。
 *
 * 唯一的差别是「加入对话」那一组手势：文档库条目没有工作区路径可交给 agent，
 * 所以在 ImageViewer 上禁用（带原因 tooltip），文档类 viewer 拿到空的 chat
 * hand-off —— 与工作区里一个没有 composer 的会话表现一致。
 */
import { Suspense } from "react";
import { Loader2 } from "lucide-react";
import { useTranslation } from "../../i18n/useTranslation";
import { useWorkspaceFileBlob } from "../../hooks/useWorkspaceFileBlob";
import { docFileRef } from "../../lib/docFileBlob";
import { docEntryExt, type DocEntryRef } from "../../lib/docEntry";
import { renderDocumentViewer } from "../../components/editor/documentViewer";
import { ImageViewer } from "../../components/editor/ImageViewer";
import { isHostedPreviewCandidate, pickVisualApp, useHostedApps } from "../../components/editor/visualCanvas";
import { DocOpenInHostedApp } from "./DocOpenInHostedApp";

/** 文档库预览没有工作区路径，所以图像 viewer 的对话手势不可用。 */
const IMAGE_EXT_RE = /^(?:png|jpe?g|gif|webp|bmp|svg)$/;

export function DocFilePreview({
  entry,
  /** Docs panel: after craft handoff, clear selection and stay on the folder. */
  dismissDocSelection = false,
  /** Editor-tab refresh counter (`OpenFile.previewSeq`). Threaded into every
   *  byte-fed viewer's fetch effect so a tab refresh re-reads the (already
   *  cache-invalidated) bytes in place. The doc-library panel never bumps it. */
  previewSeq,
}: {
  entry: DocEntryRef;
  dismissDocSelection?: boolean;
  previewSeq?: number;
}) {
  const { t } = useTranslation();
  const file = docFileRef(entry);
  const ext = (docEntryExt(entry) ?? "").toLowerCase();
  const isImage = IMAGE_EXT_RE.test(ext);
  // null while `/apps` is in flight. Same two gates the editor tab uses: hold
  // the spinner only for formats an app could claim, then hand it the document.
  const apps = useHostedApps();
  const visualApp = apps ? pickVisualApp(apps, file.fileName) : null;
  const waitForVisualApp = apps === null && isHostedPreviewCandidate(file.fileName);
  // 图片要 blob URL（canvas 裁剪 / <img src>）；文档类 viewer 自己拉字节。
  const imageBlob = useWorkspaceFileBlob(isImage ? file : null, {
    mode: "url",
    reloadSeq: previewSeq,
  });

  if (waitForVisualApp) return <Busy label={t("common.loading")} />;

  if (visualApp) {
    return (
      <DocOpenInHostedApp
        app={visualApp}
        entry={entry}
        dismissDocSelection={dismissDocSelection}
      />
    );
  }

  if (isImage) {
    if (imageBlob.error) return <ErrorState message={imageBlob.error} />;
    if (!imageBlob.blobUrl) return <Busy />;
    return (
      <ImageViewer
        src={imageBlob.blobUrl}
        fileName={file.fileName}
        addToChatDisabledTitle={t("doc.filePreview.addToChatUnavailable")}
        // 上面那个 title 让这两项不可点，所以这里永远不会被调到。
        onAddPointToChat={noop}
        onAddRegionToChat={noop}
      />
    );
  }

  return (
    <Suspense fallback={<Busy label={t("common.loading")} />}>
      {renderDocumentViewer({ ...file, previewSeq }, {})}
    </Suspense>
  );
}

function noop() {}

function Busy({ label }: { label?: string }) {
  return (
    <div className="flex h-full flex-col items-center justify-center gap-2 text-text-tertiary">
      <Loader2 className="h-5 w-5 animate-spin" aria-hidden />
      {label ? <span className="text-xs">{label}</span> : null}
    </div>
  );
}

function ErrorState({ message }: { message: string }) {
  return (
    <div className="flex h-full items-center justify-center p-4 text-xs text-error-quiet">
      {message}
    </div>
  );
}