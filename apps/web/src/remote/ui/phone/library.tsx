import { createEffect, createMemo, createSignal, For, Match, on, onCleanup, onMount, Show, Switch } from "solid-js"
import { CustomSelect } from "../../../ui/custom-select"
import { createRemoteQuery } from "../../query"
import type { SessionInfoView } from "../../store"
import { accountReadState, accountSectionView, carouselSessionStatus, deviceAvailabilityView, sessionActivityGroup, sessionProjectLabel, workspaceLabels } from "../../view-model"
import { recentSessionCards, relativeTime } from "../landing-model"
import { LoadingPlaceholder } from "../loading"
import { crossWorkspaceSessionStatus, filterSessionLibraryRows, sessionOriginChip, visibleCarouselSessions } from "../shell-model"
import { readableSessionTitle } from "../team-model"
import { PhoneButton, PhoneIcon, PhoneNotice, PhoneRing, PhoneRow, PhoneSection, PhoneVista } from "./controls"
import type { PanelProps, PhoneDesk } from "./desk"
import { Pick, Search, SwitchRow } from "./details/shared"

function ChatRow(props: { readonly desk: PhoneDesk; readonly session: SessionInfoView; readonly recent?: boolean }) {
  const desk = props.desk
  const nav = desk.nav
  const row = () => props.session
  const id = () => row().id
  const title = () => readableSessionTitle(row().title)
  const when = () => relativeTime(row().activeAt ?? row().updatedAt, Date.now())
  const waiting = () => sessionActivityGroup(row()) === "waiting" || desk.view()?.id === id() && !!desk.view()?.requests.length
  const library = () => nav.page().target.screen === 71
  const label = () => row().removed ? "Removed" : row().archived ? "Archived" : waiting() ? "Waiting for you" : carouselSessionStatus(row()) ?? (row().failed ? "Failed" : undefined)
  const source = () => desk.workspaceName(desk.sessionWorkspace(row())) ?? sessionProjectLabel(row())
  const display = () => [row().pinnedAt !== undefined ? "Pinned" : undefined, source(), library() ? desk.props.machine : undefined, when()].filter(Boolean).join(" · ")
  const revealed = () => nav.reveal() === id()
  const stale = () => !desk.visible(id()) || !props.recent && desk.state().sessionRowsStale
  const open = () => {
    if (stale()) return
    if (row().removed) return nav.showSheet("manage", { sessionID: id() })
    desk.store.setSessionListAnchor(id())
    nav.openSession(id())
  }
  return <li class="phone-chat" data-session-id={id()} data-device-id={library() ? desk.device() : undefined} data-workspace-id={library() ? row().workspaceID ?? desk.sessionWorkspace(row()) : undefined} data-project-id={library() ? row().projectID : undefined}
    data-waiting={waiting() || undefined} data-lost={row().lost || undefined} data-revealed={revealed() || undefined}>
    <PhoneRow title={title()} label={library() ? `Open ${title()}` : undefined} popup={row().removed} detail={display()} badge={sessionOriginChip(row())} value={label()} icon={row().pinnedAt !== undefined ? "pin" : "chat"}
      valueTone={waiting() || row().lost ? "warning" : row().failed ? "danger" : "info"}
      tone={row().running || row().id === desk.current() ? "info" : "muted"} onClick={open} disabled={stale()}/>
    <Show when={revealed()} fallback={<Show when={!props.recent}>
      <button type="button" data-manage class={library() ? "phone-chat__manage" : undefined} aria-label={`Manage ${title()}`} aria-haspopup="dialog" disabled={stale()} onClick={() => nav.showSheet("manage", { sessionID: id() })}><Show when={library()} fallback={<PhoneIcon name="more"/>}>Manage</Show></button>
    </Show>}>
      <button type="button" data-reveal-remove disabled={stale()} onClick={() => nav.go("delete", { sessionID: id() })}>Remove</button>
    </Show>
  </li>
}

