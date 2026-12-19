import { For, Show, createEffect, createSignal, onCleanup, type JSX } from "solid-js"
import { createThrottler } from "@tanstack/solid-pacer"
import type { SessionInfoView } from "../store"
import { carouselSessionStatus, sessionActivityGroup } from "../view-model"
import { Icon } from "../../ui/icon"
import { LoadingPlaceholder } from "./loading"
import { sessionOriginChip } from "./shell-model"
import { createDocumentVisibility } from "./visibility"
import type { TeamPanelData } from "./team-model"
import { filterShells, filterSubagents, defaultOpsFilters, type OpsArchiveState, type OpsProjectRef } from "./team-ops"
import { OpsShellRow, OpsTaskRow } from "./team-ops-views"
import { shellOwnerLabel } from "./team-model"
import "./running-sessions.css"
import "./team-ops.css"

export function RunningSessions(props: {
  readonly sessions: readonly (SessionInfoView & { readonly workspaceName: string })[]
  readonly loading?: boolean
  readonly onSelectSession: (sessionID: string) => void
}): JSX.Element {
  const [active, setActive] = createSignal(0)
  const [overflow, setOverflow] = createSignal(false)
  const visible = createDocumentVisibility()
  let track: HTMLUListElement | undefined
  let target: { readonly index: number; readonly left: number } | undefined
  const measure = () => {
    if (!track) return
    const excess = track.scrollWidth - track.clientWidth
    setOverflow(excess > 1)
    if (excess <= 1) { setActive(0); return }
    if (props.sessions.length === 0) return
    if (target) {
      if (Math.abs(track.scrollLeft - target.left) <= 1) { setActive(target.index); target = undefined }
      return
    }
    setActive(Math.min(props.sessions.length - 1, Math.round(track.scrollLeft / excess * (props.sessions.length - 1))))
  }
  const showCard = (index: number) => {
    if (!track) return
    const card = track.children.item(index)
    if (!(card instanceof HTMLElement)) return
    const left = Math.max(0, Math.min(track.scrollWidth - track.clientWidth,
      track.scrollLeft + card.getBoundingClientRect().left - track.getBoundingClientRect().left))
    target = { index, left }
    setActive(index)
    track.scrollTo({ left, behavior: matchMedia("(prefers-reduced-motion: reduce)").matches ? "instant" : "smooth" })
  }
  const pacedMeasure = createThrottler(measure, { wait: 50 })
  // Mouse drag scrolls the rail; a press that travels under the slop stays an ordinary click.
  const dragSlop = 6
  let drag: { readonly pointerID: number; readonly startX: number; readonly startLeft: number; moved: boolean } | undefined
  const onPointerDown = (event: PointerEvent) => {
    if (!track || event.pointerType !== "mouse" || event.button !== 0) return
    drag = { pointerID: event.pointerId, startX: event.clientX, startLeft: track.scrollLeft, moved: false }
    target = undefined
  }
  const onPointerMove = (event: PointerEvent) => {
    if (!track || !drag || event.pointerId !== drag.pointerID) return
    const delta = event.clientX - drag.startX
    if (!drag.moved) {
      if (Math.abs(delta) < dragSlop) return
      drag.moved = true
      track.setPointerCapture(event.pointerId)
      track.dataset.cursor = "panning"
    }
    track.scrollLeft = drag.startLeft - delta
  }
  let suppressClick = false
  const endDrag = (event: PointerEvent) => {
    if (!track || !drag || event.pointerId !== drag.pointerID) return
    const moved = drag.moved
    drag = undefined
    if (!moved) return
    // The click that follows a drag release must not open the card under the pointer.
    suppressClick = event.type === "pointerup"
    track.dataset.cursor = "pan"
    if (track.hasPointerCapture(event.pointerId)) track.releasePointerCapture(event.pointerId)
    measure()
  }
  const onClickCapture = (event: MouseEvent) => {
    if (!suppressClick) return
    suppressClick = false
    event.stopPropagation()
    event.preventDefault()
  }
  createEffect(() => {
    if (!track || (props.sessions.length === 0 && !props.loading)) { setOverflow(false); return }
    const observer = new ResizeObserver(pacedMeasure.maybeExecute)
    observer.observe(track)
    window.addEventListener("resize", pacedMeasure.maybeExecute)
    measure()
    onCleanup(() => { observer.disconnect(); window.removeEventListener("resize", pacedMeasure.maybeExecute); pacedMeasure.cancel() })
  })
  return <Show when={props.loading || props.sessions.length > 0}>
    <section class={`running-sessions${props.loading ? " running-sessions--loading" : " running-sessions--ready"}`} data-visible={visible() ? "" : undefined} aria-labelledby="running-sessions-title" aria-busy={props.loading === true}>
      <h2 id="running-sessions-title">Running and recent</h2>
      <ul class="running-sessions__list" data-stagger data-cursor="pan" ref={track} onScroll={pacedMeasure.maybeExecute} onWheel={() => { target = undefined }} onTouchStart={() => { target = undefined }}
        onPointerDown={onPointerDown} onPointerMove={onPointerMove} onPointerUp={endDrag} onPointerCancel={endDrag} on:click={{ capture: true, handleEvent: onClickCapture }}>
        <Show when={props.loading && props.sessions.length === 0}><For each={[0, 1, 2]}>{(index) => <li><LoadingPlaceholder kind="session" label="Loading running and recent sessions…" announce={index === 0} /></li>}</For></Show>
        <For each={props.sessions}>
          {(session, index) => {
            const lastActive = session.activeAt !== undefined ? new Date(session.activeAt) : undefined
            const status = () => carouselSessionStatus(session)
            return <li role="group" aria-label={`${index() + 1} of ${props.sessions.length}`}>
            <button type="button" class="running-sessions__item" data-running={status() === "Running" ? "" : undefined}
              aria-label={`Open ${session.title} in ${session.workspaceName}`}
              aria-description={status() ?? (lastActive === undefined ? "Last active not reported" : `Last active ${lastActive.toLocaleString()}`)}
              onClick={() => props.onSelectSession(session.id)}>
              <span class="running-sessions__head">
                <span class="running-sessions__title">{session.title}</span>
                <Show when={sessionOriginChip(session)}>{(chip) => <span class="chip" data-origin={chip().origin}>{chip().label}</span>}</Show>
              </span>
              <span class="running-sessions__workspace">{session.workspaceName}</span>
              <span class={`running-sessions__status${session.lost === true || sessionActivityGroup(session) === "waiting" ? " running-sessions__status--waiting" : ""}`}>
                <Show when={status()} fallback={lastActive === undefined ? "Last active not reported" : <time dateTime={lastActive.toISOString()}>Last active {lastActive.toLocaleString()}</time>}>
                  <span aria-hidden="true" class="running-sessions__dot" />{status()}
                </Show>
              </span>
            </button>
          </li>}}
        </For>
      </ul>
      <Show when={overflow() && props.loading && props.sessions.length === 0}><div class="running-sessions__pagination running-sessions__pagination--pending" aria-hidden="true" /></Show>
      <Show when={overflow() && props.sessions.length > 0}><div class="running-sessions__pagination" role="group" aria-label="Session carousel pages">
        <button type="button" aria-label="Previous Session" disabled={active() === 0} onClick={() => showCard(active() - 1)}><Icon name="arrow-left" size={16} /></button>
        <span class="running-sessions__position" role="status">{active() + 1} of {props.sessions.length}</span>
        <button type="button" aria-label="Next Session" disabled={active() >= props.sessions.length - 1} onClick={() => showCard(active() + 1)}><Icon name="arrow-right" size={16} /></button>
      </div></Show>
    </section>
  </Show>
}

