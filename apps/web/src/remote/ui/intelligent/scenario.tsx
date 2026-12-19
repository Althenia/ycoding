import { For, Match, Show, Switch, createMemo, createSignal, onCleanup, onMount } from "solid-js"
import { Icon } from "../../../ui/icon"
import { AtelierEval, type AtelierSpec } from "@ycoding-ai/remote/atelier"
import type { DialView } from "./dial"
import { change, following, numberOf, shown, type Evaluation, type Spec, type State, type Value } from "./engine"

type Input = AtelierSpec.Input
type Body<T extends AtelierSpec.ViewBody["type"]> = Extract<AtelierSpec.ViewBody, { type: T }>

export type Live = {
  readonly spec: Spec
  readonly state: () => State
  readonly evaluation: () => Evaluation
  readonly baseline: () => State | undefined
  readonly set: (id: string, value: Value, discrete?: boolean) => void
  readonly begin: () => void
  readonly commit: () => void
}

const nodeOf = (spec: Spec, id: string) => spec.nodes.find(node => node.id === id)

export function Controls(props: { readonly live: Live; readonly scope: string }) {
  const failures = createMemo(() => AtelierEval.checks(props.live.spec, props.live.state(), props.live.evaluation()).filter(check => !check.passed))
  const primary = () => props.live.spec.inputs.find(input => input.control.type === "slider")?.id
  return <div class="scenario__inputs" role="group" aria-label="Inputs">
    <For each={props.live.spec.inputs}>{input =>
      <InputRow input={input} primary={input.id === primary()} live={props.live} scope={props.scope} error={failures().find(entry => entry.input === input.id)?.message} />}
    </For>
  </div>
}

function InputRow(props: { readonly primary: boolean; readonly input: Input; readonly live: Live; readonly scope: string; readonly error?: string }) {
  const id = `${props.scope}-${props.input.id}`
  const input = props.input
  const control = input.control
  const value = () => props.live.state()[input.id]
  const live = props.live
  if (control.type === "toggle") return <label class="scenario__input scenario__input--toggle" data-input={input.id} data-primary-input={props.primary || undefined}><span>{input.label}</span>
    <input type="checkbox" role="switch" checked={value() === true} onChange={event => live.set(input.id, event.currentTarget.checked, true)} /></label>
  if (control.type === "segmented") return <div class="scenario__input" data-input={input.id} data-primary-input={props.primary || undefined}><span id={`${id}-label`}>{input.label}</span>
    <div class="scenario__segment" role="radiogroup" aria-labelledby={`${id}-label`}>
      <For each={control.options}>{option => <button type="button" role="radio" aria-checked={value() === option.value} data-value={option.value}
        onClick={() => live.set(input.id, option.value, true)}>{option.label}</button>}</For>
    </div></div>
  if (control.type === "scenario") {
    const position = () => {
      const current = value()
      return typeof current === "number" ? current : control.default
    }
    const label = () => following(live.spec, live.state(), input.id) ? shown(live.spec, live.state(), live.evaluation(), input.id) : "Manual settings · move to follow the presets"
    const names = () => control.scenarios.map(entry => live.spec.scenarios.find(scenario => scenario.id === entry)?.label ?? entry)
    return <div class="scenario__input scenario__input--scenario" data-input={input.id} data-primary-input={props.primary || undefined}>
      <span id={`${id}-label`}>{input.label}</span>
      <div class="scenario__presets" role="group" aria-labelledby={`${id}-label`}>
        <For each={names()}>{(name, index) => <button type="button" aria-pressed={position() === index() && following(live.spec, live.state(), input.id)} onClick={() => live.set(input.id, index(), true)}>{name}</button>}</For>
      </div>
      <input id={id} type="range" min="0" max={control.scenarios.length - 1} step="0.01" value={position()} aria-labelledby={`${id}-label`}
        aria-valuetext={label()} onPointerDown={live.begin} onKeyDown={live.begin} onChange={live.commit} onInput={event => live.set(input.id, event.currentTarget.valueAsNumber)} />
      <span class="scenario__label" data-scenario-label>{label()}</span>
    </div>
  }
  if (control.type !== "slider") return null
  const number = () => {
    const current = value()
    return typeof current === "number" ? current : control.default
  }
  const set = (raw: number) => Number.isFinite(raw) && live.set(input.id, raw)
  return <div class="scenario__input" data-input={input.id} data-primary-input={props.primary || undefined}>
    <label for={id}>{input.label}</label>
    <input id={id} type="range" min={control.min} max={control.max} step={control.step} value={number()}
      aria-valuetext={shown(live.spec, live.state(), live.evaluation(), input.id)} onPointerDown={live.begin} onKeyDown={live.begin} onChange={live.commit}
      onInput={event => set(event.currentTarget.valueAsNumber)} />
    <input type="number" class="input" min={control.min} max={control.max} step={control.step} value={number().toFixed(AtelierEval.stepDecimals(control.step))}
      aria-label={`${input.label}${control.unit ? ` in ${control.unit}` : ""}`} aria-invalid={!!props.error}
      onFocus={live.begin} onKeyDown={event => event.key === "Enter" && event.currentTarget.blur()} onChange={event => { set(event.currentTarget.valueAsNumber); live.commit(); event.currentTarget.value = number().toFixed(AtelierEval.stepDecimals(control.step)) }} />
    <span class="scenario__unit">{control.unit ?? ""}</span>
    <Show when={props.error}>{error => <span class="scenario__error" role="alert">{error()}</span>}</Show>
  </div>
}

