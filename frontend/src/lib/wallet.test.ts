import { describe, expect, it } from 'vitest'
import * as btc from '@scure/btc-signer'
import { sha256 } from '@noble/hashes/sha2'
import { bytesToHex, hexToBytes } from '@noble/hashes/utils'
import type { Electrum } from './electrum'
import {
  addressScript,
  isValidAddress,
  isValidMnemonic,
  normalize,
  REGTEST,
  scripthash,
  Wallet,
  type Utxo,
  type WalletState,
} from './wallet'

const ABANDON = 'abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about'
const ZOO = 'zoo zoo zoo zoo zoo zoo zoo zoo zoo zoo zoo wrong'

function stateWith(w: Wallet, utxos: Partial<Utxo>[]): WalletState {
  return {
    confirmed: 0n,
    unconfirmed: 0n,
    utxos: utxos.map((u, i) => ({ txid: String(i + 1).repeat(64).slice(0, 64), vout: 0, value: 0n, height: 1, addr: w.addr(0, i), ...u })),
    history: [],
    receive: w.addr(0, 10),
    change: w.addr(1, 0),
    addresses: [],
    tip: 200,
  }
}

const parse = (hex: string) => btc.Transaction.fromRaw(hexToBytes(hex))
const outputs = (tx: btc.Transaction) =>
  Array.from({ length: tx.outputsLength }, (_, i) => {
    const o = tx.getOutput(i)
    return { address: btc.Address(REGTEST).encode(btc.OutScript.decode(o.script!)), amount: o.amount! }
  })

describe('keys', () => {
  it('follows BIP84 (official test vector, coin type 1)', () => {
    const w = new Wallet(ABANDON)
    const a = w.addr(0, 0)
    // BIP84: m/84'/1'/0'/0/0 of the "abandon … about" mnemonic is tb1q6rz28mcfaxtmd6v789l9rrlrusdprr9pqcpvkl
    expect(btc.p2wpkh(a.pubkey, btc.TEST_NETWORK).address).toBe('tb1q6rz28mcfaxtmd6v789l9rrlrusdprr9pqcpvkl')
    expect(a.address).toBe('bcrt1q6rz28mcfaxtmd6v789l9rrlrusdprr9pz3cppk')
    expect(w.addr(1, 0).address).not.toBe(a.address)
    expect(w.addr(0, 0)).toBe(a) // cached
  })

  it('computes Electrum scripthashes (reversed sha256 of the script)', () => {
    const a = new Wallet(ABANDON).addr(0, 0)
    expect(a.scripthash).toBe(bytesToHex(sha256(a.script).reverse()))
    expect(scripthash(addressScript(a.address))).toBe(a.scripthash)
  })

  it('derives a stable, seed-specific Lightning token', () => {
    const a = new Wallet(ABANDON).lnToken
    expect(a).toMatch(/^[0-9a-f]{64}$/)
    expect(new Wallet(`  ${ABANDON.toUpperCase()} `).lnToken).toBe(a) // normalized
    expect(new Wallet(ZOO).lnToken).not.toBe(a)
  })

  it('validates mnemonics and addresses', () => {
    expect(isValidMnemonic(ABANDON)).toBe(true)
    expect(isValidMnemonic(' Abandon  abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon ABOUT ')).toBe(true)
    expect(isValidMnemonic(ABANDON.replace('about', 'abandon'))).toBe(false) // bad checksum
    expect(normalize('  A  b\nc ')).toBe('a b c')

    expect(isValidAddress('bcrt1q6rz28mcfaxtmd6v789l9rrlrusdprr9pz3cppk')).toBe(true)
    expect(isValidAddress(' bcrt1q6rz28mcfaxtmd6v789l9rrlrusdprr9pz3cppk ')).toBe(true)
    expect(isValidAddress('tb1q6rz28mcfaxtmd6v789l9rrlrusdprr9pqcpvkl')).toBe(false)
    expect(isValidAddress('bc1qcr8te4kr609gcawutmrza0j4xv80jy8z306fyu')).toBe(false)
    expect(isValidAddress('bcrt1q6rz28mcfaxtmd6v789l9rrlrusdprr9pz3cppx')).toBe(false) // checksum
  })
})

