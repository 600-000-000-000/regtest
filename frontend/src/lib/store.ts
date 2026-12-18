import { createResource, createRoot, createSignal, onCleanup } from 'solid-js'
import { api, type Config, type Info } from './api'

// Global app state: config + polled chain info.
export const { config, info, refetchInfo, now } = createRoot(() => {
  const [config] = createResource<Config>(api.config)
  const [info, { refetch: refetchInfo }] = createResource<Info>(api.info)
  const [now, setNow] = createSignal(Math.floor(Date.now() / 1000))

  const tick = setInterval(() => setNow(Math.floor(Date.now() / 1000)), 1000)
  const poll = setInterval(() => refetchInfo(), 10_000)
  onCleanup(() => {
    clearInterval(tick)
    clearInterval(poll)
  })
  return { config, info, refetchInfo, now }
})

/** Seconds until the next mining cronjob (blocks are mined on wall-clock multiples of the interval). */
export function nextBlockIn(): number {
  const interval = config()?.block_interval ?? 600
  return interval - (now() % interval)
}

export function fmtCountdown(s: number): string {
  return `${Math.floor(s / 60)}:${String(s % 60).padStart(2, '0')}`
}
