import { A } from '@solidjs/router'
import { createEffect, createResource, createSignal, For, on, Show } from 'solid-js'
import { ago, api, fmtBtc, fmtSats } from '../lib/api'
import { config, fmtCountdown, info, nextBlockIn } from '../lib/store'
import { Card, Hash, Loading } from '../components/ui'

export default function Explorer() {
  const [blocks, { refetch: refetchBlocks }] = createResource(() => api.blocks(undefined, 12))
  const [mempool, { refetch: refetchMempool }] = createResource(api.mempool)
  // chains bootstrapped before the manifest existed have none: just hide it
  const [manifest] = createResource(() => api.manifest().catch(() => null))
  const [showManifest, setShowManifest] = createSignal(false)

  // refresh lists whenever the info poll sees a new tip or mempool change
  createEffect(
    on(
      () => [info()?.height, info()?.mempool_txs],
      () => {
        refetchBlocks()
        refetchMempool()
      },
      { defer: true },
    ),
  )

  const interval = () => config()?.block_interval ?? 600
  const progress = () => 100 - (nextBlockIn() / interval()) * 100

  return (
    <>
      <section class="hero">
        <div class="stat big">
          <span class="label">block height</span>
          <span class="value">{info()?.height?.toLocaleString() ?? '…'}</span>
          <span class="sub">tip mined {ago(info()?.tip_time)}</span>
        </div>
        <div class="stat">
          <span class="label">next block in</span>
          <span class="value mono">{fmtCountdown(nextBlockIn())}</span>
          <div class="bar">
            <div style={{ width: `${progress()}%` }} />
          </div>
        </div>
        <div class="stat">
          <span class="label">mempool</span>
          <span class="value">{info()?.mempool_txs ?? '…'} <small>txs</small></span>
          <span class="sub">{fmtSats(info()?.mempool_vbytes)} vB · {fmtSats(info()?.mempool_fees)} sats fees</span>
        </div>
        <div class="stat">
          <span class="label">faucet balance</span>
          <span class="value">{fmtBtc(info()?.faucet?.trusted).split('.')[0]} <small>BTC</small></span>
          <span class="sub">
            <A href="/faucet">get some →</A>
          </span>
        </div>
      </section>

      <div class="grid2">
        <Card title="Latest blocks">
          <Show when={blocks()} fallback={<Loading />}>
            <div class="blocks">
              <div class="next-block">
                <span class="h">#{(info()?.height ?? 0) + 1}</span>
                <span class="dim">{info()?.mempool_txs ?? 0} txs waiting</span>
                <span class="mono">{fmtCountdown(nextBlockIn())}</span>
              </div>
              <For each={blocks()!.blocks}>
                {(b) => (
                  <A href={`/block/${b.hash}`} class="block-row">
                    <span class="h">#{b.height}</span>
                    <span class="mono dim">{b.hash.slice(-12)}</span>
                    <span>{b.tx_count} tx</span>
                    <span class="dim">{(b.size / 1000).toFixed(1)} kB</span>
                    <span class="dim right">{ago(b.time)}</span>
                  </A>
                )}
              </For>
            </div>
            <Show when={blocks()!.blocks.length}>
              <A class="more" href={`/block/${Math.max(0, (blocks()!.blocks.at(-1)?.height ?? 1) - 1)}`}>
                older →
              </A>
            </Show>
          </Show>
        </Card>

        <Card title="Mempool" extra={<span class="dim">{mempool()?.count ?? 0} unconfirmed</span>}>
          <Show when={mempool()} fallback={<Loading />}>
            <Show when={mempool()!.txs.length} fallback={<p class="empty">Mempool is empty. Grab some coins from the faucet and send a transaction!</p>}>
              <table class="table">
                <thead>
                  <tr>
                    <th>txid</th>
                    <th class="right">vsize</th>
                    <th class="right">fee</th>
                    <th class="right">sat/vB</th>
                  </tr>
                </thead>
                <tbody>
                  <For each={mempool()!.txs}>
                    {(t) => (
                      <tr>
                        <td>
                          <Hash value={t.txid} href={`/tx/${t.txid}`} n={10} />
                        </td>
                        <td class="right">{t.vsize}</td>
                        <td class="right">{fmtSats(t.fee)}</td>
                        <td class="right">{(t.fee / t.vsize).toFixed(1)}</td>
                      </tr>
                    )}
                  </For>
                </tbody>
              </table>
            </Show>
          </Show>
        </Card>
      </div>

      <Show when={manifest()}>
        {(m) => (
          <Card
            class="manifest"
            title={
              <>
                Manifest <span class="dim small">· block <A href={`/block/${m().hash}`}>#{m().height}</A></span>
              </>
            }
            extra={
              <button class="link" onClick={() => setShowManifest(!showManifest())}>
                {showManifest() ? 'hide' : 'read it'}
              </button>
            }
          >
            <p class="headline mono">“{m().headline}”</p>
            <Show when={showManifest()}>
              <pre class="manifest-text">{m().text}</pre>
              <p class="dim small">
                Read straight from the coinbase of block {m().height}: headline in the scriptSig, text in an OP_RETURN
                output of <A href={`/tx/${m().txid}`}>{m().txid.slice(0, 12)}…</A>
              </p>
            </Show>
          </Card>
        )}
      </Show>
    </>
  )
}