function RunCard(props: { readonly desk: PhoneDesk; readonly row: SessionInfoView }) {
  const desk = props.desk
  const selected = () => props.row.id === desk.view()?.id
  const team = () => selected() && desk.state().team?.rootID === props.row.id ? desk.state().team : undefined
  const tasks = createMemo(() => selected() ? desk.state().todos?.filter(item => item.status !== "cancelled") : undefined)
  const done = () => tasks()?.filter(item => item.status === "completed").length
  const detail = () => tasks()?.length ? `${done()} of ${tasks()!.length} tasks complete` : sessionProjectLabel(props.row)
  const agents = () => team()?.total
  const files = () => selected() ? desk.view()?.capturedChanges : undefined
  return <button type="button" class="phone-run-card" aria-label={readableSessionTitle(props.row.title)} aria-description={detail()} onClick={() => desk.nav.openSession(props.row.id)}>
    <span class="phone-run-card__state">{props.row.attention ? "Waiting for you" : "Running"}</span>
    <strong>{readableSessionTitle(props.row.title)}</strong>
    <small>{detail()}</small>
    <Show when={tasks()?.length}>{total => <PhoneRing value={(done() ?? 0) / total()}/>}</Show>
    <span class="phone-run-card__stats">
      <Show when={agents() !== undefined}><PhoneIcon name="team" size={16}/>{agents()} {agents() === 1 ? "agent" : "agents"}</Show>
      <Show when={files()}>{rows => <><PhoneIcon name="code" size={17}/>{rows().length} {rows().length === 1 ? "file" : "files"}</>}</Show>
      <Show when={agents() === undefined && !files()}>Open chat</Show><PhoneIcon name="arrow-up-right" size={17}/>
    </span>
  </button>
}

export function Home(props: PanelProps) {
  const desk = props.desk
  const workspace = createMemo(() => desk.workspaces().find(item => item.id === desk.workspace()))
  const name = () => desk.workspaceName(desk.workspace()) ?? "Choose a workspace"
  const rows = createMemo(() => {
    const local = desk.state().sessions
    const recent = desk.state().carouselSessions ?? []
    return [...new Map([...recent, ...local].filter(item => !item.parentID && desk.visible(item.id) && desk.belongs(item)).map(item => [item.id, item])).values()]
      .filter(item => !item.archived && !item.removed)
  })
  const running = createMemo(() => rows().find(row => row.running || desk.state().sessionStatus?.running.has(row.id)))
  const cards = createMemo(() => recentSessionCards(rows(), sessionProjectLabel, Date.now(), 3))
  const start = () => desk.nav.newChat(desk.workspace())
  const [checking, setChecking] = createSignal(false)
  const account = createMemo(() => {
    const read = accountReadState(desk.state())
    const value = accountSectionView(read, desk.remote.authError)
    if (value.kind !== "message") return undefined
    return { ...value, title: read.kind === "unavailable" ? deviceAvailabilityView(read, 0).title : undefined }
  })
  const refresh = async () => {
    if (checking()) return
    setChecking(true)
    await desk.store.load().finally(() => setChecking(false))
  }
  return <Show when={!account()} fallback={<>
    <Show when={account()?.title || desk.state().notice !== account()?.detail}>
      <PhoneNotice error={!!account()?.actions.length}>
        <Show when={account()?.title}>{title => <strong>{title()} </strong>}</Show>
        <Show when={desk.state().notice !== account()?.detail}>{account()?.detail}</Show>
      </PhoneNotice>
    </Show>
    <Show when={account()?.actions.includes("retry")}><PhoneButton busy={checking()} onClick={() => void refresh()}>Retry account</PhoneButton></Show>
  </>}>
    <button type="button" class="phone-workspace" aria-label="Switch workspace" aria-haspopup="dialog" aria-description={[name(), workspace()?.branch, desk.props.machine].filter(Boolean).join(" · ")} onClick={() => props.showSheet("spaces")}>
      <PhoneVista>
        <span class="phone-workspace__label">Workspace</span>
        <span class="phone-workspace__title"><strong>{name()}</strong><PhoneIcon name="chevron-down"/></span>
        <span class="phone-workspace__source">
          <Show when={workspace()?.branch}>{branch => <><PhoneIcon name="git-branch" size={16}/><span>{branch()}</span></>}</Show>
          <span class="phone-workspace__device" data-online={desk.online()}>{desk.props.machine}</span>
        </span>
      </PhoneVista>
    </button>
    <PhoneSection title="In progress" action="All runs" onClick={() => props.tab("team")}/>
    <Show when={running()} fallback={<PhoneButton onClick={start}>Start a new chat</PhoneButton>}>{row => <RunCard desk={desk} row={row()}/>}</Show>
    <PhoneSection title="Recent chats" action="See all" onClick={() => props.tab("sessions")}/>
    <ul aria-label="Recent chats" aria-busy={desk.online() && desk.state().sessionListStatus === "loading"}>
      <For each={cards()} fallback={<ListState desk={desk} empty="No recent chats in this workspace."/>}>{card =>
        <Show when={desk.row(card.id)}>{row => <ChatRow desk={desk} session={row()} recent/>}</Show>
      }</For>
    </ul>
    <Show when={running()}><PhoneRow title="New conversation" icon="plus" tone="accent" onClick={start}/></Show>
  </Show>
}

