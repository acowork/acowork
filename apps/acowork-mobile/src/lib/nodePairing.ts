/**
 * Reverse pairing — mobile side (counterpart of the Android host's
 * `acowork_android::node::pairing`).
 *
 * The usual direction is "the phone scans the Desktop QR". A node that has no
 * usable camera cannot start there, so it shows its own QR instead:
 *
 *   acowork://pair?node=<uuid>&ip=<lan ip>&port=<port>&secret=<128-bit>&exp=<unix>
 *
 * Scanning it does BOTH halves in one action, which is the whole point — the
 * operator never copies a token:
 *
 *   1. mint a one-time enrollment token on this app's Gateway, bound to that
 *      `node` id (`POST /api/nodes/enrollment-tokens {node_id}`);
 *   2. POST `{secret, gateway, token}` to the node on its LAN port
 *      (`POST http://ip:port/node/pair`). The secret proves the phone saw the
 *      screen, and the node's ticket is single-use.
 *
 * The Gateway enforces the binding: a token minted for `node` is refused for
 * any other node (`TokenValidation::WrongNode`), so a leaked QR cannot enroll
 * a different machine.
 */

/** What the node's QR carries. */
export interface NodePairTarget {
  nodeId: string
  host: string
  port: number
  secret: string
  /** Unix seconds; the node stops accepting the secret after this. */
  expiresAt: number
}

export class NodePairError extends Error {
  constructor(message: string) {
    super(message)
    this.name = 'NodePairError'
  }
}

const SCHEME = 'acowork://pair'

/**
 * Parse the QR text; `null` for anything that is not a node pairing link, so
 * a stray QR never triggers a request.
 */
export function parseNodePairUrl(raw: string): NodePairTarget | null {
  const text = raw.trim()
  if (!text.startsWith(SCHEME)) return null
  const q = text.indexOf('?')
  if (q < 0) return null
  const params = new URLSearchParams(text.slice(q + 1))
  const nodeId = params.get('node')?.trim() ?? ''
  const host = params.get('ip')?.trim() ?? ''
  const port = Number(params.get('port') ?? '')
  const secret = params.get('secret')?.trim() ?? ''
  const expiresAt = Number(params.get('exp') ?? '')
  if (!nodeId || !host || !secret) return null
  if (!Number.isInteger(port) || port <= 0 || port > 65535) return null
  if (!Number.isFinite(expiresAt) || expiresAt <= 0) return null
  return { nodeId, host, port, secret, expiresAt }
}

/** Whether the link's deadline has passed (`now` in unix seconds). */
export function isExpired(target: NodePairTarget, now = Date.now() / 1000): boolean {
  return now >= target.expiresAt
}

/**
 * Hand the credential to the node over the LAN.
 *
 * `gateway` is the base URL this app is logged into — the node needs it to
 * reach the same Gateway. Non-2xx becomes a `NodePairError` carrying the
 * node's own reason ("pairing code expired", "invalid pairing secret", …),
 * because those are the only actionable messages the operator can act on.
 */
export async function pushPairing(
  target: NodePairTarget,
  gateway: string,
  token: string,
  fetchImpl: typeof fetch = fetch,
): Promise<void> {
  const url = `http://${target.host}:${target.port}/node/pair`
  let res: Response
  try {
    res = await fetchImpl(url, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ secret: target.secret, gateway, token }),
    })
  } catch (e) {
    throw new NodePairError(`cannot reach the node at ${target.host}:${target.port} (${String(e)})`)
  }
  if (!res.ok) {
    const body = await res.text().catch(() => '')
    let reason = body.slice(0, 200)
    try {
      const parsed = JSON.parse(body) as { error?: string }
      if (parsed.error) reason = parsed.error
    } catch {
      /* not JSON — keep the raw text */
    }
    throw new NodePairError(reason || `node answered ${res.status}`)
  }
}

/**
 * The whole handshake: mint a token bound to the scanned node, then push it.
 *
 * `mint` is injected (it is the Gateway call, `api.mintNodeEnrollmentToken`) so
 * this module stays free of the transport and is testable without HTTP. If the
 * push fails the minted token is NOT returned to the caller: it is unspent and
 * expires on its own — the operator just scans a fresh QR.
 */
export async function pairNode(
  target: NodePairTarget,
  gateway: string,
  mint: (nodeId: string) => Promise<string>,
  fetchImpl: typeof fetch = fetch,
): Promise<void> {
  if (!gateway.trim()) throw new NodePairError('not connected to a Gateway')
  // The node's own ticket deadline is the same number: checking it here keeps
  // an expired code from minting an enrollment token that can never be used
  // (the node would answer 410 after the round-trip anyway).
  if (isExpired(target)) {
    throw new NodePairError('the pairing code has expired — show a new one on the node')
  }
  const token = await mint(target.nodeId)
  if (!token) throw new NodePairError('gateway returned no enrollment token')
  await pushPairing(target, gateway, token, fetchImpl)
}
