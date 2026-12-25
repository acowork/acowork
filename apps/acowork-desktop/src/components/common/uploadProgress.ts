/**
 * In-flight upload tracking, shared by every surface that uploads a file
 * through an `onProgress`-capable API (chat attachments, doc library import).
 *
 * The hook lives here rather than next to one surface's chips: the state
 * machine (reserve → report bytes → drop) is the same everywhere, and a copy
 * per surface is how one of them ends up forgetting to wire `onProgress` and
 * showing a spinner for a 300 MB transfer.
 *
 * The chips themselves are surface-specific (`UploadingFileChips` in
 * `components/chat/uploadProgress.tsx` renders chat's `DocumentChip`).
 */

import { useCallback, useRef, useState } from "react";

/** One file whose bytes are still moving. */
export interface UploadingFile {
  /** React key. Two same-named files picked together must not share a chip. */
  key: string;
  filename: string;
  sizeBytes: number;
  /** Bytes the server has accepted so far. */
  sentBytes?: number;
}

/** `3 MB / 30 MB` style percentage, clamped — the one spelling of "how far"
 *  the capsule in the run drawer and the image overlay both use. */
export function uploadPercent(sent: number | undefined, total: number): string {
  return `${Math.min(100, Math.round(((sent ?? 0) / total) * 100))}%`;
}

/**
 * `begin(file)` reserves the chip and hands back the callback and signal,
 * `done()` drops it. `cancel(key)` aborts that file's transfer; the chip goes
 * away through the surface's own `done()` in the same `finally` that handles a
 * failure, so a cancelled upload and a broken one leave the tray the same.
 */
export function useUploadingFiles() {
  const [uploadingFiles, setUploadingFiles] = useState<UploadingFile[]>([]);
  const controllers = useRef(new Map<string, AbortController>());

  const begin = useCallback((file: File) => {
    const key = `up-${Date.now()}-${Math.random().toString(36).slice(2)}`;
    const controller = new AbortController();
    controllers.current.set(key, controller);
    setUploadingFiles((prev) => [
      ...prev,
      { key, filename: file.name, sizeBytes: file.size },
    ]);
    return {
      signal: controller.signal,
      onProgress: (sent: number) =>
        setUploadingFiles((prev) =>
          prev.map((u) => (u.key === key ? { ...u, sentBytes: sent } : u)),
        ),
      done: () => {
        controllers.current.delete(key);
        setUploadingFiles((prev) => prev.filter((u) => u.key !== key));
      },
    };
  }, []);

  const cancel = useCallback((key: string) => {
    controllers.current.get(key)?.abort();
  }, []);

  return { uploadingFiles, begin, cancel };
}
