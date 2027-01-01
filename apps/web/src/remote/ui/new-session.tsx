import { For, Show, createEffect, createMemo, createSignal, on, onCleanup, type JSX } from "solid-js"
import { useRemote } from "../context"
import { createRemoteQuery } from "../query"
import { newSessionDisplayView, sessionProjectLabel, workspaceLabels } from "../view-model"
import { applyNewSessionFocusSuggestion, contextualFocusSuggestions, landingActiveRows, landingGreeting, recentSessionCards } from "./landing-model"
import { MiniComposer, type ComposerSubmission } from "./composer"
import { ComposerMemoryContext, useComposerMemory } from "./composer-memory"
import type { PhoneComposerOptions } from "./phone/editor"
import { ComposerPicker } from "./composer-picker"
import { Icon } from "../../ui/icon"
import { Link } from "../../ui/link"
import { LoadingPlaceholder } from "./loading"
import { RemotePathPicker, type PathSelection } from "./path-picker"
import type { PaletteModelBinding } from "./command-palette-model"
import { moveBetween, WorkspaceOverview } from "./workspace-overview"

export { WorkspaceOverview }

const starterIcons = { Orient: "list", Fix: "code", Review: "shield", Test: "terminal" } as const

export function NewSessionButton(props: { readonly disabled: boolean; readonly onClick: () => void; readonly labeled?: boolean; readonly newChat?: boolean; readonly workspace?: string; readonly secondary?: boolean }): JSX.Element {
  const label = () => props.workspace ? `New chat in ${props.workspace}` : "New chat"
  return <button type="button" class={`button ${props.secondary ? "button--secondary" : "button--primary"} button--small new-session__trigger${props.labeled ? " new-session__trigger--labeled" : ""}`} aria-label={label()} data-tooltip={props.labeled ? undefined : label()} disabled={props.disabled} onClick={() => props.onClick()}><Icon name="plus" size={20} /><Show when={props.labeled}><span>{label()}</span><Show when={props.newChat}><kbd>⌘ N</kbd></Show></Show></button>
}

function revealFocused(event: FocusEvent) {
  if (event.target instanceof HTMLElement) event.target.scrollIntoView({ block: "nearest", inline: "nearest" })
}

