import { isSessionID } from "@ycoding-ai/remote"
import { useRouter } from "@tanstack/solid-router"
import { batch, createEffect, createMemo, createSignal, on, onCleanup, untrack } from "solid-js"
import { readSessionSearch, sessionURL } from "../../alert"
import { useRemote } from "../../context"
import type { RemoteStoreState } from "../../store"
import { allSettingsPages, settingsPages } from "../settings-navigation"
import { formatScreenHash, parseScreenHash } from "../screen-index-model"
import { captureFocusAnchor } from "../shell-model"
import type { TranscriptPosition } from "../transcript-nav"
import { destination, phoneDestination, type PhoneScreen, type PhoneSheet, type PhoneTab, type PhoneTarget } from "./contract"

export const tabs = [
  { id: "home", title: "Home", icon: "home" },
  { id: "sessions", title: "Chats", icon: "chat" },
  { id: "team", title: "Runs", icon: "run" },
  { id: "meet", title: "Meet", icon: "audio-lines" },
  { id: "explore", title: "Explore", icon: "menu" },
] as const

export const sheets = {
  spaces: "Switch workspace", manage: "Session actions", attach: "Add context", message: "Message actions",
  source: "Audio source", trace: "Completed steps", run: "Run details", account: "Sign out of this browser?",
  models: "Choose model", agents: "Choose agent", search: "Find screens", setnotifications: "Notifications", quota: "Quota details",
  projectAdd: "Add an existing Session", projectNew: "New session in this project", projectReview: "Review member",
} as const

export const screenDestinations: readonly PhoneScreen[] = [
  "focus", "board", "timeline", "sessions", "team", "settings", "projects", "team", "subagents", "shells",
  "agent", "shell", "tasks", "context", "usage", "usage", "quota", "answer", "answer", "artifacts",
  "changes", "reviews", "meet", "transcript", "live", "ask", "recap", "setvoice", "setvoice", "setvoice",
  "control", "control", "control", "attach", "models", "voicemenu", "meetmenu", "more", "machines", "context",
  "summary", "source", "control", "models", "repair", "setvoice", "live", "setcontrol",
  "setappearance", "setworkspace", "setnotifications", "setshortcuts", "setoffice", "setmodels", "setagents", "setvoice",
  "setmeet", "setcontrol", "setmachine", "setintegrations", "setprivacy", "setapp", "setaccount", "start", "signin",
  "invite", "pair", "repair", "commands", "setnotifications", "sessions", "location", "manage", "side", "pending",
  "goal", "profile", "find", "tool", "recall", "spaces", "newproject", "project", "members", "projectsettings",
  "swarm", "office", "reviews", "question", "form", "guard", "approve", "reviews", "decisions", "sessionSkills",
  "files", "diff", "restore", "artifact", "mcp", "system", "providers", "providers", "mcp", "skills", "plugins",
  "dots", "browser", "machines", "debug", "update", "voice", "transcript", "recap", "setcontrol", "control",
  "usage", "cost", "usage", "usage", "usage", "usage", "usage", "monitor", "usage", "usage", "usage", "incidents",
  "quota", "buttons", "inputs", "recovery", "overlays", "composers", "motion",
]

export const destinationTab = (id: PhoneScreen): PhoneTab => {
  if (id === "home" || id === "sessions" || id === "team" || id === "meet" || id === "explore") return id
  const group = destination(id)?.group
  if (group === "Conversation") return "sessions"
  if (group === "Team & work") return "team"
  if (group === "Meetings & voice") return "meet"
  return "explore"
}

export function sessionRetired(state: RemoteStoreState, id: string) {
  return state.closedSessionID === id || state.hiddenSessionIDs?.includes(id) === true || state.selectedSessionInfo?.id === id && state.selectedSessionInfo.removed === true
}

type Bookmark = { readonly id: PhoneSheet; readonly target: PhoneTarget; readonly focus?: string; top: number; selection?: string }
export type PhonePage = {
  readonly id: PhoneScreen
  readonly target: PhoneTarget
  readonly owner?: string
  readonly workspace?: string
  readonly device?: string
  readonly fresh?: boolean
  readonly link?: string
  readonly generation?: number
  readonly values: Map<string, string>
  top: number
  settingsScroll?: Partial<Record<PhoneScreen, number>>
  focus?: string
  anchor?: TranscriptPosition
  library?: Pick<RemoteStoreState, "sessionQuery" | "sessionFilter" | "selectedWorkspaceID">
}