function ListState(props: { readonly desk: PhoneDesk; readonly empty: string }) {
  const desk = props.desk
  const loading = () => desk.state().sessionListStatus === "loading" || desk.state().sessionListStatus === "idle" && !desk.workspace()
  return <li><Switch fallback={<PhoneNotice>{props.empty}</PhoneNotice>}>
    <Match when={!desk.online()}><PhoneNotice>Reconnect to this machine to load your chats.</PhoneNotice></Match>
    <Match when={desk.state().sessionListStatus === "error"}><PhoneRow title="Retry chat list" icon="refresh" onClick={desk.store.refreshSessions}/></Match>
    <Match when={loading()}><PhoneNotice>Looking for chats…</PhoneNotice></Match>
    <Match when={!desk.workspace()}><PhoneRow title="Choose a workspace" icon="folder" popup onClick={() => desk.nav.showSheet("spaces")}/></Match>
  </Switch></li>
}

const filters = [
  { id: "all", label: "All chats" }, { id: "running", label: "Running" },
  { id: "waiting", label: "Waiting for you" }, { id: "idle", label: "Idle" },
] as const

const lifecycles = [
  { id: "all", label: "All" }, { id: "recent", label: "Recent" },
  { id: "archived", label: "Archived" }, { id: "removed", label: "Removed" },
] as const

