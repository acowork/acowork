/**
 * The turn's deliverables row — one line of thumbnails, file chips and online
 * document cards under the last assistant bubble.
 *
 * ## Why it sits here and not on the tool block
 *
 * A real session renders a dozen `Explored (N steps)` folds per screen,
 * interleaved with assistant text, and those folds are collapsed by default.
 * Any per-step surface is therefore either invisible (inside the fold) or
 * noise (a badge on every fold). One row **per turn** is the only granularity
 * that does not scale with the step count: the user reviews the turn's result,
 * not the hundred steps that produced it.
 *
 * The row is derived from the transcript's tool calls ([deriveDeliverables.ts]),
 * so it survives replay: reopening the session shows the same deliverables,
 * because they describe files / documents that still exist. Entries that the
 * blob fetch proves gone (404 after a later delete) are hidden rather than
 * left as clickable dead chips.
 *
 * ## Why a click opens the editor's viewer
 *
 * A workspace deliverable is `(workspace_id, rel_path)` — the same coordinates
 * the workspace panel uses. Clicking one goes through the **same chat-side
 * rule every other clickable reference in chat uses**
 * (`pickOpenActionForPath`: a format with an in-app viewer — image, Markdown,
 * HTML, PDF, Office, craft document — opens there, source and data files open
 * in Monaco),
 * so it lands in the *existing* editor tab and there is no second viewer to
 * maintain. Binary formats in particular must not take the text path: the read
 * interface returns them base64-encoded, which is what used to render as a wall
 * of characters.
 *
 * An online document is addressable by `doc_id`; clicking it goes through
 * `fileEditorStore.openDocEntry` with the shared `DocEntryRef` shape, which
 * picks the view by extension (Markdown body vs the byte viewer) — so a
 * `.pptx` deliverable opens as a deck, not as a blank editor. The row never
 * carries bytes for either kind.
 *
 * Bytes are re-fetched through the ordinary workspace file route by the same
 * hook the editor preview uses, and cached by the same LRU; nothing about a
 * deliverable travels over the message channel.
 */
import { useCallback, useEffect, useState } from "react";
import { Loader2, PackageOpen } from "lucide-react";
import { CopyButton } from "../common/CopyButton";
import type { ChatMessage } from "../../lib/types";
import {
  deliverableFileName,
  formatDeliverableSize,
  isImageDeliverable,
  revokedKey,
  type DeliverableFile,
} from "../../lib/deliverableFiles";
import {
  deliverableDocFileName,
  type DeliverableDoc,
} from "../../lib/deliverableDocs";
import { useWorkspaceFileBlob } from "../../hooks/useWorkspaceFileBlob";
import { useFileEditorStore } from "../../stores/fileEditorStore";
// Open-mode rule lives in the leaf module (filePreview), not in the markdown
// renderer that also uses it for `<a>` interception.
import { pickOpenActionForPath } from "../editor/filePreview";
import { getFileIcon } from "../workspace/FileTree/fileIcons";
import { SetiIcon } from "../common/SetiIcon";
import { useTranslation } from "../../i18n/useTranslation";
import { cn } from "../../lib/utils";

/** Shared empties: a row with no payload must not allocate a new array on every
 *  render (the transcript keeps rows `React.memo`-stable). */
const EMPTY_FILES: DeliverableFile[] = [];
const EMPTY_DOCS: DeliverableDoc[] = [];

export interface ChatDeliverablesRowProps {
  /** The row as loaded / derived (`metadata.type === "deliverables"`), with its
   *  payload already typed (`message.deliverables`). */
  message: ChatMessage;
  /** Agent whose node holds the workspace bytes. Without it workspace files are
   *  not fetchable; online documents still open through the Gateway doc proxy. */
  agentId?: string;
}