export function NewSessionComposer(props: { readonly phone?: PhoneComposerOptions; readonly view?: "focus" | "board" | "timeline"; readonly workspaceID?: string; readonly onOpenSession?: (sessionID: string) => void; readonly repositoryRequired?: boolean; readonly onCreated: (sessionID: string) => void; readonly onWorkspaceChange?: (workspaceID: string | undefined) => void; readonly registerPaletteModel?: (binding: PaletteModelBinding) => () => void }): JSX.Element {
  const remote = useRemote()
  const helperId = `new-session-helper-${crypto.randomUUID()}`
  const memory = useComposerMemory()
  const [origin, setOrigin] = createSignal(props.workspaceID)
  const workspaceID = () => origin() ?? (props.phone ? "" : memory.repository())
  const setWorkspaceID = memory.chooseRepository
  const draftTarget = () => {
    const workspaceID = origin()
    return workspaceID ? { workspaceID } : undefined
  }
  const target = () => workspaceID() ? { workspaceID: workspaceID() } : undefined
  const text = () => memory.text(draftTarget())
  const setText = (value: string | ((draft: string) => string)) => memory.write(draftTarget(), typeof value === "string" ? value : value(text()))
  const [folderPickerOpen, setFolderPickerOpen] = createSignal(false)
  let folderPickerTrigger: HTMLButtonElement | undefined
  let mounted = true
  onCleanup(() => mounted = false)
  const state = () => remote.state()
  const creation = () => state().sessionCreation
  const connected = () => state().transport.kind === "open" && state().connection.kind === "connected"
  const listed = createRemoteQuery(remote.store.queryClient, () => remote.queries.workspaces(remote.scope(), connected()))
  const workspaces = () => listed().data ?? []
  const workspaceStatus = () => listed().isFetching ? "loading" : listed().isError ? "error" : listed().isSuccess ? "ready" : "idle"
  const workspace = () => workspaces().find((item) => item.id === workspaceID())
  const previewWorkspace = createMemo(() => {
    if (workspaceID() || props.workspaceID !== undefined || !connected()) return undefined
    const selected = workspaces().find((item) => item.id === state().selectedWorkspaceID)
    return selected?.id ?? workspaces()[0]?.id
  })
  const labels = () => workspaceLabels(workspaces())
  const selectedWorkspaceName = () => {
    const selected = workspace()
    return selected ? labels().get(selected.id) ?? selected.name ?? "Repository" : undefined
  }
  const repositoryRequired = () => props.repositoryRequired !== false
  const holdRepository = () => workspaceID() !== "" || props.workspaceID !== undefined
  const originUnavailable = () => holdRepository() && workspaceStatus() === "ready" && !workspace()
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

  createEffect(on([() => props.workspaceID, () => props.phone?.nav.sheet()?.id], ([id], previous) => {
    if (id === origin()) return
    if (previous?.[1] === "spaces") memory.moveLanding(draftTarget(), id ? { workspaceID: id } : undefined)
    setOrigin(id)
  }, { defer: true }))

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
    const attempt = memory.beginCreation(draftTarget())
    const sessionID = await remote.store.createSession({ ...(selectedID ? { workspaceID: selectedID } : {}), ...(submission.input.agent ? { agent: submission.input.agent } : {}), ...(submission.input.model ? { model: submission.input.model } : {}), ...(prompt ? { prompt } : {}) })
    if (sessionID) memory.finishCreation(attempt)
    else if (!creation()) memory.dismissCreation()
    if (mounted && sessionID) props.onCreated(sessionID)
    return sessionID !== undefined
  }
  const recent = createMemo(() => recentSessionCards(state().sessions, sessionProjectLabel, Date.now()))
  const activeCount = createMemo(() => landingActiveRows({
    tasks: state().team?.tasks,
    shells: state().team?.shells,
    sessions: state().sessions,
    activeRunningSessionID: state().view?.status === "running" ? state().view?.id : undefined,
    activeRunningStartedAt: state().view?.status === "running" ? state().view?.executionStarted : undefined,
    workspaceLabel: sessionProjectLabel,
  }).length)
  const hasWorkspace = () => workspace() !== undefined || workspaces().length > 0
  const suggestions = createMemo(() => contextualFocusSuggestions({
    selected: false,
    activeCount: activeCount(),
    hasWorkspace: hasWorkspace(),
  }))
  const suggestionContext = () => activeCount() > 0 ? "running" : hasWorkspace() ? "workspace" : "empty"
  const greeting = landingGreeting(new Date().getHours())
  const suggest = (suggestion: string) => {
    if (!applyNewSessionFocusSuggestion({ creating: !!creation(), suggestion, updateDraft: (updater) => { setText(updater) } })) return
    queueMicrotask(() => {
      const field = document.querySelector<HTMLTextAreaElement>(".new-session-composer .composer__input")
      field?.focus()
      field?.setSelectionRange(field.value.length, field.value.length)
    })
  }
  const retry = async () => {
    const sessionID = await remote.store.retrySessionCreation()
    if (sessionID) memory.finishCreation()
    if (mounted && sessionID) props.onCreated(sessionID)
  }
  const dismiss = () => {
    remote.store.dismissSessionCreation()
    if (!creation()) memory.dismissCreation()
  }
  const composer = () => <ComposerMemoryContext.Provider value={memory}>
    <MiniComposer phone={props.phone} registerPaletteModel={props.registerPaletteModel} modelPreviewWorkspaceID={previewWorkspace()} target={target()} allowEmpty draftKey={memory.scope(draftTarget())} text={text()} onText={setText} disabled={!!creation()} sendDisabled={disabled()} sendDescription={display().sendBlockedReason} onSubmit={create} />
  </ComposerMemoryContext.Provider>
  const status = () => <>
      <Show when={creation()?.status === "creating"}><p role="status">Creating session…</p></Show>
      <Show when={creation()?.status === "unknown" || creation()?.status === "failed"}><div class="new-session__outcome" classList={{ "new-session__outcome--unknown": creation()?.status === "unknown" }} role="alert">
        <p>{creation()?.message ?? "Session creation failed."}</p>
        <Show when={creation()?.status === "unknown"}><p>The session may already exist. Check Sessions before dismissing.</p></Show>
        <button class="button button--primary" type="button" disabled={!connected()} onClick={() => void retry()}>Retry</button>
        <button class="button button--secondary" type="button" onClick={dismiss}>{creation()?.status === "unknown" ? "Dismiss" : "Choose another repository"}</button>
      </div></Show>
  </>
  if (props.phone) return <div class="phone-new-chat">
    {status()}
    <Show when={disabled() && !creation()}><button type="button" onClick={() => props.phone?.nav.showSheet("spaces")}>{display().message}</button></Show>
    {composer()}
  </div>
  return <section class="new-session-composer landing" aria-label="New chat">
    <div class="landing__body">
      <WorkspaceOverview view={props.view} repositoryCount={workspaceStatus() === "ready" ? workspaces().length : undefined} onOpenSession={props.onOpenSession} />
      <Show when={workspaces().length > 0 && props.workspaceID === undefined}>
        <section class="landing-workspaces" aria-labelledby={`${helperId}-workspaces`}>
          <h3 id={`${helperId}-workspaces`}>Choose workspace</h3>
          <ul onKeyDown={moveBetween} onFocusIn={revealFocused}><For each={workspaces()}>{(item) => <li>
            <button type="button" aria-pressed={workspaceID() === item.id} disabled={!connected() || !!creation()} onClick={() => setWorkspaceID(item.id)}>
              <Icon name={workspaceID() === item.id ? "check" : "folder"} size={16} />
              <span>{labels().get(item.id) ?? item.name ?? "Repository"}</span>
            </button>
          </li>}</For></ul>
        </section>
      </Show>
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
    </div>
    <div class="landing__dock">
      <ul class="landing-starters" data-context={suggestionContext()} role="group" aria-label="Starting points" onKeyDown={moveBetween} onFocusIn={revealFocused}>
        <For each={suggestions()}>{(suggestion) => <li><button type="button" class="landing-starter" data-tone={suggestion.tone} disabled={!!creation()} onClick={() => suggest(suggestion.title)}>
          <span class="landing-starter__kind" aria-hidden="true"><Icon name={starterIcons[suggestion.kind]} size={14} /></span>
          <span class="landing-starter__title">{suggestion.title}</span>
        </button></li>}</For>
      </ul>
      <div class="new-session-composer__surface">
        <div class="new-session-composer__repository" classList={{ "new-session-composer__repository--required": display().repositoryHighlight, "new-session-composer__repository--selected": Boolean(workspace()) }}>
          <Show when={workspaceStatus() === "loading" && !workspace()} fallback={<ComposerPicker label="Repository" icon="folder" placeholder={display().repositoryPlaceholder} value={workspaceID()} options={workspaces().map((item) => ({ value: item.id, label: labels().get(item.id) ?? item.name ?? "Repository" }))} disabled={!connected() || !!creation() || props.workspaceID !== undefined || workspaces().length === 0} required={repositoryRequired()} describedBy={helperId} badge={display().repositoryHighlight ? "Required" : undefined} onChange={setWorkspaceID} />}>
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
          <Show when={workspaceStatus() === "ready"}>
            <span class="new-session-composer__repository-count">{workspaces().length} {workspaces().length === 1 ? "repository" : "repositories"}</span>
          </Show>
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
          }}
        />
        {composer()}
      </div>
      <p id={helperId} class="field__hint new-session-composer__helper" classList={{ "new-session-composer__helper--blocked": display().repositoryHighlight || display().refreshHighlight }} role={display().messageTone}>
        {greeting} {display().message}<Show when={originUnavailable()}>
          <Show when={props.workspaceID === undefined} fallback={<Link to="/remote" class="text-link">Choose another repository</Link>}>
            <button type="button" class="text-link" onClick={() => setWorkspaceID("")}>{repositoryRequired() ? "Clear unavailable repository" : "Continue without a repository"}</button>
          </Show>
        </Show>
      </p>
      {status()}
    </div>
  </section>
}