function Blur(props: { readonly id: string; readonly live: Live }) {
  const result = () => AtelierEval.blur(props.live.spec, props.live.evaluation(), props.id)
  return <Show when={result()}>{blur => <figure class="scenario__blur" data-view={props.id}>
    <div class="scenario__blur-sample" role="img" aria-label={blur().alt} style={{ "--blur": (blur().level ?? 0).toFixed(3) }} data-unavailable={blur().level === undefined || undefined}>
      <span class="scenario__blur-field" aria-hidden="true" />
      <span class="scenario__blur-subject" aria-hidden="true" />
    </div>
    <figcaption class="scenario__label">{blur().alt}</figcaption>
  </figure>}</Show>
}

export function Readout(props: { readonly part?: "first" | "rest"; readonly dial?: DialView; readonly view: AtelierSpec.View; readonly live: Live; readonly scope: string; readonly select: (part: string | undefined) => void; readonly selected?: string }) {
  const view = props.view
  const body = view.body
  return <Switch>
    <Match when={body.type === "values" && body}>{values => {
      const items = () => props.part === "first" ? values().items.slice(0, 1) : props.part === "rest" ? values().items.slice(1) : values().items
      return <Show when={props.part === "first" && props.dial} fallback={<Values items={items()} part={props.part} live={props.live} />}>{dial =>
        <div class="scenario__lead">
          <svg class="scenario__dial" role="img" aria-label={dial().label} data-dial={dial().part} width="63" height="63" viewBox={dial().viewBox}>
            <For each={dial().shapes}>{shape => shape.width === undefined
              ? <path d={shape.d} fill={shape.color} fill-opacity="0.9" stroke="var(--yc-ink-secondary)" stroke-opacity="0.55" stroke-width="1" vector-effect="non-scaling-stroke" stroke-linejoin="round" />
              : <path d={shape.d} fill="none" stroke={shape.color} stroke-width={shape.width} stroke-linejoin="round" />}</For>
          </svg>
          <Values items={items()} part={props.part} live={props.live} />
        </div>}</Show>
    }}</Match>
    <Match when={body.type === "chart" && body}>{chart => <Chart id={view.id} title={view.title} body={chart()} live={props.live} />}</Match>
    <Match when={body.type === "text" && body}>{text => <p class="scenario__sentence" aria-live="polite" data-view={view.id}>{AtelierEval.text(props.live.spec, text().template, props.live.state(), props.live.evaluation())}</p>}</Match>
    <Match when={body.type === "blur"}><Blur id={view.id} live={props.live} /></Match>
    <Match when={body.type === "table" && body}>{table => <div class="scenario__table" data-view={view.id}>
      <table><Show when={view.title}><caption>{view.title}</caption></Show>
        <thead><tr><For each={table().columns}>{column => <th scope="col">{column}</th>}</For></tr></thead>
        <tbody><For each={table().rows}>{row => <tr><For each={row}>{(cell, index) => index() === 0 ? <th scope="row">{cell}</th> : <td>{cell || "—"}</td>}</For></tr>}</For></tbody>
      </table></div>}</Match>
    <Match when={body.type === "diagram" && body}>{diagram => <Diagram id={view.id} title={view.title} body={diagram()} select={props.select} selected={props.selected} />}</Match>
    <Match when={body.type === "steps" && body}>{steps => <Steps id={view.id} title={view.title} body={steps()} select={props.select} />}</Match>
  </Switch>
}

