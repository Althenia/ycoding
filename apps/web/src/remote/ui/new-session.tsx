import { For, Show, createEffect, createMemo, createSignal, onCleanup, type JSX } from "solid-js"
import { useRemote } from "../context"
import { createRemoteQuery } from "../query"
import { newSessionDisplayView, sessionProjectLabel, workspaceLabels } from "../view-model"
import { LANDING_SUGGESTIONS, formatElapsed, landingActiveRows, landingEmptyState, landingFocusSummary, landingGreeting, recentSessionCards, type LandingActiveRow } from "./landing-model"
import { MiniComposer, type ComposerSubmission } from "./composer"
import { ComposerPicker } from "./composer-picker"
import { Icon } from "../../ui/icon"
import { Link } from "../../ui/link"
import { LoadingPlaceholder } from "./loading"
import { RemotePathPicker, type PathSelection } from "./path-picker"
import type { PaletteModelBinding } from "./command-palette-model"
import "./landing.css"

const starterIcons = { Orient: "list", Fix: "code", Review: "shield", Test: "terminal" } as const
const groupOrder = ["Subagent", "Shell", "Session"] as const
const groupTitles = { Subagent: "Subagents", Shell: "Shells", Session: "Sessions" } as const
const groupIcons = { Subagent: "cpu", Shell: "terminal", Session: "chat" } as const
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

function FocusScenery(): JSX.Element {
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

function revealFocused(event: FocusEvent) {
  if (event.target instanceof HTMLElement) event.target.scrollIntoView({ block: "nearest", inline: "nearest" })
}

export function WorkspaceOverview(props: {
  readonly view?: "focus" | "board" | "timeline"
  readonly selected?: boolean
  readonly repositoryCount?: number
  readonly onOpenSession?: (sessionID: string) => void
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
    workspaceLabel: sessionProjectLabel,
  }))
  const groupedActive = createMemo(() =>
    groupOrder
      .map((group) => ({ group, rows: activeRows().filter((row) => row.group === group) }))
      .filter((entry) => entry.rows.length > 0),
  )
  createEffect(() => {
    if (emptyView() || !activeRows().some(row => row.running)) return
    const timer = setInterval(() => {
      if (!document.hidden) setNow(Date.now())
    }, 1_000)
    onCleanup(() => clearInterval(timer))
  })
  const summary = createMemo(() => landingFocusSummary({
    connected: connected(),
    connectionDetail: state().connection.kind === "offline" ? "Machine offline" : state().connection.kind === "connecting" || state().connection.kind === "loading" ? "Connecting to machine…" : undefined,
    repositoryCount: props.repositoryCount,
    sessionCount: connected() && !props.selected ? rootSessions().length : undefined,
    activeCount: activeRows().length,
    machineName: machineName(),
  }))
  const renderActiveRow = (row: LandingActiveRow) => (
    <li class="landing-task-row">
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
          <time>{row.running ? formatElapsed(now() - row.startedAt) : row.statusLabel}</time>
          <Icon name="chevron-right" size={14} />
        </span>
      </button>
    </li>
  )

  return <>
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
      <Show when={emptyView()} fallback={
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
      }>{(panel) =>
        <section class="landing-view-empty" aria-labelledby={`${helperId}-empty-view`}>
          <header class="landing-view-empty__head">
            <h3 id={`${helperId}-empty-view`}>{panel().heading}</h3>
            <p>{props.selected ? panel().lanes.length ? "Send a message to start this board." : "Your first message will start this timeline." : panel().detail}</p>
          </header>
          <Show when={panel().lanes.length > 0}>
            <ul class="landing-view-empty__lanes" aria-label="Board columns">
              <For each={panel().lanes}>{(lane) => <li><span>{lane}</span></li>}</For>
            </ul>
          </Show>
        </section>
      }</Show>
  </>
}

export function NewSessionComposer(props: { readonly view?: "focus" | "board" | "timeline"; readonly workspaceID?: string; readonly onOpenSession?: (sessionID: string) => void; readonly repositoryRequired?: boolean; readonly onCreated: (sessionID: string) => void; readonly onWorkspaceChange?: (workspaceID: string | undefined) => void; readonly registerPaletteModel?: (binding: PaletteModelBinding) => () => void }): JSX.Element {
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
      <ul class="landing-starters" role="group" aria-label="Starting points" onKeyDown={moveBetween} onFocusIn={revealFocused}>
        <For each={LANDING_SUGGESTIONS}>{(suggestion) => <li><button type="button" class="landing-starter" data-tone={suggestion.tone} disabled={!!creation()} onClick={() => suggest(suggestion.title)}>
          <span class="landing-starter__kind" aria-hidden="true"><Icon name={starterIcons[suggestion.kind]} size={14} /></span>
          <span class="landing-starter__title">{suggestion.title}</span>
        </button></li>}</For>
      </ul>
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
        <MiniComposer phoneSummary registerPaletteModel={props.registerPaletteModel} modelPreviewWorkspaceID={previewWorkspace()} target={workspace() ? { workspaceID: workspaceID() } : undefined} text={text()} onText={setText} disabled={!!creation()} sendDisabled={disabled()} sendDescription={display().sendBlockedReason} allowEmpty onSubmit={create} />
      </div>
      <p id={helperId} class="field__hint new-session-composer__helper" classList={{ "new-session-composer__helper--blocked": display().repositoryHighlight || display().refreshHighlight }} role={display().messageTone}>
        {greeting} {display().message}<Show when={originUnavailable()}> <Link to="/remote" class="text-link">Choose another repository</Link>.</Show>
      </p>
      <Show when={creation()?.status === "creating"}><p role="status">Creating session…</p></Show>
      <Show when={creation()?.status === "unknown" || creation()?.status === "failed"}><div class="new-session__outcome" classList={{ "new-session__outcome--unknown": creation()?.status === "unknown" }} role="alert">
        <p>{creation()?.message ?? "Session creation failed."}</p>
        <Show when={creation()?.status === "unknown"}><p>The session may already exist. Check Sessions before dismissing.</p></Show>
        <button class="button button--primary" type="button" disabled={!connected()} onClick={() => void retry()}>Retry</button>
        <button class="button button--secondary" type="button" onClick={() => remote.store.dismissSessionCreation()}>{creation()?.status === "unknown" ? "Dismiss" : "Choose another repository"}</button>
      </div></Show>
    </div>
  </section>
}
