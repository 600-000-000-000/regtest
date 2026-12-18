import { A, useParams } from '@solidjs/router'
import { createResource, For, Show } from 'solid-js'
import { ago, api, fmtBtc, fmtSats, fmtTime } from '../lib/api'
import { Card, Copy, Hash, Loading, Notice, Row } from '../components/ui'

export default function BlockPage() {
  const params = useParams()
  const [block] = createResource(() => params.id, api.block)

  return (
    <Show when={!block.error} fallback={<Notice kind="error">Block not found: {params.id}</Notice>}>
      <Show when={block()} fallback={<Loading what="block" />}>
        {(b) => (
          <>
            <div class="page-head">
              <Show when={b().previousblockhash}>
                <A class="nav-btn" href={`/block/${b().previousblockhash}`}>← #{b().height - 1}</A>
              </Show>
              <h1>
                Block <span class="accent">#{b().height}</span>
              </h1>
              <Show when={b().nextblockhash}>
                <A class="nav-btn" href={`/block/${b().nextblockhash}`}>#{b().height + 1} →</A>
              </Show>
            </div>
            <Card>
              <Row label="hash">
                <span class="mono break">{b().hash}</span> <Copy value={b().hash} />
              </Row>
              <Row label="mined">
                {fmtTime(b().time)} <span class="dim">({ago(b().time)})</span>
              </Row>
              <Row label="confirmations">{b().confirmations}</Row>
              <Row label="transactions">{b().tx_count}</Row>
              <Row label="size / weight">
                {fmtSats(b().size)} B / {fmtSats(b().weight)} WU
              </Row>
              <Row label="coinbase output">{fmtBtc(b().reward)} BTC</Row>
              <Row label="merkle root">
                <span class="mono break dim">{b().merkleroot}</span>
              </Row>
              <Row label="bits / nonce">
                <span class="mono">
                  {b().bits} / {b().nonce}
                </span>
              </Row>
            </Card>
            <Card title={`Transactions (${b().tx_count})`}>
              <table class="table">
                <thead>
                  <tr>
                    <th>txid</th>
                    <th class="right">in → out</th>
                    <th class="right">value</th>
                    <th class="right">fee</th>
                  </tr>
                </thead>
                <tbody>
                  <For each={b().txs}>
                    {(t) => (
                      <tr>
                        <td>
                          <Hash value={t.txid} href={`/tx/${t.txid}`} n={10} />
                          <Show when={t.coinbase}>
                            <span class="tag">coinbase</span>
                          </Show>
                        </td>
                        <td class="right dim">
                          {t.inputs} → {t.outputs}
                        </td>
                        <td class="right">{fmtBtc(t.value_out)}</td>
                        <td class="right">{t.coinbase ? '–' : fmtSats(t.fee)}</td>
                      </tr>
                    )}
                  </For>
                </tbody>
              </table>
            </Card>
          </>
        )}
      </Show>
    </Show>
  )
}
