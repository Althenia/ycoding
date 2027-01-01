import { createEffect, createMemo, createSignal, For, Match, on, onCleanup, onMount, Show, Switch, type JSX } from "solid-js"
import { keyboardOcclusion, paintKeyboardChrome, visualViewportFrame, watchVisualViewport } from "../../../ui/visual-viewport"
import { availableCommands, type CatalogTarget } from "../../catalog"
import { collapsedDecisionLabel, nextCollapsedKey } from "../../decision-dock"
import { boundPlacement, connectionLabel, hasWaitingSession, liveCauseText, selectedTranscript, standalonePlacement } from "../../view-model"
import { plainShortcutBlocked, runAtelierShortcut, runComposerShortcut } from "../atelier-view"
import { CommandPalette, type PaletteHandlers } from "../command-palette"
import { openCommandPalette } from "../status-footer"
import { isMeetingJumpScreen } from "../../meeting"
import { Composer, composerEscapeLayer, type ComposerApproval } from "../composer"
import { DotsConnection } from "../dots-connection"
import { EvidenceDesk } from "../evidence-desk"
import { LoadingPlaceholder } from "../loading"
import { NewSessionComposer } from "../new-session"
import { ProviderConnect } from "../provider-connect"
import { connectionStatusView, connectionUpdate, type RemoteView } from "../shell-model"
import { useGoalStatus } from "../status-bar"
import { isManagedSubagent, readableSessionTitle } from "../team-model"
import { matchesWorkspaceKey } from "../workspace-display"
import { destination, destinations, type PhoneID, type PhoneTarget } from "./contract"
import { PhoneButton, PhoneIcon, PhoneInk, PhoneMark, PhoneNotice, PhoneRow } from "./controls"
import { createPhoneDesk, type PanelProps, type PhoneDesk, type WorkspaceProps } from "./desk"
import { PhoneSubagentBar } from "./editor"
import { bindPhoneGestures } from "./gestures"
import { destinationTab, sheets, tabs, type PhoneNavigation, type PhonePage } from "./navigation"
import { monochrome } from "./details/display"
import { PhoneInteraction } from "./details/control"
import { PhoneDetails } from "./details"
import { PhoneScreenIndex, PhoneScreenPage } from "./screen-index"
import { Home, Locations, SessionList } from "./library"
import { SessionActions } from "./sessions"
import { Projects } from "./projects"
import { ChildPreview, Conversation, RunDetails } from "./conversation"
import { ComposerPages } from "./drafts"
import "./phone.css"
import "./core.css"

const names = { home: "YCoding", sessions: "Chats", team: "Runs", meet: "Meetings", explore: "Explore" }
const groups = Array.from(new Set(destinations.map(item => item.group)))
const headings = (page: PhonePage) => tabs.find(tab => tab.id === page.id)?.id
const menu = ["home", "sessions", "team", "meet", "explore"] as const

function Header(props: { readonly desk: PhoneDesk; readonly query: string; readonly search: (value: string) => void }) {
  const desk = props.desk
  const nav = desk.nav
  const page = nav.page
  const id = () => page().id
  const root = () => headings(page())
  const heading = () => id() === "restore" && page().target.messageID
    ? page().target.itemID === "redo" ? "Review redo" : "Review restore"
    : id() === "commands" ? "Commands"
    : destination(id())?.title
  const recovery = desk.remote.select(connectionUpdate)
  const connection = desk.remote.select(state => connectionStatusView({
    connection: state.connection,
    transportKind: state.transport.kind,
    activeDeviceID: state.activeDeviceID,
    advertised: state.advertised.length,
    lastRelayDrop: state.lastRelayDrop,
  })?.body ?? connectionLabel(state.connection, state.transport))
  const title = () => page().fresh ? "New conversation" : desk.session() ? readableSessionTitle(desk.session()?.title) : "Focus"
  const workspace = () => desk.workspaces().find(item => item.id === desk.draftWorkspace())
  const subtitle = () => [desk.workspaceName(desk.draftWorkspace()), workspace()?.branch].filter(Boolean).join("  /  ") || desk.props.machine
  const find = () => nav.go("search")
  const action = () => {
    switch (id()) {
      case "home": return nav.go("account")
      case "sessions": return nav.newChat()
      case "team": return nav.go("board", { sessionID: desk.current() })
      case "meet": return nav.go("recaps")
      case "explore": return nav.go("settings")
      case "focus": return nav.showSheet(page().fresh ? "spaces" : "manage", { sessionID: desk.session()?.id })
      default: return find()
    }
  }
  const option = () => id() === "sessions" ? "New chat" : id() === "home" ? "Account" : id() === "meet" ? "Meeting history" : id() === "team" ? "Board" : "Settings"
  return <header class="phone__header" data-toast-clearance aria-description={connection()} title={recovery()} data-root={!!root() || undefined} data-search={id() === "search" || undefined}>
    <Show when={root()} fallback={<>
      <button type="button" aria-label="Back" onClick={nav.back}><PhoneIcon name="chevron-left" size={24}/></button>
      <Switch fallback={<h1 title={heading()}><PhoneInk text={heading() ?? ""}/></h1>}>
        <Match when={id() === "focus"}>
          <button type="button" class="phone__heading" aria-label="Run details" aria-description={`${title()} · ${subtitle()}`} aria-haspopup="dialog" onClick={() => nav.showSheet("run", { sessionID: desk.session()?.id })}>
            <strong>{title()}</strong><small>{subtitle()}</small>
          </button>
        </Match>
        <Match when={id() === "search"}>
          <label class="phone-search"><PhoneIcon name="search"/><input type="search" aria-label="Search screens" autocomplete="off" autocapitalize="off" spellcheck={false} placeholder="Search screens" maxlength={200} value={props.query} onInput={event => props.search(event.currentTarget.value)} /></label>
        </Match>
      </Switch>
      <Show when={id() !== "search"}><button type="button" aria-label={id() === "focus" ? "More" : "Find screens"} aria-haspopup={id() === "focus" ? "dialog" : undefined} onClick={action}><PhoneIcon name="more" size={23}/></button></Show>
    </>}>{tab => <>
      <h1 classList={{ "phone__brand": tab() === "home" }}><Show when={tab() === "home"}><PhoneMark/></Show><PhoneInk text={names[tab()]}/></h1>
      <button type="button" aria-label="Find screens" onClick={find}><PhoneIcon name="search" size={23}/></button>
      <button type="button" aria-label={option()} onClick={action}><span class="phone__option" data-account={id() === "home" || undefined} data-new={id() === "sessions" || undefined}>
        <PhoneIcon name={id() === "home" ? "user" : id() === "sessions" ? "plus" : id() === "team" ? "grid" : id() === "meet" ? "history" : "menu"} size={21}/>
      </span></button>
    </>}</Show>
  </header>
}

