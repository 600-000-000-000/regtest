/* @refresh reload */
import { render } from 'solid-js/web'
import { A, Route, Router, useNavigate, type RouteSectionProps } from '@solidjs/router'
import { createSignal, Show } from 'solid-js'
import './style.css'
import { api } from './lib/api'
import { config, fmtCountdown, info, nextBlockIn } from './lib/store'
import Explorer from './pages/Explorer'
import BlockPage from './pages/Block'
import TxPage from './pages/Tx'
import AddressPage from './pages/Address'
import Faucet from './pages/Faucet'
import WalletPage from './pages/Wallet'

function Search() {
  const navigate = useNavigate()
  const [q, setQ] = createSignal('')
  const [err, setErr] = createSignal('')
  const submit = async (e: Event) => {
    e.preventDefault()
    const v = q().trim()
    if (!v) return
    setErr('')
    try {
      const r = await api.search(v)
      setQ('')
      navigate(`/${r.type}/${r.id}`)
    } catch {
      setErr('nothing found')
      setTimeout(() => setErr(''), 2000)
    }
  }
  return (
    <form class="search" onSubmit={submit}>
      <input
        value={q()}
        onInput={(e) => setQ(e.currentTarget.value)}
        placeholder={err() || 'block / txid / bcrt1 address'}
        classList={{ err: !!err() }}
        spellcheck={false}
        aria-label="Search"
      />
    </form>
  )
}

function Layout(props: RouteSectionProps) {
  return (
    <>
      <div class="banner">REGTEST · these coins are worthless · have fun</div>
      <header class="top">
        <A href="/" class="brand">
          regtest<span>.600.wtf</span>
        </A>
        <nav>
          <A href="/" end>explorer</A>
          <A href="/faucet">faucet</A>
          <A href="/wallet">wallet</A>
        </nav>
        <Search />
        <div class="tip">
          <Show when={info()} fallback={<span class="dim">…</span>}>
            <span class="dim">height</span> <A href={`/block/${info()!.height}`}>{info()!.height.toLocaleString()}</A>
            <span class="dim sep">next</span> <span class="mono">{fmtCountdown(nextBlockIn())}</span>
          </Show>
        </div>
      </header>
      <main>{props.children}</main>
      <footer>
        <span>
          a block every 10 minutes, on the dot · on-chain via{' '}
          <a href={config()?.electrum_ws ?? 'wss://electrum.regtest.600.wtf'} title="Electrum server (WebSocket), for wallets">
            Fulcrum
          </a>{' '}
          · ⚡ is simulated · <a href="/docs" rel="external">API docs</a> · part of <a href="https://600.wtf">600.wtf</a>
        </span>
      </footer>
    </>
  )
}

render(
  () => (
    <Router root={Layout}>
      <Route path="/" component={Explorer} />
      <Route path="/block/:id" component={BlockPage} />
      <Route path="/tx/:id" component={TxPage} />
      <Route path="/address/:id" component={AddressPage} />
      <Route path="/faucet" component={Faucet} />
      <Route path="/wallet" component={WalletPage} />
      <Route path="*" component={() => <div class="card"><h2>404</h2><p>Nothing here. <A href="/">Back to the explorer</A>.</p></div>} />
    </Router>
  ),
  document.getElementById('root')!,
)
