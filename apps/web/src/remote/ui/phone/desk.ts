import { batch, createEffect, createMemo, createSignal, on, onCleanup, untrack } from "solid-js"
import { catalogKey, type CatalogTarget } from "../../catalog"
import { useRemote } from "../../context"
import { preferredComposerModel, readPreferredModel, readRecentModels, rememberRecentModel, writePreferredModel } from "../../preferences"
import { createRemoteQuery } from "../../query"
import { selectedConnectorWorkspace, type SessionInfoView } from "../../store"
import { workspaceLabels } from "../../view-model"
import type { AtelierViewStore } from "../atelier-view"
import type { PaletteModelBinding } from "../command-palette-model"
import { modelSelection, modelSelectionKey, nextMessageModel, reconcileMentions } from "../composer-logic"
import { useComposerMemory } from "../composer-memory"
import type { PhoneProps } from "./contract"
import type { PhoneNavigation } from "./navigation"

export type WorkspaceProps = Pick<PhoneProps, "reader" | "projects" | "office" | "inbox" | "meeting" | "meetingDraft" | "workspaceID"> & {
  readonly navigation: PhoneNavigation
  readonly machine: string
  readonly routeError?: string
  readonly atelier: AtelierViewStore
}

export function createPhoneDesk(props: WorkspaceProps) {
  const remote = useRemote()
  const state = remote.state
  const store = remote.store
  const nav = props.navigation
  const memory = useComposerMemory()
  const current = remote.select(s => s.activeSessionID)
  const device = remote.select(s => s.activeDeviceID)
  const generation = remote.select(s => s.generation)
  const account = remote.select(s => s.owner?.id)
  const online = remote.select(s => s.transport.kind === "open" && s.connection.kind === "connected")
  const rooms = remote.select(s => s.sessionGroups)
  const workspace = remote.select(s => s.selectedWorkspaceID)
  const hiddenIDs = remote.select(s => s.hiddenSessionIDs)
  const visible = (id: string) => !hiddenIDs()?.includes(id)
  const listed = createRemoteQuery(store.queryClient, () => remote.queries.workspaces(remote.scope(), online() && (
    !!nav.page().fresh || nav.sheet()?.id === "spaces" || ["spaces", "move", "directory", "location", "members", "newproject"].includes(nav.page().id))))
  const workspaces = createMemo(() => listed().isSuccess ? listed().data ?? rooms() : rooms())
  const labels = createMemo(() => workspaceLabels(workspaces()))
  const workspaceName = (id?: string) => id ? labels().get(id) ?? workspaces().find(item => item.id === id)?.name : undefined
  const sessionWorkspace = (row: SessionInfoView) => selectedConnectorWorkspace({ selectedSessionInfo: row, sessionGroups: workspaces(), selectedWorkspaceID: workspace() })
  const belongs = (row: SessionInfoView) => !workspace() || sessionWorkspace(row) === workspace()
  const row = (id?: string) => {
    if (!id || !visible(id)) return undefined
    return state().sessions.find(item => item.id === id) ?? (state().selectedSessionInfo?.id === id ? state().selectedSessionInfo : undefined) ?? state().carouselSessions?.find(item => item.id === id)
  }
  const owner = createMemo(() => nav.page().fresh || props.routeError || nav.page().device && nav.page().device !== device() ? undefined : nav.page().owner ?? current())
  const session = createMemo(() => {
    const id = owner()
    if (!id || !visible(id) || id !== current() || state().selectedSessionInfo?.id !== id) return undefined
    return state().selectedSessionInfo
  })
  const view = createMemo(() => {
    const item = session()
    const value = state().view
    return item && item.id === value?.id ? value : undefined
  })
  const verified = createMemo(() => online() && !!view() && state().live?.verified === true && state().live?.status === "live" && state().live?.sessionID === owner())
  const draftWorkspace = createMemo(() => nav.page().fresh ? nav.page().workspace : props.workspaceID ?? workspace())
  const target = createMemo<CatalogTarget | undefined>(() => {
    const id = session()?.id
    if (id) return { sessionID: id }
    const selected = draftWorkspace()
    return selected && !owner() ? { workspaceID: selected } : undefined
  }, undefined, { equals: (before, after) => (before && catalogKey(before)) === (after && catalogKey(after)) })
  const key = () => memory.scope(target())
  const catalog = createMemo(() => target() ? state().catalogs[catalogKey(target()!)] : undefined)
  const requestedCatalog = createMemo(() => online() && target() && ["models", "agents", "variants", "profile", "mention", "skills", "skill", "sessionSkills", "mcp", "more", "prompt", "search", "commands", "setmodels", "setagents", "providers", "plugins", "connect"].includes(nav.page().id) ? target() : undefined)
  createEffect(on(requestedCatalog, request => { if (request) void store.loadCatalog(request) }))
  const binding = createMemo<PaletteModelBinding | undefined>(() => {
    const selection = modelSelectionKey(target(), device(), generation())
    const entry = catalog()
    if (!selection || entry?.status !== "ready") return undefined
    const modelKey = target() && "sessionID" in target()! ? selection : key()
    const selected = () => memory.models[0]()[modelKey] ?? (session() ? nextMessageModel(session()!, entry) : preferredComposerModel(entry, readPreferredModel()))
    return {
      key: selection, selected, recent: readRecentModels,
      rememberedVariant: (item, profile) => {
        const current = selected()
        return current?.id === item.id && current.providerID === item.providerID && current.profile === profile ? current.variant : undefined
      },
      choose: item => {
        if (!online() || selection !== modelSelectionKey(target(), device(), generation()) || entry !== catalog()) return
        const choice = modelSelection(entry.models, item)
        if (choice.blocked || !choice.model) { nav.notify(choice.warning ?? "Choose a model available on this machine.", true); return }
        const next = choice.model
        memory.models[1](current => ({ ...current, [modelKey]: next }))
        writePreferredModel(undefined, next)
        rememberRecentModel(undefined, next)
      },
    }
  })
  const text = () => memory.text(target())
  const context = () => memory.context(key())
  const edit = (next: string) => {
    const previous = text()
    if (next === previous) return
    const destination = target()
    const id = key()
    const parts = reconcileMentions(previous, next, context().parts)
    batch(() => {
      memory.update(id, { parts })
      memory.write(destination, next)
      memory.slots.park(id, next.length, next.length)
    })
  }
  const toEditor = () => {
    if (nav.visit().stack.some(page => page.id === "focus" && page.owner === owner())) nav.previous("focus")
    else if (session()) nav.openSession(session()!.id)
    else nav.newChat(draftWorkspace())
  }
  const addText = (value: string) => {
    if (!value.trim()) return
    const before = text()
    edit(before ? `${before}\n${value}` : value)
    toEditor()
  }
  const scope = createMemo(() => JSON.stringify([account(), device(), generation(), current(), workspace()]))
  const ticket = () => {
    const before = scope()
    const opened = nav.page()
    const overlay = nav.sheet()
    return () => alive && before === scope() && opened === nav.page() && overlay === nav.sheet()
  }
  const liveScope = () => nav.page().generation === undefined || nav.page().generation === generation()
  let alive = true
  onCleanup(() => { alive = false })
  const [transfer, setTransfer] = createSignal<{ page: ReturnType<typeof nav.page>; source: string; destination: string; key: string; generation: number; text: string }>()
  const returnText = (destination: string, source: string, text: string) => {
    if (!text.trim() || !verified() || session()?.id !== source || session()?.parentID !== destination || session()?.agent !== "btw" || !visible(destination)) return
    const key = memory.scope({ sessionID: destination })
    nav.openSession(destination)
    if (nav.page().owner === destination) setTransfer({ page: nav.page(), source, destination, key, generation: generation(), text })
  }
  createEffect(() => {
    const entry = transfer()
    if (!entry) return
    if (entry.page !== nav.page() || entry.generation !== generation() || !visible(entry.source) || !visible(entry.destination)) { setTransfer(undefined); return }
    if (session()?.id !== entry.destination || !verified() || key() !== entry.key) return
    setTransfer(undefined)
    if (session()?.archived || session()?.parentID || memory.submitting().has(entry.key)) { nav.notify("Open the main chat before copying this text.", true); return }
    untrack(() => {
      edit(text() ? `${text()}\n${entry.text}` : entry.text)
      nav.notify("Added to the main draft. Review before sending.")
    })
  })
  const controls = createMemo(() => {
    const team = state().team
    if (!nav.watchesTeam() || !online() || team?.status !== "ready") return undefined
    return JSON.stringify([scope(), team.rootID])
  })
  createEffect(on(controls, root => { if (root) untrack(() => void store.loadTeamControls()) }))
  const officeActive = createMemo(() => nav.page().id === "office" && !!session())
  createEffect(on(officeActive, enabled => store.watchFamilyActivity(enabled)))
  onCleanup(() => store.watchFamilyActivity(false))
  const restore = async (id: string) => {
    if (!online() || !visible(id)) return
    const before = scope()
    const result = await store.restoreSession(id)
    if (before !== scope()) return
    nav.notify(result.status === "ok" ? "Chat restored." : result.message, result.status !== "ok")
  }
  return { props, nav, remote, state, store, current, generation, account, device, online, workspace, workspaces, listed, workspaceName, sessionWorkspace,
    belongs, session, view, visible, owner, row, verified, memory, target, key, catalog, binding, context, text, edit, addText, returnText, toEditor, draftWorkspace, scope, ticket, liveScope, restore }
}

export type PhoneDesk = ReturnType<typeof createPhoneDesk>
export type PanelProps = PhoneProps & { readonly desk: PhoneDesk }