describe('build', () => {
  const w = new Wallet(ABANDON)
  const dest = new Wallet(ZOO).addr(0, 0).address

  it('pays the amount, returns change and signs every input', () => {
    const s = stateWith(w, [{ value: 10_000_000n }, { value: 50_000n }])
    const r = w.build(s, dest, 1_000_000n, 2)
    const tx = parse(r.hex)
    expect(tx.inputsLength).toBe(1) // largest coin first, enough on its own
    expect(outputs(tx)).toEqual([
      { address: dest, amount: 1_000_000n },
      { address: s.change.address, amount: r.change },
    ])
    expect(r.fee + r.change + 1_000_000n).toBe(10_000_000n)
    expect(r.fee).toBeGreaterThanOrEqual(BigInt(r.vsize * 2) - 2n) // estimate vs. real vsize
    expect(tx.getInput(0).finalScriptWitness?.length).toBe(2) // sig + pubkey
    expect(r.txid).toBe(tx.id)
  })

  it('adds inputs until the amount plus fee is covered', () => {
    const s = stateWith(w, [{ value: 60_000n }, { value: 50_000n }, { value: 40_000n }])
    const r = w.build(s, dest, 100_000n, 1)
    expect(parse(r.hex).inputsLength).toBe(2)
  })

  it('sends everything with max', () => {
    const s = stateWith(w, [{ value: 10_000_000n }, { value: 50_000n }])
    const r = w.build(s, dest, null, 3)
    const tx = parse(r.hex)
    expect(tx.inputsLength).toBe(2)
    expect(tx.outputsLength).toBe(1)
    expect(r.amount + r.fee).toBe(10_050_000n)
    expect(r.change).toBe(0n)
  })

  it('folds dust change into the fee', () => {
    const s = stateWith(w, [{ value: 10_000n }])
    const r = w.build(s, dest, 9_500n, 1) // change would be ~360 sats < dust
    expect(parse(r.hex).outputsLength).toBe(1)
    expect(r.change).toBe(0n)
    expect(r.fee).toBe(500n)
  })

  it('rejects bad requests', () => {
    const s = stateWith(w, [{ value: 10_000n }])
    expect(() => w.build(s, dest, 20_000n, 1)).toThrow('Insufficient funds')
    expect(() => w.build(s, dest, 500n, 1)).toThrow('above 546')
    expect(() => w.build(s, 'bc1qcr8te4kr609gcawutmrza0j4xv80jy8z306fyu', 1000n, 1)).toThrow()
    expect(() => w.build(stateWith(w, [{ value: 600n }]), dest, null, 5)).toThrow('too low')
  })
})

// ---- scan against a fake Electrum server ---------------------------------------

/** Minimal coinbase tx paying `amount` to `script` (lets history resolve prevouts). */
function coinbaseHex(script: Uint8Array, amount: bigint, tag: number): string {
  const le64 = (n: bigint) => bytesToHex(new Uint8Array(new BigUint64Array([n]).buffer))
  return (
    '02000000' + '01' + '00'.repeat(32) + 'ffffffff' + '02' + '51' + tag.toString(16).padStart(2, '0') + 'ffffffff' +
    '01' + le64(amount) + script.length.toString(16).padStart(2, '0') + bytesToHex(script) + '00000000'
  )
}

class FakeElectrum {
  history = new Map<string, { tx_hash: string; height: number }[]>()
  unspent = new Map<string, { tx_hash: string; tx_pos: number; value: number; height: number }[]>()
  txs = new Map<string, string>()
  calls: string[] = []

