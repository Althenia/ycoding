import { For, Match, Show, Switch, createEffect, createMemo, createSignal, on, onCleanup, onMount, type JSX } from "solid-js"
import { CustomSelect } from "../../ui/custom-select"
import { Icon } from "../../ui/icon"
import { Modal } from "../../ui/modal"
import { LoadingPlaceholder } from "./loading"
import { SwitchControl } from "./switch-control"
import type { AtelierView } from "./atelier-view"
import { updateWorkspaceDisplay, workspaceDisplay, type WorkspaceDisplay } from "./workspace-display"
import {
  COMPOSER_SLOTS,
  RECOVERY_SLOTS,
  STATUS_COLOR_TOKENS,
  classifyRecoveryState,
  componentStateByNumber,
  describeComposerLiveState,
  describeMotionState,
  type ComposerHeldMutation,
  type ComponentStateScreen,
  type RecoveryInput,
} from "./component-states-model"
import { SCREEN_GROUPS } from "./screen-index-model"
import { suiteEntryIcon } from "./screen-index"
import "./component-states.css"

export type ComponentStatePanelProps = {
  readonly screen: ComponentStateScreen
  readonly atelierView: AtelierView
  readonly machineName: string
  readonly sessionID?: string
  readonly reviewSaveError: boolean
  readonly pendingRequests: number
  readonly running: boolean
  readonly canSend: boolean
  readonly sendDisabled: boolean
  readonly pendingPromptCount: number
  readonly heldSend?: ComposerHeldMutation
  readonly onRetrySend?: (id: string) => void
  readonly onDismissSend?: (id: string) => void
  readonly recovery: RecoveryInput
  readonly closeOverlayToken: number
  readonly onSelectScreen: (screen: number) => void
  readonly onSetAtelierView: (view: AtelierView) => void
  readonly onOpenReview: () => void
  readonly onOpenScreenIndex: () => void
  readonly onOpenSessionsSheet: (opener: HTMLButtonElement) => void
  readonly onOpenCommandPalette: (opener: HTMLElement) => void
  readonly onOpenNotifications: () => void
  readonly onOpenVoiceSettings: () => void
  readonly onOpenVoicePanel: () => void
  readonly onOpenAppearance: () => void
  readonly onOpenUsage: () => void
  readonly onFocusComposer: () => void
  readonly onExpandComposer: () => void
  readonly onAttachFile: () => void
  readonly onReconnect?: () => void
  readonly onClose: () => void
}

export type DensityValue = WorkspaceDisplay["density"]

export type DensityFeedback =
  | {
      readonly kind: "saved" | "undone"
      readonly previous: DensityValue
      readonly applied: DensityValue
    }
  | {
      readonly kind: "failed"
      readonly message: string
    }

export const COMPONENT_TEXT_SIZES = ["Small", "Default", "Large"] as const

export const COMPONENT_WAVE_BARS: readonly number[] = [
  22, 34, 48, 28, 62, 42, 76, 54, 88, 66, 38, 52, 72, 92, 58, 44, 30, 64, 80, 46, 36, 50, 26, 40,
]

export function textSizeFromRangeIndex(value: number): WorkspaceDisplay["size"] | undefined {
  if (!Number.isInteger(value) || value < 0 || value >= COMPONENT_TEXT_SIZES.length) return undefined
  return COMPONENT_TEXT_SIZES[value]
}

export function canUndoDensityFeedback(feedback: DensityFeedback | undefined, current: DensityValue): boolean {
  return feedback?.kind === "saved" && current === feedback.applied
}

export function createDensityPreferenceActions(adapter: {
  readonly read: () => DensityValue
  readonly update: (next: DensityValue) => boolean
}) {
  return {
    toggle(): DensityFeedback {
      const previous = adapter.read()
      const applied: DensityValue = previous === "Comfortable" ? "Compact" : "Comfortable"
      if (!adapter.update(applied)) {
        return { kind: "failed", message: "Could not save display density preference." }
      }
      return { kind: "saved", previous, applied }
    },
    undo(feedback: DensityFeedback | undefined): DensityFeedback | undefined {
      if (!feedback || !canUndoDensityFeedback(feedback, adapter.read()) || feedback.kind !== "saved") {
        return undefined
      }
      if (!adapter.update(feedback.previous)) {
        return { kind: "failed", message: "Could not undo display density preference." }
      }
      return { kind: "undone", previous: feedback.applied, applied: feedback.previous }
    },
  }
}

