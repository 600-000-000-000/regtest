// Electrum protocol (JSON-RPC 2.0) over WebSocket, as served by Fulcrum's
// `ws`/`wss` ports. Reconnects with backoff and replays subscriptions.

type Listener = (params: any[]) => void

interface Pending {
  resolve: (v: any) => void
  reject: (e: Error) => void
  timer: ReturnType<typeof setTimeout>
}

export class Electrum {
  private ws: WebSocket | null = null
  private nextId = 1
  private pending = new Map<number, Pending>()
  private listeners = new Map<string, Set<Listener>>()
  private connectListeners = new Set<() => void>()
  private opening: Promise<void> | null = null
  private backoff = 1000
  connected = false

  constructor(public url: string) {}

  private open(): Promise<void> {
    if (this.opening) return this.opening
    this.opening = new Promise<void>((resolve, reject) => {
      const ws = new WebSocket(this.url)
      let settled = false
      ws.onopen = async () => {
        this.ws = ws
        this.connected = true
        this.backoff = 1000
        try {
          await this.send('server.version', ['regtest.600.wtf', '1.4'])
        } catch {
          /* older servers may not care */
        }
        settled = true
        resolve()
        this.connectListeners.forEach((f) => f())
      }
      ws.onmessage = (ev) => {
        for (const line of String(ev.data).split('\n')) {
          if (line.trim()) this.handle(line)
        }
      }
      ws.onerror = () => {
        if (!settled) {
          settled = true
          reject(new Error(`Can't reach Electrum server at ${this.url}`))
        }
      }
      ws.onclose = () => {
        this.connected = false
        this.ws = null
        this.opening = null
        for (const [, p] of this.pending) {
          clearTimeout(p.timer)
          p.reject(new Error('Electrum connection closed'))
        }
        this.pending.clear()
        if (!settled) {
          settled = true
          reject(new Error(`Can't reach Electrum server at ${this.url}`))
        }
        // reconnect only if someone is listening
        if (this.listeners.size || this.connectListeners.size) {
          setTimeout(() => this.open().catch(() => {}), this.backoff)
          this.backoff = Math.min(this.backoff * 2, 30_000)
        }
      }
    })
    return this.opening
  }

  private handle(line: string) {
    let msg: any
    try {
      msg = JSON.parse(line)
    } catch {
      return
    }
    for (const m of Array.isArray(msg) ? msg : [msg]) {
      if (m.id !== undefined && m.id !== null && this.pending.has(m.id)) {
        const p = this.pending.get(m.id)!
        this.pending.delete(m.id)
        clearTimeout(p.timer)
        if (m.error) p.reject(new Error(m.error.message ?? JSON.stringify(m.error)))
        else p.resolve(m.result)
      } else if (m.method) {
        this.listeners.get(m.method)?.forEach((f) => f(m.params ?? []))
      }
    }
  }

  private send(method: string, params: unknown[]): Promise<any> {
    const ws = this.ws
    if (!ws) return Promise.reject(new Error('not connected'))
    const id = this.nextId++
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pending.delete(id)
        reject(new Error(`Electrum timeout: ${method}`))
      }, 30_000)
      this.pending.set(id, { resolve, reject, timer })
      ws.send(JSON.stringify({ jsonrpc: '2.0', id, method, params }))
    })
  }

  async request<T = any>(method: string, params: unknown[] = []): Promise<T> {
    if (!this.ws) await this.open()
    return this.send(method, params)
  }

  /** Listen for server notifications (e.g. blockchain.headers.subscribe). */
  on(method: string, f: Listener): () => void {
    if (!this.listeners.has(method)) this.listeners.set(method, new Set())
    this.listeners.get(method)!.add(f)
    return () => {
      this.listeners.get(method)?.delete(f)
      if (this.listeners.get(method)?.size === 0) this.listeners.delete(method)
    }
  }

  /** Called on every (re)connect, so callers can re-subscribe. */
  onConnect(f: () => void): () => void {
    this.connectListeners.add(f)
    if (this.connected) f()
    else this.open().catch(() => {})
    return () => this.connectListeners.delete(f)
  }
}

let instance: Electrum | null = null

export function electrum(url: string): Electrum {
  if (!instance || instance.url !== url) instance = new Electrum(url)
  return instance
}