export function SessionList(props: PanelProps) {
  const desk = props.desk
  const state = desk.state
  const archive = props.id === "archive"
  const pageState = desk.nav.page()
  const saved = pageState.library
  const full = props.target.screen === 71
  const [lifecycle, setLifecycle] = desk.nav.value("lifecycle", full ? "all" : archive ? props.target.itemID === "removed" ? "removed" : "archived" : "recent")
  const removed = () => archive && lifecycle() === "removed"
  const filter = () => lifecycles.find(item => item.id === lifecycle())?.id ?? "recent"
  const list = createMemo(() => filterSessionLibraryRows(state().sessions, filter())
    .filter(row => desk.visible(row.id) && !row.parentID))
  const labels = createMemo(() => workspaceLabels(state().sessionGroups))
  const title = () => labels().get(desk.workspace() ?? "") ?? "Chats"
  const waiting = () => !list().length && state().sessionListStatus === "loading"
  const other = createMemo(() => {
    const selected = desk.workspace()
    if (archive || filter() === "archived" || filter() === "removed" || !selected || waiting() || state().sessionQuery || state().sessionFilter !== "all") return []
    const resident = new Set(state().sessions.map(row => row.id))
    return visibleCarouselSessions(state().carouselSessions, state().sessions)
      .filter(row => !row.parentID && !row.removed && desk.visible(row.id) && !resident.has(row.id) && !desk.belongs(row))
      .slice(0, 10)
  })
  const [restoring, setRestoring] = createSignal<string>()
  const [filtered, setFiltered] = createSignal(pageState.values.has("filters") ? pageState.values.get("filters") === "open" : full || !!state().sessionQuery || state().sessionFilter !== "all")
  const toggleFilters = () => {
    const next = !filtered()
    pageState.values.set("filters", next ? "open" : "closed")
    setFiltered(next)
  }
  let restored = !saved
  createEffect(on([desk.online, desk.workspace], ([connected, workspace]) => {
    if (restored || !saved || !connected || !workspace) return
    restored = true
    if (workspace === saved.selectedWorkspaceID) desk.store.searchSessions(saved.sessionQuery, saved.sessionFilter)
  }))
  const canRead = () => desk.online() && !state().sessionPageLoading && state().sessionListStatus === "ready"
  const restore = async (id: string) => {
    if (restoring() || !desk.visible(id)) return
    setRestoring(id)
    await desk.restore(id).finally(() => setRestoring(undefined))
  }
  let library: HTMLUListElement | undefined
  const ready = desk.remote.select(s => s.sessionListStatus === "ready" && !s.sessionRowsStale)
  let returned = false
  createEffect(on(ready, settled => {
    if (!settled || returned || !saved || !library || !restored || saved.selectedWorkspaceID !== desk.workspace() ||
      saved.sessionQuery !== state().sessionQuery || saved.sessionFilter !== state().sessionFilter) return
    returned = true
    const host = library.closest<HTMLElement>(".phone__scroll")
    if (!host) return
    queueMicrotask(() => {
      if (!host.isConnected || pageState !== desk.nav.page() || desk.nav.sheet()) return
      host.scrollTop = pageState.top
      if (pageState.focus && (document.activeElement === document.body || document.activeElement === host)) {
        host.querySelector<HTMLElement>(pageState.focus)?.focus({ preventScroll: true })
      }
    })
  }))
  onMount(() => {
    const host = library?.closest<HTMLElement>(".phone__scroll")
    if (!host) return
    let frame = 0
    const anchor = () => {
      frame = 0
      const top = host.getBoundingClientRect().top
      const first = [...host.querySelectorAll<HTMLElement>("[data-session-id]")].find(node => node.getBoundingClientRect().bottom > top)
      desk.store.setSessionListAnchor(first?.dataset.sessionId)
    }
    const position = () => { if (!frame) frame = requestAnimationFrame(anchor) }
    host.addEventListener("scroll", position, { passive: true })
    position()
    onCleanup(() => {
      host.removeEventListener("scroll", position)
      cancelAnimationFrame(frame)
      desk.store.setSessionListAnchor(undefined)
    })
  })
  const page = async (direction: "previous" | "next") => {
    const host = library?.closest<HTMLElement>(".phone__scroll")
    if (!canRead() || !host) return
    const first = [...host.querySelectorAll<HTMLElement>("[data-session-id]")].find(row => row.getBoundingClientRect().bottom > host.getBoundingClientRect().top)
    const top = first?.getBoundingClientRect().top
    await (direction === "next" ? desk.store.nextSessionsPage() : desk.store.previousSessionsPage())
    if (first && top !== undefined && host.isConnected) {
      const row = host.querySelector<HTMLElement>(`[data-session-id="${CSS.escape(first.dataset.sessionId!)}"]`)
      if (row) host.scrollTop += row.getBoundingClientRect().top - top
    }
  }
  createEffect(on(list, rows => { if (!rows.some(row => row.id === desk.nav.reveal())) desk.nav.setReveal(undefined) }))
  return <>
    <Show when={!archive} fallback={<>
      <PhoneNotice>Archiving keeps history recoverable.</PhoneNotice>
      <div class="phone-choice" role="group" aria-label="History">
        <button type="button" aria-pressed={!removed()} onClick={() => setLifecycle("archived")}>Archived</button>
        <button type="button" aria-pressed={removed()} onClick={() => setLifecycle("removed")}>Removed</button>
      </div>
    </>}>
      <Show when={desk.workspaceName(desk.workspace())}>{name =>
        <PhoneRow title="New conversation" label={`New chat in ${name()}`} value={name()} icon="plus" tone="accent" onClick={() => desk.nav.newChat(desk.workspace())}/>
      }</Show>
    </Show>
    <div class="phone-section phone-library__heading">
      <div><h2>{archive ? removed() ? "Removed" : "Archived" : title()}</h2>
        <Show when={state().sessionListStatus === "ready" || list().length}>
          <span class="phone-library__count">{list().length} {list().length === 1 ? "session" : "sessions"} loaded</span>
        </Show>
      </div>
      <button type="button" aria-expanded={filtered()} onClick={toggleFilters}>{filtered() ? "Close filters" : "Find a session"}</button>
    </div>
    <Show when={filtered()}>
      <div class="phone-library__workspace">
        <span>Workspace</span>
        <CustomSelect label="Workspace" sheetTitle="Select workspace" sheetSubtitle="Repositories with sessions on this machine" placeholder="Select a workspace"
          value={desk.workspace()} disabled={!desk.online() || !state().sessionGroups.length}
          options={state().sessionGroups.map(group => ({ value: group.id, label: labels().get(group.id) ?? group.directory }))}
          onChange={id => desk.store.selectWorkspace(id)}/>
      </div>
      <Search label="Find a session" value={state().sessionQuery} onChange={query => desk.store.searchSessions(query)}/>
      <Show when={full}><Pick title="Lifecycle" value={filter()} options={lifecycles} onChange={setLifecycle}/></Show>
      <Pick title="Status" value={state().sessionFilter} options={filters} disabled={!desk.online()} onChange={status => desk.store.searchSessions(state().sessionQuery, status)}/>
    </Show>
    <Show when={state().sessionQuery || state().sessionFilter !== "all"}><PhoneRow title="Clear filters" value={state().sessionQuery || state().sessionFilter} icon="close" onClick={() => desk.store.searchSessions("", "all")}/></Show>
    <Show when={state().sessionListNotice}>{note => <PhoneNotice error={state().sessionListStatus === "error"}>{note()}</PhoneNotice>}</Show>
    <Show when={state().sessionRowsStale}><PhoneNotice>Refreshing chats. The previous list is read-only.</PhoneNotice></Show>
    <Show when={state().sessionHasPrevious}><PhoneRow title="Previous chats" icon="arrow-up" disabled={!canRead()} onClick={() => void page("previous")}/></Show>
    <ul ref={library} aria-label={archive ? "Recoverable chats" : "Chats"} aria-busy={state().sessionListStatus === "loading"}>
      <Show when={!waiting()} fallback={<For each={[0, 1, 2]}>{index =>
        <li><LoadingPlaceholder kind="session" label="Gathering your Sessions…" announce={index === 0}/></li>
      }</For>}>
      <For each={list()} fallback={<ListState desk={desk} empty={state().sessionQuery ? "No matching chats on this page." : archive || full ? "No chats in this view on this page." : "No recent chats on this page."}/>}>{row =>
        <Show when={archive} fallback={<ChatRow desk={desk} session={row}/>}>
          <li data-session-id={row.id}><PhoneRow title={readableSessionTitle(row.title)} detail={sessionProjectLabel(row)} label={`Restore ${readableSessionTitle(row.title)}`} icon="archive" value={restoring() === row.id ? "Restoring…" : "Restore"} disabled={!desk.online() || !!restoring() || state().sessionRowsStale} onClick={() => void restore(row.id)}/></li>
        </Show>
      }</For>
      </Show>
    </ul>
    <Show when={state().sessionPaginationLoading}><LoadingPlaceholder kind="session" label="Gathering more Sessions…"/></Show>
    <Show when={state().sessionHasNext}><PhoneRow title="More chats" icon="arrow-down" disabled={!canRead()} onClick={() => void page("next")}/></Show>
    <Show when={other().length}>
      <PhoneSection title="Other workspaces"/>
      <ul aria-label="Other workspaces">
        <For each={other()}>{row => <li data-session-id={row.id}>
          <PhoneRow title={readableSessionTitle(row.title)} icon="chat" badge={sessionOriginChip(row)} detail={row.workspaceName}
            label={`Open ${readableSessionTitle(row.title)} in ${row.workspaceName}`}
            value={crossWorkspaceSessionStatus(row, desk.view())} valueTone={row.lost || sessionActivityGroup(row) === "waiting" ? "warning" : row.running ? "info" : "muted"}
            disabled={!desk.online() || state().sessionRowsStale} onClick={() => desk.nav.openSession(row.id)}/>
        </li>}</For>
      </ul>
    </Show>
    <Show when={!archive}>
      <PhoneRow title="All sessions" value="Manage" icon="sessions" onClick={() => props.go("manage")}/>
      <PhoneRow title="Archived" icon="archive" value="Restore" onClick={() => props.go("archive")}/>
      <PhoneRow title="Removed" icon="undo" value="Restore" onClick={() => props.go("archive", { itemID: "removed" })}/>
      <PhoneRow title="Switch workspace" icon="folder" popup value={desk.workspaceName(desk.workspace())} onClick={() => props.showSheet("spaces")}/>
    </Show>
  </>
}