type Visit = { readonly tab: PhoneTab; readonly stack: readonly PhonePage[]; readonly sheet?: Bookmark }
type HistoryEntry = { readonly visit: Visit; readonly prior?: string }
const last = (visit: Visit) => visit.stack[visit.stack.length - 1]!
const root = (tab: PhoneTab): PhonePage => ({ id: tab, top: 0, target: {}, values: new Map() })
const freshRoot = (tab: PhoneTab): Visit => ({ tab, stack: [root(tab)] })
const pageKey = (position: { readonly state: object }) => {
  const key: unknown = Reflect.get(position.state, "phoneKey")
  return typeof key === "string" ? key : undefined
}
const within = (visit: Visit, entry: PhonePage) => [visit.stack[0]!, ...visit.stack.slice(1).slice(-23), entry]
const routeFrom = (hash: string): { id: PhoneScreen; screen?: number } | undefined => {
  const screen = parseScreenHash(hash)
  const number = screen ?? allSettingsPages.find(page => hash === `#settings/${page.slug}`)?.id
  if (number !== undefined) {
    const id = screenDestinations[number - 1]
    if (id) return { id, screen }
  }
  const id = phoneDestination(hash)
  return id ? { id } : undefined
}

function entryFor(link: string): Visit {
  const url = new URL(link, location.origin)
  const params = Object.fromEntries(url.searchParams)
  const path = url.pathname.replace(/\/+$/, "")
  const requested = path === "/remote/session" ? readSessionSearch(params) : undefined
  const projectID = path === "/remote/projects" ? params.group_id : undefined
  const workspace = path === "/remote" ? params.workspace_id : undefined
  const fresh = path === "/remote" && (workspace !== undefined || params.source === "sessions" || params.source === "sidebar")
  const route = routeFrom(url.hash)
  const id = route?.id ?? (path === "/remote/session" || fresh ? "focus"
    : path === "/remote/sessions" ? "sessions" : path === "/remote/projects" ? projectID ? "project" : "projects"
    : path === "/remote/workspaces" ? "spaces" : path === "/remote/usage" ? "usage"
    : path === "/remote/settings" ? "settings" : "home")
  const tab = id === "focus" || id === "board" || id === "timeline" ? "sessions" : destinationTab(id)
  const target = { screen: route?.screen, projectID, sessionID: requested?.sessionID }
  const device = requested?.deviceID ?? (projectID || path === "/remote/usage" || path === "/remote/sessions" || fresh ? params.device_id : undefined)
  const page: PhonePage = { id, owner: requested?.sessionID, workspace, device, fresh, top: 0, target, link, values: new Map() }
  const nested = settingsPages.some(item => url.hash === `#settings/${item.slug}` || path === "/remote/settings" && route?.screen === item.id)
  if (route?.screen !== undefined && !nested) {
    const origin = entryFor(url.pathname + url.search)
    return { tab: origin.tab, stack: [...origin.stack, page] }
  }
  if (route && (nested || url.hash.startsWith("#settings/"))) {
    const explore = root("explore")
    explore.focus = `button[data-destination="${nested ? "settings" : id}"]`
    if (!nested) return { tab: "explore", stack: [explore, page] }
    const settings: PhonePage = { id: "settings", top: 0, values: new Map(), target: {}, focus: `button[aria-label="${CSS.escape(destination(id)!.title)}"]` }
    return { tab: "explore", stack: [explore, settings, page] }
  }
  const stack = id === tab ? [page] : [root(tab), page]
  return { tab, stack }
}

function address(page: PhonePage) {
  if (page.link) return page.link
  const device = page.device ? `?device_id=${encodeURIComponent(page.device)}` : ""
  const screen = page.target.screen
  if (screen !== undefined) return `${page.owner ? sessionURL(page.owner, page.device) : `/remote${device}`}${formatScreenHash(screen)}`
  if (page.fresh && page.id === "focus") {
    const query = new URLSearchParams({ source: "sessions" })
    if (page.workspace) query.set("workspace_id", page.workspace)
    if (page.device) query.set("device_id", page.device)
    return `/remote?${query}`
  }
  if (page.owner) {
    const base = sessionURL(page.owner, page.device)
    return page.id === "focus" ? base : `${base}#phone/${page.id}`
  }
  if (page.id === "sessions") return `/remote/sessions${device}`
  if (page.id === "home") return "/remote"
  if (page.id === "usage") return `/remote/usage${device}`
  if (page.id === "spaces") return "/remote/workspaces"
  if (page.id === "projects") return "/remote/projects"
  if (page.id === "project" && page.target.projectID && page.device) return `/remote/projects${device}&group_id=${encodeURIComponent(page.target.projectID)}`
  if (page.id === "settings") return "/remote/settings"
  return `/remote#phone/${page.id}`
}

