import { A } from '@solidjs/router'
import { createSignal, type JSX, Show } from 'solid-js'
import { renderSVG } from 'uqr'
import { short } from '../lib/api'

export function Qr(props: { value: string; size?: number }) {
  return (
    <div
      class="qr"
      style={{ width: `${props.size ?? 220}px` }}
      innerHTML={renderSVG(props.value, { border: 2, ecc: 'M', blackColor: '#111', whiteColor: '#fff' })}
    />
  )
}

export function Copy(props: { value: string; label?: string; class?: string }) {
  const [done, setDone] = createSignal(false)
  const copy = async () => {
    try {
      await navigator.clipboard.writeText(props.value)
      setDone(true)
      setTimeout(() => setDone(false), 1200)
    } catch {
      /* clipboard blocked */
    }
  }
  return (
    <button type="button" class={`copy ${props.class ?? ''}`} onClick={copy} title="Copy">
      {done() ? 'copied' : (props.label ?? 'copy')}
    </button>
  )
}

export function Hash(props: { value: string; href?: string; n?: number }) {
  return (
    <Show when={props.href} fallback={<span class="mono" title={props.value}>{short(props.value, props.n ?? 8)}</span>}>
      <A class="mono" href={props.href!} title={props.value}>
        {short(props.value, props.n ?? 8)}
      </A>
    </Show>
  )
}

export function Card(props: { title?: JSX.Element; extra?: JSX.Element; children: JSX.Element; class?: string }) {
  return (
    <section class={`card ${props.class ?? ''}`}>
      <Show when={props.title || props.extra}>
        <header class="card-head">
          <h2>{props.title}</h2>
          {props.extra}
        </header>
      </Show>
      {props.children}
    </section>
  )
}

export function Notice(props: { kind?: 'error' | 'ok' | 'info'; children: JSX.Element }) {
  return <div class={`notice ${props.kind ?? 'info'}`}>{props.children}</div>
}

export function Row(props: { label: string; children: JSX.Element }) {
  return (
    <div class="kv">
      <span class="k">{props.label}</span>
      <span class="v">{props.children}</span>
    </div>
  )
}

export function Loading(props: { what?: string }) {
  return <div class="loading">loading{props.what ? ` ${props.what}` : ''}…</div>
}
