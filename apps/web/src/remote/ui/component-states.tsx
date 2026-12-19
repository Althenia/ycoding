import { For, Match, Show, Switch, createEffect, createMemo, createSignal, on, onCleanup, onMount, type JSX } from "solid-js"
import { CustomSelect } from "../../ui/custom-select"
import { Icon } from "../../ui/icon"
import { Modal } from "../../ui/modal"
import { LoadingPlaceholder } from "./loading"
import type { AtelierView } from "./atelier-view"
import { updateWorkspaceDisplay, workspaceDisplay } from "./workspace-display"
import {
  COMPONENT_STATE_SCREENS,
  RECOVERY_SLOTS,
  STATUS_COLOR_TOKENS,
  classifyRecoveryState,
  componentStateByNumber,
  describeComposerLiveState,
  describeMotionState,
  type ComponentStateScreen,
  type RecoveryInput,
} from "./component-states-model"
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

export function ComponentStatePanel(props: ComponentStatePanelProps): JSX.Element {
  const [jumpValue, setJumpValue] = createSignal(String(props.screen))
  const [overlay, setOverlay] = createSignal<{ readonly kind: "dialog" | "sheet"; readonly id: number }>()
  let overlaySeq = 0
  const [prefersReduced, setPrefersReduced] = createSignal(
    typeof window !== "undefined" && window.matchMedia("(prefers-reduced-motion: reduce)").matches,
  )
  let overlayReturn: HTMLElement | undefined
  let closeOverlayModal: (() => void) | undefined
  let panelRef: HTMLElement | undefined

  const info = createMemo(() => componentStateByNumber(props.screen))
  const recovery = createMemo(() => classifyRecoveryState(props.recovery))
  const composerState = createMemo(() => describeComposerLiveState({
    canSend: props.canSend,
    disabled: props.sendDisabled,
    running: props.running,
    pendingCount: props.pendingPromptCount,
  }))
  const motion = createMemo(() => describeMotionState({
    prefersReducedMotion: prefersReduced(),
    datasetMotion: typeof document === "undefined" ? undefined : document.documentElement.dataset.motion,
    contextUsed: props.recovery.contextUsed,
    contextLimit: props.recovery.contextLimit,
  }))

  createEffect(on(() => props.screen, (next) => {
    setJumpValue(String(next))
    if (next !== 133) setOverlay(undefined)
  }))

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
      <div class="component-state__nav" role="navigation" aria-label="Component state views">
        <For each={COMPONENT_STATE_SCREENS}>
          {(item) => (
            <button
              type="button"
              class="component-state__chip"
              aria-current={item.screen === props.screen ? "true" : undefined}
              onClick={() => props.onSelectScreen(item.screen)}
            >
              {item.screen} {item.title}
            </button>
          )}
        </For>
        <button
          type="button"
          class="button button--ghost button--small component-state__close"
          onClick={props.onClose}
        >
          Close
        </button>
      </div>

      <div class="component-state__head">
        <h2 class="component-state__title">{props.screen} · {info().title}</h2>
        <p class="component-state__summary">{info().summary}</p>
      </div>

      <Switch>
        <Match when={props.screen === 130}>
          <div class="component-state__row">
            <button type="button" class="button button--primary button--small" onClick={props.onOpenScreenIndex}>
              Screen index
            </button>
            <button type="button" class="button button--secondary button--small" onClick={props.onOpenAppearance}>
              Appearance settings
            </button>
            <button type="button" class="button button--ghost button--small" onClick={props.onOpenVoiceSettings}>
              <Icon name="audio-lines" size={16} />
              Voice cues
            </button>
            <button type="button" class="button button--danger button--small" disabled={props.pendingRequests === 0} onClick={props.onOpenReview}>
              Pending review ({props.pendingRequests})
            </button>
            <button type="button" class="button button--secondary button--small" disabled>
              Disabled action
            </button>
            <Show when={props.running}>
              <button type="button" class="button button--secondary button--small" aria-busy="true" onClick={props.onFocusComposer}>
                Working…
              </button>
            </Show>
          </div>
          <p class="component-state__status" role="status">
            Session: {props.running ? "running" : "idle"} · Connection: {props.recovery.connectionKind} · Review storage: {props.reviewSaveError ? "save failed" : "ok"}
          </p>
        </Match>

        <Match when={props.screen === 131}>
          <div class="component-state__grid">
            <label class="component-state__field">
              <span>Machine (managed)</span>
              <input class="input" type="text" disabled value={props.machineName} />
            </label>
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
            <div class="component-state__field">
              <span>Side panel at launch</span>
              <button
                type="button"
                class="button button--secondary button--small"
                role="switch"
                aria-checked={workspaceDisplay().startup}
                onClick={() => updateWorkspaceDisplay({ startup: !workspaceDisplay().startup })}
              >
                {workspaceDisplay().startup ? "On" : "Off"}
              </button>
            </div>
          </div>
          <div class="component-state__row" role="group" aria-label="Workspace view tabs">
            <For each={["board", "focus", "timeline"] as const}>
              {(view) => (
                <button
                  type="button"
                  class="button button--secondary button--small"
                  aria-pressed={props.atelierView === view}
                  onClick={() => props.onSetAtelierView(view)}
                >
                  {view.charAt(0).toUpperCase() + view.slice(1)}
                </button>
              )}
            </For>
          </div>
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
                <button type="button" class="button button--primary button--small" onClick={reconnect()}>
                  Reconnect
                </button>
              )}
            </Show>
            <button type="button" class="button button--secondary button--small" onClick={props.onOpenUsage}>
              Open Usage
            </button>
          </div>
        </Match>

        <Match when={props.screen === 133}>
          <div class="component-state__row">
            <button
              type="button"
              class="button button--primary button--small"
              onClick={(event) => openOverlay("dialog", event.currentTarget)}
            >
              Open dialog
            </button>
            <button
              type="button"
              class="button button--secondary button--small"
              onClick={(event) => openOverlay("sheet", event.currentTarget)}
            >
              Open sheet
            </button>
            <button
              type="button"
              class="button button--secondary button--small"
              onClick={(event) => props.onOpenCommandPalette(event.currentTarget)}
            >
              Open menu
            </button>
            <button
              type="button"
              class="button button--secondary button--small"
              onClick={(event) => props.onOpenSessionsSheet(event.currentTarget)}
            >
              Sessions sheet
            </button>
            <button
              type="button"
              class="button button--ghost button--small"
              onClick={props.onOpenNotifications}
            >
              Notifications
            </button>
          </div>
          <p class="component-state__status" role="status">
            Press Escape or Close on any overlay to return focus to the control that opened it.
          </p>
        </Match>

        <Match when={props.screen === 134}>
          <div class="component-state__row">
            <button type="button" class="button button--primary button--small" onClick={props.onFocusComposer}>
              Focus composer
            </button>
            <button type="button" class="button button--secondary button--small" onClick={props.onExpandComposer}>
              Expand composer
            </button>
            <button
              type="button"
              class="button button--secondary button--small"
              disabled={!props.canSend || props.sendDisabled}
              onClick={props.onAttachFile}
            >
              Attach file
            </button>
            <button type="button" class="button button--ghost button--small" onClick={props.onOpenVoicePanel}>
              Voice conversation
            </button>
          </div>
          <p class="component-state__status" role="status">
            Composer: {composerState().label} · Pending queued messages: {composerState().pendingCount}
          </p>
        </Match>

        <Match when={props.screen === 135}>
          <div class="component-state__swatches" aria-label="Status color tokens">
            <For each={STATUS_COLOR_TOKENS}>
              {(item) => (
                <div class="component-state__swatch">
                  <span class="component-state__swatch-bar" style={{ background: `var(${item.token})` }} aria-hidden="true" />
                  <span>{item.label}</span>
                  <span>{item.token}</span>
                </div>
              )}
            </For>
          </div>
          <div class="component-state__specimen-mono">JETBRAINS MONO · {motion().motionLabel}</div>
          <div class="component-state__specimen-sans">Geist · Heading specimen</div>
          <div class="component-state__meter">
            <div class="component-state__progress" role="progressbar" aria-label="Live context usage" aria-valuemin={0} aria-valuemax={100} aria-valuenow={motion().progressPercent}>
              <span class="component-state__progress-fill" style={{ "inline-size": `${motion().progressPercent ?? 0}%` }} />
            </div>
            <span class="component-state__specimen-mono">Context: {motion().progressLabel}</span>
            <span class="component-state__wave" data-motion={motion().reduced ? "off" : "on"} aria-hidden="true">
              <i />
              <i />
              <i />
            </span>
          </div>
          <div class="component-state__row">
            <button type="button" class="button button--secondary button--small" onClick={props.onOpenAppearance}>
              Motion &amp; appearance
            </button>
            <button type="button" class="button button--ghost button--small" onClick={props.onOpenVoiceSettings}>
              Voice &amp; audio
            </button>
          </div>
        </Match>
      </Switch>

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
