import { A, useParams } from '@solidjs/router'
import { createEffect, createResource, createSignal, For, on, Show } from 'solid-js'
import { ago, api, fmtBtc, fmtSats, fmtTime } from '../lib/api'
import { info } from '../lib/store'
import { Card, Copy, Hash, Loading, Notice, Row } from '../components/ui'

export default function TxPage() {
  const params = useParams()
  const [tx, { refetch }] = createResource(() => params.id, api.tx)
  const [showHex, setShowHex] = createSignal(false)

  // update confirmations live
  createEffect(on(() => info()?.height, () => refetch(), { defer: true }))

  return (
    <Show when={!tx.error} fallback={<Notice kind="error">Transaction not found: {params.id}</Notice>}>
      <Show when={tx()} fallback={<Loading what="transaction" />}>
        {(t) => {
          const total = () => t().vout.reduce((s, o) => s + o.value, 0)
          return (
            <>
              <div class="page-head">
                <h1>Transaction</h1>
                <Show
                  when={t().confirmations > 0}
                  fallback={<span class="pill warn">unconfirmed</span>}
                >
                  <span class="pill ok">
                    {t().confirmations} confirmation{t().confirmations === 1 ? '' : 's'}
                  </span>
                </Show>
              </div>
              <Card>
                <Row label="txid">
                  <span class="mono break">{t().txid}</span> <Copy value={t().txid} />
                </Row>
                <Show when={t().height !== null}>
                  <Row label="block">
                    <A href={`/block/${t().blockhash}`}>#{t().height}</A>{' '}
                    <span class="dim">
                      {fmtTime(t().time)} ({ago(t().time)})
                    </span>
                  </Row>
                </Show>
                <Row label="amount">{fmtBtc(total())} BTC</Row>
                <Row label="fee">
                  <Show when={t().fee !== null} fallback="–">
                    {fmtSats(t().fee)} sats <span class="dim">({((t().fee ?? 0) / t().vsize).toFixed(2)} sat/vB)</span>
                  </Show>
                </Row>
                <Row label="size">
                  {t().size} B · {t().vsize} vB · {t().weight} WU
                </Row>
                <Row label="version / locktime">
                  {t().version} / {t().locktime}
                </Row>
              </Card>

              <div class="io">
                <Card title={`Inputs (${t().vin.length})`}>
                  <For each={t().vin}>
                    {(i) => (
                      <div class="io-row">
                        <Show
                          when={!i.coinbase}
                          fallback={
                            <div>
                              <span class="tag">coinbase (newly mined)</span>
                              <Show when={i.text}>
                                <div class="script-text">“{i.text}”</div>
                              </Show>
                            </div>
                          }
                        >
                          <div>
                            <Show when={i.address} fallback={<span class="dim">unknown script</span>}>
                              <Hash value={i.address!} href={`/address/${i.address}`} n={12} />
                            </Show>
                            <div class="dim small">
                              <A href={`/tx/${i.txid}`} class="mono">{i.txid?.slice(0, 12)}…:{i.vout}</A>
                            </div>
                          </div>
                          <span class="amt">{fmtBtc(i.value)}</span>
                        </Show>
                      </div>
                    )}
                  </For>
                </Card>
                <div class="arrow">→</div>
                <Card title={`Outputs (${t().vout.length})`}>
                  <For each={t().vout}>
                    {(o) => (
                      <div class="io-row">
                        <div>
                          <Show
                            when={o.address}
                            fallback={<span class="dim mono small">{o.type === 'nulldata' ? (o.text ? 'OP_RETURN (text)' : `OP_RETURN ${o.asm?.replace('OP_RETURN ', '') ?? ''}`) : o.type}</span>}
                          >
                            <Hash value={o.address!} href={`/address/${o.address}`} n={12} />
                          </Show>
                          <div class="dim small">#{o.n} · {o.type}</div>
                          <Show when={o.text}>
                            <pre class="script-text">{o.text}</pre>
                          </Show>
                        </div>
                        <span class="amt">{fmtBtc(o.value)}</span>
                      </div>
                    )}
                  </For>
                </Card>
              </div>

              <Card title="Raw transaction" extra={<button class="link" onClick={() => setShowHex(!showHex())}>{showHex() ? 'hide' : 'show'}</button>}>
                <Show when={showHex()}>
                  <pre class="hex">{t().hex}</pre>
                  <Copy value={t().hex} label="copy hex" />
                </Show>
              </Card>
            </>
          )
        }}
      </Show>
    </Show>
  )
}
