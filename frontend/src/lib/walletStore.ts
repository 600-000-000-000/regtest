import { createRoot, createSignal } from 'solid-js'
import { electrum, type Electrum } from './electrum'
import { config } from './store'
import { loadMnemonic, saveMnemonic, Wallet, type WalletState } from './wallet'

// Shared, lazily-scanned wallet instance for the faucet + wallet pages.
export const walletStore = createRoot(() => {
  const initial = loadMnemonic()
  const [wallet, setWallet] = createSignal<Wallet | null>(initial ? new Wallet(initial) : null)
  const [state, setState] = createSignal<WalletState | null>(null)
  const [scanning, setScanning] = createSignal(false)
  const [error, setError] = createSignal<string | null>(null)

  let unsub: (() => void)[] = []
  const subscribed = new Set<string>()
  let pending: ReturnType<typeof setTimeout> | null = null

  const el = (): Electrum | null => {
    const url = config()?.electrum_ws
    return url ? electrum(url) : null
  }

  async function scan() {
    const w = wallet()
    const e = el()
    if (!w || !e) return
    setScanning(true)
    try {
      const s = await w.scan(e)
      if (wallet() !== w) return
      setState(s)
      setError(null)
      // subscribe to every known address + next receive/change for live updates
      for (const a of [...s.addresses, s.receive, s.change]) {
        if (!subscribed.has(a.scripthash)) {
          subscribed.add(a.scripthash)
          e.request('blockchain.scripthash.subscribe', [a.scripthash]).catch(() => subscribed.delete(a.scripthash))
        }
      }
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err))
    } finally {
      setScanning(false)
    }
  }

  /** Debounced rescan (notifications arrive in bursts). */
  function rescan(delay = 400) {
    if (pending) clearTimeout(pending)
    pending = setTimeout(() => {
      pending = null
      scan()
    }, delay)
  }

  function attach() {
    const e = el()
    if (!e || unsub.length) return
    unsub = [
      e.on('blockchain.headers.subscribe', () => rescan()),
      e.on('blockchain.scripthash.subscribe', () => rescan()),
      e.onConnect(() => {
        subscribed.clear()
        rescan(0)
      }),
    ]
  }

  function detach() {
    unsub.forEach((f) => f())
    unsub = []
    subscribed.clear()
  }

  function setMnemonic(m: string | null) {
    detach()
    saveMnemonic(m)
    setState(null)
    setError(null)
    setWallet(m ? new Wallet(m) : null)
    if (m) {
      attach()
      rescan(0)
    }
  }

  return { wallet, state, scanning, error, scan, rescan, attach, setMnemonic, el }
})
