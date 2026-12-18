// End-to-end test against a running stack (docker compose up). Drives the real
// browser wallet code through Fulcrum, and the app API against real bitcoind.
//
//   docker compose up -d --build
//   cd frontend && npm run e2e
//
// The faucets have per-IP cooldowns: start the stack with FAUCET_COOLDOWN_SECS=5
// (or similar) to run this repeatedly.

import { afterAll, beforeAll, describe, expect, it } from 'vitest'
import { Electrum } from '../src/lib/electrum'
import { newMnemonic, Wallet, type WalletState } from '../src/lib/wallet'

const BASE = process.env.E2E_URL ?? 'http://localhost:8000'
const ELECTRUM = process.env.E2E_ELECTRUM ?? 'ws://localhost:50003'
const RPC = new URL(process.env.E2E_RPC ?? 'http://regtest:regtest@localhost:18443')

async function rpc<T = any>(method: string, params: unknown[] = [], wallet?: string): Promise<T> {
  const url = `${RPC.origin}${wallet ? `/wallet/${wallet}` : '/'}`
  const auth = 'Basic ' + btoa(`${decodeURIComponent(RPC.username)}:${decodeURIComponent(RPC.password)}`)
  const r = await fetch(url, {
    method: 'POST',
    headers: { authorization: auth, 'content-type': 'application/json' },
    body: JSON.stringify({ jsonrpc: '1.0', id: 'e2e', method, params }),
  })
  const j = await r.json()
  if (j.error) throw new Error(`${method}: ${j.error.message}`)
  return j.result
}

const mine = async (n = 1) => rpc('generatetoaddress', [n, await rpc('getnewaddress', [], 'faucet')])

async function http<T = any>(method: string, path: string, body?: unknown, token?: string): Promise<T> {
  const headers: Record<string, string> = {}
  if (body !== undefined) headers['content-type'] = 'application/json'
  if (token) headers.authorization = `Bearer ${token}`
  const r = await fetch(BASE + path, { method, headers, body: body === undefined ? undefined : JSON.stringify(body) })
  const text = await r.text()
  if (!r.ok) throw new Error(`${method} ${path} → ${r.status}: ${text}`)
  return text ? JSON.parse(text) : undefined
}

async function until<T>(what: string, f: () => Promise<T | undefined | null | false>, ms = 30_000): Promise<T> {
  const end = Date.now() + ms
  let last: unknown
  while (Date.now() < end) {
    try {
      const v = await f()
      if (v) return v
    } catch (e) {
      last = e
    }
    await new Promise((r) => setTimeout(r, 500))
  }
  throw new Error(`timed out waiting for ${what}${last ? `: ${last}` : ''}`)
}

/** Collects events from /v1/ws. */
function events(query: string) {
  const seen: any[] = []
  const ws = new WebSocket(`${BASE.replace(/^http/, 'ws')}/v1/ws?${query}`)
  ws.onmessage = (ev) => seen.push(JSON.parse(String(ev.data)))
  const opened = new Promise((res, rej) => ((ws.onopen = res), (ws.onerror = rej)))
  return {
    seen,
    opened,
    close: () => ws.close(),
    wait: (type: string, pred: (e: any) => boolean = () => true) =>
      until(`ws event ${type}`, async () => seen.find((e) => e.type === type && pred(e))),
  }
}

const el = new Electrum(ELECTRUM)
const me = new Wallet(newMnemonic())
let state: WalletState
let lnA: string // account funded by the LN faucet
let lnB: string // receives a payment

beforeAll(async () => {
  await until('app ready', async () => (await http('GET', '/api/info')).height >= 101)
  // make sure the faucet's coinbase outputs are mature and spendable
  const bal = await rpc('getbalances', [], 'faucet')
  if (bal.mine.trusted < 1) await mine(101)
})
afterAll(() => {
  // let the Electrum socket close so vitest can exit
  ;(el as any).ws?.close()
})

