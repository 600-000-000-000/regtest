import { A } from '@solidjs/router'
import { createEffect, createSignal, Show } from 'solid-js'
import { api, fmtBtc, fmtSats } from '../lib/api'
import { config, fmtCountdown, nextBlockIn, refetchInfo } from '../lib/store'
import { walletStore as ws } from '../lib/walletStore'
import { Card, Hash, Notice } from '../components/ui'

export default function Faucet() {
  const [address, setAddress] = createSignal('')
  const [busy, setBusy] = createSignal(false)
  const [result, setResult] = createSignal<{ txid: string; amount: number } | null>(null)
  const [lnResult, setLnResult] = createSignal<number | null>(null)
  const [error, setError] = createSignal('')

  createEffect(() => {
    if (ws.wallet()) {
      ws.attach()
      if (!ws.state()) ws.rescan(0)
    }
  })

  const useMine = () => {
    const s = ws.state()
    if (s) setAddress(s.receive.address)
  }

  const claim = async (e: Event) => {
    e.preventDefault()
    setError('')
    setResult(null)
    setBusy(true)
    try {
      const r = await api.faucet(address().trim())
      setResult({ txid: r.txid, amount: r.amount_sat })
      refetchInfo()
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err))
    } finally {
      setBusy(false)
    }
  }

  const claimLn = async () => {
    const w = ws.wallet()
    if (!w) return
    setError('')
    setLnResult(null)
    setBusy(true)
    try {
      const r = await api.ln.faucet(w.lnToken)
      setLnResult(r.amount_sat)
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err))
    } finally {
      setBusy(false)
    }
  }

  return (
    <div class="narrow">
      <div class="page-head">
        <h1>
          Faucet <span class="accent">₿</span>
        </h1>
      </div>
      <p class="lead">
        Free regtest coins for testing wallets, apps and Lightning stuff. No payment, no signup. There's one claim every{' '}
        {Math.round((config()?.faucet_cooldown ?? 600) / 60)} minutes per IP/address.
      </p>

      <Card title="On-chain">
        <form class="stack" onSubmit={claim}>
          <label class="field">
            <span>
              Your regtest address <span class="dim">(bcrt1…)</span>
            </span>
            <div class="input-row">
              <input
                value={address()}
                onInput={(e) => setAddress(e.currentTarget.value)}
                placeholder="bcrt1q…"
                spellcheck={false}
                required
              />
              <Show when={ws.state()}>
                <button type="button" class="ghost" onClick={useMine}>
                  use my wallet
                </button>
              </Show>
            </div>
          </label>
          <button class="primary" disabled={busy() || !address().trim()}>
            {busy() ? 'sending…' : `Send me ${fmtBtc(config()?.faucet_sat ?? 0)} BTC`}
          </button>
        </form>
        <Show when={result()}>
          <Notice kind="ok">
            Sent {fmtBtc(result()!.amount)} BTC in tx <Hash value={result()!.txid} href={`/tx/${result()!.txid}`} />. It
            confirms with the next block in <span class="mono">{fmtCountdown(nextBlockIn())}</span>.
          </Notice>
        </Show>
        <Show when={!ws.wallet()}>
          <p class="hint">
            No wallet? <A href="/wallet">Create a browser wallet</A> in one click.
          </p>
        </Show>
      </Card>

      <Card title="Lightning ⚡">
        <p>
          Top up your simulated Lightning balance with {fmtSats(config()?.ln_faucet_sat ?? 0)} sats, instantly.
        </p>
        <Show
          when={ws.wallet()}
          fallback={
            <p class="hint">
              The Lightning account is tied to your browser wallet. <A href="/wallet">Create one first</A>.
            </p>
          }
        >
          <button class="primary" disabled={busy()} onClick={claimLn}>
            Zap me {fmtSats(config()?.ln_faucet_sat ?? 0)} sats
          </button>
        </Show>
        <Show when={lnResult()}>
          <Notice kind="ok">
            ⚡ {fmtSats(lnResult()!)} sats added. <A href="/wallet?tab=ln">Open Lightning wallet →</A>
          </Notice>
        </Show>
      </Card>

      <Show when={error()}>
        <Notice kind="error">{error()}</Notice>
      </Show>

      <Card title="Connect your own wallet" class="muted">
        <p>Point any regtest wallet (Electrum, Sparrow, BDK…) at the public Electrum server:</p>
        <pre class="hex">{config()?.electrum_ws ?? 'wss://electrum.regtest.600.wtf'}</pre>
        <p class="dim small">Blocks are mined every 10 minutes, on the dot, by a cronjob. Coins have no value. Please don't sell them to anyone.</p>
      </Card>
    </div>
  )
}
