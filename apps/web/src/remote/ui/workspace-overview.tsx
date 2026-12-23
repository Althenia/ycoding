import { For, Show, createEffect, createMemo, createSignal, onCleanup, type JSX } from "solid-js"
import { useRemote } from "../context"
import { sessionProjectLabel } from "../view-model"
import { contextualFocusSuggestions, formatLiveElapsed, landingActiveRows, landingEmptyState, landingFocusSummary, type LandingActiveRow } from "./landing-model"
import { Icon } from "../../ui/icon"
import "./landing.css"

const groupOrder = ["Subagent", "Shell", "Session"] as const
const groupTitles = { Subagent: "Subagents", Shell: "Shells", Session: "Sessions" } as const
const groupIcons = { Subagent: "cpu", Shell: "terminal", Session: "chat" } as const
const starterIcons = { Orient: "list", Fix: "code", Review: "shield", Test: "terminal" } as const
const SCENERY_STARS = Array.from({ length: 25 }, (_, i) => ({
  x: (i * 31 + 12) % 285,
  y: 3 + (i * i * 17) % 40,
  opacity: 0.25 + (i % 5) * 0.15,
}))
const SCENERY_TREES = [48, 82, 107, 147, 171, 235, 250, 273, 290].map((x, i) => ({
  x,
  y: x > 212 ? 83 - i * 1.4 : 98,
  scale: 1 + (i % 3) * 0.33,
}))

export function FocusScenery(): JSX.Element {
  return (
    <svg class="focus-scenery__mountains" viewBox="0 0 300 100" preserveAspectRatio="none" aria-hidden="true">
      <defs>
        <radialGradient id="focus-scenery-haze">
          <stop offset="0%" style={{ "stop-color": "var(--scenery-haze)", "stop-opacity": "0.6" }} />
          <stop offset="100%" style={{ "stop-color": "var(--scenery-haze-edge)", "stop-opacity": "0" }} />
        </radialGradient>
      </defs>
      <ellipse fill="url(#focus-scenery-haze)" cx="200" cy="55" rx="99" ry="66" />
      <g shape-rendering="crispEdges">
        <For each={SCENERY_STARS}>{(star) => <rect x={star.x} y={star.y} width="1.6" height="1.6" fill="var(--scenery-star)" opacity={star.opacity} />}</For>
        <path fill="var(--scenery-sun)" d="M192 22h12v2h5v3h3v4h3v5h2v11h-2v4h-34V36h2v-6h3v-4h3v-2h3Z" />
        <path stroke="var(--scenery-stripe)" stroke-width="2" d="M181 39h37m-39 5h40m-38 5h34" />
        <path fill="var(--scenery-sun-base)" d="M186 51h27v4h-27z" />
        <path stroke="var(--scenery-cloud)" stroke-width="2" d="M146 32h16m5 0h6m-71-9h26m-13-3h17m97 12h33m-25-3h12" />
        <path fill="var(--scenery-m1)" d="M0 68h12v-5h10v-4h10v-5h12v-5h10v4h10v4h16v4h12v-6h9v-5h10v-6h12v-6h9v-5h12v6h9v6h9v4h10v5h10v6h17v-6h7v-6h11v-5h9v-5h5v-5h13v5h11v6h8v6h8v5h10v6h13v-6h26v48H0Z" />
        <path fill="var(--scenery-m2)" d="M0 58h10v-5h11v6h9v6h14v6h14v6h25v-5h13v-4h10v-4h10v-5h10v-5h12v4h16v5h9v4h13v6h32v-4h13v-6h13v-6h12v-5h12v-6h13v-4h15v-6h8v-5h17v76H0Z" />
        <path fill="var(--scenery-m3)" d="M0 71h22v4h22v5h25v4h40v-5h21v-5h13v-5h17v-4h17v-4h14v-4h15v5h13v5h16v6h17v6h18v7h36v20H0Z" />
        <path fill="var(--scenery-m4)" d="M0 85h50v6h40v5h60v-3h23v-4h12v-3h21v-4h12v-4h22v-4h12v-4h9v-4h16v-4h9v-5h15v45H0Z" />
        <For each={SCENERY_TREES}>{(tree) => <path transform={`translate(${tree.x} ${tree.y}) scale(${tree.scale})`} fill="var(--scenery-tree)" d="M0 5v-24h2v5h2v5h2v4h2v4h-6v6H0v-6h-6v-4h2v-4h2v-5h2z" />}</For>
      </g>
    </svg>
  )
}