function Finder(props: { readonly desk: PhoneDesk; readonly query: string; readonly sheet?: boolean }) {
  const desk = props.desk
  const nav = desk.nav
  const query = createMemo(() => props.query.trim().toLowerCase().replace(/^[/:]/, ""))
  const matches = createMemo(() => {
    const value = query()
    if (!value) return destinations
    return destinations.filter(item => [item.title, item.group, item.id, ...item.commands].some(label => label.toLowerCase().includes(value)))
  })
  const [count, more] = createSignal(props.sheet ? 32 : Number(nav.page().values.get("catalogCount")) || 32)
  createEffect(on(query, () => { more(32); if (!props.sheet) nav.page().values.delete("catalogCount") }, { defer: true }))
  const catalog = createMemo(() => {
    const current = desk.catalog()
    const value = query()
    if (!value || !current) return []
    return [
      ...availableCommands(current).map(item => ({ label: `/${item.name}`, detail: item.description, action: () => desk.addText(`/${item.name} `) })),
      ...current.skills.map(item => ({ label: item.name, detail: item.description ?? item.id, action: () => nav.go("skill", { sessionID: desk.session()?.id, itemID: item.id }) })),
      ...current.agents.filter(item => !item.hidden).map(item => ({ label: item.name, detail: [item.mode === "subagent" ? "Subagent" : "Agent", item.id, item.description].filter(Boolean).join(" · "), action: () => nav.go("agents", { sessionID: desk.session()?.id, itemID: item.id }) })),
      ...current.models.map(item => ({ label: item.name, detail: [item.providerName ?? item.providerID, item.id].join(" · "), action: () => nav.go("variants", { sessionID: desk.session()?.id, itemID: JSON.stringify([item.providerID, item.id]) }) })),
    ].filter(item => `${item.label} ${item.detail ?? ""}`.toLowerCase().includes(value))
  })
  return <>
    <Show when={!props.sheet && nav.page().id === "explore"}><button type="button" class="phone-search" onClick={() => nav.go("search")}><PhoneIcon name="search"/>Find a screen or component</button></Show>
    <Show when={matches().length || catalog().length} fallback={<p class="phone__explore-empty" role="status">No matching screens</p>}>
      <ul class="phone__groups">
        <For each={groups}>{group => {
          const items = createMemo(() => matches().filter(item => item.group === group))
          return <Show when={items().length}><li><div class="phone__group"><h2>{group}</h2><span>{items().length}</span></div>
            <For each={items()}>{item => <button type="button" class="phone__destination" data-destination={item.id} onClick={() => {
              if (menu.some(tab => tab === item.id)) {
                const root = tabs.find(tab => tab.id === item.id)
                if (root) nav.tab(root.id)
                return
              }
              nav.go(item.id)
            }}><PhoneInk text={item.title}/><PhoneIcon name="chevron-right" size={15}/></button>}</For>
          </li></Show>
        }}</For>
        <Show when={catalog().length}><li><div class="phone__group"><h2>On this machine</h2><span>{catalog().length}</span></div>
          <For each={catalog().slice(0, count())}>{item => <PhoneRow title={item.label} detail={item.detail} onClick={item.action}/>}</For>
          <Show when={count() < catalog().length}><PhoneButton tone="secondary" onClick={() => {
            const next = count() + 32
            if (!props.sheet) nav.page().values.set("catalogCount", String(next))
            more(next)
          }}>Show more results</PhoneButton></Show>
        </li></Show>
      </ul>
    </Show>
  </>
}