  addTx(hex: string, height: number, touches: string[]) {
    const id = btc.Transaction.fromRaw(hexToBytes(hex), { allowUnknownInputs: true, allowUnknownOutputs: true, disableScriptCheck: true }).id
    this.txs.set(id, hex)
    for (const sh of touches) this.history.set(sh, [...(this.history.get(sh) ?? []), { tx_hash: id, height }])
    return id
  }

  async request(method: string, params: any[]): Promise<any> {
    this.calls.push(method)
    switch (method) {
      case 'blockchain.headers.subscribe':
        return { height: 105 }
      case 'blockchain.scripthash.get_history':
        return this.history.get(params[0]) ?? []
      case 'blockchain.scripthash.listunspent':
        return this.unspent.get(params[0]) ?? []
      case 'blockchain.transaction.get':
        if (!this.txs.has(params[0])) throw new Error(`unknown tx ${params[0]}`)
        return this.txs.get(params[0])
    }
    throw new Error(`unexpected ${method}`)
  }
}

describe('scan', () => {
  it('respects the gap limit and finds the next unused addresses', async () => {
    const w = new Wallet(ABANDON)
    const el = new FakeElectrum()
    const cb = coinbaseHex(w.addr(0, 1).script, 1000n, 1)
    // used: receive 1, 21, 41 (each exactly GAP=20 past the previous one) and change 0
    el.addTx(cb, 50, [1, 21, 41].map((i) => w.addr(0, i).scripthash).concat(w.addr(1, 0).scripthash))
    // receive 62 has 20 unused addresses (42..61) before it: the scan must stop and NOT find it
    el.addTx(coinbaseHex(w.addr(0, 62).script, 1n, 2), 51, [w.addr(0, 62).scripthash])

    const s = await w.scan(el as unknown as Electrum)
    expect(s.receive.index).toBe(42)
    expect(s.change.index).toBe(1)
    expect(s.addresses.map((a) => `${a.chain}/${a.index}`).sort()).toEqual(['0/1', '0/21', '0/41', '1/0'])
    expect(s.tip).toBe(105)
  })

  it('computes balances and per-tx deltas from real transactions', async () => {
    const me = new Wallet(ABANDON)
    const them = new Wallet(ZOO)
    const el = new FakeElectrum()

    // they get a coinbase, then pay me 100k
    const cbId = el.addTx(coinbaseHex(them.addr(0, 0).script, 5_000_000_000n, 3), 1, [them.addr(0, 0).scripthash])
    const fund = them.build(
      stateWith(them, [{ txid: cbId, vout: 0, value: 5_000_000_000n, addr: them.addr(0, 0) }]),
      me.addr(0, 0).address,
      100_000n,
      2,
    )
    el.addTx(fund.hex, 101, [me.addr(0, 0).scripthash])

    // I pay them 30k back (unconfirmed), change to my 1/0
    const mine = stateWith(me, [{ txid: fund.txid, vout: 0, value: 100_000n, addr: me.addr(0, 0) }])
    const spend = me.build(mine, them.addr(0, 1).address, 30_000n, 1)
    el.addTx(spend.hex, 0, [me.addr(0, 0).scripthash, me.addr(1, 0).scripthash])
    el.unspent.set(me.addr(1, 0).scripthash, [{ tx_hash: spend.txid, tx_pos: 1, value: Number(spend.change), height: 0 }])

    const s = await me.scan(el as unknown as Electrum)
    expect(s.confirmed).toBe(0n)
    expect(s.unconfirmed).toBe(spend.change)
    expect(s.utxos).toHaveLength(1)
    expect(s.utxos[0].addr.chain).toBe(1)
    expect(s.receive.index).toBe(1)
    expect(s.change.index).toBe(1)

    expect(s.history.map((h) => h.txid)).toEqual([spend.txid, fund.txid]) // unconfirmed first
    expect(s.history[0].delta).toBe(-(30_000n + spend.fee))
    expect(s.history[0].fee).toBe(spend.fee)
    expect(s.history[1].delta).toBe(100_000n)
    expect(s.history[1].fee).toBe(fund.fee)
  })
})
