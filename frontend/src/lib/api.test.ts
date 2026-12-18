import { afterEach, describe, expect, it, vi } from 'vitest'
import { ago, api, ApiError, fmtBtc, fmtSats, parseBtc, short } from './api'

describe('amounts', () => {
  it('parses BTC strings to sats exactly', () => {
    expect(parseBtc('1')).toBe(100_000_000n)
    expect(parseBtc('0.1')).toBe(10_000_000n)
    expect(parseBtc(' 0,00000001 ')).toBe(1n)
    expect(parseBtc('20999999.99999999')).toBe(2_099_999_999_999_999n)
    expect(parseBtc('1.')).toBe(100_000_000n)
    for (const bad of ['', '.5', '-1', '1e3', '0.000000001', 'abc', '1.2.3']) expect(parseBtc(bad)).toBeNull()
  })

  it('formats sats as BTC without float drift', () => {
    expect(fmtBtc(1)).toBe('0.00000001')
    expect(fmtBtc(10_000_000)).toBe('0.10000000')
    expect(fmtBtc(2_100_000_000_000_000n)).toBe('21,000,000.00000000')
    expect(fmtBtc(-89_999_718)).toBe('-0.89999718')
    expect(fmtBtc(null)).toBe('–')
    expect(fmtSats(1234567)).toBe('1,234,567')
  })

  it('round-trips', () => {
    for (const s of [0n, 1n, 546n, 10_000_000n, 123_456_789n]) expect(parseBtc(fmtBtc(s).replaceAll(',', ''))).toBe(s)
  })
})

describe('text helpers', () => {
  it('shortens hashes', () => {
    expect(short('a'.repeat(64), 4)).toBe('aaaa…aaaa')
    expect(short('abc')).toBe('abc')
    expect(short(null)).toBe('')
  })

  it('formats relative time', () => {
    const now = Math.floor(Date.now() / 1000)
    expect(ago(now - 5)).toBe('5s ago')
    expect(ago(now - 120)).toBe('2m ago')
    expect(ago(now - 3 * 3600 - 60)).toBe('3h 1m ago')
    expect(ago(now - 2 * 86400)).toBe('2d ago')
    expect(ago(now + 100)).toBe('0s ago') // clock skew
  })
})

describe('api client', () => {
  afterEach(() => vi.unstubAllGlobals())

  it('sends bearer tokens and JSON, and surfaces `detail` errors', async () => {
    const fetch = vi.fn(async (_url: string, init: RequestInit) =>
      new Response(JSON.stringify({ detail: 'Insufficient balance' }), { status: 400, headers: { 'content-type': 'application/json' } }),
    )
    vi.stubGlobal('fetch', fetch)
    const err = await api.ln.pay('t0ken', 'lnbcrt1').catch((e) => e)
    expect(err).toBeInstanceOf(ApiError)
    expect(err.status).toBe(400)
    expect(err.message).toBe('Insufficient balance')
    const [url, init] = fetch.mock.calls[0]
    expect(url).toBe('/api/ln/pay')
    expect(init.method).toBe('POST')
    expect((init.headers as Record<string, string>).authorization).toBe('Bearer t0ken')
    expect(JSON.parse(init.body as string)).toEqual({ bolt11: 'lnbcrt1' })
  })

  it('falls back to the raw body for non-JSON errors', async () => {
    vi.stubGlobal('fetch', async () => new Response('Bad Gateway', { status: 502 }))
    await expect(api.info()).rejects.toThrow('Bad Gateway')
  })

  it('encodes path segments', async () => {
    const fetch = vi.fn(async (_url: string) => new Response('{"type":"block","id":"1"}'))
    vi.stubGlobal('fetch', fetch)
    await api.search('a/b c')
    expect(fetch.mock.calls[0][0]).toBe('/api/search/a%2Fb%20c')
  })
})
