import { createEffect, createMemo, createSignal, createUniqueId, For, on, onCleanup, onMount, Show, type JSX } from "solid-js"
import { Icon, type IconName } from "../../../ui/icon"

export type PhoneTone = "accent" | "info" | "success" | "warning" | "danger" | "tool" | "note" | "muted"

const glyphs: Partial<Record<IconName | "home" | "run" | "grid", string>> = {
  home: "M3 10 12 3 21 10V20H15V14H9V20H3Z",
  chat: "M21 11.5A9 8.5 0 0 1 8 19L3 21L4 16A9 8.5 0 1 1 21 11.5ZM8 10H16M8 14H13",
  run: "M2 13H7L10 4L14 20L17 10L19 13H22",
  menu: "M4 5H9V10H4ZM15 5H20V10H15ZM4 15H9V20H4ZM15 15H20V20H15Z",
  grid: "M3 4H10V20H3ZM14 4H21V11H14ZM14 15H21V20H14Z",
  plus: "M12 4V20M4 12H20",
  "chevron-left": "M15 5L8 12L15 19",
  "chevron-right": "M9 5L16 12L9 19",
  "chevron-down": "M6 9L12 15L18 9",
  "git-branch": "M6 3V15A3 3 0 1 1 5.99 15M18 9A3 3 0 1 1 18.01 9C18 16 7 12 6 17",
  more: "M5 12H5.15M12 12H12.15M19 12H19.15",
  "arrow-up-right": "M6 18L18 6M7 6H18V17",
  send: "M12 20V4M5 11L12 4L19 11",
  search: "M17 10A7 7 0 1 1 3 10A7 7 0 1 1 17 10M15 15L21 21",
  "audio-lines": "M3 11V14M7 6V18M12 3V21M17 7V17M21 10V14",
  code: "M7 7L2 12L7 17M17 7L22 12L17 17M14 4L10 20",
  file: "M6 3H14L19 8V21H6ZM13 3V9H19M9 13H15M9 17H13",
  folder: "M3 6H9L11 8H21V19H3ZM3 10H21",
  check: "M4 12L10 18L20 6",
  history: "M21 12A9 9 0 1 1 3 12A9 9 0 1 1 21 12ZM12 7V12L16 14",
  team: "M7 11A4 4 0 1 1 7.1 11M1 20V18A6 5 0 0 1 13 18V20M15 4A4 4 0 0 1 15 11M16 14Q22 14 22 20",
  shield: "M12 2L3 6V11Q4 19 12 22Q20 19 21 11V6ZM8 12L11 15L16 9",
  sparkles: "M12 2Q13 11 22 12Q13 13 12 22Q11 13 2 12Q11 11 12 2Z",
}

export function PhoneIcon(props: { readonly name: IconName | "home" | "run" | "grid"; readonly size?: number }) {
  const size = () => props.size ?? 20
  const fallback = () => {
    const name = props.name
    return name === "home" || name === "run" || name === "grid" ? undefined : <Icon name={name} size={size()} />
  }
  return <Show when={glyphs[props.name]} fallback={fallback()}>{path =>
    <svg aria-hidden="true" width={size()} height={size()} viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width={props.name === "more" ? 3.8 : 1.85} stroke-linecap="round" stroke-linejoin="round"><path d={path()} /></svg>
  }</Show>
}

export function PhoneMark() {
  return <span class="phone-mark" aria-hidden="true"><img alt="" src="/brand/ycoding-mark.svg" /></span>
}

let inkObserver: ResizeObserver | undefined

function edgeLine(text: Text, height: number, end: boolean) {
  const range = document.createRange()
  range.selectNodeContents(text)
  let low = 0
  let high = text.length
  while (low < high) {
    const count = Math.ceil((low + high) / 2)
    if (end) range.setStart(text, text.length - count)
    else range.setEnd(text, count)
    if (range.getBoundingClientRect().height > height) high = count - 1
    else low = count
  }
  return text.substringData(end ? text.length - low : 0, low).trim()
}