describe('on-chain', () => {
  it('block 1 carries the 600.wtf manifest', async () => {
    const m = await http('GET', '/api/manifest')
    expect(m.height).toBe(1)
    expect(m.headline).toMatch(/^600\.wtf /)
    expect(m.text).toContain('THE 600.WTF REGTEST MANIFEST')
    // bitcoind accepted it as a real block: same hash, and its coinbase pays out
    expect(await rpc('getblockhash', [1])).toBe(m.hash)
    const tx = await http('GET', `/api/tx/${m.txid}`)
    expect(tx.vin[0].text).toBe(m.headline)
    expect(tx.vout.find((o: any) => o.type === 'nulldata').text).toBe(m.text)
    expect(tx.vout[0].value).toBe(5_000_000_000)
  })

  it('faucet → Fulcrum sees it unconfirmed → confirms after a block', async () => {
    const addr = me.addr(0, 0).address
    const { txid, amount_sat } = await http('POST', '/api/faucet', { address: addr })
    expect(txid).toMatch(/^[0-9a-f]{64}$/)

    state = await until('unconfirmed faucet tx in Fulcrum', async () => {
      const s = await me.scan(el)
      return s.unconfirmed === BigInt(amount_sat) && s
    })
    expect(state.history[0]).toMatchObject({ txid, height: 0, delta: BigInt(amount_sat) })
    expect(state.receive.index).toBe(1)

    const mempool = await http('GET', '/api/mempool')
    expect(JSON.stringify(mempool)).toContain(txid)

    await mine()
    state = await until('confirmation', async () => {
      const s = await me.scan(el)
      return s.confirmed === BigInt(amount_sat) && s
    })
    const tx = await http('GET', `/api/tx/${txid}`)
    expect(tx.confirmations ?? tx.blockhash).toBeTruthy()
  })

  it('wallet signs a tx, Fulcrum broadcasts it, bitcoind and the explorer see it', async () => {
    const dest = await rpc<string>('getnewaddress', [], 'faucet')
    const built = me.build(state, dest, 1_000_000n, 2)
    const txid = await el.request<string>('blockchain.transaction.broadcast', [built.hex])
    expect(txid).toBe(built.txid)

    const entry = await rpc('getmempoolentry', [txid])
    expect(entry.vsize).toBe(built.vsize)
    expect((await http('GET', '/api/search/' + txid)).type).toBe('tx')

    state = await until('spend in wallet history', async () => {
      const s = await me.scan(el)
      return s.history.some((h) => h.txid === txid) && s
    })
    const h = state.history.find((h) => h.txid === txid)!
    expect(h.delta).toBe(-(1_000_000n + built.fee))
    expect(h.fee).toBe(built.fee)
    expect(state.change.index).toBe(1)
    await mine()
  })

  it('explorer serves blocks and search', async () => {
    const info = await http('GET', '/api/info')
    const blocks = await http('GET', '/api/blocks?limit=3')
    expect(JSON.stringify(blocks)).toContain(info.tip_hash)
    expect((await http('GET', `/api/search/${info.height}`)).type).toBe('block')
    expect((await http('GET', `/api/search/${me.addr(0, 0).address}`)).type).toBe('address')
    const block = await http('GET', `/api/block/${info.height}`)
    expect(block.hash).toBe(info.tip_hash)
  })
})

describe('lightning (simulated) with on-chain swaps', () => {
  it('accounts, LN faucet, invoice, pay, websocket events', async () => {
    lnA = (await http('POST', '/v1/accounts')).token
    lnB = (await http('POST', '/v1/accounts')).token
    await http('POST', '/v1/faucet', undefined, lnA)
    const before = (await http('GET', '/v1/balance', undefined, lnA)).balance_sat
    expect(before).toBeGreaterThan(5_000)

    const streamB = events(`token=${lnB}`)
    await streamB.opened
    const inv = await http('POST', '/v1/invoices', { amount_sat: 2_100, memo: 'e2e' }, lnB)
    const watch = events(`payment_hash=${inv.payment_hash}`)
    await watch.opened

    const paid = await http('POST', '/v1/payments', { bolt11: inv.bolt11 }, lnA)
    expect(paid.status).toBe('paid')

    await streamB.wait('invoice.paid', (e) => e.payment_hash === inv.payment_hash)
    await watch.wait('invoice.paid')
    expect((await http('GET', `/v1/invoices/${inv.payment_hash}`, undefined, lnB)).status).toBe('paid')
    expect((await http('GET', '/v1/balance', undefined, lnB)).balance_sat).toBe(2_100)
    expect((await http('GET', '/v1/balance', undefined, lnA)).balance_sat).toBe(before - 2_100)
    streamB.close()
    watch.close()
  })

  it('withdraw (swap out) lands in the browser wallet', async () => {
    const stream = events(`token=${lnA}`)
    await stream.opened
    const to = me.addr(0, 5).address // within the gap limit
    const { txid } = await http('POST', '/v1/withdraw', { address: to, amount_sat: 3_000 }, lnA)
    await stream.wait('withdrawal.sent', (e) => e.txid === txid)
    stream.close()

    state = await until('withdrawal in wallet', async () => {
      const s = await me.scan(el)
      return s.history.some((h) => h.txid === txid && h.delta === 3_000n) && s
    })
    await mine()
  })

  it('deposit (swap in) is credited once after a confirmation', async () => {
    const { address } = await http('POST', '/v1/deposit', undefined, lnB)
    const before = (await http('GET', '/v1/balance', undefined, lnB)).balance_sat
    const stream = events(`token=${lnB}`)
    await stream.opened

    state = await until('confirmed coins', async () => {
      const s = await me.scan(el)
      return s.confirmed > 0n && s
    })
    const built = me.build(state, address, 50_000n, 1)
    await el.request('blockchain.transaction.broadcast', [built.hex])
    await mine()

    const ev = await until('deposit.confirmed', () => stream.wait('deposit.confirmed', (e) => e.txid === built.txid), 60_000)
    expect(ev.amount_msat).toBe(50_000_000)
    stream.close()
    expect((await http('GET', '/v1/balance', undefined, lnB)).balance_sat).toBe(before + 50_000)

    // another block and watcher round must not credit it twice
    await mine()
    await new Promise((r) => setTimeout(r, 17_000))
    expect((await http('GET', '/v1/balance', undefined, lnB)).balance_sat).toBe(before + 50_000)
  }, 120_000)
})