/** Arrow keys move between the buttons of a starter or recent row; Tab and Enter keep their native roles. */
export function moveBetween(event: KeyboardEvent & { readonly currentTarget: HTMLElement }) {
  const step = event.key === "ArrowRight" || event.key === "ArrowDown" ? 1 : event.key === "ArrowLeft" || event.key === "ArrowUp" ? -1 : 0
  if (step === 0) return
  const buttons = [...event.currentTarget.querySelectorAll<HTMLButtonElement>("button:not(:disabled)")]
  const index = buttons.findIndex((button) => button === document.activeElement)
  if (index < 0) return
  event.preventDefault()
  buttons[(index + step + buttons.length) % buttons.length]?.focus()
}

export function WorkspaceOverview(props: {
  readonly view?: "focus" | "board" | "timeline"
  readonly selected?: boolean
  readonly hasWorkspace?: boolean
  readonly repositoryCount?: number
  readonly onOpenSession?: (sessionID: string) => void
  readonly onSuggest?: (text: string) => void
}): JSX.Element {
  const remote = useRemote()
  const state = () => remote.state()
  const helperId = `overview-${crypto.randomUUID()}`
  const connected = () => state().transport.kind === "open" && state().connection.kind === "connected"
  const [now, setNow] = createSignal(Date.now())
  const device = () => state().devices.find((entry) => entry.id === state().activeDeviceID)
  const machineName = () => device() ? remote.deviceName(device()!) : undefined
  const emptyView = () => landingEmptyState(props.view)
  const rootSessions = createMemo(() => state().sessions.filter((item) => item.parentID === undefined && !item.archived))
  const activeRows = createMemo(() => landingActiveRows({
    tasks: state().team?.tasks,
    shells: state().team?.shells,
    sessions: state().sessions,
    activeRunningSessionID: state().view?.status === "running" ? state().view?.id : undefined,
    activeRunningStartedAt: state().view?.status === "running" ? state().view?.executionStarted : undefined,
    workspaceLabel: sessionProjectLabel,
  }))
  const groupedActive = createMemo(() =>
    groupOrder
      .map((group) => ({ group, rows: activeRows().filter((row) => row.group === group) }))
      .filter((entry) => entry.rows.length > 0),
  )
  createEffect(() => {
    if (!activeRows().some((row) => row.running && row.startedAt !== undefined)) return
    setNow(Date.now())
    const tick = () => {
      if (!document.hidden) setNow(Date.now())
    }
    const timer = setInterval(tick, 1_000)
    document.addEventListener("visibilitychange", tick)
    onCleanup(() => {
      clearInterval(timer)
      document.removeEventListener("visibilitychange", tick)
    })
  })
  const summary = createMemo(() => landingFocusSummary({
    connected: connected(),
    connectionDetail: state().connection.kind === "offline" ? "Machine offline" : state().connection.kind === "connecting" || state().connection.kind === "loading" ? "Connecting to machine…" : undefined,
    repositoryCount: props.repositoryCount,
    sessionCount: connected() && !props.selected ? rootSessions().length : undefined,
    activeCount: activeRows().length,
    machineName: machineName(),
  }))
  const selectedSuggestions = createMemo(() => contextualFocusSuggestions({
    selected: true,
    activeCount: activeRows().length,
    hasWorkspace: props.hasWorkspace === true,
  }))
  const selectedSuggestionContext = () => activeRows().length > 0 ? "selected-running" : props.hasWorkspace === true ? "selected-workspace" : "selected-empty"
  const renderActiveRow = (row: LandingActiveRow) => (
    <li class="landing-task-row" data-task-id={row.id} data-session-id={row.openSessionID} data-group={row.group} data-owner={row.owner}>
      <button type="button" class="landing-task-hit" disabled={!props.onOpenSession} onClick={() => props.onOpenSession?.(row.openSessionID)}>
        <span class="landing-task-avatar" data-group={row.group}>
          <Icon name={groupIcons[row.group]} size={18} />
          <i classList={{ "is-live": row.running }} aria-hidden="true" />
        </span>
        <span class="landing-task-title">
          <span class="landing-task-head">
            <strong>{row.title}</strong>
            <Show when={row.description}><span class="landing-task-desc">{row.description}</span></Show>
          </span>
          <small>{row.meta || row.statusLabel}</small>
        </span>
        <span class="landing-task-age">
          <time data-live-elapsed={row.running && row.startedAt !== undefined ? "true" : undefined}>{formatLiveElapsed(row, now())}</time>
          <Icon name="chevron-right" size={14} />
        </span>
      </button>
    </li>
  )

  const activity = () => <div class="landing-overview__activity">
    <header class="focus-scenery" data-tone={summary().tone}>
      <FocusScenery />
      <div class="focus-scenery__copy">
        <div class="focus-scenery__eyebrow">
          <Icon name={summary().tone === "running" ? "zap" : summary().tone === "waiting" ? "alert" : "sparkles"} size={14} />
          <span>{summary().eyebrow}</span>
        </div>
        <h2 class="new-session-composer__headline focus-scenery__title">{summary().headline}</h2>
        <p class="focus-scenery__detail">{summary().detail}</p>
      </div>
    </header>
    <Show when={groupedActive().length > 0} fallback={
      <div class="landing-empty-status" role="status">
        <div class="landing-empty-status__head">
          <span>Workspace status</span>
          <span>{connected() ? "Idle" : "Offline"}</span>
        </div>
        <p>{connected() ? "No active subagents, shells, or sessions yet. Send a message below to begin." : "Connect to a machine to inspect active subagents, shells, and sessions."}</p>
      </div>
    }>
      <For each={groupedActive()}>{(section) =>
        <section class="landing-task-group" aria-labelledby={`${helperId}-group-${section.group}`}>
          <div class="landing-task-group__head">
            <h3 id={`${helperId}-group-${section.group}`}>{groupTitles[section.group]} <small>{section.rows.length}</small></h3>
            <span>Elapsed</span>
          </div>
          <ul class="landing-task-list" onKeyDown={moveBetween}>
            <For each={section.rows}>{renderActiveRow}</For>
          </ul>
        </section>
      }</For>
    </Show>
    <Show when={props.selected && props.onSuggest !== undefined && (props.view === undefined || props.view === "focus")}>
      <ul class="landing-starters" data-context={selectedSuggestionContext()} role="group" aria-label="Starting points" onKeyDown={moveBetween}>
        <For each={selectedSuggestions()}>{(suggestion) => <li><button type="button" class="landing-starter" data-tone={suggestion.tone} onClick={() => props.onSuggest?.(suggestion.title)}>
          <span class="landing-starter__kind" aria-hidden="true"><Icon name={starterIcons[suggestion.kind]} size={14} /></span>
          <span class="landing-starter__title">{suggestion.title}</span>
        </button></li>}</For>
      </ul>
    </Show>
  </div>
  return <Show when={emptyView()} fallback={activity()}>{panel =>
    <section class="landing-view-empty" data-layout={props.view} aria-labelledby={`${helperId}-empty-view`}>
      <header class="landing-view-empty__head">
        <h3 id={`${helperId}-empty-view`}>{panel().heading}</h3>
        <p>{props.selected ? panel().lanes.length ? "Send a message to start this board." : "Your first message will start this timeline." : panel().detail}</p>
      </header>
      <Show when={panel().lanes.length > 0} fallback={activity()}>
        <ul class="landing-view-empty__lanes" aria-label="Board columns">
          <For each={panel().lanes}>{(lane) => <li>
            <h4>{lane}</h4>
            <Show when={lane === "Working result"} fallback={<p>{lane === "Conversation" ? "No messages yet." : "No saved results yet."}</p>}>
              {activity()}
            </Show>
          </li>}</For>
        </ul>
      </Show>
    </section>
  }</Show>
}