function Values(props: { readonly items: readonly string[]; readonly part?: "first" | "rest"; readonly live: Live }) {
  const label = (id: string) => nodeOf(props.live.spec, id)?.label ?? props.live.spec.inputs.find(input => input.id === id)?.label ?? id
  return <dl class="scenario__outputs" data-part={props.part}>
    <For each={props.items}>{(id, index) => {
      const current = () => numberOf(props.live.evaluation(), props.live.state(), id)
      const base = createMemo(() => {
        const baseline = props.live.baseline()
        if (!baseline) return undefined
        return numberOf(AtelierEval.evaluate(props.live.spec, baseline), baseline, id)
      })
      const delta = () => current() === undefined || base() === undefined ? undefined : { direction: Math.sign(current()! - base()!), text: change(props.live.spec, id, current()!, base()!) }
      return <div data-primary={(props.part === "first") || undefined}>
        <dt>{label(id)}</dt>
        <dd data-output={id} aria-live={props.part === "first" ? "polite" : undefined}>{shown(props.live.spec, props.live.state(), props.live.evaluation(), id)}</dd>
        <Show when={delta()}>{entry => <dd class="scenario__delta" data-direction={entry().direction > 0 ? "up" : entry().direction < 0 ? "down" : "same"}>
          {entry().text ? `${entry().text} vs baseline` : "Matches baseline"}
        </dd>}</Show>
      </div>
    }}</For>
  </dl>
}

