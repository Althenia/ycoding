import { SCHEMES, SCHEME_IDS, type SchemeID } from "../../theme/schemes"
import { themePreferenceLabel, type ThemePreference } from "../../theme/theme"
import { executionModeWord, nextExecutionMode, type AutonomyMode, type ExecutionMode } from "../autonomy"
import { approvalActions, submission } from "./composer-logic"
import { ATELIER_NEXT_SHORTCUT, ATELIER_PREVIOUS_SHORTCUT, ATELIER_VIEWS, nextAtelierView, type AtelierView } from "./atelier-view"
import type { RemoteView } from "./shell-model"
import type { ModelOption } from "../catalog"
import type { ModelRefView } from "../projection"

export type PaletteModelBinding = {
  readonly key: string
  readonly selected: () => ModelRefView | undefined
  readonly recent: () => readonly ModelRefView[]
  readonly rememberedVariant: (model: ModelOption, profile?: string) => string | undefined
  readonly choose: (model: ModelRefView) => void
  readonly auto?: () => { readonly active: boolean; readonly using?: ModelRefView; readonly choose: () => void } | undefined
  readonly custom?: (model: ModelRefView) => Promise<string | undefined>
}

export const paletteGroups = ["Session", "Commands", "Skills", "Navigation", "Settings", "Account"] as const

export type PaletteGroup = (typeof paletteGroups)[number]

export type PaletteIntent =
  | { readonly type: "compact" }
  | { readonly type: "find" }
  | { readonly type: "interrupt" }
  | { readonly type: "stopGoal" }
  | { readonly type: "approvalMode"; readonly mode: AutonomyMode }
  | { readonly type: "execution"; readonly execution: ExecutionMode }
  | { readonly type: "defer"; readonly defer: boolean }
  | { readonly type: "keepAwake" }
  | { readonly type: "refreshInteraction" }
  | { readonly type: "dotsConnection" }
  | { readonly type: "skill"; readonly skill: string }
  | { readonly type: "draft"; readonly text: string }
  | { readonly type: "go"; readonly view: "new" | "sessions" | "session" | "projects" | "usage" | "settings" }
  | { readonly type: "openSession"; readonly sessionID: string }
  | { readonly type: "team" }
  | { readonly type: "atelierView"; readonly view: AtelierView }
  | { readonly type: "device"; readonly deviceID: string }
  | { readonly type: "workspace"; readonly workspaceID: string }
  | { readonly type: "theme"; readonly preference: ThemePreference }
  | { readonly type: "scheme"; readonly scheme: SchemeID }
  | { readonly type: "readNotifications" }
  | { readonly type: "reconnect" }
  | { readonly type: "model" }
  | { readonly type: "connectProvider" }
  | { readonly type: "signOut" }

export type PaletteAction = {
  readonly id: string
  readonly title: string
  readonly description?: string
  readonly group: PaletteGroup
  /** Extra search terms: slash names, aliases, and nouns the title does not contain. */
  readonly keywords: string
  /** A key chord shown at the end of the row. */
  readonly hint?: string
  readonly intent: PaletteIntent
}

export type PaletteContext = {
  readonly view: RemoteView
  readonly connected: boolean
  readonly canCreateSession: boolean
  readonly canSelectModel: boolean
  readonly canConnectProvider: boolean
  /** Present only while a Session of the connected machine is selected. */
  readonly session?: {
    readonly id: string
    readonly running: boolean
    readonly managedChild: boolean
    readonly canSetApproval?: boolean
    readonly execution?: ExecutionMode
    readonly goalActive: boolean
    readonly deferred?: boolean
    readonly canRefreshInteraction?: boolean
  }
  readonly commands: readonly { readonly name: string; readonly description?: string }[]
  readonly skills: readonly { readonly id: string; readonly name: string; readonly description?: string }[]
  readonly sessions: readonly { readonly id: string; readonly title: string; readonly running?: boolean; readonly archived: boolean }[]
  readonly devices: readonly { readonly id: string; readonly name: string; readonly online: boolean; readonly active: boolean }[]
  readonly activeDeviceID?: string
  readonly workspaces: readonly { readonly id: string; readonly label: string }[]
  readonly selectedWorkspaceID?: string
  readonly theme: ThemePreference
  readonly scheme: SchemeID
  readonly unreadNotifications: number
  readonly canReconnect: boolean
  readonly hasTeam: boolean
  /** Present only while the Session view tabs are shown. */
  readonly atelierView?: AtelierView
  readonly signedIn: boolean
}