const exampleRecoveryStates = ["Loading", "Empty", "Offline", "Stale", "Error", "Ready"] as const
const exampleRecoveryText: Readonly<Record<(typeof exampleRecoveryStates)[number], string>> = {
  Loading: "Reading the latest snapshot.",
  Empty: "Nothing to show yet.",
  Offline: "The machine is offline. Last loaded values stay visible.",
  Stale: "Showing older values until the machine answers.",
  Error: "The read failed. Retry to ask again.",
  Ready: "Up to date.",
}
const exampleComposerStates = ["Empty", "Attached", "Steer", "Failed", "Sent"] as const
const exampleComposerText: Readonly<Record<(typeof exampleComposerStates)[number], string>> = {
  Empty: "Ready to send",
  Attached: "One file attached: notes.md",
  Steer: "Steering active work",
  Failed: "Delivery failed. The draft is kept.",
  Sent: "Sent",
}

export function ComponentStatePanel(props: ComponentStatePanelProps): JSX.Element {
  const [jumpValue, setJumpValue] = createSignal(String(props.screen))
  const [navQuery, setNavQuery] = createSignal("")
  const [overlay, setOverlay] = createSignal<{ readonly kind: "dialog" | "sheet"; readonly id: number }>()
  const [densityFeedback, setDensityFeedback] = createSignal<DensityFeedback>()
  let overlaySeq = 0
  const [exampleProgress, setExampleProgress] = createSignal<number>()
  const [exampleRecovery, setExampleRecovery] = createSignal<(typeof exampleRecoveryStates)[number]>("Loading")
  const [exampleComposer, setExampleComposer] = createSignal<(typeof exampleComposerStates)[number]>("Empty")
  const [notice, setNotice] = createSignal<string>()
  const [autoSave, setAutoSave] = createSignal(true)
  const [volume, setVolume] = createSignal(50)
  const densityActions = createDensityPreferenceActions({
    read: () => workspaceDisplay().density,
    update: (density) => updateWorkspaceDisplay({ density }),
  })
  const accentKeys: readonly WorkspaceDisplay["accent"][] = ["Mint", "Sky", "Iris", "Rose", "Amber"]
  const accentOptions = accentKeys.map((name) => ({ value: name, label: name }))
  const sizeIndex = createMemo(() => Math.max(0, COMPONENT_TEXT_SIZES.indexOf(workspaceDisplay().size)))
  const canUndoDensity = createMemo(() => canUndoDensityFeedback(densityFeedback(), workspaceDisplay().density))
  const [prefersReduced, setPrefersReduced] = createSignal(
    typeof window !== "undefined" && window.matchMedia("(prefers-reduced-motion: reduce)").matches,
  )
  let overlayReturn: HTMLElement | undefined
  let closeOverlayModal: (() => void) | undefined
  let panelRef: HTMLElement | undefined

  const info = createMemo(() => componentStateByNumber(props.screen))
  const filteredGroups = createMemo(() => {
    const query = navQuery().trim().toLowerCase()
    if (!query) return SCREEN_GROUPS
    return SCREEN_GROUPS
      .map((group) => {
        const groupMatch = group.title.toLowerCase().includes(query)
        const items = groupMatch
          ? group.items
          : group.items.filter(
              (item) => item.name.toLowerCase().includes(query) || String(item.number).includes(query),
            )
        return { ...group, items }
      })
      .filter((group) => group.items.length > 0)
  })
  const recovery = createMemo(() => classifyRecoveryState(props.recovery))
  const composerState = createMemo(() => describeComposerLiveState({
    canSend: props.canSend,
    disabled: props.sendDisabled,
    running: props.running,
    pendingCount: props.pendingPromptCount,
    connected: props.recovery.transportKind === "open" && props.recovery.connectionKind === "connected",
    heldSend: props.heldSend,
  }))
  const motion = createMemo(() => describeMotionState({
    prefersReducedMotion: prefersReduced(),
    datasetMotion: typeof document === "undefined" ? undefined : document.documentElement.dataset.motion,
    contextUsed: props.recovery.contextUsed,
    contextLimit: props.recovery.contextLimit,
  }))

  createEffect(on(() => props.screen, (next) => {
    setJumpValue(String(next))
    setNotice(undefined)
    if (next !== 130) setDensityFeedback(undefined)
    if (next !== 133) setOverlay(undefined)
  }))

  createEffect(on(() => workspaceDisplay().density, (current) => {
    const feedback = densityFeedback()
    if (feedback?.kind === "saved" && current !== feedback.applied) {
      setDensityFeedback(undefined)
    }
  }, { defer: true }))

  createEffect(on(() => props.closeOverlayToken, () => {
    setOverlay(undefined)
  }, { defer: true }))

  onMount(() => {
    const query = window.matchMedia("(prefers-reduced-motion: reduce)")
    const sync = () => setPrefersReduced(query.matches)
    query.addEventListener("change", sync)
    onCleanup(() => query.removeEventListener("change", sync))
  })

  const openOverlay = (kind: "dialog" | "sheet", trigger: HTMLButtonElement) => {
    overlayReturn = trigger
    overlaySeq += 1
    setOverlay({ kind, id: overlaySeq })
  }

  const handlePanelKeyDown = (event: KeyboardEvent) => {
    if (event.key !== "Escape" || overlay() !== undefined) return
    if (document.querySelector("dialog[open]") !== null) return
    event.preventDefault()
    event.stopPropagation()
    props.onClose()
  }

  const submitJump = (event: SubmitEvent) => {
    event.preventDefault()
    const numeric = Number(jumpValue())
    if (!Number.isInteger(numeric) || numeric < 1 || numeric > 135) return
    props.onSelectScreen(numeric)
  }

  return (
    <section
      ref={panelRef}
      class="component-state"
      data-component-state={String(props.screen)}
      data-component-key={info().key}
      aria-label={`${props.screen} ${info().title}`}
      onKeyDown={handlePanelKeyDown}
    >
      <aside class="component-state__rail" aria-label="Component state pages">
        <div class="component-state__find">
          <Icon name="search" size={15} />
          <input
            type="search"
            class="input component-state__search"
            aria-label="Filter component pages"
            placeholder="Find a page"
            value={navQuery()}
            onInput={(event) => setNavQuery(event.currentTarget.value)}
          />
        </div>
        <nav class="component-state__rail-nav" aria-label="Page directory">
          <For each={filteredGroups()}>
            {(group) => (
              <div class="component-state__rail-group">
                <h2 class="component-state__rail-heading">{group.title.toUpperCase()}</h2>
                <For each={group.items}>
                  {(item) => (
                    <button
                      type="button"
                      class="component-state__rail-item"
                      aria-current={item.number === props.screen ? "page" : undefined}
                      onClick={() => props.onSelectScreen(item.number)}
                    >
                      <Icon name={suiteEntryIcon(item.number, "layers")} size={16} />
                      {item.name}
                    </button>
                  )}
                </For>
              </div>
            )}
          </For>
        </nav>
      </aside>
      <div class="component-state__body">
      <div class="component-state__inner">
        <div class="component-state__topbar">
          <button
            type="button"
            class="preferences__back component-state__back"
            onClick={props.onOpenScreenIndex}
          >
            <Icon name="arrow-left" size={16} />
            All pages
          </button>
          <button
            type="button"
            class="button button--ghost button--small component-state__close"
            onClick={props.onClose}
          >
            Close
          </button>
        </div>

        <div class="component-state__head">
          <div class="component-state__heading-group">
            <span class="component-state__kicker">COMPONENT STATES</span>
            <h1 class="component-state__title">{info().title}</h1>
          </div>
        </div>

        <Show when={props.screen === 135} fallback={<div class="component-state__surface">
      <Switch>
        <Match when={props.screen === 130}>
          <h2 class="component-state__subhead">Actions</h2>
          <div class="component-state__row">
            <button type="button" class="button button--primary" onClick={() => setNotice("Continued.")}>Continue</button>
            <button type="button" class="button button--secondary" onClick={() => setNotice("Cancelled.")}>Cancel</button>
            <button type="button" class="button button--danger" onClick={() => setNotice("Nothing was deleted.")}>Delete</button>
            <button type="button" class="button button--secondary" disabled>Disabled</button>
          </div>
          <div class="component-state__row">
            <button type="button" class="button button--secondary" onClick={(event) => openOverlay("dialog", event.currentTarget)}>Open dialog</button>
            <button type="button" class="button button--secondary" onClick={props.onOpenVoiceSettings}><Icon name="audio-lines" size={16} />Play cue</button>
            <button type="button" class="button button--secondary" onClick={() => { setNotice("Work started."); props.onFocusComposer() }}>Start work</button>
          </div>
          <p class="component-state__status" role="status">{notice() ?? "Select an action to see feedback."}</p>
          <details class="component-state__more"><summary>More</summary>
          <div class="component-state__row">
            <button type="button" class="button button--primary" onClick={props.onOpenScreenIndex}>
              Screen index
            </button>
            <button type="button" class="button button--secondary" onClick={props.onOpenAppearance}>
              Appearance settings
            </button>
            <button type="button" class="button button--ghost" onClick={props.onOpenVoiceSettings}>
              <Icon name="audio-lines" size={16} />
              Voice cues
            </button>
            <button type="button" class="button button--danger" disabled={props.pendingRequests === 0} onClick={props.onOpenReview}>
              Pending review ({props.pendingRequests})
            </button>
          </div>
          <div class="component-state__row">
            <button
              type="button"
              class="button button--secondary"
              data-action="toggle-density-pref"
              onClick={() => setDensityFeedback(densityActions.toggle())}
            >
              Density: {workspaceDisplay().density}
            </button>
            <Show when={props.running}>
              <button type="button" class="button button--secondary" aria-busy="true" onClick={props.onFocusComposer}>
                Working…
              </button>
            </Show>
          </div>
          <Show when={densityFeedback()}>
            {(feedback) => {
              const failed = () => {
                const current = feedback()
                return current.kind === "failed" ? current : undefined
              }
              const message = () => {
                const current = feedback()
                if (current.kind === "saved") return `Display density saved as ${current.applied}.`
                if (current.kind === "undone") return `Display density restored to ${current.applied}.`
                return ""
              }
              return (
                <Show
                  when={!failed()}
                  fallback={
                    <p class="component-state__feedback" data-tone="danger" role="alert">
                      <Icon name="alert" size={14} />
                      <span>{failed()?.message ?? ""}</span>
                    </p>
                  }
                >
                  <div class="component-state__feedback" data-tone="success" role="status">
                    <Icon name="check" size={14} />
                    <span>{message()}</span>
                  <Show when={canUndoDensity()}>
                    <button
                      type="button"
                      class="button button--ghost button--small"
                      data-action="undo-density-pref"
                      onClick={() => {
                        const result = densityActions.undo(densityFeedback())
                        setDensityFeedback(result)
                      }}
                    >
                      Undo
                    </button>
                  </Show>
                </div>
              </Show>
              )
            }}
          </Show>
          <p class="component-state__status" role="status">
            Session: {props.running ? "running" : "idle"} · Connection: {props.recovery.connectionKind} · Review storage: {props.reviewSaveError ? "save failed" : "ok"}
          </p>
          </details>
        </Match>

        <Match when={props.screen === 131}>
          <div class="component-state__grid">
            <label class="component-state__field">
              <span>Workspace</span>
              <input class="input" type="text" placeholder="Project name" />
            </label>
            <label class="component-state__field">
              <span>Contact</span>
              <input class="input" type="email" placeholder="person@example.com" />
            </label>
            <label class="component-state__field">
              <span>Machine</span>
              <input class="input" type="text" disabled value={props.machineName} placeholder="Managed by this workspace" />
            </label>
            <div class="component-state__switch-row">
              <span>Save changes automatically</span>
              <SwitchControl label="Auto-save drafts" checked={autoSave()} onToggle={() => setAutoSave(!autoSave())} />
            </div>
          </div>
          <div class="component-state__seg" role="group" aria-label="Workspace view tabs">
            <For each={["board", "focus", "timeline"] as const}>
              {(view) => (
                <button
                  type="button"
                  class="component-state__seg-btn"
                  aria-pressed={props.atelierView === view}
                  onClick={() => props.onSetAtelierView(view)}
                >
                  {view.charAt(0).toUpperCase() + view.slice(1)}
                </button>
              )}
            </For>
          </div>
          <div class="component-state__field">
            <label for="component-state-volume">Volume · {volume()}%</label>
            <input id="component-state-volume" class="component-state__range" type="range" min="0" max="100" step="1" value={volume()} onInput={(event) => setVolume(Number(event.currentTarget.value))} />
          </div>
          <details class="component-state__more"><summary>More</summary>
          <div class="component-state__grid">
            <form class="component-state__field" onSubmit={submitJump}>
              <label for="component-state-jump">Jump to screen (1–135)</label>
              <div class="component-state__row">
                <input
                  id="component-state-jump"
                  class="input"
                  type="number"
                  min="1"
                  max="135"
                  step="1"
                  required
                  value={jumpValue()}
                  onInput={(event) => setJumpValue(event.currentTarget.value)}
                />
                <button type="submit" class="button button--secondary button--small">Go</button>
              </div>
            </form>
            <div class="component-state__field">
              <span>Density</span>
              <CustomSelect
                label="Display density"
                value={workspaceDisplay().density}
                placeholder="Density"
                options={[
                  { value: "Comfortable", label: "Comfortable" },
                  { value: "Compact", label: "Compact" },
                ]}
                onChange={(value) => {
                  if (value === "Comfortable" || value === "Compact") updateWorkspaceDisplay({ density: value })
                }}
              />
            </div>
            <div class="component-state__switch-row">
              <span>Side panel at launch</span>
              <button
                type="button"
                class="button button--secondary"
                role="switch"
                aria-checked={workspaceDisplay().startup}
                onClick={() => updateWorkspaceDisplay({ startup: !workspaceDisplay().startup })}
              >
                {workspaceDisplay().startup ? "On" : "Off"}
              </button>
            </div>
            <div class="component-state__field">
              <label for="component-state-text-size">Text size ({workspaceDisplay().size})</label>
              <input
                id="component-state-text-size"
                class="component-state__range"
                type="range"
                min="0"
                max="2"
                step="1"
                value={sizeIndex()}
                aria-label="Text size"
                aria-valuetext={workspaceDisplay().size}
                onInput={(event) => {
                  const next = textSizeFromRangeIndex(Number(event.currentTarget.value))
                  if (next) updateWorkspaceDisplay({ size: next })
                }}
              />
            </div>
            <div class="component-state__field">
              <span>Accent color</span>
              <CustomSelect
                class="component-state__compact-picker"
                label="Accent color"
                value={workspaceDisplay().accent}
                placeholder="Accent"
                options={accentOptions}
                onChange={(value) => {
                  const next = accentKeys.find((name) => name === value)
                  if (next) updateWorkspaceDisplay({ accent: next })
                }}
              />
            </div>
          </div>
          </details>
        </Match>

        <Match when={props.screen === 132}>
          <div class="component-state__slots" aria-label="Live recovery state">
            <For each={RECOVERY_SLOTS}>
              {(slot) => (
                <span
                  class="component-state__slot"
                  data-slot={slot}
                  aria-current={recovery().slot === slot ? "true" : undefined}
                >
                  {slot}
                </span>
              )}
            </For>
          </div>
          <Show when={recovery().slot === "loading"}>
            <LoadingPlaceholder kind="session" label="Loading Session state" />
          </Show>
          <p class="component-state__status" role="status">
            <strong>{recovery().label}:</strong> {recovery().detail}
          </p>
          <p class="component-state__status">
            Retained messages: {recovery().retainedMessages}
            <Show when={recovery().retainedContext}>{(ctx) => <> · Retained context: {ctx()}</>}</Show>
            <Show when={props.sessionID}>{(id) => <> · Session: {id()}</>}</Show>
          </p>
          <div class="component-state__row">
            <Show when={recovery().canReconnect && props.onReconnect}>
              {(reconnect) => (
                <button type="button" class="button button--primary" onClick={reconnect()}>
                  Reconnect
                </button>
              )}
            </Show>
            <button type="button" class="button button--secondary" onClick={props.onOpenUsage}>
              Open Usage
            </button>
          </div>
          <section class="component-state__examples" aria-label="Example recovery state">
            <h2 class="component-state__subhead">Examples</h2>
            <p class="component-state__status">Sample states. They do not describe this connection.</p>
            <div class="component-state__row" role="group" aria-label="Example recovery state tabs">
              <For each={exampleRecoveryStates}>{(name) => (
                <button type="button" class="button button--secondary button--small" aria-pressed={exampleRecovery() === name} onClick={() => setExampleRecovery(name)}>{name}</button>
              )}</For>
            </div>
            <Show when={exampleRecovery() === "Loading"} fallback={<p class="component-state__status"><strong>{exampleRecovery()}:</strong> {exampleRecoveryText[exampleRecovery()]}</p>}>
              <LoadingPlaceholder kind="session" label="Example loading state" />
            </Show>
            <button type="button" class="button button--primary button--small" onClick={() => setExampleRecovery("Loading")}>Retry</button>
          </section>
        </Match>

        <Match when={props.screen === 133}>
          <h2 class="component-state__subhead">Overlay controls</h2>
          <div class="component-state__row">
            <button type="button" class="button button--secondary" onClick={(event) => openOverlay("dialog", event.currentTarget)}>Open dialog</button>
            <button type="button" class="button button--secondary" onClick={(event) => openOverlay("sheet", event.currentTarget)}>Bottom sheet</button>
            <button type="button" class="button button--secondary" onClick={(event) => props.onOpenCommandPalette(event.currentTarget)}><Icon name="more" size={16} />Menu</button>
            <button type="button" class="button button--secondary" onClick={() => setNotice("Press Escape or Close on any overlay to return focus to the control that opened it.")}>Show notice</button>
          </div>
          <Show when={notice()}><p class="component-state__status" role="status">{notice()}</p></Show>
          <details class="component-state__more"><summary>More</summary>
          <div class="component-state__row">
            <button
              type="button"
              class="button button--secondary"
              onClick={(event) => props.onOpenSessionsSheet(event.currentTarget)}
            >
              Sessions sheet
            </button>
            <button
              type="button"
              class="button button--ghost"
              onClick={props.onOpenNotifications}
            >
              Notifications
            </button>
          </div>
          </details>
        </Match>

        <Match when={props.screen === 134}>
          <div class="component-state__slots" aria-label="Live composer state">
            <For each={COMPOSER_SLOTS}>
              {(slot) => (
                <span
                  class="component-state__slot"
                  data-slot={slot}
                  aria-current={composerState().mode === slot ? "true" : undefined}
                >
                  {slot}
                </span>
              )}
            </For>
          </div>
          <div class="component-state__row">
            <button type="button" class="button button--primary" onClick={props.onFocusComposer}>
              Focus composer
            </button>
            <button type="button" class="button button--secondary" onClick={props.onExpandComposer}>
              Expand composer
            </button>
            <button
              type="button"
              class="button button--secondary"
              disabled={!props.canSend || props.sendDisabled}
              onClick={props.onAttachFile}
            >
              Attach file
            </button>
            <button type="button" class="button button--ghost" onClick={props.onOpenVoicePanel}>
              Voice conversation
            </button>
          </div>
          <p class="component-state__status" role="status">
            Composer: {composerState().label} · Pending queued messages: {composerState().pendingCount}
          </p>
          <Show when={composerState().heldId}>
            {(heldId) => (
              <div
                class="component-state__feedback"
                role="status"
                data-tone={composerState().mode === "unknown" ? "warning" : "danger"}
              >
                <span>{composerState().detail}</span>
                <Show when={props.onRetrySend}>
                  {(retry) => (
                    <button
                      type="button"
                      class="button button--secondary button--small"
                      data-action="retry-held-send"
                      disabled={!composerState().canRetry}
                      onClick={() => retry()(heldId())}
                    >
                      {composerState().retryLabel}
                    </button>
                  )}
                </Show>
                <Show when={props.onDismissSend}>
                  {(dismiss) => (
                    <button
                      type="button"
                      class="button button--ghost button--small"
                      data-action="dismiss-held-send"
                      onClick={() => dismiss()(heldId())}
                    >
                      {composerState().dismissLabel}
                    </button>
                  )}
                </Show>
              </div>
            )}
          </Show>
          <button type="button" class="button button--secondary" onClick={props.onClose}>Open workspace</button>
          <section class="component-state__examples" aria-label="Example composer state">
            <h2 class="component-state__subhead">Examples</h2>
            <p class="component-state__status">Sample states. Nothing here is sent.</p>
            <div class="component-state__row" role="group" aria-label="Example composer state tabs">
              <For each={exampleComposerStates}>{(name) => (
                <button type="button" class="button button--secondary button--small" aria-pressed={exampleComposer() === name} onClick={() => setExampleComposer(name)}>{name}</button>
              )}</For>
            </div>
            <textarea class="textarea" aria-label="Example message" readOnly placeholder="Message YCoding…" value={exampleComposer() === "Empty" || exampleComposer() === "Sent" ? "" : "Check the release build"} />
            <p class="component-state__status">{exampleComposerText[exampleComposer()]}</p>
          </section>
        </Match>

        <Match when={props.screen === 135}>{null}</Match>
      </Switch>
        </div>}>
          <div class="component-state__stack">
            <div class="component-state__swatches" aria-label="Status color tokens">
              <For each={STATUS_COLOR_TOKENS}>
                {(item) => (
                  <div class="component-state__swatch" data-tone={item.label}>
                    <span class="component-state__swatch-bar" aria-hidden="true" />
                    <span class="component-state__swatch-label">{item.label}</span>
                  </div>
                )}
              </For>
            </div>
            <div class="component-state__surface">
              <span class="component-state__kicker">JETBRAINS MONO · {motion().motionLabel}</span>
              <div class="component-state__specimen-sans">Geist · Heading</div>
              <p class="component-state__status">Text stays clear as the workspace updates.</p>
              <div class="component-state__meter">
                <div class="component-state__row" role="group" aria-label="Example progress">
                  <For each={[31, 85]}>{(value) => <button type="button" class="button button--secondary button--small" aria-pressed={exampleProgress() === value} onClick={() => setExampleProgress(exampleProgress() === value ? undefined : value)}>{value}%</button>}</For>
                </div>
                <div
                  class="component-state__wave"
                  role="img"
                  aria-label="Motion illustration (no live audio)"
                  data-motion={motion().reduced ? "off" : "on"}
                  data-source="illustration"
                  data-audio="none"
                >
                  <For each={COMPONENT_WAVE_BARS}>
                    {(height, index) => (
                      <i style={{ "--bar-h": `${height}%`, "--bar-i": String(index()) }} />
                    )}
                  </For>
                </div>
                <div class="component-state__progress" role="progressbar" aria-label={exampleProgress() === undefined ? "Live context usage" : "Example progress"} aria-valuemin={0} aria-valuemax={100} aria-valuenow={exampleProgress() ?? motion().progressPercent}>
                  <span class="component-state__progress-fill" style={{ "inline-size": `${exampleProgress() ?? motion().progressPercent ?? 0}%` }} />
                </div>
                <div class="component-state__meter-meta">
                  <span class="component-state__specimen-mono">Context: {motion().progressLabel}</span>
                  <span class="component-state__specimen-mono">Motion illustration · {motion().motionLabel} · No audio</span>
                </div>
              </div>
            </div>
            <div class="component-state__row">
              <button type="button" class="button button--secondary" onClick={props.onOpenAppearance}>
                Motion preferences
              </button>
              <details class="component-state__more"><summary>More</summary>
              <button type="button" class="button button--ghost" onClick={props.onOpenVoiceSettings}>
                Voice &amp; audio
              </button>
              </details>
            </div>
          </div>
        </Show>
      </div>
      </div>

      <Show when={overlay()} keyed>
        {(current) => (
          <Modal
            class={current.kind === "sheet" ? "overlay--sheet" : "overlay--dialog"}
            label={current.kind === "sheet" ? "Session details sheet" : "Session status dialog"}
            returnFocus={overlayReturn ?? panelRef ?? document.body}
            requestClose={(close) => { closeOverlayModal = close }}
            onClose={() => {
              if (overlay()?.id !== current.id) return
              closeOverlayModal = undefined
              setOverlay(undefined)
            }}
          >
            <p class="component-state__status">
              Machine: {props.machineName} · Connection: {props.recovery.connectionKind} · Messages: {recovery().retainedMessages}
            </p>
            <Show when={props.sessionID}>
              {(id) => <p class="component-state__status">Session ID: {id()}</p>}
            </Show>
            <div class="component-state__modal-actions">
              <button type="button" class="button button--secondary button--small" onClick={() => { closeOverlayModal?.(); props.onOpenScreenIndex() }}>
                Open screen index
              </button>
              <button type="button" class="button button--primary button--small" onClick={() => {
                if (closeOverlayModal) closeOverlayModal()
                else if (overlay()?.id === current.id) setOverlay(undefined)
              }}>
                Done
              </button>
            </div>
          </Modal>
        )}
      </Show>
    </section>
  )
}
