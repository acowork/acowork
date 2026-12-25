import { DocumentChip } from "./DocumentChip";
import type { UploadingFile } from "../common/uploadProgress";

/**
 * The chat attachment tray's view of the shared upload tracker:
 * `useUploadingFiles` / `uploadPercent` / `UploadingFile` live in
 * `components/common/uploadProgress` (the doc library uploads through the same
 * state machine); only the chips are chat-specific, because they render
 * `DocumentChip`.
 */
export { uploadPercent, useUploadingFiles } from "../common/uploadProgress";
export type { UploadingFile } from "../common/uploadProgress";

/** The tray chips for [`useUploadingFiles`] — `sent / total` per file, and an
 *  X that stops the transfer (`cancel` from the same hook). */
export function UploadingFileChips({
  files,
  onCancel,
}: {
  files: UploadingFile[];
  onCancel: (key: string) => void;
}) {
  return (
    <>
      {files.map((u) => (
        <DocumentChip
          key={u.key}
          filename={u.filename}
          format={u.filename.split(".").pop()?.toLowerCase() ?? ""}
          size={u.sizeBytes}
          sentBytes={u.sentBytes}
          status="uploading"
          onRemove={() => onCancel(u.key)}
        />
      ))}
    </>
  );
}
