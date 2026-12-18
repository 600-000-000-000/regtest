export interface Config {
  network: string
  electrum_ws: string
  faucet_sat: number
  ln_faucet_sat: number
  faucet_cooldown: number
  block_interval: number
  ln_node: string
  ln_alias: string
}

export interface Info {
  chain: string
  height: number
  tip_hash: string
  tip_time: number
  mempool_txs: number
  mempool_vbytes: number
  mempool_fees: number
  faucet: { trusted: number; pending: number; immature: number } | null
}

export interface BlockSummary {
  height: number
  hash: string
  time: number
  tx_count: number
  size: number
  weight: number
}

export interface TxBrief {
  txid: string
  vsize: number
  fee: number | null
  value_out: number
  coinbase: boolean
  inputs: number
  outputs: number
}

export interface Block extends BlockSummary {
  confirmations: number
  mediantime: number
  version: number
  merkleroot: string
  bits: string
  nonce: number
  difficulty: number
  previousblockhash?: string
  nextblockhash?: string
  reward: number
  txs: TxBrief[]
}

export interface Tx {
  txid: string
  wtxid: string
  version: number
  locktime: number
  size: number
  vsize: number
  weight: number
  fee: number | null
  confirmations: number
  blockhash: string | null
  height: number | null
  time: number | null
  vin: { coinbase?: boolean; text?: string | null; txid?: string; vout?: number; address?: string | null; value?: number | null }[]
  vout: { n: number; value: number; address: string | null; type: string; asm: string | null; text?: string | null }[]
  hex: string
}

export interface Manifest {
  height: number
  hash: string
  txid: string
  time: number
  headline: string
  text: string
}

export interface MempoolEntry {
  txid: string
  vsize: number
  fee: number
  time: number
}

export interface LnPayment {
  amount_msat: number
  kind: string
  memo: string
  ref: string | null
  ts: number
}

export interface LnInvoice {
  bolt11: string
  payment_hash: string
  amount_msat: number
  expires: number
  memo?: string
}

export interface LnWallet {
  balance_msat: number
  payments: LnPayment[]
  pending_invoices: LnInvoice[]
}

export interface Decoded {
  network: string
  amount_msat: number | null
  memo: string
  payment_hash: string
  payee: string
  routable: boolean
  expired: boolean
  expires_in: number
}

export class ApiError extends Error {
  constructor(public status: number, message: string) {
    super(message)
  }
}

async function request<T>(method: string, path: string, body?: unknown, token?: string): Promise<T> {
  const headers: Record<string, string> = {}
  if (body !== undefined) headers['content-type'] = 'application/json'
  if (token) headers.authorization = `Bearer ${token}`
  const res = await fetch(`/api${path}`, {
    method,
    headers,
    body: body === undefined ? undefined : JSON.stringify(body),
  })
  const text = await res.text()
  let data: any = null
  try {
    data = text ? JSON.parse(text) : null
  } catch {
    /* not json */
  }
  if (!res.ok) throw new ApiError(res.status, data?.detail ?? (text || res.statusText))
  return data as T
}

export const api = {
  config: () => request<Config>('GET', '/config'),
  info: () => request<Info>('GET', '/info'),
  blocks: (start?: number, limit = 15) =>
    request<{ tip: number; blocks: BlockSummary[] }>(
      'GET',
      `/blocks?limit=${limit}${start !== undefined ? `&start=${start}` : ''}`,
    ),
  block: (id: string) => request<Block>('GET', `/block/${encodeURIComponent(id)}`),
  tx: (txid: string) => request<Tx>('GET', `/tx/${encodeURIComponent(txid)}`),
  mempool: () => request<{ count: number; txs: MempoolEntry[] }>('GET', '/mempool'),
  manifest: () => request<Manifest>('GET', '/manifest'),
  search: (q: string) => request<{ type: 'block' | 'tx' | 'address'; id: string }>('GET', `/search/${encodeURIComponent(q)}`),
  faucet: (address: string) => request<{ txid: string; amount_sat: number }>('POST', '/faucet', { address }),
  ln: {
    wallet: (t: string) => request<LnWallet>('GET', '/ln/wallet', undefined, t),
    invoice: (t: string, amount_sat: number, memo: string) =>
      request<LnInvoice>('POST', '/ln/invoice', { amount_sat, memo }, t),
    status: (hash: string) => request<{ status: string; amount_msat: number }>('GET', `/ln/invoice/${hash}`),
    decode: (bolt11: string) => request<Decoded>('POST', '/ln/decode', { bolt11 }),
    pay: (t: string, bolt11: string) =>
      request<{ status: string; preimage: string; amount_msat: number }>('POST', '/ln/pay', { bolt11 }, t),
    faucet: (t: string) => request<{ amount_sat: number }>('POST', '/ln/faucet', undefined, t),
    withdraw: (t: string, address: string, amount_sat: number) =>
      request<{ txid: string }>('POST', '/ln/withdraw', { address, amount_sat }, t),
    deposit: (t: string) => request<{ address: string }>('POST', '/ln/deposit', undefined, t),
  },
}

// ---- formatting -------------------------------------------------------------

export function fmtBtc(sat: number | bigint | null | undefined): string {
  if (sat === null || sat === undefined) return '–'
  const n = BigInt(sat)
  const neg = n < 0n
  const a = neg ? -n : n
  const whole = a / 100_000_000n
  const frac = (a % 100_000_000n).toString().padStart(8, '0')
  return `${neg ? '-' : ''}${whole.toLocaleString('en-US')}.${frac}`
}

/** Parse a BTC amount string ("0.1", "1,5") into sats; null if malformed or > 8 decimals. */
export function parseBtc(s: string): bigint | null {
  const v = s.trim().replace(',', '.')
  if (!/^\d+(\.\d{0,8})?$/.test(v)) return null
  const [w, f = ''] = v.split('.')
  return BigInt(w) * 100_000_000n + BigInt(f.padEnd(8, '0'))
}

export function fmtSats(sat: number | bigint | null | undefined): string {
  if (sat === null || sat === undefined) return '–'
  return Number(sat).toLocaleString('en-US')
}

export function short(s: string | null | undefined, n = 8): string {
  if (!s) return ''
  return s.length <= n * 2 + 1 ? s : `${s.slice(0, n)}…${s.slice(-n)}`
}

export function ago(ts: number | null | undefined): string {
  if (!ts) return ''
  const d = Math.max(0, Math.floor(Date.now() / 1000 - ts))
  if (d < 60) return `${d}s ago`
  if (d < 3600) return `${Math.floor(d / 60)}m ago`
  if (d < 86400) return `${Math.floor(d / 3600)}h ${Math.floor((d % 3600) / 60)}m ago`
  return `${Math.floor(d / 86400)}d ago`
}

export function fmtTime(ts: number | null | undefined): string {
  if (!ts) return ''
  return new Date(ts * 1000).toLocaleString()
}
