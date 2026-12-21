/**
 * The composer's `+` menu — data only (Desktop's paperclip, mobile form).
 *
 * Two entries, one per capture source, and both end in the same place: a
 * `File` handed to the session's upload route. The difference is only how the
 * platform gathers it — Android honours `capture` on a file input by launching
 * the camera, which needs no plugin, no runtime permission and no WebView
 * camera bridge (the app never holds the camera; the camera app hands back a
 * file). That is also why 拍照 is a separate entry instead of one picker with
 * a checkbox: on a phone the choice IS the source.
 *
 * `accept` stays deliberately open for 附件: the backend stores what it is
 * told and the agent decides what it can read, so a client-side extension
 * whitelist would only reject files that would have worked.
 */

export type PlusSource = 'file' | 'camera'

/** Menu order is the frequency order: attach, then shoot. */
export const PLUS_OPTIONS: Array<{ source: PlusSource; label: string }> = [
  { source: 'file', label: '附件' },
  { source: 'camera', label: '拍照' },
]

/** Input attributes per source. `capture` is the whole camera contract; the
 *  MIME filter keeps the gallery sheet off a photo shot. */
export function plusInputAttrs(source: PlusSource): { accept?: string; capture?: 'environment' } {
  return source === 'camera' ? { accept: 'image/*', capture: 'environment' } : {}
}

/** One file the composer is carrying into the next send. */
export interface PendingUpload {
  /** Client-side chip identity — set the moment the file is chosen, so a
   *  pending upload is addressable before the service has given it an id. */
  key: string
  /** The id the send puts in `attachment_ids`; absent while the bytes are
   *  still going up, set once the service has answered. */
  id?: string
  name: string
  size: number
  status: 'uploading' | 'ready' | 'error'
  /** Bytes handed to the transport so far — the progress bar's numerator, only
   *  meaningful while `status === 'uploading'` (Desktop's chip shows the same
   *  `sent / total` pair and nothing else). */
  sentBytes?: number
}

/** A chip is removable at any point; it may only be SENT once it has an id.
 *  An errored chip is dropped rather than retried silently — a message that
 *  quietly lost its attachment is worse than one that visibly failed. */
export function readyUploadIds(items: readonly PendingUpload[]): string[] {
  return items.filter((i) => i.status === 'ready' && i.id).map((i) => i.id!)
}

/** Short human size for a chip (1 decimal above 1 MiB, KB below). Zero stays
 *  zero — the rounding that keeps a 300-byte file from reading "0 KB" would
 *  otherwise announce a progress numerator that has not moved yet as if it had. */
export function formatUploadSize(bytes: number): string {
  if (bytes >= 1024 * 1024) return `${(bytes / 1024 / 1024).toFixed(1)} MB`
  if (bytes === 0) return '0 KB'
  return `${Math.max(1, Math.round(bytes / 1024))} KB`
}

/** What an uploading chip says while its bytes are going up — Desktop's
 *  `sent / total` pair (DocumentChip), not a bare percentage: on a phone the
 *  total is what tells you whether waiting is worth it. */
export function uploadProgressLabel(item: PendingUpload): string {
  const sent = item.sentBytes ?? 0
  if (!item.size) return formatUploadSize(sent)
  return `${formatUploadSize(sent)} / ${formatUploadSize(item.size)}`
}

/** Bar width for the same pair. Progress events are byte counts, so the
 *  numerator can overshoot a total the file shrank from — clamp, or the fill
 *  escapes the chip. */
export function uploadProgressPct(item: PendingUpload): number {
  if (!item.size) return 0
  return Math.min(100, Math.round(((item.sentBytes ?? 0) / item.size) * 100))
}
