import { A, useParams } from '@solidjs/router'
import { createResource, For, Show } from 'solid-js'
import { fmtBtc } from '../lib/api'
import { electrum } from '../lib/electrum'
import { config } from '../lib/store'
import { addressScript, scripthash } from '../lib/wallet'
import { Card, Copy, Hash, Loading, Notice, Qr, Row } from '../components/ui'

interface AddrData {
  confirmed: number
  unconfirmed: number
  history: { tx_hash: string; height: number }[]
  utxos: number
}

async function load([addr, url]: [string, string]): Promise<AddrData> {
  const sh = scripthash(addressScript(addr))
  const el = electrum(url)
  const [bal, history, utxos] = await Promise.all([
    el.request<{ confirmed: number; unconfirmed: number }>('blockchain.scripthash.get_balance', [sh]),
    el.request<{ tx_hash: string; height: number }[]>('blockchain.scripthash.get_history', [sh]),
    el.request<unknown[]>('blockchain.scripthash.listunspent', [sh]),
  ])
  history.sort((a, b) => (b.height <= 0 ? 1e12 : b.height) - (a.height <= 0 ? 1e12 : a.height))
  return { ...bal, history, utxos: utxos.length }
}

export default function AddressPage() {
  const params = useParams()
  const [data] = createResource(
    () => (config() && params.id ? ([params.id, config()!.electrum_ws] as [string, string]) : null),
    load,
  )

  return (
    <>
      <div class="page-head">
        <h1>Address</h1>
      </div>
      <Card class="addr-card">
        <div class="addr-top">
          <Qr value={`bitcoin:${params.id}`} size={150} />
          <div class="grow">
            <Row label="address">
              <span class="mono break">{params.id}</span> <Copy value={params.id ?? ""} />
            </Row>
            <Show when={data()}>
              <Row label="balance">{fmtBtc(data()!.confirmed)} BTC</Row>
              <Show when={data()!.unconfirmed !== 0}>
                <Row label="unconfirmed">{fmtBtc(data()!.unconfirmed)} BTC</Row>
              </Show>
              <Row label="transactions">{data()!.history.length}</Row>
              <Row label="unspent outputs">{data()!.utxos}</Row>
            </Show>
          </div>
        </div>
      </Card>
      <Show when={!data.error} fallback={<Notice kind="error">{String(data.error?.message ?? data.error)}</Notice>}>
        <Show when={data()} fallback={<Loading what="address history" />}>
          <Card title="History">
            <Show when={data()!.history.length} fallback={<p class="empty">No transactions yet.</p>}>
              <table class="table">
                <tbody>
                  <For each={data()!.history}>
                    {(h) => (
                      <tr>
                        <td>
                          <Hash value={h.tx_hash} href={`/tx/${h.tx_hash}`} n={14} />
                        </td>
                        <td class="right">
                          {h.height > 0 ? <A href={`/block/${h.height}`}>#{h.height}</A> : <span class="pill warn">mempool</span>}
                        </td>
                      </tr>
                    )}
                  </For>
                </tbody>
              </table>
            </Show>
          </Card>
        </Show>
      </Show>
    </>
  )
}
