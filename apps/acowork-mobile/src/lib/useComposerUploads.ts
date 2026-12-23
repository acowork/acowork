import { useCallback, useMemo, useRef, useState } from 'react'
import { readyUploadIds, type PendingUpload } from './composerPlus'

/**
 * The composer's pending uploads — one per attachment, independent lifecycles.
 *
 * Uploads run in parallel (a burst of photos should not queue behind the
 * largest one) and each owns an {@link AbortController}: cancelling a chip
 * that is still in flight is the only way the user can take back a mistake on
 * a slow link. The controller map lives in a ref because the callbacks that
 * read it must stay stable — they are handed to memoized rows.
 */

export interface ComposerUploads {
  uploads: PendingUpload[]
  /** Start every file; returns nothing — chips appear immediately. */
  addFiles: (files: File[]) => void
  /** Drop a chip, aborting its transfer if it is still running. */
  remove: (key: string) => void
  /** Ids a send may reference. */
  readyIds: () => string[]
  /** Forget everything (after a successful send). */
  clear: () => void
}

export function useComposerUploads(
  upload: (
    file: File,
    onProgress: (sent: number) => void,
    signal: AbortSignal,
  ) => Promise<{ id: string; name: string; size: number }>,
): ComposerUploads {
  const [uploads, setUploads] = useState<PendingUpload[]>([])
  const controllers = useRef(new Map<string, AbortController>())
  const seq = useRef(0)

  const patch = useCallback(
    (key: string, next: Omit<Partial<PendingUpload>, 'key'>) => {
      setUploads((prev) => {
      const i = prev.findIndex((u) => u.key === key)
      const cur = i < 0 ? undefined : prev[i]
      if (!cur) return prev
      const out = prev.slice()
      out[i] = { ...cur, ...next }
      return out
      })
    },
    [],
  )

  const forget = useCallback((key: string) => {
    controllers.current.get(key)?.abort()
    controllers.current.delete(key)
    setUploads((prev) => prev.filter((u) => u.key !== key))
  }, [])

  const addFiles = useCallback(
    (files: File[]) => {
      for (const file of files) {
        const key = `up-${++seq.current}`
        setUploads((prev) =>
          prev.concat({ key, name: file.name, size: file.size, status: 'uploading', sentBytes: 0 }),
        )
        const ctrl = new AbortController()
        controllers.current.set(key, ctrl)
        upload(file, (sent) => patch(key, { sentBytes: sent }), ctrl.signal).then(
          (res) => {
            controllers.current.delete(key)
            patch(key, { id: res.id, name: res.name, size: res.size, status: 'ready' })
          },
          () => {
            controllers.current.delete(key)
            // Aborted on purpose: the chip is already gone.
            if (ctrl.signal.aborted) return
            patch(key, { status: 'error' })
          },
        )
      }
    },
    [patch, upload],
  )

  const readyIds = useCallback(
    () => readyUploadIds(uploads),
    [uploads],
  )

  const clear = useCallback(() => {
    for (const ctrl of controllers.current.values()) ctrl.abort()
    controllers.current.clear()
    setUploads([])
  }, [])

  return useMemo(
    () => ({ uploads, addFiles, remove: forget, readyIds, clear }),
    [uploads, addFiles, forget, readyIds, clear],
  )
}
