import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { Electrum } from './electrum'

/** In-memory WebSocket standing in for Fulcrum. */
class FakeSocket {
  static last: FakeSocket | null = null
  static fail = false
  sent: any[] = []
  onopen: (() => void) | null = null
  onmessage: ((ev: { data: string }) => void) | null = null
  onerror: (() => void) | null = null
  onclose: (() => void) | null = null
  /** auto-reply to requests by method */
  replies: Record<string, (params: any[]) => any> = {
    'server.version': () => ['Fulcrum 1.12', '1.4'],
  }

  constructor(public url: string) {
    FakeSocket.last = this
    queueMicrotask(() => {
      if (FakeSocket.fail) {
        this.onerror?.()
        this.onclose?.()
      } else this.onopen?.()
    })
  }

  send(raw: string) {
    const msg = JSON.parse(raw)
    this.sent.push(msg)
    const f = this.replies[msg.method]
    if (f) queueMicrotask(() => this.push({ jsonrpc: '2.0', id: msg.id, result: f(msg.params) }))
  }

  push(...msgs: any[]) {
    // Fulcrum may batch several newline-delimited messages into one frame
    this.onmessage?.({ data: msgs.map((m) => JSON.stringify(m)).join('\n') + '\n' })
  }

  close() {
    this.onclose?.()
  }
}

beforeEach(() => {
  FakeSocket.fail = false
  vi.stubGlobal('WebSocket', FakeSocket)
})
afterEach(() => vi.unstubAllGlobals())

describe('Electrum client', () => {
  it('handshakes, then matches responses to requests by id', async () => {
    const el = new Electrum('ws://fake')
    const p = el.request('blockchain.headers.subscribe', [])
    await vi.waitFor(() => expect(FakeSocket.last!.sent.length).toBe(2))
    const [hello, req] = FakeSocket.last!.sent
    expect(hello.method).toBe('server.version')
    expect(req).toMatchObject({ jsonrpc: '2.0', method: 'blockchain.headers.subscribe', params: [] })
    FakeSocket.last!.push({ jsonrpc: '2.0', id: req.id, result: { height: 7 } })
    await expect(p).resolves.toEqual({ height: 7 })
    expect(el.connected).toBe(true)
  })

  it('routes out-of-order and batched responses, and notifications', async () => {
    const el = new Electrum('ws://fake')
    const seen: any[] = []
    el.on('blockchain.scripthash.subscribe', (p) => seen.push(p))
    const a = el.request('a', [1])
    const b = el.request('b', [2])
    await vi.waitFor(() => expect(FakeSocket.last!.sent.length).toBe(3))
    const [, ra, rb] = FakeSocket.last!.sent
    FakeSocket.last!.push(
      { jsonrpc: '2.0', id: rb.id, result: 'B' },
      { jsonrpc: '2.0', method: 'blockchain.scripthash.subscribe', params: ['sh', 'status'] },
      { jsonrpc: '2.0', id: ra.id, result: 'A' },
    )
    await expect(a).resolves.toBe('A')
    await expect(b).resolves.toBe('B')
    expect(seen).toEqual([['sh', 'status']])
  })

  it('rejects on server errors and on disconnect', async () => {
    const el = new Electrum('ws://fake')
    const bad = el.request('blockchain.transaction.broadcast', ['00'])
    await vi.waitFor(() => expect(FakeSocket.last!.sent.length).toBe(2))
    FakeSocket.last!.push({ jsonrpc: '2.0', id: FakeSocket.last!.sent[1].id, error: { code: 1, message: 'bad-txns-inputs-missingorspent' } })
    await expect(bad).rejects.toThrow('bad-txns-inputs-missingorspent')

    const pending = el.request('slow', [])
    await vi.waitFor(() => expect(FakeSocket.last!.sent.length).toBe(3))
    FakeSocket.last!.close()
    await expect(pending).rejects.toThrow('closed')
  })

  it('reports an unreachable server', async () => {
    FakeSocket.fail = true
    await expect(new Electrum('ws://down').request('x', [])).rejects.toThrow("Can't reach Electrum server at ws://down")
  })

  it('unsubscribes listeners', async () => {
    const el = new Electrum('ws://fake')
    const f = vi.fn()
    const off = el.on('blockchain.headers.subscribe', f)
    await el.request('server.version', ['t', '1.4']) // connect (auto-replied)
    off()
    FakeSocket.last!.push({ jsonrpc: '2.0', method: 'blockchain.headers.subscribe', params: [{ height: 1 }] })
    expect(f).not.toHaveBeenCalled()
  })
})