const themePreferences = ["system", "light", "dark"] as const

/** Every action available in the current view and state, in display order. */
export function paletteActions(context: PaletteContext): readonly PaletteAction[] {
  return [
    ...sessionActions(context),
    ...commandActions(context),
    ...skillActions(context),
    ...navigationActions(context),
    ...settingsActions(context),
    ...accountActions(context),
  ]
}

function sessionActions(context: PaletteContext): readonly PaletteAction[] {
  const session = context.session
  if (!session) return []
  const interrupt: PaletteAction[] = session.running
    ? [{ id: "session.interrupt", title: "Interrupt session", description: "Stop the running step", group: "Session", keywords: "stop cancel halt", intent: { type: "interrupt" } }]
    : []
  const interactionRefresh: PaletteAction[] = session.canRefreshInteraction
    ? [{ id: "session.interaction.refresh", title: "Refresh interaction status", description: "Retry reading browser or desktop control status", group: "Session", keywords: "interaction browser macos chrome refresh status", intent: { type: "refreshInteraction" } }]
    : []
  if (!context.connected) return []
  const find: PaletteAction[] = context.view === "/remote/session"
    ? [{ id: "session.find", title: "Find in conversation", description: "Search every message of this conversation", group: "Session", keywords: "/find search text message history", intent: { type: "find" } }]
    : []
  if (session.managedChild) return [...interrupt, ...find, ...interactionRefresh]
  return [
    ...interrupt,
    ...find,
    ...interactionRefresh,
    { id: "session.compact", title: "Compact session", description: "Summarize earlier context", group: "Session", keywords: "/compact /summarize summarize context", intent: { type: "compact" } },
    { id: "session.goal", title: "Set goal…", description: "Start an autonomous goal in the composer", group: "Session", keywords: "/goal autonomous autonomy", intent: { type: "draft", text: "/goal " } },
    { id: "session.suggest", title: "Suggest next message", description: "Suggest your next message", group: "Session", keywords: "/suggest prediction next message", intent: { type: "draft", text: "/suggest " } },
    { id: "session.prompt", title: "Generate prompt", description: "Generate a prompt from a rough intent", group: "Session", keywords: "/prompt generate prompt", intent: { type: "draft", text: "/prompt " } },
    ...(session.goalActive
      ? [{ id: "session.goal.stop", title: "Stop goal", description: "End the active autonomous goal", group: "Session" as const, keywords: "goal autonomous cancel", intent: { type: "stopGoal" as const } }]
      : []),
    ...(session.canSetApproval ? Object.entries(approvalActions).map(([name, { mode, description }]): PaletteAction => ({
      id: `session.approval.${name}`,
      title: description,
      group: "Session",
      keywords: `/${name}`,
      intent: { type: "approvalMode", mode },
    })) : []),
    ...(session.execution === undefined ? [] : [{
      id: "session.execution",
      title: `Switch execution to ${executionModeWord(nextExecutionMode(session.execution))}`,
      description: session.execution === "sandboxed" ? "Run shell commands unconfined in Full Access" : "Confine shell commands inside the OS sandbox",
      group: "Session" as const,
      keywords: "/sandbox execution mode full access sandboxed",
      intent: { type: "execution" as const, execution: nextExecutionMode(session.execution) },
    }]),
    ...(session.deferred === undefined ? [] : [{ id: "session.defer", title: session.deferred ? "Disable defer" : "Enable defer", description: "Unresolved manual decisions wait in Review; keep-awake is held while deferred", group: "Session" as const, keywords: "/defer autonomy", intent: { type: "defer" as const, defer: !session.deferred } }]),
    { id: "machine.keepAwake", title: "Toggle keep machine awake", description: "Flip this machine's manual keep-awake preference", group: "Session" as const, keywords: "/keep-awake machine sleep lid", intent: { type: "keepAwake" as const } },
  ]
}

