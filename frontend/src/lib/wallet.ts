// Browser-side BIP84 regtest wallet. Keys never leave the browser; chain data
// comes from Fulcrum over Electrum-WS.

import * as btc from '@scure/btc-signer'
import { HDKey } from '@scure/bip32'
import { generateMnemonic, mnemonicToSeedSync, validateMnemonic } from '@scure/bip39'
import { wordlist } from '@scure/bip39/wordlists/english'
import { sha256 } from '@noble/hashes/sha2'
import { hmac } from '@noble/hashes/hmac'
import { bytesToHex, hexToBytes, utf8ToBytes } from '@noble/hashes/utils'
import type { Electrum } from './electrum'

export const REGTEST: typeof btc.NETWORK = {
  bech32: 'bcrt',
  pubKeyHash: 0x6f,
  scriptHash: 0xc4,
  wif: 0xef,
}

const STORAGE_KEY = 'regtest600.mnemonic'
const GAP = 20
const DUST = 546n

export function loadMnemonic(): string | null {
  try {
    return localStorage.getItem(STORAGE_KEY)
  } catch {
    return null
  }
}

export function saveMnemonic(m: string | null) {
  try {
    if (m) localStorage.setItem(STORAGE_KEY, m)
    else localStorage.removeItem(STORAGE_KEY)
  } catch {
    /* private mode */
  }
}

export const newMnemonic = () => generateMnemonic(wordlist, 128)
export const isValidMnemonic = (m: string) => validateMnemonic(normalize(m), wordlist)
export const normalize = (m: string) => m.trim().toLowerCase().split(/\s+/).join(' ')

export function scripthash(script: Uint8Array): string {
  return bytesToHex(sha256(script).reverse())
}

export function addressScript(address: string): Uint8Array {
  return btc.OutScript.encode(btc.Address(REGTEST).decode(address))
}

export function isValidAddress(address: string): boolean {
  try {
    addressScript(address.trim())
    return true
  } catch {
    return false
  }
}

export interface Addr {
  chain: 0 | 1
  index: number
  address: string
  script: Uint8Array
  scripthash: string
  pubkey: Uint8Array
}

export interface Utxo {
  txid: string
  vout: number
  value: bigint
  height: number
  addr: Addr
}

export interface HistoryItem {
  txid: string
  height: number
  delta: bigint // net effect on the wallet in sats
  fee: bigint | null
}

export interface WalletState {
  confirmed: bigint
  unconfirmed: bigint
  utxos: Utxo[]
  history: HistoryItem[]
  receive: Addr
  change: Addr
  addresses: Addr[]
  tip: number
}

export class Wallet {
  private account: HDKey
  private cache = new Map<string, Addr>()
  private txCache = new Map<string, btc.Transaction>()
  readonly lnToken: string

  constructor(mnemonic: string) {
    const seed = mnemonicToSeedSync(normalize(mnemonic))
    this.account = HDKey.fromMasterSeed(seed).derive("m/84'/1'/0'")
    // Anonymous LN account token, deterministic per seed.
    this.lnToken = bytesToHex(hmac(sha256, seed, utf8ToBytes('regtest.600.wtf/ln-account')))
  }

  addr(chain: 0 | 1, index: number): Addr {
    const key = `${chain}/${index}`
    const hit = this.cache.get(key)
    if (hit) return hit
    const pubkey = this.account.deriveChild(chain).deriveChild(index).publicKey!
    const pay = btc.p2wpkh(pubkey, REGTEST)
    const a: Addr = { chain, index, address: pay.address!, script: pay.script, scripthash: scripthash(pay.script), pubkey }
    this.cache.set(key, a)
    return a
  }

  private privkey(a: Addr): Uint8Array {
    return this.account.deriveChild(a.chain).deriveChild(a.index).privateKey!
  }

  async tx(el: Electrum, txid: string): Promise<btc.Transaction> {
    const hit = this.txCache.get(txid)
    if (hit) return hit
    const hex: string = await el.request('blockchain.transaction.get', [txid, false])
    const tx = btc.Transaction.fromRaw(hexToBytes(hex), {
      allowUnknownInputs: true,
      allowUnknownOutputs: true,
      disableScriptCheck: true,
    })
    this.txCache.set(txid, tx)
    return tx
  }