function focusKey(element: Element | null) {
  if (!(element instanceof HTMLElement)) return undefined
  const message = element.closest<HTMLElement>("[data-message-id]")?.dataset.messageId
  const label = element.getAttribute("aria-label")
  if (message && label) return `[data-message-id="${CSS.escape(message)}"] ${element.localName}[aria-label="${CSS.escape(label)}"]`
  const session = element.closest<HTMLElement>("[data-session-id]")?.dataset.sessionId
  if (session) return `[data-session-id="${CSS.escape(session)}"] ${element.hasAttribute("data-manage") ? "[data-manage]" : "button"}`
  const task = element.closest<HTMLElement>("[data-task-id]")?.dataset.taskId
  if (task && label) return `[data-task-id="${CSS.escape(task)}"] ${element.localName}[aria-label="${CSS.escape(label)}"]`
  const project = element.closest<HTMLElement>("[data-project-id]")?.dataset.projectId
  if (project && label) return `[data-project-id="${CSS.escape(project)}"] ${element.localName}[aria-label="${CSS.escape(label)}"]`
  const workspace = element.closest<HTMLElement>("[data-workspace-id]")?.dataset.workspaceId
  if (workspace) return `[data-workspace-id="${CSS.escape(workspace)}"] button`
  const dest = element.dataset.destination
  if (dest) return `[data-destination="${CSS.escape(dest)}"]`
  return label ? `${element.localName}[aria-label="${CSS.escape(label)}"]` : undefined
}