function commandActions(context: PaletteContext): readonly PaletteAction[] {
  const session = context.session
  if (!session || !context.connected || session.managedChild) return []
  return context.commands
    .filter((command) => !Object.hasOwn(approvalActions, command.name) && !["compact", "goal", "suggest", "prompt", "sleep", "wake", "defer", "sandbox", "keep-awake"].includes(command.name))
    .filter((command) => submission(`/${command.name}`, [], {
      status: "ready",
      agents: [],
      models: [],
      commands: context.commands,
      skills: [],
      references: [],
      resources: [],
    }, "steer").kind !== "invalid")
    .map((command) => ({
      id: `command.${command.name}`,
      title: `/${command.name}`,
      description: command.description,
      group: "Commands" as const,
      keywords: `command ${command.name}`,
      intent: { type: "draft" as const, text: `/${command.name} ` },
    }))
}

function skillActions(context: PaletteContext): readonly PaletteAction[] {
  const session = context.session
  if (!session || !context.connected || session.managedChild) return []
  return context.skills.map((skill) => ({
    id: `skill.${skill.id}`,
    title: `Activate skill: ${skill.name}`,
    description: skill.description,
    group: "Skills" as const,
    keywords: `skill $${skill.id} ${skill.id}`,
    intent: { type: "skill" as const, skill: skill.id },
  }))
}

function atelierViewActions(current: AtelierView): readonly PaletteAction[] {
  const keywords = "view tab canvas focus sheet timeline switch"
  const to = (id: string, title: string, description: string, hint: string, view: AtelierView): PaletteAction => ({ id, title, description, hint, group: "Navigation", keywords, intent: { type: "atelierView", view } })
  return [
    ...ATELIER_VIEWS.filter((entry) => entry.id !== current).map((entry) => to(`view.${entry.id}`, `Show ${entry.label}`, "Session view", entry.shortcut, entry.id)),
    to("view.next", "Next Session view", "Step forward, wrapping", ATELIER_NEXT_SHORTCUT, nextAtelierView(current, 1)),
    to("view.previous", "Previous Session view", "Step back, wrapping", ATELIER_PREVIOUS_SHORTCUT, nextAtelierView(current, -1)),
  ]
}

function navigationActions(context: PaletteContext): readonly PaletteAction[] {
  const go = (view: "new" | "sessions" | "session" | "projects" | "usage" | "settings"): PaletteIntent => ({ type: "go", view })
  return [
    ...(context.atelierView === undefined ? [] : atelierViewActions(context.atelierView)),
    ...(context.canCreateSession && context.view !== "/remote"
      ? [{ id: "nav.new", title: "New chat", description: "Start a conversation on this machine", group: "Navigation" as const, keywords: "create conversation chat", intent: go("new") }]
      : []),
    ...(context.session && context.view !== "/remote/session"
      ? [{ id: "nav.session", title: "Go to session", description: "Return to the open conversation", group: "Navigation" as const, keywords: "conversation chat", intent: go("session") }]
      : []),
    ...(context.view === "/remote/sessions" ? [] : [{ id: "nav.sessions", title: "Go to Sessions", description: "Browse every session", group: "Navigation" as const, keywords: "list sessions", intent: go("sessions") }]),
    ...(context.view === "/remote/projects" ? [] : [{ id: "nav.projects", title: "Go to Projects", description: "Master chats, member Sessions, and Project settings", group: "Navigation" as const, keywords: "projects master members delegation notifications", intent: go("projects") }]),
    ...(context.view === "/remote/usage" ? [] : [{ id: "nav.usage", title: "Go to Usage", description: "Spend, tokens, and provider quotas", group: "Navigation" as const, keywords: "cost quota", intent: go("usage") }]),
    ...(context.view === "/remote/settings" ? [] : [{ id: "nav.settings", title: "Go to Settings", description: "Machine, account, app, and notifications", group: "Navigation" as const, keywords: "preferences configuration", intent: go("settings") }]),
    ...(context.hasTeam ? [{ id: "nav.team", title: "Open Team", description: "Subagents, shells, and side chats", group: "Navigation" as const, keywords: "subagents children shells side chats", intent: { type: "team" as const } }] : []),
    ...context.sessions
      .filter((session) => session.id !== context.session?.id && !session.archived)
      .map((session) => ({
        id: `session.open.${session.id}`,
        title: `Open session: ${session.title}`,
        description: session.running === true ? "Running" : undefined,
        group: "Navigation" as const,
        keywords: "switch conversation",
        intent: { type: "openSession" as const, sessionID: session.id },
      })),
    ...context.devices
      .filter((device) => device.online && !device.active)
      .map((device) => ({
        id: `device.switch.${device.id}`,
        title: `Switch machine: ${device.name}`,
        description: "Online",
        group: "Navigation" as const,
        keywords: "device computer connect",
        intent: { type: "device" as const, deviceID: device.id },
      })),
    ...context.workspaces
      .filter((workspace) => workspace.id !== context.selectedWorkspaceID)
      .map((workspace) => ({
        id: `workspace.select.${workspace.id}`,
        title: `Switch workspace: ${workspace.label}`,
        group: "Navigation" as const,
        keywords: "project directory folder",
        intent: { type: "workspace" as const, workspaceID: workspace.id },
      })),
  ]
}

