import { CONVERSATION_FIND_EVENT } from "./conversation-find"
import { For, Show, createContext, createEffect, createMemo, createSignal, onCleanup, onMount, useContext, type JSX } from "solid-js"
import { Portal } from "solid-js/web"
import { Icon, type IconName } from "../../ui/icon"
import { visualViewportFrame, watchVisualViewport } from "../../ui/visual-viewport"
import { Modal } from "../../ui/modal"
import { useTheme } from "../../theme/theme-store"
import { availableCommands, catalogKey, type CatalogTarget, type ModelOption } from "../catalog"
import { useRemote } from "../context"
import type { AtelierView } from "./atelier-view"
import { workspaceLabels } from "../view-model"
import {
  filterPaletteActions,
  highlightSegments,
  paletteActions,
  paletteSections,
  type PaletteAction,
  type PaletteContext,
  type PaletteGroup,
  type PaletteModelBinding,
} from "./command-palette-model"
import { filterModelOptions, modelSelectionKey, orderedModelOptions, pickModelOption, profileForModel, type ModelPickerOption } from "./composer-logic"
import type { AutonomyMode } from "../autonomy"
import type { NotificationInbox } from "./notifications"
import { connectionStatusView, type RemoteView } from "./shell-model"
import { COMMAND_PALETTE_EVENT } from "./status-footer"
import "./notifications.css"
import "./command-palette.css"

const sessionLimit = 25
const maxFocusFrames = 30

const groupIcons: Record<PaletteGroup, IconName> = {
  Session: "message-square",
  Commands: "terminal",
  Skills: "sparkles",
  Navigation: "arrow-right",
  Settings: "settings",
  Account: "user",
}

export type PaletteHandlers = {
  readonly go: (view: "new" | "sessions" | "session" | "projects" | "usage" | "settings") => void
  readonly openSession: (sessionID: string) => void
  readonly openTeam: () => void
  readonly find?: () => void
  readonly atelierView: (view: AtelierView) => void
  readonly draft: (text: string) => void
  readonly approvalMode: (mode: AutonomyMode, sessionID: string) => void
  readonly connectProvider: (target: CatalogTarget, returnFocus: HTMLElement) => void
  readonly dotsConnection: (returnFocus: HTMLElement) => void
  readonly onReturnToIndex?: () => void
}

/**
 * The header control and modal that list every action available in the current view.
 * Ctrl or Cmd+K opens it anywhere; Ctrl+P opens it outside text fields, where macOS binds it
 * to cursor movement. Cmd+P stays the browser's print shortcut. Actions that
 * need text (a goal, a configured command's arguments) fill the composer draft and focus
 * it instead of asking for the text inside the palette.
 */
type PaletteProps = {
  readonly inbox: NotificationInbox
  readonly view: RemoteView
  readonly canCreateSession: boolean
  readonly sessionSelected: boolean
  readonly managedChild: boolean
  readonly hasTeam: boolean
  readonly atelierView?: AtelierView
  readonly workspaceID?: string
  readonly modelBinding?: PaletteModelBinding
  readonly handlers: PaletteHandlers
  readonly pageHost?: HTMLElement
}

const PaletteRegistration = createContext<(binding: PaletteProps) => void>()

export function WorkspacePalette(props: { readonly children: JSX.Element }) {
  const [binding, setBinding] = createSignal<PaletteProps>()
  const register = (active: PaletteProps) => {
    setBinding(active)
    onCleanup(() => setBinding(current => current === active ? undefined : current))
  }
  return <PaletteRegistration.Provider value={register}>
    {props.children}
    <Show when={binding()}>{current => <Palette {...current()} />}</Show>
  </PaletteRegistration.Provider>
}

export function CommandPalette(props: PaletteProps) {
  const register = useContext(PaletteRegistration)
  if (!register) throw new Error("Command palette requires a workspace")
  register(props)
  return null
}