function Chart(props: { readonly id: string; readonly title?: string; readonly body: Body<"chart">; readonly live: Live }) {
  const [hidden, setHidden] = createSignal<readonly string[]>([])
  const [width, setWidth] = createSignal(400)
  const axis = () => {
    const control = props.live.spec.inputs.find(input => input.id === props.body.x)?.control
    return control?.type === "slider" ? { ...control, label: props.live.spec.inputs.find(input => input.id === props.body.x)!.label, id: props.body.x } : undefined
  }
  const live = createMemo(() => AtelierEval.chart(props.live.spec, props.id, props.live.state()))
  const base = createMemo(() => props.live.baseline() ? AtelierEval.chart(props.live.spec, props.id, props.live.baseline()!) : undefined)
  const series = () => props.body.series.map((entry, index) => ({ ...entry, index, label: entry.label ?? nodeOf(props.live.spec, entry.node)?.label ?? entry.node, unit: nodeOf(props.live.spec, entry.node)?.unit ?? "" }))
  const visible = () => series().filter(entry => !hidden().includes(entry.node))
  const range = createMemo(() => {
    const values = visible().flatMap(entry => [...live()?.series[entry.index] ?? [], ...base()?.series[entry.index] ?? []]).filter((value): value is number => value !== undefined && Number.isFinite(value))
    const low = Math.min(0, ...values)
    const peak = Math.max(low + 1, ...values)
    const unit = 10 ** Math.floor(Math.log10(peak - low))
    return { low, high: Math.ceil(peak / unit * 2) * unit / 2 }
  })
  const H = 180, L = 48, B = 156, T = 12, Rm = 12
  const at = () => numberOf(props.live.evaluation(), props.live.state(), props.body.x) ?? axis()?.default ?? 0
  const x = (value: number) => L + (value - (axis()?.min ?? 0)) / ((axis()?.max ?? 1) - (axis()?.min ?? 0) || 1) * (width() - L - Rm)
  const y = (value: number) => B - (value - range().low) / (range().high - range().low) * (B - T)
  const path = (points: readonly (number | undefined)[] | undefined) => (points ?? []).map((value, index) => {
    if (value === undefined || !Number.isFinite(value)) return ""
    const previous = points![index - 1]
    return `${previous === undefined || !Number.isFinite(previous) ? "M" : "L"}${x(live()!.x[index]!).toFixed(1)},${y(value).toFixed(1)}`
  }).join(" ")
  let svg!: SVGSVGElement
  onMount(() => {
    const observer = new ResizeObserver(() => setWidth(Math.max(220, svg.getBoundingClientRect().width)))
    observer.observe(svg)
    onCleanup(() => observer.disconnect())
  })
  const scrub = (event: PointerEvent) => {
    const input = axis()
    if (!input) return
    const box = svg.getBoundingClientRect()
    const ratio = ((event.clientX - box.left) / box.width * width() - L) / (width() - L - Rm)
    props.live.set(input.id, input.min + Math.min(1, Math.max(0, ratio)) * (input.max - input.min))
  }
  const key = (event: KeyboardEvent) => {
    const input = axis()
    if (!input) return
    const moves: Record<string, number> = { ArrowLeft: at() - input.step, ArrowDown: at() - input.step, ArrowRight: at() + input.step, ArrowUp: at() + input.step, Home: input.min, End: input.max, PageDown: at() - input.step * 10, PageUp: at() + input.step * 10 }
    if (moves[event.key] === undefined) return
    event.preventDefault()
    props.live.begin()
    props.live.set(input.id, moves[event.key]!)
    props.live.commit()
  }
  const reading = () => visible().map(entry => `${entry.label} ${shown(props.live.spec, props.live.state(), props.live.evaluation(), entry.node)}`).join(", ")
  const rows = createMemo(() => (live()?.x ?? []).map((value, index) => ({ value, index })).filter((_, index, all) => index % Math.max(1, Math.round(all.length / 12)) === 0 || index === all.length - 1))
  return <figure class="scenario__chart" data-view={props.id}>
    <Show when={props.title}><figcaption class="scenario__label">{props.title}</figcaption></Show>
    <svg ref={svg} viewBox={`0 0 ${width()} ${H}`} data-cursor="resize-x" role="slider" tabindex="0" aria-label={`${axis()?.label ?? props.body.x} scrubber`} aria-valuemin={axis()?.min} aria-valuemax={axis()?.max}
      aria-valuenow={at()} aria-valuetext={`${shown(props.live.spec, props.live.state(), props.live.evaluation(), props.body.x)}: ${reading()}`}
      onPointerDown={event => { svg.setPointerCapture(event.pointerId); props.live.begin(); scrub(event) }} onPointerMove={event => event.buttons && scrub(event)} onPointerUp={props.live.commit} onKeyDown={key}>
      <line class="axis" x1={L} x2={width() - Rm} y1={B} y2={B} /><line class="axis" x1={L} x2={L} y1={T} y2={B} />
      <text class="axis-text" x={L - 6} y={T + 4} text-anchor="end">{AtelierEval.format(range().high, 0)}</text>
      <text class="axis-text" x={L - 6} y={B} text-anchor="end">{AtelierEval.format(range().low, 0)}</text>
      <text class="axis-text" x={L} y={H - 4}>{AtelierEval.format(axis()?.min ?? 0, 0)} {axis()?.unit ?? ""}</text>
      <text class="axis-text" x={width() - Rm} y={H - 4} text-anchor="end">{AtelierEval.format(axis()?.max ?? 0, 0)} {axis()?.unit ?? ""}</text>
      <For each={visible()}>{entry => <>
        <Show when={base()}>{curve => <path class="series" data-baseline data-index={entry.index} d={path(curve().series[entry.index])} />}</Show>
        <path class="series" data-index={entry.index} data-series={entry.node} d={path(live()?.series[entry.index])} />
      </>}</For>
      <line class="cursor" x1={x(at())} x2={x(at())} y1={T} y2={B} />
      <For each={visible()}>{entry => {
        const value = () => numberOf(props.live.evaluation(), props.live.state(), entry.node)
        return <Show when={value() !== undefined}><circle class="marker" data-index={entry.index} cx={x(at())} cy={y(value()!)} r="4" /></Show>
      }}</For>
    </svg>
    <div class="scenario__legend">
      <For each={series()}>{entry => <button type="button" data-index={entry.index} aria-pressed={!hidden().includes(entry.node)} onClick={() => setHidden(hidden().includes(entry.node) ? hidden().filter(id => id !== entry.node) : [...hidden(), entry.node])}><i />{entry.label}</button>}</For>
      <Show when={base()}><span class="scenario__note">Dashed line · baseline</span></Show>
      <span class="scenario__note">Vertical scale {AtelierEval.format(range().low, 0)}–{AtelierEval.format(range().high, 0)} {series()[0]?.unit}</span>
    </div>
    <details class="scenario__table">
      <summary>Table</summary>
      <table>
        <thead><tr><th scope="col">{axis()?.label}{axis()?.unit ? ` (${axis()!.unit})` : ""}</th><For each={series()}>{entry => <th scope="col">{entry.label}{entry.unit ? ` (${entry.unit})` : ""}</th>}</For></tr></thead>
        <tbody><For each={rows()}>{row => <tr data-current={Math.abs(row.value - at()) < (axis()?.step ?? 1) / 2 || undefined}><th scope="row">{AtelierEval.format(row.value, AtelierEval.stepDecimals(axis()?.step ?? 1))}</th>
          <For each={series()}>{entry => <td>{live()?.series[entry.index]?.[row.index] === undefined ? "—" : AtelierEval.format(live()!.series[entry.index]![row.index]!, nodeOf(props.live.spec, entry.node)?.round ?? 2)}</td>}</For></tr>}</For></tbody>
      </table>
    </details>
  </figure>
}