export function ChatDeliverablesRow({ message, agentId }: ChatDeliverablesRowProps) {
  const { t } = useTranslation();
  // TEMP-FLICKER-PROBE: remove with the flicker diagnosis. Mount/unmount and
  // render counts answer "is that row remounting, re-rendering or just
  // repainting?" — the three have different fixes.
  useEffect(() => {
    console.warn(`[deliv] mount id=${message.id}`);
    return () => console.warn(`[deliv] unmount id=${message.id}`);
  }, [message.id]);
  // eslint-disable-next-line react-hooks/exhaustive-deps
  useEffect(() => {
    console.warn(
      `[deliv] render id=${message.id} files=${message.deliverables?.files?.length ?? 0} docs=${message.deliverables?.docs?.length ?? 0} agent=${agentId ?? "-"}`,
    );
  });
  // One shape to read: the typed payload, filled at ingest for a persisted row
  // and by the derivation for a synthesized one. A renderer that parsed the
  // stored shape instead would silently drop every derived banner — the
  // derivation writes typed values, the wire writes snake_case keys.
  const files = message.deliverables?.files ?? EMPTY_FILES;
  const docs = message.deliverables?.docs ?? EMPTY_DOCS;

  // Blob-404 survivors of a later delete: hide the entry rather than leave a
  // clickable dead chip. Identity-stable: only grows, never allocates when the
  // key is already present.
  const [missing, setMissing] = useState<Set<string>>(() => new Set());
  const markMissing = useCallback((key: string) => {
    setMissing((prev) => {
      if (prev.has(key)) return prev;
      const next = new Set(prev);
      next.add(key);
      return next;
    });
  }, []);

  /** Open one workspace deliverable the way every other chat-side file
   *  reference opens: viewer for a previewable format, Monaco for the rest. */
  const openEntry = useCallback(
    (file: DeliverableFile) => {
      if (!agentId) return;
      const store = useFileEditorStore.getState();
      if (pickOpenActionForPath(file.relPath) === "openPreview") {
        void store.openPreview(agentId, file.workspaceId, file.relPath);
      } else {
        void store.openFile(agentId, file.workspaceId, file.relPath);
      }
    },
    [agentId],
  );

  /** Open an online document through the one doc entry point. Which view it
   *  gets (Markdown body vs byte viewer) is `openDocEntry`'s call — the card
   *  does not know or care whether the deliverable is a `.md` or a `.pptx`. */
  const openDoc = useCallback((doc: DeliverableDoc) => {
    useFileEditorStore.getState().openDocEntry({
      docId: doc.docId,
      path: doc.path,
      name: doc.name,
      ext: null,
    });
  }, []);

  // Workspace files need an agent to fetch bytes; documents do not (the doc
  // proxy is Gateway-wide). Count only files not yet proven missing.
  const showFiles = files.length > 0 && !!agentId;
  const visibleFileCount = showFiles
    ? files.reduce((n, f) => n + (missing.has(revokedKey(f)) ? 0 : 1), 0)
    : 0;
  const total = visibleFileCount + docs.length;
  if (total === 0) return null;

  return (
    <div className="mb-2 ml-12 mt-1" data-deliverables-row="true">
      <div className="flex items-center gap-1.5 text-xs text-text-tertiary">
        <PackageOpen className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
        <span>
          {total === 1
            ? t("deliverables.title_one")
            : t("deliverables.title", { count: total })}
        </span>
      </div>
      <div className="mt-1.5 flex flex-wrap items-center gap-2">
        {showFiles &&
          files.map((file) => (
            <DeliverableFileEntry
              key={revokedKey(file)}
              file={file}
              agentId={agentId as string}
              onOpen={openEntry}
              onMissing={markMissing}
            />
          ))}
        {docs.map((doc) => (
          <DeliverableLinkCopy key={doc.docId} text={doc.path}>
            <DeliverableDocCard doc={doc} onOpen={openDoc} />
          </DeliverableLinkCopy>
        ))}
      </div>
    </div>
  );
}

/** True when the blob hook's error is a confirmed missing file (ADR-119).
 *  Other statuses (503 / 401 / timeout) must NOT permanently hide the entry. */