function alignLabels(entries: ResizeObserverEntry[]) {
  const context = document.createElement("canvas").getContext("2d")
  if (!context) return
  const range = document.createRange()
  const measure = (label: HTMLElement) => {
    const style = getComputedStyle(label)
    context.font = `${style.fontStyle} ${style.fontWeight} ${style.fontSize} ${style.fontFamily}`
    range.selectNodeContents(label)
    const text = range.getBoundingClientRect()
    const box = label.getBoundingClientRect()
    const limit = 1.5 * parseFloat(style.lineHeight)
    const wrapped = text.height > limit
    const run = wrapped && label.firstChild === label.lastChild && label.firstChild instanceof Text ? label.firstChild : undefined
    const first = context.measureText(run ? edgeLine(run, limit, false) : label.textContent?.trim() ?? "")
    const last = run ? context.measureText(edgeLine(run, limit, true)) : first
    const top = text.top - box.top + first.fontBoundingBoxAscent - first.actualBoundingBoxAscent
    const bottom = box.bottom - text.bottom + last.fontBoundingBoxDescent - last.actualBoundingBoxDescent
    return { label, top, bottom, height: box.height, wrapped }
  }
  const offsets = entries.flatMap(({ target }) => {
    if (!(target instanceof HTMLElement) || !target.isConnected || !target.clientHeight) return []
    const lines = target.classList.contains("phone-row__text") ? Array.from(target.children).filter(node => node instanceof HTMLElement).map(measure) : [measure(target)]
    const first = lines[0]
    const last = lines.at(-1)
    if (!first || !last) return []
    const wrapped = lines.some(line => line.wrapped)
    const balance = (last.height - first.height) / 4
    return lines.map(line => ({ label: line.label, offset: wrapped ? (last.bottom - first.top) / 2 : balance + (line.bottom - line.top) / 2 }))
  })
  for (const item of offsets) {
    if (Number.isFinite(item.offset)) item.label.style.setProperty("--phone-ink-offset", `${item.offset}px`)
  }
}

function watchInk(node: HTMLElement, text: () => unknown) {
  createEffect(on(text, () => {
    const observer = inkObserver ??= new ResizeObserver(alignLabels)
    observer.observe(node)
    onCleanup(() => observer.unobserve(node))
  }))
}

export function PhoneInk(props: { readonly text: string }) {
  return <span class="phone-ink" ref={node => watchInk(node, () => props.text)}>{props.text}</span>
}

export function PhoneRow(props: {
  readonly title: string
  readonly type?: "button" | "submit"
  readonly detail?: string
  readonly badge?: { readonly origin?: string; readonly label: string }
  readonly value?: string
  readonly icon?: IconName | "run"
  readonly tone?: PhoneTone
  readonly valueTone?: PhoneTone
  readonly popup?: boolean
  readonly label?: string
  readonly description?: string
  readonly tooltip?: string
  readonly busy?: boolean
  readonly progress?: JSX.Element
  readonly preview?: string
  readonly radio?: { readonly checked: boolean; readonly key: (event: KeyboardEvent) => void }
  readonly pressed?: boolean
  readonly disabled?: boolean
  readonly onClick?: (event: MouseEvent) => void
}) {
  const interactive = () => props.type === "submit" || !!props.onClick
  const body = () => <>
    <Show when={props.icon}>{icon => <span class="phone-row__icon" data-tone={props.tone ?? "muted"}><PhoneIcon name={icon()} /></span>}</Show>
    <span class="phone-row__text" ref={node => watchInk(node, () => [props.title, props.detail, props.badge?.label])}>
      <strong>{props.title}</strong>
      <Show when={props.detail}><small><Show when={props.badge}>{badge => <><span data-origin={badge().origin}>{badge().label}</span> · </>}</Show>{props.detail}</small></Show>
    </span>
    <Show when={props.value}><span class="phone-row__value" ref={node => watchInk(node, () => props.value)} data-tone={props.valueTone}>{props.value}</span></Show>
    <Show when={props.preview}>{src => <img class="phone-row__preview" src={src()} alt="" draggable={false}/>}</Show>
    <Show when={interactive()}><span class="phone-row__next"><PhoneIcon name="chevron-right" size={16} /></span></Show>
  </>
  return <Show when={interactive()} fallback={<div class="phone-row" data-detail={!!props.detail}>{body()}</div>}>
    <button type={props.type ?? "button"} class="phone-row" role={props.radio ? "radio" : undefined} aria-checked={props.radio?.checked}
      tabindex={props.radio && (props.radio.checked ? 0 : -1)} onKeyDown={event => props.radio?.key(event)}
      aria-pressed={props.pressed} aria-label={props.label ?? props.title} aria-haspopup={props.popup ? "dialog" : undefined}
      aria-description={props.description ?? ([props.badge?.label, props.detail, props.value].filter(Boolean).join(" · ") || undefined)}
      aria-busy={props.busy} data-tooltip={props.tooltip} data-detail={!!props.detail} disabled={props.disabled} onClick={event => props.onClick?.(event)}>
      {props.progress ?? body()}
    </button>
  </Show>
}