function settingsActions(context: PaletteContext): readonly PaletteAction[] {
  return [
    ...(context.activeDeviceID !== undefined ? [{ id: "dots.connection", title: "Dots connection", description: "Connection and access for every eligible Session on this backend", group: "Settings" as const, keywords: "dots computer profile configuration access connect disconnect", intent: { type: "dotsConnection" as const } }] : []),
    ...(context.connected && context.canSelectModel && (context.view === "/remote" || !context.session?.managedChild)
      ? [{ id: "settings.model", title: "Select provider and model…", description: "Choose a model, profile, and reasoning effort", group: "Settings" as const, keywords: "/models /model provider profile variant account", intent: { type: "model" as const } }]
      : []),
    ...(context.connected && context.canConnectProvider
      ? [{ id: "settings.provider.connect", title: "Connect provider…", description: "Add or replace a profile on this machine", group: "Settings" as const, keywords: "/connect integration login account credentials", intent: { type: "connectProvider" as const } }]
      : []),
    ...themePreferences
      .filter((preference) => preference !== context.theme)
      .map((preference) => ({
        id: `theme.${preference}`,
        title: `Theme: ${themePreferenceLabel(preference)}`,
        description: preference === "system" ? "Follow the device appearance" : `Use the ${preference} appearance`,
        group: "Settings" as const,
        keywords: "appearance color scheme dark light toggle",
        intent: { type: "theme" as const, preference },
      })),
    ...SCHEME_IDS
      .filter((scheme) => scheme !== context.scheme)
      .map((scheme) => ({
        id: `scheme.${scheme}`,
        title: `Color scheme: ${SCHEMES[scheme].label}`,
        description: `Use the ${SCHEMES[scheme].label} color palette`,
        group: "Settings" as const,
        keywords: "appearance color theme palette contrast",
        intent: { type: "scheme" as const, scheme },
      })),
    ...(context.view === "/remote/settings"
      ? []
      : [
          { id: "settings.machine", title: "Keep machine awake…", description: "Open Settings → Machine", group: "Settings" as const, keywords: "sleep caffeinate machine awake", intent: { type: "go" as const, view: "settings" as const } },
          { id: "settings.notifications", title: "Notification settings", description: "Open Settings → Notifications", group: "Settings" as const, keywords: "alerts push", intent: { type: "go" as const, view: "settings" as const } },
        ]),
    ...(context.unreadNotifications > 0
      ? [{ id: "notifications.read", title: "Mark all notifications read", description: `${context.unreadNotifications} unread`, group: "Settings" as const, keywords: "clear alerts", intent: { type: "readNotifications" as const } }]
      : []),
  ]
}

function accountActions(context: PaletteContext): readonly PaletteAction[] {
  return [
    ...(context.canReconnect ? [{ id: "account.reconnect", title: "Reconnect to machine", description: "Open a fresh relay connection", group: "Account" as const, keywords: "connection relay retry", intent: { type: "reconnect" as const } }] : []),
    ...(context.signedIn ? [{ id: "account.signout", title: "Sign out", description: "End this browser's workspace session", group: "Account" as const, keywords: "log out logout account", intent: { type: "signOut" as const } }] : []),
  ]
}