function Directory(props: PanelProps) {
  const desk = props.desk
  const [path, setPath] = desk.nav.value("path", props.target.file ?? "")
  const [filter, setFilter] = createSignal("")
  const [hidden, setHidden] = createSignal(false)
  const [chosen, setChosen] = createSignal<string>()
  const [message, setMessage] = createSignal<string>()
  const [busy, setBusy] = createSignal(false)
  const [unknown, setUnknown] = createSignal(false)
  const listing = createRemoteQuery(desk.store.queryClient, () => desk.remote.queries.browseDirectory(desk.remote.scope(), desk.online(), { directory: path(), includeFiles: false, showHidden: hidden() }))
  const data = () => listing().data
  const rows = createMemo(() => data()?.entries.filter(item => item.type === "directory" && item.name.toLowerCase().includes(filter().trim().toLowerCase())))
  const visit = (next: string) => {
    if (busy()) return
    setPath(next)
    setFilter("")
    setChosen(undefined)
    setMessage(undefined)
  }
  const open = async () => {
    const scope = desk.remote.scope()
    const directory = chosen()
    if (!scope || !desk.online() || !directory || busy() || listing().isFetching || directory !== data()?.directory || unknown()) return
    const valid = desk.ticket()
    setBusy(true)
    const result = await desk.remote.queries.openWorkspace(scope, { directory }).finally(() => setBusy(false))
    if (!valid()) return
    if (!result.reached) {
      setUnknown(!!result.unconfirmed)
      setMessage(result.message)
      return
    }
    desk.store.refreshSessions()
    props.go("location", { itemID: result.workspace.id })
  }
  return <div aria-busy={desk.online() && listing().isFetching}>
    <Show when={desk.online()} fallback={<>
      <PhoneNotice>Connect to the machine before browsing its folders.</PhoneNotice>
      <PhoneRow title="Choose a machine" icon="devices" onClick={() => props.go("machines")}/>
    </>}>
      <Show when={listing().isError}>
        <PhoneNotice error>{listing().error?.message ?? "Could not open this folder."}</PhoneNotice>
        <PhoneRow title="Retry folder" icon="refresh" onClick={() => void listing().refetch()}/>
      </Show>
      <Show when={path()}><PhoneRow title="Home folder" icon="folder" onClick={() => visit("")}/></Show>
      <Show when={listing().isFetching}><PhoneNotice>Opening folder…</PhoneNotice></Show>
      <Show when={data()}>{folder => <>
        <div class="phone__card"><strong>{desk.props.machine}</strong><span>{folder().directory}</span></div>
        <Search label="Filter folders" value={filter()} onChange={setFilter}/>
        <SwitchRow title="Show hidden folders" value={hidden()} onChange={value => { setChosen(undefined); setHidden(value) }}/>
        <Show when={folder().parent}>{parent => <PhoneRow title="../" icon="arrow-up" value="Parent" onClick={() => visit(parent())}/>}</Show>
        <For each={rows()} fallback={<PhoneNotice>{filter() ? "No matching folders." : "No subfolders in this directory."}</PhoneNotice>}>{row =>
          <PhoneRow title={`${row.name}/`} detail={row.path} icon="folder" tone="tool" onClick={() => visit(row.path)}/>
        }</For>
        <Show when={folder().truncated}><PhoneNotice>The machine returned only part of this directory.</PhoneNotice></Show>
        <Show when={message()}>{error => <PhoneNotice error>{error()}</PhoneNotice>}</Show>
        <Show when={!unknown()} fallback={<PhoneRow title="Check workspaces" icon="refresh" onClick={() => props.go("spaces")}/>}>
          <Show when={chosen() === folder().directory} fallback={<PhoneButton disabled={listing().isFetching} onClick={() => setChosen(folder().directory)}>Use current folder</PhoneButton>}>
            <PhoneNotice>Open {folder().directory} on {desk.props.machine} as a workspace?</PhoneNotice>
            <PhoneButton tone="secondary" disabled={busy()} onClick={() => setChosen(undefined)}>Cancel</PhoneButton>
            <PhoneButton busy={busy()} onClick={() => void open()}>Open workspace</PhoneButton>
          </Show>
        </Show>
      </>}</Show>
    </Show>
  </div>
}