export function PhoneButton(props: {
  readonly children: JSX.Element
  readonly tone?: "accent" | "danger" | "secondary"
  readonly disabled?: boolean
  readonly busy?: boolean
  readonly type?: "button" | "submit"
  readonly onClick?: (event: MouseEvent) => void
  readonly label?: string
  readonly autofocus?: boolean
  readonly popup?: boolean
}) {
  return <button type={props.type ?? "button"} class="phone-button" data-tone={props.tone ?? "accent"} aria-label={props.label} aria-haspopup={props.popup ? "dialog" : undefined} data-cancel={props.autofocus || undefined} aria-busy={props.busy} disabled={props.disabled || props.busy} onClick={event => props.onClick?.(event)}>{props.children}</button>
}

export function PhoneSection(props: { readonly title: string; readonly action?: string; readonly onClick?: () => void }) {
  return <div class="phone-section"><h2>{props.title}</h2><Show when={props.action && props.onClick}><button type="button" onClick={() => props.onClick?.()}>{props.action}</button></Show></div>
}

export function PhoneNotice(props: { readonly children: JSX.Element; readonly error?: boolean }) {
  return <p class="phone-notice" role={props.error ? "alert" : "status"}>{props.children}</p>
}

export function PhoneRing(props: { readonly value: number; readonly radius?: number; readonly label?: string }) {
  const radius = () => props.radius ?? 24
  const size = () => 2 * radius() + 4
  const mid = () => radius() + 2
  const percent = () => Math.round(props.value * 100)
  return <Show when={Number.isFinite(props.value) && props.value >= 0 && props.value <= 1}>
    <svg class="phone-ring" width={size()} height={size()} viewBox={`0 0 ${size()} ${size()}`} role="img" aria-label={props.label ?? `${percent()}%`}>
      <circle cx={mid()} cy={mid()} r={radius()} fill="none" stroke="var(--yc-line-divider)" stroke-width="4" />
      <circle cx={mid()} cy={mid()} r={radius()} fill="none" stroke="var(--yc-info-ink)" stroke-linecap="round" stroke-width="4" transform={`rotate(-90 ${mid()} ${mid()})`} pathLength="1" stroke-dasharray={`${props.value} 1`} visibility={props.value ? "visible" : "hidden"} />
      <text text-anchor="middle" dominant-baseline="central" fill="currentColor" x={mid()} y={mid()}>{percent()}%</text>
    </svg>
  </Show>
}

const skyline = [
  [0.46, 0.42, 0.49, 0.32, 0.45, 0.51, 0.44, 0.57, 0.51, 0.59, 0.5, 0.43, 0.48, 0.38, 0.32],
  [0.49, 0.53, 0.51, 0.58, 0.46, 0.55, 0.63, 0.58, 0.59, 0.68, 0.66, 0.58, 0.52, 0.59, 0.49],
  [0.46, 0.52, 0.59, 0.63, 0.67, 0.58, 0.65, 0.73, 0.76, 0.71, 0.76, 0.67, 0.61, 0.63, 0.58],
  [0.59, 0.49, 0.61, 0.68, 0.68, 0.79, 0.75, 0.77, 0.83, 0.88, 0.8, 0.77, 0.68, 0.71, 0.68],
  [0.61, 0.65, 0.70, 0.71, 0.79, 0.82, 0.92, 0.92, 0.94, 0.95, 0.92, 0.86, 0.79, 0.73, 0.64],
]
const ridgeColors = ["#856497", "#584d89", "#373768", "#242540", "#141629"]
const grain = (n: number) => Math.abs(Math.sin(n * 248.53) * 13455.2) % 1

