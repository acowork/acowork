/**
 * Reverse pairing logic — the QR parser and the two-step handshake.
 *
 * The behaviour that matters: a stray QR never mints anything, a node is only
 * ever handed a token minted for THAT node, and the node's own rejection
 * reason survives to the UI (an operator staring at "配对失败" with no reason
 * cannot act).
 */
import { describe, expect, it, vi } from 'vitest'
import {
  NodePairError,
  isExpired,
  pairNode,
  parseNodePairUrl,
  pushPairing,
} from '../lib/nodePairing'

const URL_ = 'acowork://pair?node=6a5b1e0c-0f6d-4a1a-9a20-8b0e4f6a1c11&ip=192.168.1.20&port=19900&secret=abc123&exp=1700000000'

function jsonResponse(status: number, body: unknown): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { 'Content-Type': 'application/json' },
  })
}

describe('parseNodePairUrl', () => {
  it('reads every field the node put in the QR', () => {
    expect(parseNodePairUrl(URL_)).toEqual({
      nodeId: '6a5b1e0c-0f6d-4a1a-9a20-8b0e4f6a1c11',
      host: '192.168.1.20',
      port: 19900,
      secret: 'abc123',
      expiresAt: 1700000000,
    })
  })

  it('ignores anything that is not a node pairing link', () => {
    // The Desktop login QR is a JSON blob — it must not be read as a node.
    expect(parseNodePairUrl('{"v":1,"gw":"http://h:1","pt":"t"}')).toBeNull()
    expect(parseNodePairUrl('acowork://enroll?gateway=http://h:1&token=t')).toBeNull()
    expect(parseNodePairUrl('')).toBeNull()
    expect(parseNodePairUrl('acowork://pair')).toBeNull()
  })

  it('rejects a link with a missing or impossible field', () => {
    expect(parseNodePairUrl(URL_.replace(/node=[^&]+/, 'node='))).toBeNull()
    expect(parseNodePairUrl(URL_.replace('port=19900', 'port=0'))).toBeNull()
    expect(parseNodePairUrl(URL_.replace('port=19900', 'port=99999'))).toBeNull()
    expect(parseNodePairUrl(URL_.replace(/secret=[^&]+/, 'secret='))).toBeNull()
    expect(parseNodePairUrl(URL_.replace('exp=1700000000', 'exp='))).toBeNull()
  })

  it('knows when the code has expired', () => {
    const t = parseNodePairUrl(URL_)!
    expect(isExpired(t, 1699999999)).toBe(false)
    expect(isExpired(t, 1700000000)).toBe(true)
  })
})

describe('pushPairing', () => {
  const target = parseNodePairUrl(URL_)!

  it('posts secret + gateway + token to the node port', async () => {
    const fetchImpl = vi.fn(async () => jsonResponse(200, { ok: true }))
    await pushPairing(target, 'http://gw:19876', 'tok-1', fetchImpl as unknown as typeof fetch)
    expect(fetchImpl).toHaveBeenCalledTimes(1)
    const [url, init] = fetchImpl.mock.calls[0] as unknown as [string, RequestInit]
    expect(url).toBe('http://192.168.1.20:19900/node/pair')
    expect(init.method).toBe('POST')
    expect(JSON.parse(String(init.body))).toEqual({
      secret: 'abc123',
      gateway: 'http://gw:19876',
      token: 'tok-1',
    })
  })

  it("carries the node's own refusal reason to the caller", async () => {
    const fetchImpl = vi.fn(async () => jsonResponse(403, { error: 'invalid pairing secret' }))
    await expect(
      pushPairing(target, 'http://gw:19876', 'tok-1', fetchImpl as unknown as typeof fetch),
    ).rejects.toThrow('invalid pairing secret')
  })

  it('reports an unreachable node instead of throwing a raw fetch error', async () => {
    const fetchImpl = vi.fn(async () => {
      throw new TypeError('Failed to fetch')
    })
    await expect(
      pushPairing(target, 'http://gw:19876', 'tok-1', fetchImpl as unknown as typeof fetch),
    ).rejects.toThrow(/cannot reach the node at 192\.168\.1\.20:19900/)
  })
})

describe('pairNode', () => {
  // The URL_ fixture carries a fixed 2023 deadline; a live window is what the
  // node actually shows, and `pairNode` refuses a dead one before minting.
  const target = { ...parseNodePairUrl(URL_)!, expiresAt: Math.floor(Date.now() / 1000) + 300 }

  it('refuses an expired code without minting anything', async () => {
    const mint = vi.fn(async () => 'tok-1')
    const fetchImpl = vi.fn(async () => jsonResponse(200, { ok: true }))
    await expect(
      pairNode(parseNodePairUrl(URL_)!, 'http://gw:19876', mint, fetchImpl as unknown as typeof fetch),
    ).rejects.toThrow(/expired/)
    expect(mint).not.toHaveBeenCalled()
    expect(fetchImpl).not.toHaveBeenCalled()
  })

  it('mints for the scanned node id, then pushes — in that order', async () => {
    const order: string[] = []
    const mint = vi.fn(async (nodeId: string) => {
      order.push(`mint:${nodeId}`)
      return 'tok-1'
    })
    const fetchImpl = vi.fn(async () => {
      order.push('push')
      return jsonResponse(200, { ok: true })
    })
    await pairNode(target, 'http://gw:19876', mint, fetchImpl as unknown as typeof fetch)
    expect(order).toEqual(['mint:6a5b1e0c-0f6d-4a1a-9a20-8b0e4f6a1c11', 'push'])
  })

  it('never pushes when the Gateway refused to mint', async () => {
    const fetchImpl = vi.fn(async () => jsonResponse(200, { ok: true }))
    const mint = vi.fn(async () => {
      throw new Error('gateway 403')
    })
    await expect(
      pairNode(target, 'http://gw:19876', mint, fetchImpl as unknown as typeof fetch),
    ).rejects.toThrow('gateway 403')
    expect(fetchImpl).not.toHaveBeenCalled()
  })

  it('refuses to run without a Gateway address', async () => {
    const mint = vi.fn(async () => 'tok-1')
    await expect(pairNode(target, '  ', mint)).rejects.toBeInstanceOf(NodePairError)
    expect(mint).not.toHaveBeenCalled()
  })
})
