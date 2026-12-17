import { For, Show, createEffect, createMemo, createSignal, onCleanup, type JSX } from "solid-js"
import { useRemote } from "../context"
import { createRemoteQuery } from "../query"
import { newSessionDisplayView, sessionProjectLabel, workspaceLabels } from "../view-model"
import { LANDING_SUGGESTIONS, landingGreeting, recentSessionCards } from "./landing-model"
import { LivingCanvas } from "./living-canvas"
import { NewMeeting } from "./meeting"
import type { MeetingWorkspace } from "../meeting"
import { MiniComposer, type ComposerSubmission } from "./composer"
import { ComposerPicker } from "./composer-picker"
import { Icon } from "../../ui/icon"
import { Link } from "../../ui/link"
import { LoadingPlaceholder } from "./loading"
import { RemotePathPicker, type PathSelection } from "./path-picker"
import type { PaletteModelBinding } from "./command-palette-model"

const starterIcons = { Orient: "list", Fix: "code", Review: "shield", Test: "terminal" } as const

export function NewSessionButton(props: { readonly disabled: boolean; readonly onClick: () => void; readonly labeled?: boolean; readonly newChat?: boolean; readonly workspace?: string; readonly secondary?: boolean }): JSX.Element {
  const label = () => props.workspace ? `New chat in ${props.workspace}` : "New chat"
  return <button type="button" class={`button ${props.secondary ? "button--secondary" : "button--primary"} button--small new-session__trigger${props.labeled ? " new-session__trigger--labeled" : ""}`} aria-label={label()} data-tooltip={props.labeled ? undefined : label()} disabled={props.disabled} onClick={() => props.onClick()}><Icon name="plus" size={20} /><Show when={props.labeled}><span>{label()}</span><Show when={props.newChat}><kbd>⌘ N</kbd></Show></Show></button>
}

/** Arrow keys move between the buttons of a starter or recent row; Tab and Enter keep their native roles. */
function moveBetween(event: KeyboardEvent & { readonly currentTarget: HTMLElement }) {
  const step = event.key === "ArrowRight" || event.key === "ArrowDown" ? 1 : event.key === "ArrowLeft" || event.key === "ArrowUp" ? -1 : 0
  if (step === 0) return
  const buttons = [...event.currentTarget.querySelectorAll<HTMLButtonElement>("button:not(:disabled)")]
  const index = buttons.findIndex((button) => button === document.activeElement)
  if (index < 0) return
  event.preventDefault()
  buttons[(index + step + buttons.length) % buttons.length]?.focus()
}