const shortcuts = [
  ["focus", "Chat", "chat"], ["sessions", "Sessions", "sessions"], ["projects", "Projects", "layers"],
  ["spaces", "Workspaces", "folder"], ["usage", "Usage", "usage"], ["settings", "Settings", "settings"],
] as const

function waitingMarker(desk: PhoneDesk) {
  return desk.remote.select(state => hasWaitingSession(state.sessionStatus) || !!state.view?.requests.length)
}

function FindScreens(props: { readonly desk: PhoneDesk }) {
  const desk = props.desk
  const nav = desk.nav
  const waiting = waitingMarker(desk)
  const [query, search] = createSignal("")
  const open = (id: typeof shortcuts[number][0]) => {
    if (nav.page().id === id) return nav.back()
    if (id === "sessions") return nav.reset("sessions")
    if (id !== "focus") return nav.go(id)
    const current = desk.current()
    if (current) nav.openSession(current)
    else nav.newChat(desk.workspace())
  }
  return <>
    <label class="phone-search"><PhoneIcon name="search"/><input type="search" autofocus aria-label="Search screens" autocomplete="off" autocapitalize="off" spellcheck={false} placeholder="Search screens" maxlength={200} value={query()} onInput={event => search(event.currentTarget.value)}/></label>
    <Show when={!query().trim()}>
      <nav class="phone-shortcuts" aria-label="Workspace destinations">
        <For each={shortcuts}>{item => <button type="button" data-destination={item[0]}
          data-waiting={item[0] === "sessions" && waiting() || undefined}
          aria-description={item[0] === "sessions" && waiting() ? "Waiting for your decision" : undefined} aria-current={nav.page().id === item[0] ? "page" : undefined} onClick={() => open(item[0])}>
          <PhoneIcon name={item[2]}/><span>{item[1]}</span>
        </button>}</For>
      </nav>
    </Show>
    <Finder desk={desk} query={query()} sheet/>
  </>
}

function TabBar(props: { readonly desk: PhoneDesk }) {
  const nav = props.desk.nav
  const current = createMemo(() => destinationTab(nav.page().id))
  const waiting = waitingMarker(props.desk)
  return <nav class="phone__tabs" aria-label="Main navigation">
    <For each={tabs}>{tab => <button type="button" data-tab={tab.id} aria-current={current() === tab.id ? "page" : undefined}
      data-waiting={tab.id === "sessions" && waiting() || undefined}
      aria-description={tab.id === "sessions" && waiting() ? "Waiting for your decision" : undefined} onClick={() => nav.tab(tab.id)}>
      <PhoneIcon name={tab.icon} size={23}/><PhoneInk text={tab.title}/>
    </button>}</For>
  </nav>
}

function PhoneSheet(props: { readonly nav: PhoneNavigation; readonly children: JSX.Element }) {
  const nav = props.nav
  const layer = nav.sheet()!
  const name = sheets[layer.id]
  const source = nav.page()
  const opener = nav.opener()
  let dialog: HTMLDialogElement | undefined
  let body: HTMLDivElement | undefined
  let scrim = false
  const cycle = (event: KeyboardEvent & { currentTarget: HTMLDialogElement }) => {
    if (event.key !== "Tab" || event.defaultPrevented || event.altKey || event.ctrlKey || event.metaKey || event.isComposing) return
    const controls = [...event.currentTarget.querySelectorAll<HTMLElement>("a[href], button, input, select, textarea, summary, [tabindex], [contenteditable=true]")]
      .filter(control => control.tabIndex >= 0 && !control.matches(":disabled") && !control.closest("[inert], [hidden]") && control.checkVisibility({ visibilityProperty: true }))
    const first = controls[0]
    const last = controls.at(-1)
    if (document.activeElement !== (event.shiftKey ? first : last)) return
    event.preventDefault()
    const next = event.shiftKey ? last : first
    next?.focus()
  }
  onMount(() => {
    dialog?.setAttribute("data-modal-opening", "")
    dialog?.showModal()
    if (body) {
      body.scrollTop = layer.top
      const cancel = body.querySelector<HTMLButtonElement>("button[data-cancel]:enabled:not([inert] *)")
      const target = cancel ?? (layer.selection ? body.querySelector<HTMLElement>(layer.selection) : undefined)
      target?.focus({ preventScroll: true })
      cancel?.scrollIntoView({ block: "nearest", behavior: "instant" })
    }
    dialog?.removeAttribute("data-modal-opening")
    onCleanup(() => {
      dialog?.close()
      queueMicrotask(() => {
        if (nav.sheet() || source !== nav.page()) return
        const button = opener?.isConnected ? opener : layer.focus ? document.querySelector<HTMLElement>(`.phone ${layer.focus}`) : undefined
        const target = nav.editorHidden() ? document.querySelector<HTMLButtonElement>(".phone-show-editor") : button
        if (target?.isConnected) target.focus({ preventScroll: true })
      })
    })
  })
  return <dialog class="phone-sheet" aria-label={name} aria-modal="true" aria-describedby={layer.id === "account" ? "phone-signout-detail" : undefined}
    ref={dialog} onKeyDown={cycle} onCancel={event => { event.preventDefault(); nav.back() }}
    onPointerDown={event => { scrim = event.target === event.currentTarget }} onPointerCancel={() => { scrim = false }}
    onClick={event => { if (scrim && event.target === event.currentTarget) nav.back() }}>
    <div class="overlay__surface">
      <div class="phone-sheet__head"><h2><PhoneInk text={name}/></h2><button type="button" aria-label={`Close ${name}`} data-tooltip={`Close ${name}`} onClick={nav.back}><PhoneIcon name="close"/></button></div>
      <div ref={body} class="overlay__body">{props.children}</div>
    </div>
  </dialog>
}