function Diagram(props: { readonly id: string; readonly title?: string; readonly body: Body<"diagram">; readonly select: (part: string | undefined) => void; readonly selected?: string }) {
  const [active, setActive] = createSignal<string>()
  const W = 120, G = 56
  const at = (index: number) => 8 + index * (W + G)
  const index = (id: string) => props.body.nodes.findIndex(node => node.id === id)
  return <figure class="scenario__diagram" data-view={props.id}>
    <Show when={props.title}><figcaption class="scenario__label">{props.title}</figcaption></Show>
    <svg viewBox={`0 0 ${at(props.body.nodes.length) - G + 8} 76`} role="group" aria-label={props.title ?? "Diagram"}>
      <defs><marker id={`${props.id}-arrow`} viewBox="0 0 8 8" refX="7" refY="4" markerWidth="8" markerHeight="8" orient="auto"><path d="M0,0 L8,4 L0,8 z" class="edge-head" /></marker></defs>
      <For each={props.body.edges}>{edge => <g class="edge">
        <line x1={at(index(edge.from)) + W} x2={at(index(edge.to)) - 2} y1="38" y2="38" marker-end={`url(#${props.id}-arrow)`} />
        <Show when={edge.label}><text x={(at(index(edge.from)) + W + at(index(edge.to))) / 2} y="30" text-anchor="middle">{edge.label}</text></Show>
      </g>}</For>
      <For each={props.body.nodes}>{(node, position) => <g class="node" role="button" tabindex="0" data-node={node.id} aria-pressed={active() === node.id || (!!node.part && props.selected === node.part)}
        onClick={() => { setActive(node.id); props.select(node.part) }} onKeyDown={event => (event.key === "Enter" || event.key === " ") && (event.preventDefault(), setActive(node.id), props.select(node.part))}>
        <rect x={at(position())} y="18" width={W} height="40" rx="6" /><text x={at(position()) + W / 2} y="42" text-anchor="middle">{node.label}</text>
      </g>}</For>
    </svg>
  </figure>
}

function Steps(props: { readonly id: string; readonly title?: string; readonly body: Body<"steps">; readonly select: (part: string | undefined) => void }) {
  const [current, setCurrent] = createSignal(0)
  const go = (next: number) => {
    const bounded = Math.min(props.body.steps.length - 1, Math.max(0, next))
    setCurrent(bounded)
    props.select(props.body.steps[bounded]?.parts[0])
  }
  const step = () => props.body.steps[current()]!
  return <section class="scenario__steps" data-view={props.id} aria-label={props.title ?? "Steps"}>
    <ol>
      <For each={props.body.steps}>{(entry, index) => <li><button type="button" aria-current={index() === current() ? "step" : undefined} onClick={() => go(index())}><span>{index() + 1}</span>{entry.title}</button></li>}</For>
    </ol>
    <p aria-live="polite"><strong>{step().title}.</strong> {step().text}</p>
    <div class="scenario__actions">
      <button type="button" class="button button--ghost button--small" disabled={current() === 0} onClick={() => go(current() - 1)}><Icon name="arrow-left" size={16} />Previous</button>
      <span class="scenario__note">Step {current() + 1} of {props.body.steps.length}</span>
      <button type="button" class="button button--ghost button--small" disabled={current() === props.body.steps.length - 1} onClick={() => go(current() + 1)}>Next<Icon name="arrow-right" size={16} /></button>
    </div>
  </section>
}
