import { A, useSearchParams } from '@solidjs/router'
import { createEffect, createResource, createSignal, For, Match, on, onCleanup, Show, Switch } from 'solid-js'
import { ago, api, fmtBtc, fmtSats, type Decoded, type LnInvoice } from '../lib/api'
import { config, fmtCountdown, info, nextBlockIn } from '../lib/store'
import { isValidAddress, isValidMnemonic, loadMnemonic, newMnemonic, normalize } from '../lib/wallet'
import { walletStore as ws } from '../lib/walletStore'
import { Card, Copy, Hash, Loading, Notice, Qr } from '../components/ui'

const msg = (e: unknown) => (e instanceof Error ? e.message : String(e))

/** Parse a BTC amount string ("0.1", "1,5") into sats. */
function parseBtc(s: string): bigint | null {
  const v = s.trim().replace(',', '.')
  if (!/^\d+(\.\d{0,8})?$/.test(v)) return null
  const [w, f = ''] = v.split('.')
  return BigInt(w) * 100_000_000n + BigInt(f.padEnd(8, '0'))
}

// ---------------------------------------------------------------------------

function Setup() {
  const [mode, setMode] = createSignal<'choose' | 'restore'>('choose')
  const [words, setWords] = createSignal('')
  const [err, setErr] = createSignal('')

  const restore = (e: Event) => {
    e.preventDefault()
    if (!isValidMnemonic(words())) return setErr('That is not a valid BIP39 mnemonic.')
    ws.setMnemonic(normalize(words()))
  }

  return (
    <div class="narrow">
      <div class="page-head">
        <h1>Wallet</h1>
      </div>
      <p class="lead">
        A play wallet that lives in your browser. On-chain keys are generated here and never leave this device. The Lightning
        balance is a simulated custodial account derived from the same seed.
      </p>
      <Show
        when={mode() === 'restore'}
        fallback={
          <div class="choice">
            <button class="primary big" onClick={() => ws.setMnemonic(newMnemonic())}>
              Create new wallet
            </button>
            <button class="ghost big" onClick={() => setMode('restore')}>
              Restore from 12 words
            </button>
          </div>
        }
      >
        <Card title="Restore">
          <form class="stack" onSubmit={restore}>
            <textarea rows={3} value={words()} onInput={(e) => setWords(e.currentTarget.value)} placeholder="twelve words …" spellcheck={false} />
            <Show when={err()}>
              <Notice kind="error">{err()}</Notice>
            </Show>
            <div class="input-row">
              <button class="primary">Restore</button>
              <button type="button" class="ghost" onClick={() => setMode('choose')}>
                cancel
              </button>
            </div>
          </form>
        </Card>
      </Show>
      <p class="dim small">Regtest only (BIP84, m/84'/1'/0'). Never put a real seed in here.</p>
    </div>
  )
}

// ---------------------------------------------------------------------------

function OnChain(props: { prefill?: { to: string; amount: string } | null; onPrefillUsed: () => void }) {
  const [to, setTo] = createSignal('')
  const [amount, setAmount] = createSignal('')
  const [max, setMax] = createSignal(false)
  const [feeRate, setFeeRate] = createSignal(2)
  const [review, setReview] = createSignal<ReturnType<NonNullable<ReturnType<typeof ws.wallet>>['build']> | null>(null)
  const [err, setErr] = createSignal('')
  const [sent, setSent] = createSignal<string | null>(null)
  const [busy, setBusy] = createSignal(false)

  createEffect(() => {
    const p = props.prefill
    if (p) {
      setTo(p.to)
      setAmount(p.amount)
      setMax(false)
      props.onPrefillUsed()
    }
  })

  const prepare = (e: Event) => {
    e.preventDefault()
    setErr('')
    setSent(null)
    const s = ws.state()
    const w = ws.wallet()
    if (!s || !w) return
    if (!isValidAddress(to())) return setErr('Invalid regtest address (expected bcrt1…)')
    const sat = max() ? null : parseBtc(amount())
    if (!max() && (sat === null || sat <= 0n)) return setErr('Enter an amount in BTC')
    try {
      setReview(w.build(s, to(), sat, feeRate()))
    } catch (e) {
      setErr(msg(e))
    }
  }

  const broadcast = async () => {
    const r = review()
    const e = ws.el()
    if (!r || !e) return
    setBusy(true)
    try {
      const txid: string = await e.request('blockchain.transaction.broadcast', [r.hex])
      setSent(txid)
      setReview(null)
      setTo('')
      setAmount('')
      setMax(false)
      ws.rescan(800)
    } catch (e) {
      setErr(msg(e))
    } finally {
      setBusy(false)
    }
  }

  return (
    <Show when={ws.state()} fallback={<Show when={ws.error()} fallback={<Loading what="wallet (scanning addresses)" />}><Notice kind="error">{ws.error()}</Notice></Show>}>
      {(s) => (
        <>
          <section class="balance">
            <span class="label">on-chain balance</span>
            <span class="value">
              {fmtBtc(s().confirmed)} <small>BTC</small>
            </span>
            <Show when={s().unconfirmed !== 0n}>
              <span class="sub">
                {s().unconfirmed > 0n ? '+' : ''}
                {fmtBtc(s().unconfirmed)} unconfirmed · next block in <span class="mono">{fmtCountdown(nextBlockIn())}</span>
              </span>
            </Show>
            <Show when={s().confirmed === 0n && s().unconfirmed === 0n}>
              <span class="sub">
                empty. <A href="/faucet">grab some from the faucet</A>
              </span>
            </Show>
          </section>

          <div class="grid2">
            <Card title="Receive">
              <div class="receive">
                <Qr value={`bitcoin:${s().receive.address}`} size={180} />
                <div class="mono break">{s().receive.address}</div>
                <div class="input-row center">
                  <Copy value={s().receive.address} label="copy address" />
                  <A class="copy" href={`/address/${s().receive.address}`}>explorer</A>
                </div>
                <span class="dim small">m/84'/1'/0'/0/{s().receive.index}</span>
              </div>
            </Card>

            <Card title="Send">
              <Show
                when={review()}
                fallback={
                  <form class="stack" onSubmit={prepare}>
                    <label class="field">
                      <span>To</span>
                      <input value={to()} onInput={(e) => setTo(e.currentTarget.value)} placeholder="bcrt1…" spellcheck={false} />
                    </label>
                    <label class="field">
                      <span>Amount (BTC)</span>
                      <div class="input-row">
                        <input
                          value={max() ? 'max' : amount()}
                          disabled={max()}
                          onInput={(e) => setAmount(e.currentTarget.value)}
                          placeholder="0.01"
                          inputmode="decimal"
                        />
                        <button type="button" class={max() ? 'primary' : 'ghost'} onClick={() => setMax(!max())}>
                          max
                        </button>
                      </div>
                    </label>
                    <label class="field">
                      <span>
                        Fee rate: <b>{feeRate()}</b> sat/vB
                      </span>
                      <input type="range" min="1" max="50" value={feeRate()} onInput={(e) => setFeeRate(+e.currentTarget.value)} />
                    </label>
                    <button class="primary" disabled={s().confirmed + s().unconfirmed === 0n}>
                      Review
                    </button>
                  </form>
                }
              >
                {(r) => (
                  <div class="stack">
                    <div class="review">
                      <div><span class="dim">send</span> <b>{fmtBtc(r().amount)} BTC</b></div>
                      <div><span class="dim">to</span> <span class="mono break">{to()}</span></div>
                      <div><span class="dim">fee</span> {fmtSats(r().fee)} sats ({r().vsize} vB)</div>
                      <Show when={r().change > 0n}>
                        <div><span class="dim">change</span> {fmtBtc(r().change)} BTC</div>
                      </Show>
                    </div>
                    <div class="input-row">
                      <button class="primary" disabled={busy()} onClick={broadcast}>
                        {busy() ? 'broadcasting…' : 'Sign & broadcast'}
                      </button>
                      <button class="ghost" onClick={() => setReview(null)}>
                        back
                      </button>
                    </div>
                  </div>
                )}
              </Show>
              <Show when={err()}>
                <Notice kind="error">{err()}</Notice>
              </Show>
              <Show when={sent()}>
                <Notice kind="ok">
                  Broadcast! <Hash value={sent()!} href={`/tx/${sent()}`} />
                </Notice>
              </Show>
            </Card>
          </div>

          <Card title="History" extra={<button class="link" disabled={ws.scanning()} onClick={() => ws.rescan(0)}>{ws.scanning() ? 'scanning…' : 'refresh'}</button>}>
            <Show when={s().history.length} fallback={<p class="empty">No transactions yet.</p>}>
              <div class="history">
                <For each={s().history}>
                  {(h) => (
                    <A href={`/tx/${h.txid}`} class="hist-row">
                      <span class={h.delta >= 0n ? 'in' : 'out'}>{h.delta >= 0n ? '↓' : '↑'}</span>
                      <span class="mono dim">{h.txid.slice(0, 16)}…</span>
                      <span class="dim">
                        {h.height > 0 ? `${(s().tip - h.height + 1).toLocaleString()} conf` : <span class="pill warn">pending</span>}
                      </span>
                      <span class={`right amt ${h.delta >= 0n ? 'in' : 'out'}`}>
                        {h.delta >= 0n ? '+' : ''}
                        {fmtBtc(h.delta)}
                      </span>
                    </A>
                  )}
                </For>
              </div>
            </Show>
          </Card>
        </>
      )}
    </Show>
  )
}

// ---------------------------------------------------------------------------

function Lightning(props: { onSwapIn: (address: string) => void }) {
  const token = () => ws.wallet()!.lnToken
  const [data, { refetch }] = createResource(token, api.ln.wallet)
  const [view, setView] = createSignal<'none' | 'receive' | 'send' | 'swap'>('none')
  const [err, setErr] = createSignal('')
  const [ok, setOk] = createSignal('')
  const [busy, setBusy] = createSignal(false)

  // receive
  const [rAmount, setRAmount] = createSignal('1000')
  const [rMemo, setRMemo] = createSignal('')
  const [invoice, setInvoice] = createSignal<LnInvoice | null>(null)
  const [paid, setPaid] = createSignal(false)

  // send
  const [bolt11, setBolt11] = createSignal('')
  const [decoded, setDecoded] = createSignal<Decoded | null>(null)

  // swap
  const [swapAmount, setSwapAmount] = createSignal('10000')

  // Live updates from the backend's event stream (same as api.regtest.600.wtf/v1/ws).
  const [live, setLive] = createSignal(false)
  let socket: WebSocket | null = null
  let retry: ReturnType<typeof setTimeout> | undefined
  let closed = false
  const connect = () => {
    const proto = location.protocol === 'https:' ? 'wss' : 'ws'
    socket = new WebSocket(`${proto}://${location.host}/v1/ws?token=${token()}`)
    socket.onopen = () => setLive(true)
    socket.onmessage = (m) => {
      let e: { type: string; payment_hash?: string }
      try {
        e = JSON.parse(m.data)
      } catch {
        return
      }
      if (e.type === 'hello') return
      if (e.type === 'invoice.paid' && e.payment_hash === invoice()?.payment_hash) setPaid(true)
      refetch()
    }
    socket.onclose = () => {
      setLive(false)
      if (!closed) retry = setTimeout(connect, 3000)
    }
  }
  connect()
  // slow fallback in case the socket is blocked somewhere
  const slow = setInterval(() => !live() && refetch(), 30_000)
  onCleanup(() => {
    closed = true
    clearTimeout(retry)
    clearInterval(slow)
    socket?.close()
  })
  createEffect(on(() => info()?.height, () => refetch(), { defer: true }))

  const run = async (f: () => Promise<void>) => {
    setErr('')
    setOk('')
    setBusy(true)
    try {
      await f()
    } catch (e) {
      setErr(msg(e))
    } finally {
      setBusy(false)
    }
  }

  const open = (v: 'receive' | 'send' | 'swap') => {
    setView(view() === v ? 'none' : v)
    setErr('')
    setOk('')
  }

  const createInvoice = (e: Event) => {
    e.preventDefault()
    run(async () => {
      setPaid(false)
      setInvoice(await api.ln.invoice(token(), Math.floor(+rAmount()), rMemo()))
    })
  }

  const decode = (e: Event) => {
    e.preventDefault()
    run(async () => {
      setDecoded(await api.ln.decode(bolt11()))
    })
  }

  const pay = () =>
    run(async () => {
      const r = await api.ln.pay(token(), bolt11())
      setOk(`Paid ${fmtSats(r.amount_msat / 1000)} sats ⚡ preimage ${r.preimage.slice(0, 16)}…`)
      setBolt11('')
      setDecoded(null)
      refetch()
    })

  const faucet = () =>
    run(async () => {
      const r = await api.ln.faucet(token())
      setOk(`+${fmtSats(r.amount_sat)} sats from the faucet`)
      refetch()
    })

  const swapOut = () =>
    run(async () => {
      const s = ws.state()
      if (!s) throw new Error('On-chain wallet still loading')
      const r = await api.ln.withdraw(token(), s.receive.address, Math.floor(+swapAmount()))
      setOk(`Swapped out to your on-chain wallet: tx ${r.txid.slice(0, 16)}…`)
      refetch()
      ws.rescan(800)
    })

  const swapIn = () =>
    run(async () => {
      const r = await api.ln.deposit(token())
      props.onSwapIn(r.address)
    })

  return (
    <>
      <section class="balance ln">
        <span class="label">lightning balance ⚡</span>
        <span class="value">
          {data() ? fmtSats(Math.floor(data()!.balance_msat / 1000)) : '…'} <small>sats</small>
        </span>
        <span class="sub dim">
          simulated node · {config()?.ln_alias} · <span classList={{ live: live() }}>{live() ? '● live' : '○ offline'}</span> ·{' '}
          <a href="https://api.regtest.600.wtf/">API</a>
        </span>
      </section>

      <div class="actions">
        <button classList={{ primary: view() === 'receive', ghost: view() !== 'receive' }} onClick={() => open('receive')}>Receive</button>
        <button classList={{ primary: view() === 'send', ghost: view() !== 'send' }} onClick={() => open('send')}>Send</button>
        <button classList={{ primary: view() === 'swap', ghost: view() !== 'swap' }} onClick={() => open('swap')}>Swap ⇄ on-chain</button>
        <button class="ghost" disabled={busy()} onClick={faucet}>Faucet +{fmtSats(config()?.ln_faucet_sat ?? 0)}</button>
      </div>

      <Switch>
        <Match when={view() === 'receive'}>
          <Card title="Create invoice">
            <Show
              when={invoice()}
              fallback={
                <form class="stack" onSubmit={createInvoice}>
                  <label class="field">
                    <span>Amount (sats)</span>
                    <input value={rAmount()} onInput={(e) => setRAmount(e.currentTarget.value)} inputmode="numeric" />
                  </label>
                  <label class="field">
                    <span>Memo</span>
                    <input value={rMemo()} onInput={(e) => setRMemo(e.currentTarget.value)} placeholder="beer 🍺" maxlength={200} />
                  </label>
                  <button class="primary" disabled={busy()}>Create invoice</button>
                </form>
              }
            >
              {(inv) => (
                <div class="receive">
                  <Show when={!paid()} fallback={<div class="paid">✓ paid {fmtSats(inv().amount_msat / 1000)} sats</div>}>
                    <Qr value={`lightning:${inv().bolt11}`} size={220} />
                    <div class="mono break small invoice">{inv().bolt11}</div>
                    <div class="input-row center">
                      <Copy value={inv().bolt11} label="copy invoice" />
                    </div>
                    <span class="dim small">waiting for payment… (pay it from another browser/wallet on this site)</span>
                  </Show>
                  <button class="link" onClick={() => setInvoice(null)}>new invoice</button>
                </div>
              )}
            </Show>
          </Card>
        </Match>
        <Match when={view() === 'send'}>
          <Card title="Pay invoice">
            <Show
              when={decoded()}
              fallback={
                <form class="stack" onSubmit={decode}>
                  <textarea rows={4} value={bolt11()} onInput={(e) => setBolt11(e.currentTarget.value)} placeholder="lnbcrt…" spellcheck={false} />
                  <button class="primary" disabled={busy() || !bolt11().trim()}>Continue</button>
                </form>
              }
            >
              {(d) => (
                <div class="stack">
                  <div class="review">
                    <div><span class="dim">amount</span> <b>{d().amount_msat !== null ? `${fmtSats(d().amount_msat! / 1000)} sats` : 'any'}</b></div>
                    <div><span class="dim">memo</span> {d().memo || <span class="dim">–</span>}</div>
                    <div><span class="dim">payee</span> <span class="mono">{d().payee.slice(0, 20)}…</span></div>
                    <Show when={d().expired}><Notice kind="error">This invoice has expired.</Notice></Show>
                    <Show when={!d().routable}>
                      <Notice kind="error">No route: only invoices created on this site can be paid. Lightning here is simulated.</Notice>
                    </Show>
                  </div>
                  <div class="input-row">
                    <button class="primary" disabled={busy() || !d().routable || d().expired} onClick={pay}>Pay</button>
                    <button class="ghost" onClick={() => setDecoded(null)}>back</button>
                  </div>
                </div>
              )}
            </Show>
          </Card>
        </Match>
        <Match when={view() === 'swap'}>
          <div class="grid2">
            <Card title="Swap out ⚡ → on-chain">
              <p class="dim small">Sends sats from your Lightning balance to your on-chain receive address. No fee.</p>
              <div class="input-row">
                <input value={swapAmount()} onInput={(e) => setSwapAmount(e.currentTarget.value)} inputmode="numeric" />
                <button class="primary" disabled={busy()} onClick={swapOut}>Swap out</button>
              </div>
            </Card>
            <Card title="Swap in on-chain → ⚡">
              <p class="dim small">Get a deposit address. Coins sent there are credited to Lightning after 1 confirmation.</p>
              <button class="primary" disabled={busy()} onClick={swapIn}>Send from my on-chain wallet</button>
            </Card>
          </div>
        </Match>
      </Switch>

      <Show when={err()}><Notice kind="error">{err()}</Notice></Show>
      <Show when={ok()}><Notice kind="ok">{ok()}</Notice></Show>

      <Card title="Payments">
        <Show when={data()} fallback={<Loading />}>
          <Show when={data()!.payments.length} fallback={<p class="empty">No payments yet. Try the faucet button above.</p>}>
            <div class="history">
              <For each={data()!.payments}>
                {(p) => (
                  <div class="hist-row">
                    <span class={p.amount_msat >= 0 ? 'in' : 'out'}>{p.amount_msat >= 0 ? '↓' : '↑'}</span>
                    <span class="memo">
                      {p.memo}
                      <Show when={p.ref && /^[0-9a-f]{64}$/.test(p.ref) && (p.kind === 'withdraw' || p.kind === 'deposit')}>
                        {' '}
                        <A href={`/tx/${p.ref}`} class="dim small">tx</A>
                      </Show>
                    </span>
                    <span class="dim small">{p.kind} · {ago(p.ts)}</span>
                    <span class={`right amt ${p.amount_msat >= 0 ? 'in' : 'out'}`}>
                      {p.amount_msat >= 0 ? '+' : ''}
                      {fmtSats(Math.trunc(p.amount_msat / 1000))}
                    </span>
                  </div>
                )}
              </For>
            </div>
          </Show>
        </Show>
      </Card>
    </>
  )
}

// ---------------------------------------------------------------------------

function Backup() {
  const [show, setShow] = createSignal(false)
  const [confirm, setConfirm] = createSignal(false)
  return (
    <div class="narrow">
      <Card title="Recovery phrase">
        <p class="dim small">Your 12 words restore both the on-chain wallet and the Lightning account. They're stored in this browser's localStorage.</p>
        <Show when={show()} fallback={<button class="ghost" onClick={() => setShow(true)}>reveal</button>}>
          <ol class="words">
            <For each={ws.wallet() ? (loadMnemonic() ?? '').split(' ') : []}>{(w) => <li>{w}</li>}</For>
          </ol>
        </Show>
      </Card>
      <Card title="Forget wallet" class="danger">
        <p class="dim small">Removes the wallet from this browser. Without the words, the coins are gone. They're regtest coins, so nobody will cry.</p>
        <Show when={confirm()} fallback={<button class="ghost" onClick={() => setConfirm(true)}>forget wallet…</button>}>
          <div class="input-row">
            <button class="danger-btn" onClick={() => ws.setMnemonic(null)}>yes, forget it</button>
            <button class="ghost" onClick={() => setConfirm(false)}>cancel</button>
          </div>
        </Show>
      </Card>
    </div>
  )
}

// ---------------------------------------------------------------------------

export default function WalletPage() {
  const [params, setParams] = useSearchParams()
  const tab = () => (params.tab as string) || 'onchain'
  const [prefill, setPrefill] = createSignal<{ to: string; amount: string } | null>(null)

  createEffect(() => {
    if (ws.wallet() && config()) {
      ws.attach()
      if (!ws.state()) ws.rescan(0)
    }
  })

  return (
    <Show when={ws.wallet()} fallback={<Setup />}>
      <div class="tabs">
        <button classList={{ active: tab() === 'onchain' }} onClick={() => setParams({ tab: 'onchain' })}>On-chain</button>
        <button classList={{ active: tab() === 'ln' }} onClick={() => setParams({ tab: 'ln' })}>Lightning ⚡</button>
        <button classList={{ active: tab() === 'backup' }} onClick={() => setParams({ tab: 'backup' })}>Backup</button>
      </div>
      <Switch>
        <Match when={tab() === 'onchain'}>
          <OnChain prefill={prefill()} onPrefillUsed={() => setPrefill(null)} />
        </Match>
        <Match when={tab() === 'ln'}>
          <Lightning
            onSwapIn={(address) => {
              setPrefill({ to: address, amount: '0.001' })
              setParams({ tab: 'onchain' })
            }}
          />
        </Match>
        <Match when={tab() === 'backup'}>
          <Backup />
        </Match>
      </Switch>
    </Show>
  )
}