/**
 * Narrows and ranks actions for a query. Every whitespace-separated term must match; a
 * leading slash is ignored so `/compact` finds the action its keywords name. Equal scores
 * keep their display order.
 */
export function filterPaletteActions(actions: readonly PaletteAction[], query: string): readonly PaletteAction[] {
  const trimmed = query.trimStart()
  const scoped = trimmed.startsWith("$") ? actions.filter((action) => action.group === "Skills") : actions
  const terms = query.toLowerCase().split(/\s+/).map((term) => term.replace(/^[/$]/, "")).filter((term) => term.length > 0)
  if (terms.length === 0) return scoped
  return scoped
    .map((action, index) => ({ action, index, score: rank(action, terms) }))
    .filter((entry): entry is { action: PaletteAction; index: number; score: number } => entry.score !== undefined)
    .toSorted((left, right) => right.score - left.score || left.index - right.index)
    .map((entry) => entry.action)
}

/** The title split into runs, marking what the query matched: whole terms where they occur, otherwise their letters in order. */
export function highlightSegments(text: string, query: string): readonly { readonly text: string; readonly match: boolean }[] {
  const lower = text.toLowerCase()
  const marked = new Set<number>()
  for (const term of query.toLowerCase().split(/\s+/).map((part) => part.replace(/^[/$]/, "")).filter((part) => part.length > 0)) {
    const at = lower.indexOf(term)
    if (at >= 0) {
      for (let index = at; index < at + term.length; index += 1) marked.add(index)
      continue
    }
    const letters: number[] = []
    let next = 0
    for (let index = 0; index < lower.length && next < term.length; index += 1) if (lower[index] === term[next]) { letters.push(index); next += 1 }
    if (next === term.length) letters.forEach((index) => marked.add(index))
  }
  const runs: { text: string; match: boolean }[] = []
  for (let index = 0; index < text.length; index += 1) {
    const match = marked.has(index)
    const last = runs.at(-1)
    if (last?.match === match) last.text += text.charAt(index)
    else runs.push({ text: text.charAt(index), match })
  }
  return runs
}

function rank(action: PaletteAction, terms: readonly string[]): number | undefined {
  const scores = terms.map((term) => termScore(action, term))
  return scores.includes(0) ? undefined : scores.reduce((total, score) => total + score, 0)
}

function termScore(action: PaletteAction, term: string): number {
  const title = action.title.toLowerCase().replace(/^\//, "")
  if (title.startsWith(term)) return 100
  if (title.split(/[^a-z0-9]+/).some((word) => word.startsWith(term))) return 80
  if (title.includes(term)) return 60
  if (action.keywords.toLowerCase().split(/\s+/).some((word) => word.replace(/^[/$]/, "").startsWith(term))) return 50
  if (action.keywords.toLowerCase().includes(term)) return 40
  if (action.group.toLowerCase().includes(term)) return 20
  if (action.description?.toLowerCase().includes(term)) return 15
  return isSubsequence(term, title) ? 10 : 0
}

function isSubsequence(term: string, text: string): boolean {
  let index = 0
  for (const character of text) if (character === term[index]) index += 1
  return index === term.length
}

export type PaletteSection = { readonly group: PaletteGroup | undefined; readonly actions: readonly PaletteAction[] }

/**
 * Display sections: Session leads inside a Session and Navigation leads elsewhere. A ranked
 * result list is one section without a group so relevance order is preserved.
 */
export function paletteSections(actions: readonly PaletteAction[], view: RemoteView, ranked: boolean): readonly PaletteSection[] {
  if (ranked) return actions.length === 0 ? [] : [{ group: undefined, actions }]
  const order = view === "/remote/session" ? paletteGroups : ["Navigation", ...paletteGroups.filter((group) => group !== "Navigation")] as readonly PaletteGroup[]
  return order.flatMap((group) => {
    const members = actions.filter((action) => action.group === group)
    return members.length === 0 ? [] : [{ group, actions: members }]
  })
}
