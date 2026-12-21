/**
 * "Add to Chat" references — the mobile twin of Desktop's `lib/addToChat.ts`
 * + `types.ts` mapping.
 *
 * A reference is NOT an upload. The composer's paperclip sends bytes into the
 * Chat session's `files/`; an added reference sends a PATH, and the agent that
 * takes the turn reads the source with its own tools (`doc_read` for a
 * document, `file_read` for a workspace file). That is why the entry can point
 * at a document nobody has downloaded, and why the Chat row keeps only a
 * display label while the ADR-046 union rides the Intent arm.
 *
 * The wire shape is regression-locked on the Rust side
 * (`core/acowork-core/tests/attached_items_wire.rs`): the `type` tag is
 * snake_case, the inner fields are camelCase. Getting that backwards does not
 * error — the Runtime `.ok()`s each item away and the attachments vanish after
 * send. So the mapping lives in exactly one function here.
 */

import type { FlatRow } from '../stores/docStore'

/** One pending reference in the composer (Desktop's `WorkspaceRef`). */
export interface WorkspaceRef {
  /** Dedupe key: two chips with the same id are one chip. */
  id: string
  type: 'file' | 'directory' | 'selection'
  /** What the chip and the transcript label show. */
  name: string
  /** Library- or node-relative path — the agent's own read coordinate. */
  absPath: string
  startLine?: number
  endLine?: number
}

/** Which ADR-046 arm a reference ships as — the one place the composer's
 *  vocabulary meets the wire's. */
export function attachedItemArmOf(ref: Pick<WorkspaceRef, 'type'>): string {
  if (ref.type === 'selection') return 'attached_selection'
  if (ref.type === 'directory') return 'attached_folder'
  return 'attached_file'
}

/** The pending reference for a doc-library entry.
 *
 *  The `doc:` prefix keeps a document reference and a file reference to the
 *  same-named file from overwriting each other, and the path is the library
 *  path — the same string `doc_read` takes. */
export function docWorkspaceRef(row: Extract<FlatRow, { kind: 'doc' }>): WorkspaceRef {
  return {
    id: `doc:${row.doc_id}`,
    type: 'file',
    name: row.name,
    absPath: row.path,
  }
}

/** Map the composer's pending references onto the wire items (camelCase inner
 *  fields, snake_case tag — see the header). Empty in, `undefined` out: an
 *  absent key is "this turn attached nothing", an empty array is noise. */
export function toWireAttachedItems(refs: readonly WorkspaceRef[]): unknown[] | undefined {
  if (refs.length === 0) return undefined
  return refs.map((ref) => {
    const arm = attachedItemArmOf(ref)
    const item: Record<string, unknown> = { type: arm, absPath: ref.absPath, name: ref.name }
    if (arm === 'attached_selection') {
      item.startLine = ref.startLine ?? 1
      item.endLine = ref.endLine ?? ref.startLine ?? 1
    }
    return item
  })
}