export function Locations(props: PanelProps) {
  const desk = props.desk
  if (props.id === "directory") return <Directory {...props}/>
  const selected = () => props.target.itemID ?? desk.draftWorkspace()
  const current = () => desk.workspaces().find(row => row.id === selected())
  const choose = (id: string) => {
    if (!desk.online() || !desk.workspaces().some(row => row.id === id)) return
    desk.store.selectWorkspace(id)
    if (desk.nav.page().fresh) return desk.nav.newChat(id)
    if (desk.workspace() !== id) {
      desk.store.refreshSessions()
      props.go("location", { itemID: id })
      return
    }
    if (props.sheet) props.back()
    else desk.nav.reset("sessions")
  }
  return <div aria-busy={desk.online() && desk.listed().isFetching}>
    <Show when={desk.listed().isError}>
      <PhoneNotice error>{desk.listed().error?.message ?? "Could not refresh workspaces on this machine."}</PhoneNotice>
      <PhoneRow title="Retry workspaces" icon="refresh" disabled={!desk.online()} onClick={() => void desk.listed().refetch()}/>
    </Show>
    <Show when={props.id === "location"} fallback={<>
      <For each={desk.workspaces()} fallback={<PhoneNotice>{desk.listed().isFetching ? "Checking workspaces…" : "No folders are listed for this machine."}</PhoneNotice>}>{item =>
        <div data-workspace-id={item.id}>
          <PhoneRow title={desk.workspaceName(item.id) ?? item.directory} detail={item.directory} value={item.id === selected() ? "Current" : item.branch} icon="folder" tone="tool" disabled={!desk.online()}
            onClick={() => props.sheet ? choose(item.id) : props.go("location", { itemID: item.id })}/>
        </div>
      }</For>
      <PhoneRow title="Add workspace" icon="folder-plus" tone="accent" onClick={() => props.go("directory")}/>
      <PhoneRow title="Projects" icon="layers" onClick={() => props.go("projects")}/>
    </>}>
      <Show when={current()} fallback={<PhoneRow title="Choose a workspace" icon="folder" onClick={() => props.go("spaces")}/>}>{item => <>
        <div class="phone__card"><strong>{desk.workspaceName(item().id)}</strong><span>{item().directory}</span><small>{[item().branch, desk.props.machine].filter(Boolean).join(" · ")}</small></div>
        <PhoneRow title="New conversation" icon="plus" tone="accent" onClick={() => desk.nav.newChat(item().id)}/>
        <PhoneRow title="Open chats" icon="chat" disabled={!desk.online()} onClick={() => choose(item().id)}/>
        <PhoneRow title="Select folder" value="Browse" icon="folder" onClick={() => props.go("directory", { file: item().directory })}/>
        <Show when={desk.session()}>{row => <PhoneRow title="Move session" value="Choose" icon="arrow-right" onClick={() => props.go("move", { sessionID: row().id })}/>}</Show>
      </>}</Show>
    </Show>
    <PhoneRow title="Another machine" detail={desk.props.machine} icon="laptop" onClick={() => props.go("machines")}/>
  </div>
}