  /** Gap-limit scan of both chains; returns full wallet state. */
  async scan(el: Electrum): Promise<WalletState> {
    const header: { height: number } = await el.request('blockchain.headers.subscribe', [])
    const used: Addr[] = []
    const histories = new Map<string, { tx_hash: string; height: number }[]>()
    const firstUnused: Record<0 | 1, number> = { 0: 0, 1: 0 }

    for (const chain of [0, 1] as const) {
      let start = 0
      let lastUsed = -1
      while (start <= lastUsed + GAP) {
        const batch = Array.from({ length: GAP }, (_, i) => this.addr(chain, start + i))
        const res = await Promise.all(
          batch.map((a) => el.request<{ tx_hash: string; height: number }[]>('blockchain.scripthash.get_history', [a.scripthash])),
        )
        // Walk in index order so the gap limit is exact: a hit only counts if
        // it's within GAP of the previous used address (batching may overscan).
        for (let i = 0; i < batch.length; i++) {
          if (batch[i].index > lastUsed + GAP) break
          if (res[i].length) {
            used.push(batch[i])
            histories.set(batch[i].scripthash, res[i])
            lastUsed = batch[i].index
          }
        }
        start += GAP
      }
      firstUnused[chain] = lastUsed + 1
    }

    // UTXOs
    const utxoLists = await Promise.all(
      used.map((a) =>
        el.request<{ tx_hash: string; tx_pos: number; value: number; height: number }[]>('blockchain.scripthash.listunspent', [a.scripthash]),
      ),
    )
    const utxos: Utxo[] = []
    utxoLists.forEach((list, i) =>
      list.forEach((u) => utxos.push({ txid: u.tx_hash, vout: u.tx_pos, value: BigInt(u.value), height: u.height, addr: used[i] })),
    )
    // Coinbase outputs need 100 confs; regtest users rarely hit this, but be safe.
    let confirmed = 0n
    let unconfirmed = 0n
    for (const u of utxos) (u.height > 0 ? (confirmed += u.value) : (unconfirmed += u.value))

    // History with net deltas (last 50 txs)
    const txHeights = new Map<string, number>()
    for (const h of histories.values()) for (const e of h) txHeights.set(e.tx_hash, e.height)
    const mine = new Set(used.map((a) => bytesToHex(a.script)))
    const sorted = [...txHeights.entries()]
      .sort((a, b) => (a[1] <= 0 ? 1e12 : a[1]) - (b[1] <= 0 ? 1e12 : b[1]))
      .reverse()
      .slice(0, 50)
    const history: HistoryItem[] = await Promise.all(
      sorted.map(async ([txid, height]) => {
        const tx = await this.tx(el, txid)
        let received = 0n
        let outTotal = 0n
        for (let i = 0; i < tx.outputsLength; i++) {
          const o = tx.getOutput(i)
          outTotal += o.amount ?? 0n
          if (o.script && mine.has(bytesToHex(o.script))) received += o.amount ?? 0n
        }
        let spent = 0n
        let inTotal = 0n
        let known = true
        for (let i = 0; i < tx.inputsLength; i++) {
          const inp = tx.getInput(i)
          const prevId = inp.txid ? bytesToHex(inp.txid) : ''
          if (!prevId || /^0+$/.test(prevId)) {
            known = false // coinbase
            continue
          }
          const prev = await this.tx(el, prevId)
          const po = prev.getOutput(inp.index!)
          inTotal += po.amount ?? 0n
          if (po.script && mine.has(bytesToHex(po.script))) spent += po.amount ?? 0n
        }
        return { txid, height, delta: received - spent, fee: known ? inTotal - outTotal : null }
      }),
    )

    return {
      confirmed,
      unconfirmed,
      utxos,
      history,
      receive: this.addr(0, firstUnused[0]),
      change: this.addr(1, firstUnused[1]),
      addresses: used,
      tip: header.height,
    }
  }

  /**
   * Build and sign a P2WPKH transaction. `amount = null` sends everything
   * (minus fee) to `to`.
   */
  build(state: WalletState, to: string, amount: bigint | null, feeRate: number) {
    const dest = to.trim()
    addressScript(dest) // throws if invalid
    const utxos = [...state.utxos].sort((a, b) => (b.value > a.value ? 1 : -1))
    const vsize = (ins: number, outs: number) => Math.ceil(10.5 + 68 * ins + 31 * outs)
    const fee = (ins: number, outs: number) => BigInt(Math.ceil(vsize(ins, outs) * feeRate))

    let selected: Utxo[] = []
    let sendValue: bigint
    let change = 0n

    if (amount === null) {
      selected = utxos
      const total = selected.reduce((s, u) => s + u.value, 0n)
      sendValue = total - fee(selected.length, 1)
      if (sendValue <= DUST) throw new Error('Balance too low to cover the fee')
    } else {
      if (amount <= DUST) throw new Error(`Amount must be above ${DUST} sats`)
      let total = 0n
      for (const u of utxos) {
        selected.push(u)
        total += u.value
        if (total >= amount + fee(selected.length, 2)) break
      }
      if (total < amount + fee(selected.length, 1)) throw new Error('Insufficient funds')
      sendValue = amount
      change = total - amount - fee(selected.length, 2)
      if (change <= DUST) change = 0n // donate dust to fees
    }

    const tx = new btc.Transaction()
    for (const u of selected) {
      tx.addInput({ txid: u.txid, index: u.vout, witnessUtxo: { script: u.addr.script, amount: u.value } })
    }
    tx.addOutputAddress(dest, sendValue, REGTEST)
    if (change > 0n) tx.addOutputAddress(state.change.address, change, REGTEST)
    selected.forEach((u, i) => tx.signIdx(this.privkey(u.addr), i))
    tx.finalize()
    return { hex: tx.hex, txid: tx.id, fee: tx.fee, vsize: tx.vsize, amount: sendValue, change }
  }
}