function silhouette(heights: readonly number[], index: number, width: number, height: number) {
  const altitude = (x: number) => {
    const t = (x / width) * (heights.length - 1)
    const left = Math.min(Math.floor(t), heights.length - 2)
    return height * (heights[left]! + (heights[left + 1]! - heights[left]!) * (t - left))
  }
  const ridge = Array.from({ length: width + 1 }, (_, x) => `${x},${(altitude(x) + (grain(x + 17 * index) - 0.5) * 2.1 + Math.sin(x * 0.17 + index) * 1.5).toFixed(2)}`)
  const trees = index < 3 ? [] : Array.from({ length: Math.ceil((width - 1) / 3) }, (_, n) => {
    const x = 1 + n * 3
    const y = altitude(x)
    return `M${x - 3},${y + 4}l3,-${6 + grain(x * 46 + index) * (index === 4 ? 23 : 11)}L${x + 3},${y + 4}Z`
  })
  return `M0,${height}L${ridge.join(" ")}L${width},${height}Z${trees.join("")}`
}

export function PhoneVista(props: { readonly children?: JSX.Element }) {
  const id = createUniqueId()
  let panel: HTMLSpanElement | undefined
  const [size, resize] = createSignal({ width: 350, height: 157 })
  onMount(() => {
    if (!panel) return
    const measure = new ResizeObserver(records => {
      const area = records[0]?.contentRect
      if (!area || !area.width || !area.height) return
      resize({ width: Math.round(area.width), height: Math.round(area.height) })
    })
    measure.observe(panel)
    onCleanup(() => measure.disconnect())
  })
  const ridges = createMemo(() => skyline.map((values, layer) => silhouette(values, layer, size().width, size().height)))
  const ridgeline = () => size().height * 0.45
  const sun = () => size().height * 0.215
  return <span class="phone-vista" ref={panel}>
    <svg aria-hidden="true" width="100%" height="100%" viewBox={`0 0 ${size().width} ${size().height}`} preserveAspectRatio="none">
      <defs>
        <linearGradient id={`${id}-sky`} x2="0" y2="1"><stop stop-color="#171934" /><stop offset=".25" stop-color="#4a447f" /><stop offset=".5" stop-color="#a17399" /><stop offset=".75" stop-color="#ffb18b" /><stop offset="1" stop-color="#554675" /></linearGradient>
        <linearGradient id={`${id}-sun`} x2="0" y2="1"><stop stop-color="#fff6d9" /><stop offset=".5" stop-color="#ffd89f" /><stop offset="1" stop-color="#ffb4a1" /></linearGradient>
        <radialGradient id={`${id}-glow`}><stop offset=".25" stop-color="#ffba84" stop-opacity=".6" /><stop offset="1" stop-color="#fea681" stop-opacity="0" /></radialGradient>
        <linearGradient id={`${id}-shade`} x2={size().width * 0.76} y2={size().height * 0.22} gradientUnits="userSpaceOnUse"><stop stop-color="#0d0e13" stop-opacity=".7" /><stop offset=".5" stop-color="#0e1128" stop-opacity=".345" /><stop offset="1" stop-color="#1c1935" stop-opacity="0" /></linearGradient>
      </defs>
      <rect width="100%" height="100%" fill={`url(#${id}-sky)`} />
      <For each={Array.from({ length: 102 }, (_, i) => i)}>{i => <g transform={`translate(${grain(i * 3) * size().width} ${grain(i * 3 + 1) * size().height * 0.6})`}>
        <circle r={i % 14 ? 0.58 : 1.15} fill="#fff5e6" fill-opacity=".5" />
        <Show when={i % 21 === 0}><path d="M-3 0H3M0 -3V3" stroke="#fff5e6" stroke-opacity=".63" /></Show>
      </g>}</For>
      <circle cx="74%" cy={ridgeline()} r={sun() * 2.8} fill={`url(#${id}-glow)`} />
      <circle cx="74%" cy={ridgeline()} r={sun()} fill={`url(#${id}-sun)`} />
      <For each={Array.from({ length: 25 }, (_, i) => i)}>{i => <path d={`M${grain(i * 4) * size().width} ${size().height * (0.32 + grain(i * 2 + 1) * 0.27)}h${grain(i + 55) * size().width * 0.31}`} stroke="#ffe2be" stroke-opacity=".4" stroke-width="1.5" />}</For>
      <For each={ridges()}>{(path, layer) => <path d={path} fill={ridgeColors[layer()]} />}</For>
      <rect width="100%" height="100%" fill={`url(#${id}-shade)`} />
    </svg>
    {props.children}
  </span>
}