function isMissingBlobError(error: string | null): boolean {
  return typeof error === "string" && error.includes("→ 404");
}

/**
 * One workspace file entry: probes existence through the shared blob hook and
 * hides itself on a confirmed 404 instead of rendering a dead chip. Transient
 * fetch failures keep a clickable chip so a flaky Gateway does not erase the
 * turn's deliverables.
 */
function DeliverableFileEntry({
  file,
  agentId,
  onOpen,
  onMissing,
}: {
  file: DeliverableFile;
  agentId: string;
  onOpen: (file: DeliverableFile) => void;
  onMissing: (key: string) => void;
}) {
  const { t } = useTranslation();
  const isImage = isImageDeliverable(file);
  const { blobUrl, error, loading } = useWorkspaceFileBlob(
    { agentId, workspaceId: file.workspaceId, relPath: file.relPath },
    { mode: isImage ? "url" : "blob" },
  );
  const key = revokedKey(file);
  const missing = isMissingBlobError(error);
  const name = deliverableFileName(file);

  useEffect(() => {
    if (missing) onMissing(key);
  }, [missing, key, onMissing]);

  if (missing) return null;

  // Non-404 probe failure: keep a clickable chip (image thumbnail falls back
  // the same way) so a transient Gateway/node error is not a permanent hide.
  if (error) {
    return (
      <DeliverableLinkCopy text={file.relPath}>
        <DeliverableChip
          file={file}
          onOpen={onOpen}
          title={t("deliverables.openFailed", { filename: name })}
        />
      </DeliverableLinkCopy>
    );
  }

  if (isImage) {
    return (
      <DeliverableLinkCopy text={file.relPath}>
        <DeliverableThumbnail
          file={file}
          blobUrl={blobUrl}
          loading={loading}
          onOpen={onOpen}
        />
      </DeliverableLinkCopy>
    );
  }

  if (loading) {
    return (
      <span
        className="inline-flex h-[30px] items-center gap-1.5 rounded-md border border-border-outer bg-surface px-2 text-xs text-text-tertiary"
        aria-hidden="true"
      >
        <Loader2 className="h-3.5 w-3.5 animate-spin" />
      </span>
    );
  }

  return (
    <DeliverableLinkCopy text={file.relPath}>
      <DeliverableChip file={file} onOpen={onOpen} />
    </DeliverableLinkCopy>
  );
}

/**
 * The hover-revealed copy affordance shared by all three card kinds.
 *
 * What lands on the clipboard is the reference the platform already passes
 * around: a document's library path (the `ref` `doc_read` takes, and the value
 * `pm_submit_task`'s `doc_refs` accepts) or a workspace-relative file path.
 * That is what makes the copied text usable when pasted into another agent's
 * conversation — a clickable viewer link would only work inside this app.
 *
 * Hidden until the pointer arrives, so it never takes a click meant for the
 * card, and held open through the copy confirmation (`CopyButton`'s
 * `onCopiedChange`): a checkmark that fades on mouse-out reports nothing.
 *
 * The reveal is an **opaque overlay**, not a reserved gutter: hovering a card
 * washes it to `surface-hover`, and spending permanent padding on every chip
 * for a control that only exists while the pointer is there wasted width for
 * nothing. The slot therefore carries the opaque `bg-surface` itself — that is
 * load-bearing. The button's only background is its own hover tint
 * (`hover:bg-accent/10`, translucent, and a hover variant beats a
 * same-specificity `bg-surface` whatever the class order), so passing
 * `bg-surface` to `CopyButton` painted nothing and the chip's name and size
 * showed straight through the icon. What it covers while open is the trailing
 * size / version text, which is exactly what the tooltip repeats.
 */