function Body(props: PanelProps) {
  const id = props.id
  switch (id) {
    case "home": return <Home {...props}/>
    case "sessions": case "archive": return <SessionList {...props}/>
    case "spaces": case "location": case "directory": return <Locations {...props}/>
    case "agent": return <><PhoneDetails {...props}/><ChildPreview {...props}/></>
    case "projects": case "project": case "members": case "newproject": case "projectsettings": case "remove": return <Projects {...props}/>
    case "manage": case "rename": case "move": case "fork": case "newfork": case "delete": case "unlink": case "share": case "export": return <SessionActions {...props}/>
    case "focus": case "timeline": case "board": case "find": case "message": case "terminal": return <Conversation {...props}/>
    case "attach": case "editor": case "mention": case "more": case "prompt": case "suggest": case "stash": case "discard": case "side": case "btw": case "pending": case "retry": case "goal": case "setgoal": return <ComposerPages {...props}/>
    default: return <PhoneDetails {...props}/>
  }
}

function Bottom(props: { readonly desk: PhoneDesk; readonly notices: JSX.Element; readonly register: (approve: ComposerApproval) => () => void }) {
  const desk = props.desk
  const nav = desk.nav
  const item = desk.session
  const id = () => item()?.id
  const details = () => {
    const value = desk.view()
    if (!value) return undefined
    if (desk.props.reader.decisions().length) return "Waiting for you"
    const todos = desk.state().todos?.filter(todo => todo.status !== "cancelled")
    if (value.status === "running" && todos?.length) return `Running · ${todos.filter(todo => todo.status === "completed").length} / ${todos.length}`
    if (value.status === "running") return "Running"
    if (value.status === "failed") return "Failed"
    if (value.status === "interrupted") return "Stopped"
    const team = desk.state().team
    if (team?.rootID !== value.id || team.status !== "ready") return undefined
    if (team.tasks.some(task => task.state === "running")) return "Agent running"
    return team.shells.some(shell => shell.status === "running") ? "Shell running" : undefined
  }
  const fresh = () => nav.page().fresh
  const managed = () => isManagedSubagent(item())
  const queueLocally = createMemo(() => {
    const live = desk.state().live
    const transport = desk.state().transport
    return (transport.kind === "connecting" || transport.kind === "reconnecting" || transport.kind === "closed" && transport.retryable) &&
      !!desk.device() && live?.verified && live.sessionID === id() && live.sessionID === desk.view()?.id &&
      live.status === "recovering" && live.cause?.stage === "relay" && boundPlacement(item()?.scope, desk.view()?.scope)
  })
  const unavailable = () => {
    if (fresh() || queueLocally()) return undefined
    const cause = desk.state().live?.cause
    if (!desk.verified() && cause) return liveCauseText(cause)
    if (!desk.online()) return "Offline · Draft saved in this window. Reconnect to send."
    if (!desk.verified()) return "Waiting for this chat to reconnect."
    return standalonePlacement(item()?.scope, desk.view()?.scope) ? "Open a workspace chat to send from Remote." : undefined
  }
  const options = {
    nav, get sessionID() { return id() }, get run() { return details() },
    get disabledReason() { return queueLocally() ? "Reconnecting. Send queues your message in this window." : unavailable() },
    get retry() { return desk.state().mutations.find(entry => entry.sessionID === id() && (entry.kind === "prompt" || entry.kind === "command") && entry.state !== "sending")?.id },
  }
  const focused = () => nav.page().id === "focus"
  const goal = useGoalStatus(() => focused() ? desk.view() : undefined)
  const editable = () => !managed() && !item()?.archived && !!desk.view() && !!id()
  const editorOwner = createMemo<{ account: string; device: string; id: string } | undefined>(previous => {
    const account = desk.account()
    const device = desk.device()
    if (!account || !device) return undefined
    const selected = id()
    if (focused() && selected && editable()) {
      if (previous?.id === selected && account === previous.account && device === previous.device) return previous
      return { account, device, id: selected }
    }
    if (previous?.account !== account || previous.device !== device || !desk.visible(previous.id) || desk.state().closedSessionID === previous.id) return undefined
    if (selected === previous.id && (managed() || item()?.archived)) return undefined
    return previous
  })
  const editor = createMemo(on(editorOwner, owner => {
    if (!owner) return undefined
    const active = () => focused() && !nav.sheet() && !nav.editorHidden() && id() === owner.id && editable()
    return <Composer phone={options} registerPaletteApproval={props.register} sessionID={owner.id} running={active() && desk.view()?.status === "running"} canSend={active()} sendDisabled={!active() || !!unavailable()} />
  }))
  const resident = () => focused() || !!editorOwner() && editorOwner()?.id === id() && nav.visit().stack.some(entry => entry.id === "focus" && entry.owner === id()) &&
    ["project", "projects", "members", "projectsettings", "newproject"].includes(nav.page().id)
  return <>
    <Show when={resident()}>
      <div class="phone-focus-bottom" hidden={!focused()} inert={!focused()}>
        <div class="phone-jump-slot" inert={!!nav.sheet()}/>
        <span class="visually-hidden session-status__announce" role="status" aria-live="polite">{goal.announce() ?? ""}</span>
        <Show when={focused()}><div class="phone-focus-notices">{props.notices}</div></Show>
        <Show when={nav.editorHidden()}>
          <button type="button" class="phone-show-editor" onClick={() => {
            nav.setEditorHidden(false)
            document.querySelector<HTMLTextAreaElement>(".phone-compose .composer__input")?.focus({ preventScroll: true })
          }}><PhoneIcon name="chat"/>Show composer</button>
        </Show>
        <div hidden={nav.editorHidden()} inert={!fresh() && !!id() && desk.state().history === undefined}>
          <Switch fallback={<div class="phone-compose__return"><PhoneButton tone="secondary" onClick={() => nav.tab("sessions")}>Choose a chat</PhoneButton></div>}>
            <Match when={fresh()}><NewSessionComposer phone={options} workspaceID={desk.draftWorkspace()} repositoryRequired={desk.store.repositoryRequired} onCreated={nav.created}/></Match>
            <Match when={item() && managed()}><PhoneSubagentBar desk={desk}/></Match>
            <Match when={item()?.archived}><div class="phone-compose__return"><PhoneButton tone="secondary" disabled={!desk.online()} onClick={() => void desk.restore(id()!)}>Restore chat</PhoneButton></div></Match>
            <Match when={editorOwner() && editorOwner()?.id === id()}>{editor()}</Match>
            <Match when={desk.owner()}><LoadingPlaceholder kind="session" label="Opening chat…" announce={false}/></Match>
          </Switch>
        </div>
      </div>
    </Show>
    <Show when={!focused()}><TabBar desk={desk}/></Show>
  </>
}