export function RunningOpsDock(props: {
  readonly data: () => TeamPanelData
  readonly projects: readonly OpsProjectRef[]
  readonly archive: OpsArchiveState
  readonly now: () => number
  readonly onSelectTask: (sessionID: string) => void
  readonly onSelectShell: (shellID: string) => void
  readonly onOpenTeam: () => void
  readonly onOpenProjects: () => void
  readonly onOpenSubagents?: () => void
  readonly onOpenShells?: () => void
}): JSX.Element {
  const runningFilters = { ...defaultOpsFilters, state: "running" as const }
  const tasks = () => filterSubagents(props.data().tasks, runningFilters, props.archive)
  const shells = () => filterShells(props.data().shells, runningFilters, props.archive)
  const total = () => tasks().length + shells().length
  const projectCount = () => new Set([...tasks().map((t) => t.projectID), ...shells().map((s) => s.projectID)].filter((id): id is string => Boolean(id))).size
  const machineCount = () => new Set([...tasks().map((t) => t.machineID), ...shells().map((s) => s.machineID)].filter((id): id is string => Boolean(id))).size
  return <section class="team-ops__dock" data-ops-view="running" aria-label="Running tasks">
    <div class="team-ops__scenery">
      <svg class="team-ops__scenery-art" viewBox="0 0 300 100" preserveAspectRatio="none" aria-hidden="true">
        <path fill="var(--yc-line-dot)" d="M0 68h42v-8h34v-10h36v12h38v-14h42v10h40v-12h68v54H0Z" />
        <path fill="var(--yc-accent-line)" opacity="0.5" d="M0 78h56v-6h48v-8h58v8h52v-6h86v34H0Z" />
        <path fill="var(--yc-accent-graphic)" opacity="0.35" d="M0 88h90v-4h74v-5h66v6h70v15H0Z" />
      </svg>
      <span class="team-ops__eyebrow">{total() > 0 ? "Running now" : "Workspace idle"}</span>
      <h3>{total() > 0 ? `${total()} active task${total() === 1 ? "" : "s"}` : "All tasks stopped"}</h3>
      <p>{projectCount()} project{projectCount() === 1 ? "" : "s"} · {machineCount()} machine{machineCount() === 1 ? "" : "s"}</p>
    </div>
    <Show when={tasks().length > 0}>
      <div class="team-ops__card" aria-label="Active subagents">
        <div class="team-ops__group-head">
          <Show when={props.onOpenSubagents} fallback={<span class="team-ops__eyebrow">Subagents ({tasks().length})</span>}>
            {(open) => <button type="button" class="team-ops__group-link" onClick={open()}><span>Subagents</span><small>{tasks().length}</small><Icon name="arrow-up-right" size={14} /></button>}
          </Show>
          <span class="team-ops__eyebrow">Elapsed</span>
        </div>
        <For each={tasks()}>{(task) => <OpsTaskRow task={task} compact projects={props.projects} now={props.now} onSelect={props.onSelectTask} />}</For>
      </div>
    </Show>
    <Show when={shells().length > 0}>
      <div class="team-ops__card" aria-label="Active shells">
        <div class="team-ops__group-head">
          <Show when={props.onOpenShells} fallback={<span class="team-ops__eyebrow">Shells ({shells().length})</span>}>
            {(open) => <button type="button" class="team-ops__group-link" onClick={open()}><span>Shells</span><small>{shells().length}</small><Icon name="arrow-up-right" size={14} /></button>}
          </Show>
          <span class="team-ops__eyebrow">Elapsed</span>
        </div>
        <For each={shells()}>{(shell) => <OpsShellRow shell={shell} ownerLabel={shellOwnerLabel(shell, props.data())} compact projects={props.projects} now={props.now} onSelect={props.onSelectShell} />}</For>
      </div>
    </Show>
    <div class="team-ops__dock-links">
      <button type="button" class="team-view__button team-view__button--primary" onClick={props.onOpenTeam}>View team</button>
      <button type="button" class="team-view__button" onClick={props.onOpenProjects}>View projects</button>
    </div>
  </section>
}
