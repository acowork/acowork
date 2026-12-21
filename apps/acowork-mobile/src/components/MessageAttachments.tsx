/**
 * The attachment row of one message — OUTSIDE the bubble, above it.
 *
 * Desktop settled this layout (`UserWithAttachmentsBubble`, `GroupChatPanel`):
 * attachments are a sibling row of the text bubble, `flex-wrap` along the
 * turn's own edge, and an image is a 56px thumbnail tile rather than a pill of
 * text. Two reasons the mobile surfaces copy it instead of inventing:
 *
 * - a photo inside a speech bubble reads as a caption, and a caption cannot be
 *   zoomed; a tile beside it is obviously the thing itself;
 * - the tile is fetched with `?thumb=1`, so a thread of screenshots costs a few
 *   KB per row instead of the full originals. The full blob is fetched only
 *   when a tile is tapped (the viewer).
 *
 * Non-image attachments keep the capsule pill: name + size IS the content for a
 * log or a pdf.
 */
import { useEffect, useState } from 'react'
import { attachmentKind, attachmentObjectUrl, humanSize, type AttachmentSource, type ChatAttachment } from '../lib/chatAttachment'
import { ChatAttachmentCapsule } from './ChatAttachmentCapsule'
import { t as tr } from '../i18n'

export function MessageAttachments({
  attachments,
  source,
  onOpen,
  side,
}: {
  attachments: ChatAttachment[]
  source: AttachmentSource | null
  onOpen: (attachment: ChatAttachment) => void
  /** Which edge the turn's bubble hugs, so the row lines up with it. */
  side: 'own' | 'peer'
}) {
  if (attachments.length === 0) return null
  return (
    <div className={`msg-attachments msg-attachments-${side}`}>
      {attachments.map((a) =>
        attachmentKind(a.mime) === 'image' && source ? (
          <ImageThumb key={a.id} attachment={a} source={source} onOpen={onOpen} />
        ) : (
          <ChatAttachmentCapsule key={a.id} attachment={a} onOpen={onOpen} />
        ),
      )}
    </div>
  )
}

function ImageThumb({
  attachment,
  source,
  onOpen,
}: {
  attachment: ChatAttachment
  source: AttachmentSource
  onOpen: (attachment: ChatAttachment) => void
}) {
  const [url, setUrl] = useState<string | null>(null)

  useEffect(() => {
    let cancelled = false
    // The sidecar is a convenience, not a guarantee: an upload from before
    // thumbnails existed (or a format the service does not thumbnail) resolves
    // to bytes that are not an image, and a broken tile is worse than the
    // capsule that used to describe it. So a failed thumb falls back to the
    // full blob, and a failed full blob falls back to the capsule.
    attachmentObjectUrl(source, attachment.id, { thumb: true })
      .catch(() => attachmentObjectUrl(source, attachment.id))
      .then((u) => {
        if (!cancelled) setUrl(u)
      })
      .catch(() => {
        if (!cancelled) setUrl(null)
      })
    return () => {
      cancelled = true
    }
  }, [source, attachment.id])

  if (!url) {
    return <ChatAttachmentCapsule attachment={attachment} onOpen={onOpen} />
  }

  return (
    <button
      type="button"
      className="attachment-thumb"
      aria-label={tr('预览 {{name}}', { name: attachment.filename })}
      onClick={() => onOpen(attachment)}
    >
      <img className="attachment-thumb-img" src={url} alt="" loading="lazy" />
      <span className="attachment-thumb-size">{humanSize(attachment.size)}</span>
    </button>
  )
}