export function PhoneWorkspace(props: WorkspaceProps & { readonly notices: JSX.Element; readonly meetingPage: (screen: number) => JSX.Element }) {
  const desk = createPhoneDesk(props)
  const nav = props.navigation
  const [query, setQuery] = createSignal("")
  const [connection, setConnection] = createSignal<{ target: CatalogTarget; opener: HTMLElement }>()
  const [dots, setDots] = createSignal<HTMLElement>()
  const [restoring, setRestoring] = createSignal(false)
  const restore = async (id: string) => {
    if (restoring()) return
    setRestoring(true)
    await desk.restore(id).finally(() => setRestoring(false))
  }
  let host: HTMLElement | undefined
  let scroll: HTMLDivElement | undefined
  let page: HTMLDivElement | undefined
  const actionProps = {
    desk, go: nav.go, newChat: nav.newChat, openSession: nav.openSession, tab: nav.tab, back: nav.back, showSheet: nav.showSheet, notify: nav.notify,
    draft: desk.addText, reader: props.reader, projects: props.projects, office: props.office, inbox: props.inbox, meeting: props.meeting,
    get meetingDraft() { return props.meetingDraft }, get workspaceID() { return props.workspaceID },
    get catalogTarget() { return desk.target() }, get binding() { return desk.binding() },
    connect: (target: CatalogTarget, opener: HTMLElement) => setConnection({ target, opener }),
    dots: (trigger: HTMLElement) => setDots(trigger),
  }
  const content = (id: PhoneID, target: PhoneTarget, sheet?: PanelProps["sheet"]) => <Body {...actionProps} id={id} target={target} sheet={sheet}/>
  const openLayer = (layer: NonNullable<ReturnType<typeof nav.sheet>>) => {
    const target = layer.target
    if (layer.id === "search") return <FindScreens desk={desk}/>
    if (layer.id === "projectAdd" || layer.id === "projectNew" || layer.id === "projectReview") return content("members", target, layer.id)
    if (layer.id === "run" || layer.id === "trace") return <RunDetails {...actionProps} id="focus" target={target} sheet={layer.id}/>
    return content(layer.id, target, layer.id)
  }
  const search = (text: string) => {
    nav.page().values.set("search", text)
    if (scroll) scroll.scrollTop = 0
    setQuery(text)
  }
  const loading = desk.remote.select(state => !state.activeSessionID && !state.sessions.length && (state.connection.kind === "loading" || state.connection.kind === "connecting"))
  const catalog = createMemo(() => {
    const sheet = nav.sheet()
    if (!desk.online() || !sheet || !["run", "models", "agents", "search"].includes(sheet.id)) return undefined
    return desk.target()
  })
  createEffect(on(catalog, target => { if (target) void desk.store.loadCatalog(target) }))
  const routeReady = () => {
    const route = nav.page()
    if (route.device && desk.device() !== route.device) return false
    return !route.owner || route.owner === desk.current()
  }
  const openingChat = () => nav.page().id === "focus" && !!desk.owner() && desk.online() &&
    desk.state().history === undefined && selectedTranscript(desk.state()).state === "loading"
  const focusComposer = () => {
    if (nav.page().id !== "focus") return false
    const field = host?.querySelector<HTMLTextAreaElement>(".phone-compose .composer__input")
    if (!field || field.disabled) return false
    nav.setEditorHidden(false)
    field.focus({ preventScroll: true })
    return true
  }
  const [approval, setApproval] = createSignal<ComposerApproval>()
  const [paletteHost, setPaletteHost] = createSignal<HTMLElement>()
  const register = (approve: ComposerApproval) => {
    setApproval(() => approve)
    return () => setApproval(current => current === approve ? undefined : current)
  }
  const chatView = () => {
    const id = nav.page().id
    return id === "focus" || id === "timeline" || id === "board" ? id : undefined
  }
  const paletteView = (): RemoteView => {
    const id = nav.page().id
    if (chatView() || id === "commands") return nav.page().fresh || !desk.owner() ? "/remote" : "/remote/session"
    if (id === "projects" || id === "project") return "/remote/projects"
    if (id === "usage") return "/remote/usage"
    if (id === "spaces") return "/remote/workspaces"
    if (id === "settings" || id.startsWith("set")) return "/remote/settings"
    return "/remote/sessions"
  }
  const selected = () => (!!chatView() || nav.page().id === "commands") && !!desk.view() && !desk.session()?.archived && !desk.session()?.removed
  const palette: PaletteHandlers = {
    go: target => {
      if (target === "new") return nav.newChat(desk.workspace())
      if (target === "sessions") return nav.reset("sessions")
      if (target === "session") {
        const session = desk.session()
        if (session) nav.openSession(session.id)
        return
      }
      nav.go(target)
    },
    openSession: nav.openSession,
    openTeam: () => nav.go("team", { sessionID: desk.current() }),
    atelierView: view => nav.go(view, { sessionID: desk.current() }),
    draft: text => {
      if (!selected()) return
      desk.addText(text)
      const owns = desk.ticket()
      requestAnimationFrame(() => { if (owns()) focusComposer() })
    },
    find: () => { if (selected()) nav.go("find", { sessionID: desk.current() }) },
    approvalMode: (mode, id) => { if (selected() && desk.view()?.id === id) void approval()?.(mode, id) },
    connectProvider: actionProps.connect,
    dotsConnection: actionProps.dots,
  }
  const decision = createMemo(() => nav.page().id === "focus" && desk.view() ? props.reader.decisions()[0] : undefined)
  const decisionScope = createMemo(() => JSON.stringify([desk.account(), desk.generation(), desk.device(), desk.owner(), desk.view()?.sourceEpoch, desk.view()?.autonomy?.effective?.deferred]))
  createEffect(on(decisionScope, () => nav.setCollapsedDecision(undefined)))
  createEffect(() => {
    const first = decision()
    nav.setCollapsedDecision(previous => nextCollapsedKey(previous, first ? [first] : []))
  })
  const collapsed = createMemo(() => decision()?.key === nav.collapsedDecision() ? decision() : undefined)
  const reopen = () => {
    nav.setCollapsedDecision(undefined)
    queueMicrotask(() => {
      const dock = host?.querySelector<HTMLElement>("#pending-requests")
      dock?.scrollIntoView({ block: "nearest" })
      dock?.focus({ preventScroll: true })
    })
  }
  const overlay = () => composerEscapeLayer() ?? document.querySelector(".mini-composer__suggestions")
  const decisionKey = (event: KeyboardEvent) => {
    if (event.key !== "Escape" && event.key !== "Enter" || event.defaultPrevented || event.isComposing || event.keyCode === 229) return
    if (nav.page().id !== "focus" || nav.sheet() || overlay()) return
    if (event.altKey || event.shiftKey || event.metaKey || event.ctrlKey) return
    const target = event.target
    const editor = target instanceof HTMLTextAreaElement && target.matches(".phone-compose .composer__input")
    if (event.key === "Enter" && collapsed() && !event.repeat && (editor && !target.value || target === document.body || target === scroll)) {
      event.preventDefault()
      event.stopPropagation()
      reopen()
      return
    }
    if (event.key !== "Escape" || !editor && target instanceof Element && target.closest("input, textarea, select, [contenteditable=true]")) return
    if (event.repeat) return
    if (nav.reveal()) {
      event.preventDefault()
      nav.setReveal(undefined)
      return
    }
    if (!editor) {
      const selection = document.getSelection()
      if (selection && !selection.isCollapsed && host?.contains(selection.anchorNode)) {
        event.preventDefault()
        selection.removeAllRanges()
        return
      }
      if (props.reader.evidence.visible()) {
        event.preventDefault()
        if (!props.reader.evidence.back()) props.reader.evidence.close()
        return
      }
    }
    const first = decision()
    if (first && !collapsed()) {
      event.preventDefault()
      nav.setCollapsedDecision(first.key)
      if (target instanceof Element && target.closest("#pending-requests")) host?.querySelector<HTMLElement>(".decision-dock__collapsed")?.focus({ preventScroll: true })
      return
    }
    const session = desk.session()
    if (!session || session.parentID !== undefined || session.archived || session.removed || !desk.view()) return
    const sent = desk.state().justSent?.[session.id]
    if (sent && (editor || sent.stop)) {
      event.preventDefault()
      if (!sent.stop && !desk.store.stopJustSent(session.id)) nav.notify("Check the selected chat before stopping.", true)
      return
    }
    if (editor && !collapsed() || !desk.verified() || desk.view()?.status !== "running") return
    event.preventDefault()
    const page = nav.page()
    const selection = desk.store.selectionFence()
    void desk.store.interruptForeground(session.id).then(result => {
      if (page === nav.page() && selection === desk.store.selectionFence() && session.id === desk.owner() && result.status !== "ok")
        nav.notify(result.message, true)
    })
  }
  const key = (event: KeyboardEvent) => {
    if (event.defaultPrevented || event.isComposing || event.keyCode === 229 || event.repeat || document.querySelector("dialog[open]")) return
    if (event.key === "Escape" && (event.altKey || event.shiftKey || event.metaKey || event.ctrlKey)) return
    decisionKey(event)
    if (event.defaultPrevented) return
    if (event.key === "Escape") {
      if (overlay()) return
      if (event.target instanceof Element && event.target.closest("select:open")) return
      if (!nav.reveal() && event.target instanceof HTMLElement && (event.target.matches("textarea, input, select") || event.target.isContentEditable) && nav.page().id !== "search" && nav.page().id !== "commands") event.target.blur()
      else nav.back()
      event.preventDefault()
      return
    }
    if (nav.page().id === "agent" && event.target instanceof HTMLElement && event.target.closest(".phone__header") && (event.key === "End" || event.key === "Home") && scroll) {
      event.preventDefault()
      scroll.scrollTop = event.key === "Home" ? 0 : scroll.scrollHeight
      return
    }
    if (matchesWorkspaceKey(event, "new")) nav.newChat(desk.workspace())
    else if (matchesWorkspaceKey(event, "commands")) openCommandPalette(document.activeElement instanceof HTMLElement ? document.activeElement : host!)
    else if (matchesWorkspaceKey(event, "settings")) nav.go("settings")
    else if (matchesWorkspaceKey(event, "focus") && desk.current()) nav.openSession(desk.current()!)
    else {
      if (["focus", "board", "timeline"].includes(nav.page().id) && desk.session() && runAtelierShortcut(event, props.atelier.view(), next => nav.go(next, { sessionID: desk.current() }), () => plainShortcutBlocked(event.target))) return
      runComposerShortcut(event, () => plainShortcutBlocked(event.target), focusComposer)
      return
    }
    event.preventDefault()
  }
  const jump = (event: Event) => {
    if (event instanceof CustomEvent && typeof event.detail === "number") nav.screen(event.detail)
  }
  onMount(() => {
    const root = host!
    nav.attach(root)
    bindPhoneGestures(root, nav)
    onCleanup(watchVisualViewport(viewport => {
      const frame = visualViewportFrame(viewport)
      if (!frame) {
        root.style.removeProperty("--phone-height")
        root.style.removeProperty("--phone-top")
        delete root.dataset.keyboardOpen
        return
      }
      root.style.setProperty("--phone-top", `${frame.top}px`)
      root.style.setProperty("--phone-height", `${frame.height}px`)
      paintKeyboardChrome(root, keyboardOcclusion({ layoutWidth: innerWidth, layoutHeight: innerHeight, offsetTop: frame.top, height: frame.height }), frame.height)
    }))
    window.addEventListener("keydown", key)
    window.addEventListener("ycoding-navigate", jump)
    window.addEventListener("ycoding-screen", jump)
    window.addEventListener("pagehide", nav.remember)
    onCleanup(() => {
      window.removeEventListener("keydown", key)
      window.removeEventListener("ycoding-navigate", jump)
      window.removeEventListener("ycoding-screen", jump)
      window.removeEventListener("pagehide", nav.remember)
    })
  })
  createEffect(on([desk.scope, nav.page], () => { setConnection(undefined); setDots(undefined) }, { defer: true }))
  createEffect(on(nav.page, (current, previous) => {
    setQuery(current.values.get("search") ?? "")
    const reader = scroll
    const panel = page
    if (!reader || !panel) return
    let animation: Animation | undefined
    if (previous && document.documentElement.dataset.animations !== "off" && !matchMedia("(prefers-reduced-motion: reduce)").matches) {
      animation = panel.animate([{ opacity: .77, transform: "translateX(7px)" }, { opacity: 1, transform: "none" }], { duration: 145, easing: "ease-out" })
    }
    const restorePosition = () => {
      if (current !== nav.page() || !reader.isConnected) return
      if (current.id !== "focus" || !current.owner) reader.scrollTop = current.top
      if (nav.sheet() || document.querySelector("dialog[open]")) return
      const cancel = panel.querySelector<HTMLButtonElement>("button[data-cancel]:enabled:not([inert] *)")
      if (cancel) {
        cancel.focus({ preventScroll: true })
        cancel.scrollIntoView({ block: "nearest", behavior: "instant" })
        return
      }
      const target = current.id === "search" ? host?.querySelector<HTMLInputElement>('input[aria-label="Search screens"]')
        : current.focus ? host?.querySelector<HTMLElement>(current.focus)
        : current.id === "agent" && current.target.taskID ? host?.querySelector<HTMLElement>('.phone__header [aria-label="Back"]') : undefined
      if (target && !target.closest("[inert]") && !target.matches(":disabled")) {
        target.focus({ preventScroll: true })
        if (current.focus && (current.id === "settings" || current.id === "explore")) target.scrollIntoView({ block: "nearest", behavior: "instant" })
        return
      }
      if (previous && document.activeElement === document.body) reader.focus({ preventScroll: true })
    }
    queueMicrotask(restorePosition)
    onCleanup(() => animation?.cancel())
  }))
  const view = (current: PhonePage) => {
    const id = current.id
    const screen = current.target.screen
    if (id === "commands") return <PhoneScreenPage desk={desk}><div ref={setPaletteHost} class="session-tool-page command-palette-page"/></PhoneScreenPage>
    if (screen && isMeetingJumpScreen(screen)) return <PhoneScreenPage desk={desk}>{props.meetingPage(screen)}</PhoneScreenPage>
    return <PhoneScreenPage desk={desk}>{id === "explore" || id === "search" ? <Finder desk={desk} query={query()}/> : content(id, current.target)}</PhoneScreenPage>
  }
  return <>
    <a class="skip-link" href="#remote-main" onClick={event => {
      event.preventDefault()
      host?.focus({ preventScroll: true })
    }}>Skip to content</a>
    <main id="remote-main" tabindex="-1" ref={host} class="phone" data-phone-mono={monochrome.value() || undefined} data-phone-screen={nav.page().id}
      data-phone-device={desk.device()} data-phone-workspace={desk.draftWorkspace()} data-phone-session={desk.current()} data-phone-connected={desk.online()}
      data-phone-view={desk.verified() ? desk.view()?.id : undefined}>
      <Header desk={desk} query={query()} search={search}/>
      <PhoneInteraction desk={desk}/>
      <div class="phone__scroll" tabindex="-1" ref={scroll} inert={!!nav.sheet()}>
        <div class="phone__viewport">
          <div class="phone__page" ref={page} aria-busy={loading() || !props.routeError && (!routeReady() || openingChat())}>
            <Show when={!loading()} fallback={<LoadingPlaceholder kind="screen" label="Checking account and connecting to machine…"/>}>
              <Show when={nav.page().id !== "focus"}>{props.notices}</Show>
              <Show when={nav.notice()}>{note => <div class="phone__notice" role={note().error ? "alert" : "status"}>
                <span>{note().text}</span>
                <Show when={note().undo}>{id => <button type="button" disabled={!desk.online() || restoring()} onClick={() => void restore(id())}>Undo</button>}</Show>
                <button type="button" aria-label="Dismiss notice" onClick={nav.clearNotice}><PhoneIcon name="close"/></button>
              </div>}</Show>
              <Show when={!props.routeError && routeReady()} fallback={<>
                <PhoneNotice error={!!props.routeError}>{props.routeError ?? (nav.page().id === "focus" ? "Opening chat…" : "Opening this workspace…")}</PhoneNotice>
                <Show when={props.routeError}><PhoneRow title="Choose a machine" icon="laptop" onClick={() => nav.go("machines")}/></Show>
              </>}>
                <Show when={nav.page()} keyed>{current => view(current)}</Show>
                <Show when={collapsed()}>{item => <button type="button" class="decision-dock__collapsed" onClick={reopen}>{collapsedDecisionLabel(item()).full}</button>}</Show>
              </Show>
            </Show>
          </div>
        </div>
      </div>
      <Show when={!loading()}>
        <CommandPalette handlers={palette} inbox={props.inbox} pageHost={nav.page().id === "commands" ? paletteHost() : undefined} view={paletteView()} canCreateSession={desk.online() && !props.routeError}
          sessionSelected={selected()} managedChild={isManagedSubagent(desk.session())} workspaceID={desk.draftWorkspace()}
          hasTeam={selected()} atelierView={selected() ? chatView() : undefined} modelBinding={desk.binding()}/>
        <Bottom desk={desk} notices={props.notices} register={register}/>
        <PhoneScreenIndex desk={desk}/>
      </Show>
      <Show when={!nav.machineFiles() && nav.sheet()} keyed>{layer => <PhoneSheet nav={nav}>{openLayer(layer)}</PhoneSheet>}</Show>
      <Show when={!nav.sheet() && desk.view() && (nav.page().id === "focus" || nav.page().id === "timeline") && props.reader.evidence.visible()}>
        <EvidenceDesk desk={props.reader.evidence} phone/>
      </Show>
      <Show when={connection()} keyed>{value => <ProviderConnect target={value.target} returnFocus={value.opener} onClose={() => setConnection(undefined)} onConnected={() => { void desk.store.loadCatalog(value.target, { refresh: true }) }}/>}</Show>
      <Show when={dots()}>{opener => <DotsConnection returnFocus={opener()} onClose={() => setDots(undefined)}/>}</Show>
    </main>
  </>
}