function Palette(props: PaletteProps): JSX.Element {
  const remote = useRemote()
  const theme = useTheme()
  const [open, setOpen] = createSignal(false)
  const [closing, setClosing] = createSignal(false)
  const [generation, setGeneration] = createSignal(1)
  const [modelView, setModelView] = createSignal(false)
  const [modelScope, setModelScope] = createSignal<string>()
  const [catalogView, setCatalogView] = createSignal(false)
  let opener: HTMLElement | undefined
  const fallbackOpener = () => {
    const field = opener instanceof HTMLTextAreaElement && document.querySelector<HTMLTextAreaElement>(".phone-compose .composer__input, .composer-resident:not([inert]) .composer__input")
    if (field && !field.closest("[inert]") && field.getClientRects().length) return field
    return [...document.querySelectorAll<HTMLElement>(".app-header__palette, .phone__heading, .phone__scroll")].find(node => !node.closest("[inert]") && node.getClientRects().length > 0) ?? document.body
  }
  const liveOpener = () => opener && opener.isConnected && !opener.closest("[inert]") ? opener : fallbackOpener()
  let requestClose: (() => void) | undefined
  let returningToIndex = false

  onMount(() => {
    const root = document.documentElement
    const release = watchVisualViewport((viewport) => {
      const frame = visualViewportFrame(viewport)
      if (!frame) {
        root.style.removeProperty("--command-palette-top")
        root.style.removeProperty("--command-palette-height")
        return
      }
      root.style.setProperty("--command-palette-top", `${frame.top}px`)
      root.style.setProperty("--command-palette-height", `${frame.height}px`)
    })
    onCleanup(() => {
      release()
      root.style.removeProperty("--command-palette-top")
      root.style.removeProperty("--command-palette-height")
    })
  })

  const target = (): CatalogTarget | undefined => props.view === "/remote"
    ? props.workspaceID === undefined ? undefined : { workspaceID: props.workspaceID }
    : props.sessionSelected && remote.state().activeSessionID !== undefined ? { sessionID: remote.state().activeSessionID! } : undefined

  const context = createMemo((): PaletteContext => {
    const state = remote.state()
    const connected = state.connection.kind === "connected" && state.transport.kind === "open"
    const sessionID = props.sessionSelected ? state.activeSessionID : undefined
    const catalog = sessionID === undefined ? undefined : state.catalogs[catalogKey({ sessionID })]
    const ready = catalog?.status === "ready" ? catalog : undefined
    const labels = workspaceLabels(state.sessionGroups)
    return {
      view: props.view,
      connected,
      canCreateSession: props.canCreateSession,
      canSelectModel: target() !== undefined && state.catalogs[catalogKey(target()!)]?.status === "ready" && (props.view === "/remote" || props.view === "/remote/session"),
      canConnectProvider: target() !== undefined,
      session: sessionID === undefined ? undefined : {
        id: sessionID,
        running: state.view?.id === sessionID && state.view.status === "running",
        managedChild: props.managedChild,
        canSetApproval: state.view?.id === sessionID && state.view.autonomy !== undefined,
        ...(state.view?.id === sessionID && state.view.autonomy !== undefined
          ? { execution: state.view.autonomy.effective?.execution ?? state.view.autonomy.execution ?? "sandboxed" } : {}),
        goalActive: state.view?.id === sessionID && state.view.autonomy?.goal?.status === "active",
        ...(state.view?.id === sessionID && state.view.autonomy !== undefined
          ? { deferred: state.view.autonomy.effective?.deferred ?? state.view.autonomy.defer !== undefined } : {}),
        canRefreshInteraction: state.interaction?.status === "error",
      },
      commands: availableCommands(catalog),
      skills: ready?.skills.map((skill) => ({ id: skill.id, name: skill.name, description: skill.description })) ?? [],
      sessions: state.sessions
        .filter((session) => session.parentID === undefined)
        .slice(0, sessionLimit)
        .map((session) => ({ id: session.id, title: session.title, running: session.running, archived: session.archived })),
      devices: state.devices
        .filter((device) => device.status === "active")
        .map((device) => ({ id: device.id, name: remote.deviceName(device), online: device.online, active: device.id === state.activeDeviceID })),
      activeDeviceID: state.activeDeviceID,
      workspaces: state.sessionGroups.map((group) => ({ id: group.id, label: labels.get(group.id) ?? group.name ?? group.directory })),
      selectedWorkspaceID: state.selectedWorkspaceID,
      theme: theme.preference(),
      scheme: theme.scheme(),
      unreadNotifications: props.inbox.view().unread,
      canReconnect: connectionStatusView({
        connection: state.connection,
        transportKind: state.transport.kind,
        activeDeviceID: state.activeDeviceID,
        advertised: state.advertised.length,
        lastRelayDrop: state.lastRelayDrop,
      })?.showReconnect === true,
      hasTeam: props.hasTeam,
      ...(props.atelierView === undefined ? {} : { atelierView: props.atelierView }),
      signedIn: state.owner !== undefined,
    }
  })
  const actions = createMemo(() => paletteActions(context()))

  const actionScope = createMemo(() => JSON.stringify([remote.state().owner?.id, remote.state().activeDeviceID, remote.state().generation, props.view, target()]))
  let openedScope: string | undefined
  createEffect(() => {
    if (open() && openedScope !== actionScope()) requestClose?.()
  })
  const openPalette = (invoker?: HTMLElement, catalog = false) => {
    openedScope = actionScope()
    const active = invoker ?? document.activeElement
    opener = active instanceof HTMLElement && active !== document.body && active.isConnected ? active : fallbackOpener()
    if (closing()) setGeneration((current) => current + 1)
    returningToIndex = false
    setCatalogView(catalog)
    setOpen(true)
    setModelView(false)
    setClosing(false)
  }

  const ownsShortcut = () => document.querySelector("dialog[open]") === null
  const keydown = (event: KeyboardEvent) => {
    if (event.defaultPrevented || event.isComposing || event.keyCode === 229 || event.repeat) return
    const key = event.key.toLowerCase()
    const plain = !event.altKey && !event.shiftKey
    const opens = (key === "k" && (event.metaKey || event.ctrlKey) && plain) ||
      (key === "p" && event.ctrlKey && !event.metaKey && plain && !typingTarget(event.target))
    if (!opens) return
    if (open()) {
      event.preventDefault()
      requestClose?.()
      return
    }
    if (!ownsShortcut()) return
    event.preventDefault()
    openPalette(undefined, false)
  }
  const invoke = (event: Event) => {
    const parse = (): { readonly opener?: HTMLElement; readonly catalog: boolean } => {
      if (!(event instanceof CustomEvent)) return { catalog: false }
      const detail: unknown = event.detail
      if (detail instanceof HTMLElement) return { opener: detail, catalog: false }
      if (typeof detail === "object" && detail !== null) {
        const openerNode = Reflect.get(detail, "opener")
        return { opener: openerNode instanceof HTMLElement ? openerNode : undefined, catalog: Reflect.get(detail, "catalog") === true }
      }
      return { catalog: false }
    }
    const { opener: openerNode, catalog } = parse()
    if (open()) {
      if (catalogView() !== catalog) {
        setCatalogView(catalog)
        setModelView(false)
      }
      return
    }
    openPalette(openerNode, catalog)
  }
  window.addEventListener("keydown", keydown)
  window.addEventListener(COMMAND_PALETTE_EVENT, invoke)
  onCleanup(() => {
    window.removeEventListener("keydown", keydown)
    window.removeEventListener(COMMAND_PALETTE_EVENT, invoke)
  })

  const run = (action: PaletteAction) => {
    if ((open() ? openedScope !== actionScope() : !props.pageHost) || !actions().includes(action)) return
    const intent = action.intent
    if (intent.type === "model" && !open()) openPalette()
    if (intent.type !== "model") requestClose?.()
    switch (intent.type) {
      case "compact": void remote.store.compactSession(); return
      case "find":
        if (props.handlers.find) return props.handlers.find()
        requestAnimationFrame(() => window.dispatchEvent(new Event(CONVERSATION_FIND_EVENT)))
        return
      case "interrupt": void remote.store.interrupt(); return
      case "stopGoal": void remote.store.stopGoal(); return
      case "approvalMode": {
        const session = context().session
        if (session?.canSetApproval) props.handlers.approvalMode(intent.mode, session.id)
        return
      }
      case "execution": void remote.store.setExecution(intent.execution); return
      case "defer": void remote.store.setDefer(intent.defer); return
      case "dotsConnection": {
        const returnFocus = opener ?? fallbackOpener()
        if (returnFocus) props.handlers.dotsConnection(returnFocus)
        return
      }
      case "keepAwake": {
        const scope = remote.scope()
        if (scope) void remote.queries.toggleKeepAwake(scope)
        return
      }
      case "refreshInteraction": remote.store.refreshInteraction(); return
      case "skill": void remote.store.activateSkill(intent.skill); return
      case "draft": props.handlers.draft(intent.text); return
      case "go":
        props.handlers.go(intent.view)
        requestAnimationFrame(() => { if (document.activeElement === document.body) fallbackOpener().focus({ preventScroll: true }) })
        return
      case "openSession": props.handlers.openSession(intent.sessionID); return
      case "team": props.handlers.openTeam(); return
      case "atelierView": props.handlers.atelierView(intent.view); return
      case "device": remote.store.connect(intent.deviceID); return
      case "workspace": remote.store.selectWorkspace(intent.workspaceID); return
      case "theme": theme.setPreference(intent.preference); return
      case "scheme": theme.setScheme(intent.scheme); return
      case "readNotifications": props.inbox.markAllRead(); return
      case "model": setModelScope(modelSelectionKey(target(), remote.state().activeDeviceID, remote.state().generation)); setModelView(true); return
      case "connectProvider": {
        const current = target()
        if (current) props.handlers.connectProvider(current, opener ?? fallbackOpener())
        return
      }
      case "reconnect": {
        const deviceID = remote.state().activeDeviceID
        if (deviceID !== undefined) remote.store.connect(deviceID)
        return
      }
      case "signOut": void remote.store.logout(); return
    }
  }

  return (
    <>
      <Show when={props.pageHost} keyed>{(host) => <Portal mount={host}>
        <PaletteBody view={props.view} actions={actions()} catalog page onBack={() => {}} onClose={() => {}} onRun={run} />
      </Portal>}</Show>
      <Show when={open() || closing()}>
        <Show when={generation()} keyed>{(current) => (
          <Portal>
          <Modal
            class={catalogView() ? "overlay--dialog overlay--command-palette overlay--command-palette-catalog" : "overlay--dialog overlay--command-palette"}
            label="Command palette"
            returnFocus={liveOpener()}
            requestClose={(close) => { requestClose = close }}
            onDismiss={() => { setClosing(true); setOpen(false) }}
            onClose={() => {
              if (generation() === current) setClosing(false)
              if (returningToIndex) {
                returningToIndex = false
                props.handlers.onReturnToIndex?.()
              }
            }}
          >
            <Show when={modelView()} fallback={<PaletteBody overlayPage={!!props.pageHost} view={props.view} actions={actions()} catalog={catalogView()} onBack={() => { returningToIndex = true; requestClose?.() }} onClose={() => { returningToIndex = false; requestClose?.() }} onRun={run} />}>
              <PaletteModels models={target() ? remote.state().catalogs[catalogKey(target()!)]?.models ?? [] : []} binding={modelScope() === modelSelectionKey(target(), remote.state().activeDeviceID, remote.state().generation) ? props.modelBinding : undefined} scopeKey={modelScope()} onBack={() => setModelView(false)} />
            </Show>
          </Modal>
          </Portal>
        )}</Show>
      </Show>
    </>
  )
}