function DeliverableLinkCopy({ text, children }: { text: string; children: React.ReactNode }) {
  const { t } = useTranslation();
  const [copied, setCopied] = useState(false);
  return (
    <div className="group/link relative inline-flex">
      {children}
      <span
        className={cn(
          "absolute bottom-0.5 right-0.5 rounded bg-surface transition-opacity",
          copied
            ? "opacity-100"
            : "pointer-events-none opacity-0 group-hover/link:pointer-events-auto group-hover/link:opacity-100",
          "focus-within:pointer-events-auto focus-within:opacity-100",
        )}
      >
        <CopyButton
          text={text}
          iconOnly
          ariaLabel={t("deliverables.copyLink")}
          onCopiedChange={setCopied}
          testId="deliverable-copy-link"
        />
      </span>
    </div>
  );
}

/** A 56×56 preview of an image deliverable. */
function DeliverableThumbnail({
  file,
  blobUrl,
  loading,
  onOpen,
}: {
  file: DeliverableFile;
  blobUrl: string | null;
  loading: boolean;
  onOpen: (file: DeliverableFile) => void;
}) {
  const { t } = useTranslation();
  const name = deliverableFileName(file);

  return (
    <button
      type="button"
      onClick={() => onOpen(file)}
      title={`${name} · ${formatDeliverableSize(file.bytes)}`}
      aria-label={t("deliverables.imageAlt", { filename: name })}
      className={cn(
        "fixed-radius group relative h-14 w-14 shrink-0 cursor-zoom-in overflow-hidden rounded-md",
        "border border-border-outer bg-surface",
      )}
    >
      {blobUrl ? (
        <img src={blobUrl} alt={name} className="h-full w-full object-cover" />
      ) : loading ? (
        <span className="flex h-full w-full items-center justify-center">
          <Loader2 className="h-4 w-4 animate-spin text-text-tertiary" aria-hidden="true" />
        </span>
      ) : null}
    </button>
  );
}

/** A capsule for a non-image workspace deliverable (a PDF, a report, a data
 *  file). Uses the same Seti file-type icon as the right-hand workspace tree,
 *  so a `.pdf`, a `.csv` and a `.md` are distinguishable at a glance. */
function DeliverableChip({
  file,
  onOpen,
  title,
}: {
  file: DeliverableFile;
  onOpen: (file: DeliverableFile) => void;
  title?: string;
}) {
  const name = deliverableFileName(file);
  const icon = getFileIcon(name);
  return (
    <button
      type="button"
      onClick={() => onOpen(file)}
      title={title ?? `${name} · ${formatDeliverableSize(file.bytes)}`}
      aria-label={name}
      className={cn(
        "fixed-radius inline-flex max-w-64 items-center gap-1.5 rounded-md border border-border-outer",
        "bg-surface px-2 py-1.5 text-left text-xs text-text-primary",
        "hover:bg-surface-hover",
      )}
    >
      <SetiIcon name={icon.name} className="h-4 w-4 shrink-0" aria-hidden="true" />
      <span className="truncate">{name}</span>
      <span className="shrink-0 text-text-tertiary">{formatDeliverableSize(file.bytes)}</span>
    </button>
  );
}

/** An online-document card: name + library path tip. */
function DeliverableDocCard({
  doc,
  onOpen,
}: {
  doc: DeliverableDoc;
  onOpen: (doc: DeliverableDoc) => void;
}) {
  const name = deliverableDocFileName(doc);
  const icon = getFileIcon(name);
  return (
    <button
      type="button"
      onClick={() => onOpen(doc)}
      title={doc.path}
      className={cn(
        "fixed-radius inline-flex max-w-64 items-center gap-1.5 rounded-md border border-border-outer",
        "bg-surface px-2 py-1.5 text-left text-xs text-text-primary",
        "hover:bg-surface-hover",
      )}
    >
      <SetiIcon name={icon.name} className="h-4 w-4 shrink-0" aria-hidden="true" />
      <span className="truncate">{name}</span>
      <span className="shrink-0 text-text-tertiary">v{doc.version}</span>
    </button>
  );
}