export function NewSessionComposer(props: { readonly meeting: MeetingWorkspace; readonly onMeeting: (id: string) => void; readonly workspaceID?: string; readonly onOpenSession?: (sessionID: string) => void; readonly repositoryRequired?: boolean; readonly onCreated: (sessionID: string) => void; readonly onWorkspaceChange?: (workspaceID: string | undefined) => void; readonly registerPaletteModel?: (binding: PaletteModelBinding) => () => void }): JSX.Element {
  const remote = useRemote()
  const helperId = `new-session-helper-${crypto.randomUUID()}`
  const [workspaceID, setWorkspaceID] = createSignal("")
  const [text, setText] = createSignal("")
  const [folderPickerOpen, setFolderPickerOpen] = createSignal(false)
  let folderPickerTrigger: HTMLButtonElement | undefined
  let mounted = true
  onCleanup(() => mounted = false)
  const state = () => remote.state()
  const creation = () => state().sessionCreation
  const device = () => state().devices.find((entry) => entry.id === state().activeDeviceID)
  const connected = () => state().transport.kind === "open" && state().connection.kind === "connected"
  const listed = createRemoteQuery(remote.store.queryClient, () => remote.queries.workspaces(remote.scope(), connected()))
  const workspaces = () => listed().data ?? []
  const workspaceStatus = () => listed().isFetching ? "loading" : listed().isError ? "error" : listed().isSuccess ? "ready" : "idle"
  const workspace = () => workspaces().find((item) => item.id === workspaceID())
  const previewWorkspace = createMemo(() => {
    if (workspace() || props.workspaceID !== undefined || !connected()) return undefined
    const selected = workspaces().find((item) => item.id === state().selectedWorkspaceID)
    return selected?.id ?? workspaces()[0]?.id
  })
  const labels = () => workspaceLabels(workspaces())
  const selectedWorkspaceName = () => {
    const selected = workspace()
    return selected ? labels().get(selected.id) ?? selected.name ?? "Repository" : undefined
  }
  const originUnavailable = () => props.workspaceID !== undefined && workspaceStatus() === "ready" && !workspace()
  const repositoryRequired = () => props.repositoryRequired !== false
  const holdRepository = () => workspaceID() !== "" || props.workspaceID !== undefined
  const baseDisplay = () => newSessionDisplayView({
    connected: connected(),
    workspaceStatus: workspaceStatus(),
    workspaceCount: workspaces().length,
    selectedWorkspaceName: selectedWorkspaceName(),
    originUnavailable: originUnavailable(),
    repositoryRequired: repositoryRequired() || holdRepository() && workspaceStatus() === "error",
    errorMessage: listed().error?.message,
    creating: !!creation(),
  })
  const display = () => {
    const base = baseDisplay()
    const status = workspaceStatus()
    if (!connected() || !holdRepository() || (status !== "idle" && status !== "loading")) return base
    const message = "Checking the selected repository. Your draft stays here."
    return { ...base, sendBlocked: true, sendBlockedReason: message, message }
  }
  const disabled = () => display().sendBlocked

  createEffect(() => props.onWorkspaceChange?.(workspace()?.id))
  onCleanup(() => props.onWorkspaceChange?.(undefined))

  createEffect(() => {
    if (props.workspaceID !== undefined) { setWorkspaceID(props.workspaceID); return }
    if (workspaceStatus() === "ready" && workspaceID() && !workspace()) setWorkspaceID("")
  })
  const create = async (submission: ComposerSubmission) => {
    if (disabled()) return false
    const selectedID = workspace()?.id
    if (submission.kind === "promptGenerate") {
      const previous = remote.state().activeSessionID
      const accepted = await remote.store.requestPromptGenerate({
        mode: submission.input.mode ?? "start",
        intent: submission.input.intent ?? "",
        memory: submission.input.memory ?? [],
        ...(selectedID ? { workspaceID: selectedID } : {}),
        ...(submission.input.agent ? { agent: submission.input.agent } : {}),
        ...(submission.input.model ? { model: submission.input.model } : {}),
      })
      const created = remote.state().activeSessionID
      if (mounted && created && created !== previous) props.onCreated(created)
      return accepted
    }
    if (submission.kind !== "prompt" && submission.kind !== "command") return false
    const prompt = submission.kind === "command"
      ? { command: submission.input.command, ...(submission.input.arguments ? { arguments: submission.input.arguments } : {}), ...(submission.input.files ? { files: submission.input.files } : {}), ...(submission.input.agents ? { agents: submission.input.agents } : {}) }
      : submission.input.text || submission.input.files?.length ? { text: submission.input.text, ...(submission.input.files ? { files: submission.input.files } : {}), ...(submission.input.agents ? { agents: submission.input.agents } : {}), ...(submission.input.skills ? { skills: submission.input.skills } : {}) } : undefined
    const sessionID = await remote.store.createSession({ ...(selectedID ? { workspaceID: selectedID } : {}), ...(submission.input.agent ? { agent: submission.input.agent } : {}), ...(submission.input.model ? { model: submission.input.model } : {}), ...(prompt ? { prompt } : {}) })
    if (mounted && sessionID) props.onCreated(sessionID)
    return sessionID !== undefined
  }
  const recent = createMemo(() => recentSessionCards(state().sessions, sessionProjectLabel, Date.now()))
  const greeting = landingGreeting(new Date().getHours())
  const suggest = (suggestion: string) => {
    setText(suggestion)
    queueMicrotask(() => {
      const field = document.querySelector<HTMLTextAreaElement>(".new-session-composer .composer__input")
      field?.focus()
      field?.setSelectionRange(field.value.length, field.value.length)
    })
  }
  const retry = async () => {
    const sessionID = await remote.store.retrySessionCreation()
    if (mounted && sessionID) props.onCreated(sessionID)
  }
  return <section class="new-session-composer landing" aria-label="New chat">
    <LivingCanvas />
    <div class="new-session-composer__header">
      <div class="landing__identity"><Icon name="terminal" size={14} /><strong><Show when={device()} fallback="Remote workspace">{(host) => remote.deviceName(host())}</Show></strong><Show when={connected()}><span>Connected</span></Show></div>
      <h2 class="new-session-composer__headline"><span class="landing__greeting">{greeting}</span> <span class="landing__ask">What shall we build?</span></h2>
      <Show when={workspaceStatus() === "ready"}>
        <span class="new-session-composer__repository-count">{workspaces().length} {workspaces().length === 1 ? "repository" : "repositories"}</span>
      </Show>
    </div>
    <div class="new-session-composer__surface">
      <div class="new-session-composer__repository" classList={{ "new-session-composer__repository--required": display().repositoryHighlight, "new-session-composer__repository--selected": Boolean(workspace()) }}>
        <Show when={workspaceStatus() === "loading" && !workspace()} fallback={<ComposerPicker label="Repository" icon="folder" placeholder={display().repositoryPlaceholder} value={workspaceID()} options={workspaces().map((item) => ({ value: item.id, label: labels().get(item.id) ?? item.name ?? "Repository" }))} disabled={!connected() || props.workspaceID !== undefined || workspaces().length === 0} required={repositoryRequired()} describedBy={helperId} badge={display().repositoryHighlight ? "Required" : undefined} onChange={setWorkspaceID} />}>
          <LoadingPlaceholder kind="repository" label="Loading previously opened repositories…" />
        </Show>
        <Show when={props.workspaceID === undefined}>
          <button
            ref={folderPickerTrigger}
            type="button"
            class="new-session-composer__browse"
            aria-label="Browse folder on connected machine"
            data-tooltip="Open any folder…"
            disabled={!connected() || !!creation()}
            onClick={() => setFolderPickerOpen(true)}
          >
            <Icon name="folder" size={16} />
          </button>
        </Show>
        <button type="button" class="new-session-composer__refresh" classList={{ "new-session-composer__refresh--primary": display().refreshHighlight }} aria-label="Refresh repositories" data-tooltip="Refresh repositories" disabled={!connected() || workspaceStatus() === "loading"} onClick={() => void listed().refetch()}><Icon name="refresh" /></button>
        <NewMeeting meeting={props.meeting} onOpen={props.onMeeting} disabled={!connected() || !!creation()} workspaceID={workspace()?.id ?? previewWorkspace()} workspaces={workspaces().map(item => ({ value: item.id, label: labels().get(item.id) ?? item.name ?? "Repository" }))} />
      </div>
      <RemotePathPicker
        open={folderPickerOpen()}
        mode="directory"
        registerWorkspace
        confirmLabel="Use folder"
        returnFocus={folderPickerTrigger}
        onClose={() => setFolderPickerOpen(false)}
        onSelect={(selection: PathSelection) => {
          setFolderPickerOpen(false)
          if (selection.workspaceID) {
            setWorkspaceID(selection.workspaceID)
            remote.store.selectWorkspace(selection.workspaceID)
          }
          void listed().refetch()
        }}
      />
      <MiniComposer phoneSummary registerPaletteModel={props.registerPaletteModel} modelPreviewWorkspaceID={previewWorkspace()} target={workspace() ? { workspaceID: workspaceID() } : undefined} text={text()} onText={setText} disabled={!!creation()} sendDisabled={disabled()} sendDescription={display().sendBlockedReason} allowEmpty onSubmit={create} />
    </div>
    <p id={helperId} class="field__hint new-session-composer__helper" classList={{ "new-session-composer__helper--blocked": display().repositoryHighlight || display().refreshHighlight }} role={display().messageTone}>
      {display().message}<Show when={originUnavailable()}> <Link to="/remote" class="text-link">Choose another repository</Link>.</Show>
    </p>
    <Show when={workspaces().length > 0 && props.workspaceID === undefined}>
      <section class="landing-workspaces" aria-labelledby={`${helperId}-workspaces`}>
        <h3 id={`${helperId}-workspaces`}>Choose workspace</h3>
        <ul onKeyDown={moveBetween}><For each={workspaces()}>{(item) => <li>
          <button type="button" aria-pressed={workspaceID() === item.id} disabled={!connected() || !!creation()} onClick={() => setWorkspaceID(item.id)}>
            <Icon name={workspaceID() === item.id ? "check" : "folder"} size={16} />
            <span>{labels().get(item.id) ?? item.name ?? "Repository"}</span>
          </button>
        </li>}</For></ul>
      </section>
    </Show>
    <section class="landing-prompts" aria-labelledby={`${helperId}-starters`}>
      <header><h3 id={`${helperId}-starters`}>Starter prompts</h3><span>Fill draft</span></header>
      <ul class="landing-starters" data-stagger aria-label="Suggestions" onKeyDown={moveBetween}>
      <For each={LANDING_SUGGESTIONS}>{(suggestion) => <li><button type="button" class="landing-starter" data-tone={suggestion.tone} disabled={!!creation()} onClick={() => suggest(suggestion.title)}>
        <span class="landing-starter__kind" aria-hidden="true"><Icon name={starterIcons[suggestion.kind]} size={16} /><span>{suggestion.kind}</span></span>
        <span class="landing-starter__title">{suggestion.title}</span>
        <span class="landing-starter__hint">{suggestion.hint}</span>
      </button></li>}</For>
      </ul>
    </section>
    <Show when={props.onOpenSession !== undefined}>
      <section class="landing-recent" aria-labelledby={`${helperId}-recent`}>
        <header class="landing-recent__head"><h3 id={`${helperId}-recent`} class="landing-recent__heading">Recent</h3><Show when={recent().length > 0}><span class="landing-recent__count">{recent().length === 1 ? "1 session" : `${recent().length} sessions`}</span></Show><Link class="landing-recent__all" to="/remote/sessions">View all<Icon name="arrow-right" size={14} /></Link></header>
        <Show when={recent().length > 0} fallback={<p class="landing-recent__empty">Your recent Sessions will gather here.</p>}><ul class="landing-recent__list" onKeyDown={moveBetween}>
          <For each={recent()}>{(card) => <li><button type="button" class="landing-card" data-status={card.status} onClick={() => props.onOpenSession?.(card.id)}>
            <span class="landing-card__title">{card.title}</span>
            <span class="landing-card__meta"><span class="landing-card__workspace">{card.workspace}</span><span class="landing-card__time">{card.time}</span></span>
            <span class="sheet-status" data-status={card.status === "unreported" ? undefined : card.status}><span class="sheet-status__dot" aria-hidden="true" /><span>{card.statusLabel}</span></span>
          </button></li>}</For>
        </ul></Show>
      </section>
    </Show>
    <Show when={creation()?.status === "creating"}><p role="status">Creating session…</p></Show>
    <Show when={creation()?.status === "unknown" || creation()?.status === "failed"}><div class="new-session__outcome" classList={{ "new-session__outcome--unknown": creation()?.status === "unknown" }} role="alert">
      <p>{creation()?.message ?? "Session creation failed."}</p>
      <Show when={creation()?.status === "unknown"}><p>The session may already exist. Check Sessions before dismissing.</p></Show>
      <button class="button button--primary" type="button" disabled={!connected()} onClick={() => void retry()}>Retry</button>
      <button class="button button--secondary" type="button" onClick={() => remote.store.dismissSessionCreation()}>{creation()?.status === "unknown" ? "Dismiss" : "Choose another repository"}</button>
    </div></Show>
  </section>
}