function PaletteModels(props: { readonly models: readonly ModelOption[]; readonly binding?: PaletteModelBinding; readonly scopeKey?: string; readonly onBack: () => void }): JSX.Element {
  const [query, setQuery] = createSignal("")
  const [active, setActive] = createSignal(0)
  const binding = () => props.binding?.key === props.scopeKey ? props.binding : undefined
  const ordered = createMemo(() => orderedModelOptions(props.models, binding()?.recent() ?? [], binding()?.selected()))
  const models = createMemo(() => filterModelOptions(ordered(), binding()?.selected(), query()))
  const recentCount = createMemo(() => models().filter((item) => item.recentSelection !== undefined).length)
  let input: HTMLInputElement | undefined
  onMount(() => input?.focus())
  const choose = (item: ModelPickerOption) => {
    const owner = binding()
    if (!owner) return
    const chosen = pickModelOption(props.models, item, owner.selected(), owner.rememberedVariant)
    if (!chosen) return
    owner.choose(chosen)
    props.onBack()
  }
  return <div class="command-palette command-palette--models" onKeyDown={(event) => { if (event.key === "Escape" && !event.isComposing) { event.preventDefault(); event.stopPropagation(); props.onBack() } }}>
    <div class="command-palette__model-head"><button type="button" class="button button--ghost" onClick={props.onBack}>Back to actions</button><strong>Choose model</strong></div>
    <label class="command-palette__search"><Icon name="search" size={16} /><input ref={input} class="command-palette__input" type="search" role="combobox" aria-label="Search models" aria-expanded="true" aria-controls="command-palette-models" aria-activedescendant={models().length ? `palette-model-${active()}` : undefined} placeholder="Search models…" value={query()} onInput={(event) => { setQuery(event.currentTarget.value); setActive(0) }} onKeyDown={(event) => {
      if (event.isComposing) return
      const next = event.key === "Home" ? 0 : event.key === "End" ? models().length - 1 : event.key === "ArrowDown" ? Math.min(active() + 1, models().length - 1) : event.key === "ArrowUp" ? Math.max(active() - 1, 0) : undefined
      if (next !== undefined) { event.preventDefault(); setActive(Math.max(0, next)); document.getElementById(`palette-model-${next}`)?.scrollIntoView({ block: "nearest" }); return }
      if (event.key === "Enter" && models()[active()]) { event.preventDefault(); choose(models()[active()]!) }
    }} /></label>
    <div id="command-palette-models" class="command-palette__list" role="listbox" aria-label="Models"><For each={models()} fallback={<p class="command-palette__empty">No matching models.</p>}>{(item, index) => {
      const profile = () => profileForModel(props.models, binding()?.selected(), item)
      return <>
        <Show when={index() === 0 || index() === recentCount() || index() > recentCount() && models()[index() - 1]?.providerID !== item.providerID}><div class="command-palette__heading">{item.recentSelection ? "Recent" : item.providerName ?? item.providerID}</div></Show>
        <button id={`palette-model-${index()}`} type="button" role="option" aria-selected={index() === active()} class="command-palette__option command-palette__model" data-active={index() === active() ? "" : undefined} disabled={!binding()} onPointerMove={() => setActive(index())} onClick={() => choose(item)}>
          <span class="command-palette__title">{item.name}</span>
          <span class="command-palette__description">{item.recentSelection ? `${item.providerName ?? item.providerID} · ` : ""}{item.speed?.base ?? item.id}{profile() ? ` · Profile ${profile()}` : ""}</span>
        </button>
      </>
    }}</For></div>
  </div>
}