export function createPhoneNavigation(enabled: () => boolean) {
  const remote = useRemote()
  const history = useRouter().history
  const [visit, setVisit] = createSignal(entryFor(history.location.href))
  const page = createMemo(() => last(visit()))
  const sheet = () => visit().sheet
  const machineFiles = () => {
    const layer = sheet()
    if (layer?.id !== "attach" || layer.target.itemID !== "paths" || page().id !== "focus") return false
    const state = remote.state()
    return layer.target.revision === String(state.generation) && state.transport.kind === "open" &&
      (page().fresh ? !layer.target.sessionID : !!layer.target.sessionID && layer.target.sessionID === state.activeSessionID)
  }
  const byTab = new Map<PhoneTab, Visit>()
  const records = new Map<string, HistoryEntry>()
  const positions = new Map<string, TranscriptPosition>()
  const directory = createSignal(false)
  const [collapsedDecision, setCollapsedDecision] = createSignal<string>()
  const [editorHidden, setEditorHidden] = createSignal(false)
  const [reveal, setReveal] = createSignal<string>()
  const [notice, setNotice] = createSignal<{ text: string; error: boolean; undo?: string }>()
  const [opener, setOpener] = createSignal<HTMLElement>()
  const [change, setChange] = createSignal(0)
  let host: HTMLElement | undefined
  let savedLink = history.location.href
  let returning: string | undefined
  let owner: string | undefined
  let device: string | undefined
  const currentDevice = remote.select(state => state.activeDeviceID)
  const reading = () => ["focus", "board", "timeline", "changes", "diff", "tool", "answer", "artifact", "reviews", "team"].includes(page().id)
  const watchesTeam = () => reading() || !!sheet() || [
    "context", "files", "artifacts", "image", "agent", "office", "monitor", "swarm", "subagents", "pending",
    "shells", "shell", "shellarchive", "tasks", "terminal", "side", "btw", "goal", "more", "approve", "guard",
    "question", "form", "decisions", "settled", "stop",
  ].includes(page().id)
  const watchesInteraction = () => ["focus", "board", "timeline", "control", "browser", "chrome", "setcontrol", "stop"].includes(page().id)
  const meetingActive = () => ["meet", "meetmenu", "source", "link", "live", "transcript", "notes", "activity", "speech", "ask", "end", "recaps", "recap", "meetingactions"].includes(page().id) || sheet()?.id === "source"
  const remember = () => {
    const visible = page()
    const content = host?.querySelector<HTMLElement>(".phone__scroll")
    if (content && (visible.id === "sessions" || visible.id === "archive")) {
      const state = remote.state()
      visible.library = { sessionQuery: state.sessionQuery, sessionFilter: state.sessionFilter, selectedWorkspaceID: state.selectedWorkspaceID }
    }
    if (content) {
      visible.top = content.scrollTop
      const parent = visit().stack.at(-2)
      if (parent?.id === "settings") {
        parent.settingsScroll ??= {}
        parent.settingsScroll[visible.id] = visible.top
      }
      if (visible.id === "focus") {
        const capture = captureFocusAnchor(content)
        if (capture.kind !== "unavailable") {
          visible.anchor = capture.kind === "anchor" ? capture.position : undefined
          const id = visible.owner
          if (id && owner === remote.state().owner?.id && device === currentDevice() && !hidden(id)) {
            positions.delete(id)
            if (visible.anchor) positions.set(id, visible.anchor)
            if (positions.size > 24) positions.delete(positions.keys().next().value!)
          }
        }
      }
    }
    const overlay = sheet()
    if (overlay) {
      const body = host?.querySelector("dialog[open] .overlay__body")
      if (body) {
        overlay.top = body.scrollTop
        if (body.contains(document.activeElement)) overlay.selection = focusKey(document.activeElement)
      }
    }
    if (!overlay && host?.contains(document.activeElement) && !document.activeElement?.closest(".phone__tabs")) visible.focus = focusKey(document.activeElement)
  }
  const notify = (text: string, error = false, undo?: string) => { setNotice({ text, error, undo }) }
  const hidden = (id: string) => sessionRetired(remote.state(), id)
  const invalid = (entry: PhonePage) => {
    if (entry.device !== undefined && entry.device !== currentDevice()) return false
    return [entry.owner, entry.target.sessionID, entry.target.taskID].some(id => id && hidden(id))
  }
  const safe = (value: Visit): Visit => {
    const top = last(value)
    if (invalid(top)) return freshRoot("sessions")
    const stack = value.stack.filter(entry => !invalid(entry))
    const overlay = value.sheet?.target.sessionID && hidden(value.sheet.target.sessionID) ? undefined : value.sheet
    if (stack.length === value.stack.length && overlay === value.sheet) return value
    return { tab: value.tab, stack, sheet: overlay }
  }
  const apply = (next: Visit, write?: "push" | "replace") => {
    const prior = visit()
    remember()
    const current = safe(next)
    const opened = last(current)
    const changed = opened !== page()
    if (current.tab !== prior.tab && !invalid(last(prior)) && byTab.has(prior.tab)) byTab.set(prior.tab, safe(prior))
    byTab.set(current.tab, current)
    if (write) {
      const key = crypto.randomUUID()
      const active = pageKey(history.location)
      const previous = active ? records.get(active) : undefined
      records.set(key, { visit: current, prior: write === "push" ? active : previous?.prior })
      if (records.size > 128) records.delete(records.keys().next().value!)
      savedLink = address(opened)
      history[write](savedLink, { phoneKey: key })
    } else savedLink = history.location.href
    batch(() => {
      if (changed) {
        setCollapsedDecision(undefined)
        setEditorHidden(false)
        if (!notice()?.undo) setNotice(undefined)
        setChange(value => value + 1)
      }
      setReveal(undefined)
      if (!current.sheet) setOpener(undefined)
      setVisit(current)
    })
  }
  const accept = (position: typeof history.location) => {
    returning = undefined
    if (!enabled()) return
    const key = pageKey(position)
    const saved = key ? records.get(key)?.visit : undefined
    if (saved === visit() && savedLink === position.href) return
    const target = saved && address(last(saved)) === position.href ? saved : entryFor(position.href)
    const accepted = safe(target)
    apply(accepted, last(accepted) !== last(target) ? "replace" : undefined)
  }
  onCleanup(history.subscribe(event => {
    const key = pageKey(event.location)
    if ((event.action.type === "PUSH" || event.action.type === "REPLACE") && key && records.has(key) && savedLink === event.location.href) return
    untrack(() => accept(event.location))
  }))
  createEffect(on(enabled, active => {
    if (!active) return
    const key = pageKey(history.location)
    if (history.location.href !== savedLink || key && records.has(key) && records.get(key)?.visit !== visit()) accept(history.location)
    byTab.set(visit().tab, visit())
    if (!key || !records.has(key)) {
      const token = crypto.randomUUID()
      records.set(token, { visit: visit() })
      history.replace(history.location.href, { ...history.location.state, phoneKey: token })
    }
  }))
  const discard = (sessionID: string) => {
    positions.delete(sessionID)
    const matches = (entry: PhonePage) => entry.owner === sessionID || entry.target.sessionID === sessionID || entry.target.taskID === sessionID
    for (const [key, value] of records) if (value.visit.stack.some(matches) || value.visit.sheet?.target.sessionID === sessionID) records.delete(key)
    for (const [tab, value] of byTab) {
      if (!value.stack.some(matches) && value.sheet?.target.sessionID !== sessionID) continue
      const stack = value.stack.filter(entry => !matches(entry))
      byTab.set(tab, stack.length ? { tab, stack } : freshRoot(tab))
    }
    if (notice()?.undo === sessionID) setNotice(undefined)
  }
  const reset = (tab: PhoneTab) => apply(freshRoot(tab), "replace")
  createEffect(on([remote.select(state => state.owner?.id), currentDevice], ([account, machine]) => {
    if (owner && owner !== account || device && device !== machine) {
      byTab.clear()
      records.clear()
      positions.clear()
      directory[1](false)
      setNotice(undefined)
      setReveal(undefined)
      setOpener(undefined)
      returning = undefined
      const incoming = enabled() && account && account === owner && machine ? entryFor(history.location.href) : undefined
      if (enabled()) apply(incoming && last(incoming).device === machine ? incoming : freshRoot("home"), "replace")
      else setVisit(freshRoot("home"))
    }
    owner = account
    device = machine
  }))
  const hiddenSessions = remote.select(state => state.hiddenSessionIDs)
  const closedSession = remote.select(state => state.closedSessionID)
  createEffect(on([hiddenSessions, closedSession], ([ids, closed]) => {
    for (const id of new Set([...(ids ?? []), ...(closed ? [closed] : [])])) discard(id)
    const next = safe(visit())
    if (next !== visit() && enabled()) apply(next, "replace")
  }))
  const tab = (id: PhoneTab) => {
    const current = visit()
    if (current.tab === id && page().id === id && !current.sheet) {
      const scroll = host?.querySelector<HTMLElement>(".phone__scroll")
      if (scroll) scroll.scrollTop = 0
      setReveal(undefined)
      return
    }
    const next = current.tab === id ? undefined : byTab.get(id)
    apply(next ?? freshRoot(id), "push")
  }
  const back = () => {
    if (returning) return
    if (reveal()) { setReveal(undefined); return }
    const current = visit()
    if (current.sheet || current.stack.length > 1) {
      const stack = current.sheet ? current.stack : current.stack.slice(0, -1)
      const active = pageKey(history.location)
      const prior = active && records.get(active)?.prior
      const previous = prior ? records.get(prior)?.visit : undefined
      if (previous && (!previous.sheet || !current.sheet && previous.sheet.id === "run" && ["agent", "project"].includes(page().id)) && previous.tab === current.tab && last(previous) === stack.at(-1) && !invalid(last(previous))) {
        returning = prior
        history.flush()
        history.back()
        return
      }
      apply({ tab: current.tab, stack }, "replace")
      return
    }
    if (current.tab !== "home") tab("home")
  }
  const go = (id: PhoneScreen, target: PhoneTarget = {}) => {
    if (target.sessionID && remote.state().hiddenSessionIDs?.includes(target.sessionID)) return notify("This chat is no longer in the workspace.", true)
    const from = page()
    const active = visit()
    const chat = id === "focus" || id === "btw" || id === "fork" || id === "share" || id === "export" || id === "find" || id === "timeline" || id === "board"
    const sourceOwner = from.device && from.device !== currentDevice() ? undefined : from.owner
    const project = id === "projects" || id === "project"
    const sessionID = project ? target.sessionID : chat ? target.sessionID ?? sourceOwner ?? (from.fresh ? undefined : remote.state().activeSessionID) : sourceOwner
    const owner = sessionID && !hidden(sessionID) ? sessionID : undefined
    const anchor = id !== "focus" ? undefined : target.messageID ? { key: target.messageID, callID: target.callID, top: 0 } : owner ? positions.get(owner) : undefined
    const next: PhonePage = { id, target, owner, anchor, workspace: from.workspace, device: currentDevice(), fresh: from.fresh && !owner, top: from.settingsScroll?.[id] ?? 0, generation: remote.state().generation, values: new Map() }
    if (from.id === id && JSON.stringify(from.target) === JSON.stringify(target) && !active.sheet) return
    const retainRun = active.sheet?.id === "run" && (id === "agent" || id === "project")
    apply({ tab: active.tab, stack: within(active, next) }, active.sheet && !retainRun ? "replace" : "push")
  }
  const focus = (sessionID: string, messageID?: string, callID?: string) => {
    if (!isSessionID(sessionID) || hidden(sessionID)) return notify("This chat is no longer in the workspace.", true)
    go("focus", { sessionID, messageID, callID })
  }
  const newChat = (workspace?: string, replace = false) => {
    const active = visit()
    const next: PhonePage = { id: "focus", fresh: true, workspace, device: currentDevice(), top: 0, target: {}, values: new Map() }
    apply({ tab: active.tab, stack: within(active, next) }, replace || active.sheet ? "replace" : "push")
  }
  const previous = (id: PhoneScreen) => {
    const active = visit()
    const at = active.stack.findLastIndex(item => item.id === id)
    if (at < 0) { go(id); return }
    apply({ tab: active.tab, stack: active.stack.slice(0, at + 1) }, "replace")
  }
  const created = (id: string) => {
    const active = visit()
    const at = active.stack.findLastIndex(item => item.id === "focus" && !item.fresh)
    const parent = at >= 0 ? active.stack.slice(0, at + 1) : active.stack.slice(0, 1)
    const next: PhonePage = { id: "focus", target: { sessionID: id }, owner: id, device: currentDevice(), top: 0, values: new Map() }
    apply({ tab: active.tab, stack: [...parent, next] }, "replace")
  }
  const showSheet = (id: PhoneSheet, target: PhoneTarget = {}) => {
    if (target.sessionID && remote.state().hiddenSessionIDs?.includes(target.sessionID)) return
    const current = visit()
    const trigger = document.activeElement
    if (!current.sheet) setOpener(trigger instanceof HTMLElement && trigger !== document.body ? trigger : undefined)
    apply({ ...current, sheet: { id, target, focus: current.sheet?.focus ?? focusKey(trigger), top: 0 } }, current.sheet ? "replace" : "push")
  }
  const screen = (number: number) => {
    const id = screenDestinations[number - 1]
    if (!id || page().target.screen === number) return
    if (page().target.screen === undefined) return go(id, { screen: number, sessionID: page().owner })
    const current = visit()
    const owner = page().owner
    const next: PhonePage = { id, owner, target: { screen: number, sessionID: owner }, device: currentDevice(), top: 0, values: new Map() }
    apply({ tab: current.tab, stack: [...current.stack.slice(0, -1), next] }, "replace")
  }
  const exitReview = () => {
    if (page().target.screen === undefined) return
    const current = visit()
    const origin = current.stack.findLastIndex(entry => entry.target.screen === undefined)
    apply(origin < 0 ? freshRoot(current.tab) : { tab: current.tab, stack: current.stack.slice(0, origin + 1) }, "replace")
  }
  const attach = (element: HTMLElement) => {
    host = element
    onCleanup(() => { remember(); host = undefined; setOpener(undefined) })
  }
  const value = (key: string, fallback = "") => {
    const entry = page()
    const [text, setText] = createSignal(entry.values.get(key) ?? fallback)
    return [text, (next: string) => { entry.values.set(key, next); setText(next) }] as const
  }
  return { directory, collapsedDecision, setCollapsedDecision, editorHidden, setEditorHidden, reading, watchesTeam, watchesInteraction, meetingActive, visit, page, sheet, machineFiles, reveal, setReveal, opener, change, attach, remember, notify, notice, clearNotice: () => setNotice(undefined), tab, reset, back, go, openSession: focus, newChat, previous, created, showSheet, screen, exitReview, discard, value }
}

export type PhoneNavigation = ReturnType<typeof createPhoneNavigation>