function PaletteBody(props: {
  readonly view: RemoteView
  readonly actions: readonly PaletteAction[]
  readonly catalog: boolean
  readonly page?: boolean
  readonly overlayPage?: boolean
  readonly onBack: () => void
  readonly onClose: () => void
  readonly onRun: (action: PaletteAction) => void
}): JSX.Element {
  const [query, setQuery] = createSignal("")
  const [activeID, setActiveID] = createSignal<string>()
  const filtered = () => query().trim().length > 0
  const ranked = () => query().toLowerCase().split(/\s+/).some((term) => term.replace(/^[/$]/, "").length > 0)
  const results = createMemo(() => filterPaletteActions(props.actions, query()))
  const sections = createMemo(() => paletteSections(results(), props.view, ranked()))
  const flat = createMemo(() => sections().flatMap((section) => section.actions))
  const prefix = () => props.overlayPage ? "command-palette-dialog" : "command-palette"
  const optionId = (action: PaletteAction) => `${prefix()}-option-${action.id}`
  const activeAction = () => flat().find((action) => action.id === activeID())
  const activePosition = () => Math.max(flat().findIndex((action) => action.id === activeID()), 0)
  let previousActions = props.actions
  let scrollAnchor: { readonly id: string; readonly top: number } | undefined
  let list: HTMLDivElement | undefined
  let input: HTMLInputElement | undefined

  const rememberScrollAnchor = () => {
    if (!list) return
    const top = list.getBoundingClientRect().top
    const anchor = [...list.querySelectorAll<HTMLElement>('[role="option"]')].find((row) => row.getBoundingClientRect().bottom > top)
    if (anchor) scrollAnchor = { id: anchor.id, top: anchor.getBoundingClientRect().top }
  }

  onMount(() => {
    rememberScrollAnchor()
    input?.focus({ preventScroll: true })
  })

  createEffect(() => {
    if (!flat().some((action) => action.id === activeID())) setActiveID(flat()[0]?.id)
  })

  createEffect(() => {
    const actions = props.actions
    if (actions === previousActions) return
    previousActions = actions
    const previousAnchor = scrollAnchor
    const anchor = previousAnchor && document.getElementById(previousAnchor.id)
    if (list && previousAnchor && anchor) list.scrollTop += anchor.getBoundingClientRect().top - previousAnchor.top
    rememberScrollAnchor()
  })

  const move = (next: number) => {
    const action = flat()[Math.max(0, Math.min(next, flat().length - 1))]
    if (!action) return
    setActiveID(action.id)
    document.getElementById(optionId(action))?.scrollIntoView({ block: "nearest" })
  }
  const keydown = (event: KeyboardEvent) => {
    if (event.isComposing) return
    if (event.key === "ArrowDown") { event.preventDefault(); move(activePosition() + 1); return }
    if (event.key === "ArrowUp") { event.preventDefault(); move(activePosition() - 1); return }
    if (event.key === "Home") { event.preventDefault(); move(0); return }
    if (event.key === "End") { event.preventDefault(); move(flat().length - 1); return }
    if (event.key !== "Enter") return
    const action = activeAction()
    if (!action) return
    event.preventDefault()
    props.onRun(action)
  }

  return (
    <div class={props.catalog ? "command-palette command-palette--catalog" : "command-palette"} classList={{ "command-palette--page": props.page === true }} data-filtered={filtered() ? "true" : undefined}>
      <div class="command-palette__head">
      <Show when={props.catalog && !props.page}>
        <div class="command-palette__catalog-head">
          <button type="button" class="command-palette__catalog-back" aria-label="Back to all pages" onClick={() => props.onBack()}>
            <Icon name="arrow-left" size={16} />All pages
          </button>
          <button type="button" class="command-palette__catalog-close" aria-label="Close command palette" onClick={() => props.onClose()}>
            <Icon name="close" size={16} />Close
          </button>
        </div>
      </Show>
      <label class="command-palette__search" for={`${prefix()}-input`}>
        <span class="visually-hidden">Search actions</span>
        <Icon name="search" size={16} />
        <input
          ref={input}
          id={`${prefix()}-input`}
          class="command-palette__input"
          type="text"
          role="combobox"
          aria-expanded="true"
          aria-haspopup="listbox"
          aria-autocomplete="list"
          aria-controls={`${prefix()}-list`}
          aria-activedescendant={activeAction() ? optionId(activeAction()!) : undefined}
          placeholder="Search actions or type a /command"
          autocomplete="off"
          autocapitalize="none"
          spellcheck={false}
          enterkeyhint="go"
          autofocus
          value={query()}
          onInput={(event) => { setQuery(event.currentTarget.value); setActiveID(flat()[0]?.id); if (list) list.scrollTop = 0 }}
          onKeyDown={keydown}
        />
        <Show when={filtered()}>
          <span class="command-palette__count" aria-hidden="true">{flat().length}</span>
          <button
            type="button"
            class="command-palette__clear"
            aria-label="Clear search"
            onClick={() => {
              setQuery("")
              setActiveID(flat()[0]?.id)
              if (list) list.scrollTop = 0
              input?.focus({ preventScroll: true })
            }}
          >
            <Icon name="close" size={16} />
          </button>
        </Show>
      </label>
      <Show when={!props.page && !ranked() && sections().length > 1}>
        <nav class="command-palette__categories" aria-label="Action groups">
          <For each={sections()}>{(section) => <button type="button" aria-pressed={activeAction()?.group === section.group} onClick={() => {
            move(flat().findIndex((item) => item.id === section.actions[0]?.id))
            input?.focus({ preventScroll: true })
          }}>{section.group}</button>}</For>
        </nav>
      </Show>
      </div>
      <p class="visually-hidden" role="status">{flat().length === 0 ? "No matching action" : `${flat().length} ${flat().length === 1 ? "action" : "actions"}`}</p>
      <div ref={list} id={`${prefix()}-list`} class="command-palette__list" role="listbox" aria-label="Actions" tabindex="-1" onScroll={rememberScrollAnchor}>
        <Show when={flat().length > 0} fallback={<p class="command-palette__empty">{props.actions.length === 0 ? "No actions are available." : "No matching action."}</p>}>
          <For each={sections().map((section) => section.group ?? "Results")}>{(group) => {
            const section = () => sections().find((item) => (item.group ?? "Results") === group)
            return (
            <div class="command-palette__group" role="group" aria-labelledby={group === "Results" ? undefined : `${prefix()}-group-${group}`} aria-label={group === "Results" ? "Results" : undefined}>
              <Show when={group !== "Results"}><div id={`${prefix()}-group-${group}`} class="command-palette__heading">{group}</div></Show>
              <For each={section()?.actions.map((action) => action.id) ?? []}>{(id) => {
                const action = () => flat().find((item) => item.id === id)
                return (
                <div
                  id={`${prefix()}-option-${id}`}
                  role="option"
                  aria-selected={activeID() === id}
                  class="command-palette__option"
                  data-active={activeID() === id ? "" : undefined}
                  onMouseDown={(event) => event.preventDefault()}
                  onPointerMove={() => { if (activeID() !== id) setActiveID(id) }}
                  onClick={() => { const current = action(); if (current) props.onRun(current) }}
                >
                  <Show when={props.catalog}>
                    <span class="command-palette__icon" aria-hidden="true"><Icon name={groupIcons[action()?.group ?? "Navigation"]} size={16} /></span>
                  </Show>
                  <span class="command-palette__title"><For each={highlightSegments(action()?.title ?? "", ranked() ? query() : "")}>{(run) => run.match ? <mark class="command-palette__match">{run.text}</mark> : run.text}</For></span>
                  <Show when={!props.catalog && action()?.description}>{(description) => <span class="command-palette__description">{description()}</span>}</Show>
                  <Show when={props.catalog || section()?.group === undefined}><span class="command-palette__group-tag">{action()?.group}</span></Show>
                  <Show when={props.catalog} fallback={<Show when={action()?.hint}>{(hint) => <kbd class="command-palette__keys">{hint()}</kbd>}</Show>}>
                    <span class="command-palette__chevron" aria-hidden="true"><Icon name="chevron-right" size={16} /></span>
                  </Show>
                </div>
                )
              }}</For>
            </div>
            )
          }}</For>
        </Show>
      </div>
    </div>
  )
}

function typingTarget(target: EventTarget | null): boolean {
  return target instanceof HTMLElement && (target.tagName === "INPUT" || target.tagName === "TEXTAREA" || target.isContentEditable)
}

/**
 * Focuses the composer field once its route panel is interactive. Navigation to the
 * conversation mounts the panel a frame or two later, so the lookup retries briefly.
 */
export function focusComposerField(frame = 0): void {
  const field = document.querySelector<HTMLTextAreaElement>(".composer-resident:not([inert]) .composer__input")
  if (field && !field.disabled) {
    field.focus()
    field.setSelectionRange(field.value.length, field.value.length)
    return
  }
  if (frame < maxFocusFrames) requestAnimationFrame(() => focusComposerField(frame + 1))
}
