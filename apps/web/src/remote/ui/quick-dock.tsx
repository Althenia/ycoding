import { For, Show, createEffect, createMemo, createSignal, on, onCleanup, type JSX } from "solid-js"
import { isRemoteSessionActionAuthorized } from "../../../../shared/src/remote/session-actions"
import { Icon, type IconName } from "../../ui/icon"
import { useRemote } from "../context"
import type { MeetingRecentItem, MeetingWorkspace } from "../meeting"
import type { ReadingRoom } from "./reading-room"
import "./quick-dock.css"

export type DockScreen = 4 | 5 | 6 | 16 | 17 | 20
export const dockTitles = { 4: "Sessions", 5: "Activity", 6: "Settings", 16: "Usage", 17: "Usage", 20: "Artifacts" }

export function QuickDock(props: {
  readonly screen: DockScreen
  readonly close?: () => void
  readonly choose: (tab: "activity" | "running" | "changes" | "context") => void
  readonly children: JSX.Element
}) {
  const title = () => dockTitles[props.screen]
  return <section class="companion quick-dock" aria-label={title()}>
    <Show when={props.close}><header><h2>{title()}</h2><button type="button" class="rl-icon" aria-label={`Close ${title()}`} onClick={props.close}><Icon name="close" size={18} /></button></header></Show>
    <Show when={props.screen !== 16 && props.screen !== 17}>
      <nav aria-label="Session panels"><For each={["activity", "running", "changes", "context"] as const}>{tab =>
        <button type="button" aria-current={props.screen === 5 && tab === "activity" ? "page" : undefined} onClick={() => props.choose(tab)}>{tab[0]!.toUpperCase() + tab.slice(1)}</button>
      }</For></nav>
    </Show>
    <div class="quick-dock__body">{props.children}</div>
  </section>
}

export function QuickAction(props: { readonly icon: IconName; readonly label: string; readonly run: () => void; readonly disabled?: boolean; readonly more?: boolean }) {
  return <button type="button" class="quick-dock__row" disabled={props.disabled} onClick={props.run}>
    <Icon name={props.icon} size={18} /><span>{props.label}</span><Show when={props.more}><Icon name="chevron-right" size={16} /></Show>
  </button>
}

export function QuickSessions(props: {
  readonly meetings: Pick<MeetingWorkspace, "listRecent" | "openRecent" | "recentError">
  readonly workspace?: string
  readonly create: () => void
  readonly library: () => void
  readonly open: (id: string) => void
  readonly recap: () => void
  readonly connected: boolean
}) {
  const remote = useRemote()
  const [removed, setRemoved] = createSignal<readonly string[]>([])
  const [pending, setPending] = createSignal(false)
  const [error, setError] = createSignal("")
  const [history, setHistory] = createSignal<readonly MeetingRecentItem[]>([])
  const sessions = createMemo(() => remote.state().sessions.filter((row) => !row.archived && !row.parentID && !removed().includes(row.id)))
  let active = true
  onCleanup(() => { active = false })
  const historyKey = createMemo(() => {
    const scope = remote.scope()
    return scope && props.workspace && props.connected ? `${scope.deviceID}\n${scope.generation}\n${props.workspace}` : ""
  })
  createEffect(on(historyKey, key => {
    setHistory([])
    const scope = remote.scope()
    const workspace = props.workspace
    if (!key || !scope || !workspace) return
    void props.meetings.listRecent(scope, workspace).then(items => { if (active && historyKey() === key) setHistory(items) })
  }))
  const reopen = async (item: MeetingRecentItem) => {
    const scope = remote.scope()
    const workspace = props.workspace
    if (!scope || !workspace || !props.connected) return
    const opened = await props.meetings.openRecent(scope, workspace, item)
    if (active && opened) props.recap()
  }
  const archive = async (id: string, hide: boolean) => {
    if (pending() || !props.connected || !isRemoteSessionActionAuthorized(hide ? "archive" : "unarchive")) return
    setPending(true)
    setError("")
    if (hide) setRemoved(ids => [...ids, id])
    const result = await remote.store.archiveSession(id, hide)
    if (!active) return
    if (result.status !== "ok") setError(result.message)
    if (hide ? result.status !== "ok" : result.status === "ok") setRemoved(ids => ids.filter(entry => entry !== id))
    setPending(false)
  }
  return <>
    <QuickAction icon="sessions" label="Session library" run={props.library} more />
    <button type="button" class="button button--secondary" disabled={!props.connected} onClick={props.create}><Icon name="plus" />New session</button>
    <Show when={error()}>{message => <p role="alert">{message()}</p>}</Show>
    <Show when={removed().at(-1)}>{id => <button type="button" class="button button--secondary" disabled={pending() || !props.connected || !isRemoteSessionActionAuthorized("unarchive")} onClick={() => void archive(id(), false)}>Undo removal</button>}</Show>
    <Show when={sessions().length === 0 && remote.state().sessionListStatus === "loading"}><p class="companion__note" role="status">Gathering your Sessions…</p></Show>
    <For each={sessions()}>{row => <div class="quick-dock__session">
      <button type="button" class="quick-dock__row" aria-current={row.id === remote.state().activeSessionID ? "page" : undefined} onClick={() => props.open(row.id)}><Icon name="chat" size={18} /><span>{row.title}</span></button>
      <button type="button" class="rl-icon" disabled={pending() || !props.connected || remote.state().sessionRowsStale || !isRemoteSessionActionAuthorized("archive")} aria-label={`Remove ${row.title} from Sessions`} onClick={() => void archive(row.id, true)}><Icon name="trash" size={16} /></button>
    </div>}</For>
    <h3>Meetings</h3>
    <Show when={props.meetings.recentError()}>{message => <p role="alert">{message()}</p>}</Show>
    <For each={history()}>{entry => <QuickAction icon="file" label={entry.title} disabled={!props.connected} run={() => void reopen(entry)} />}</For>
  </>
}

export function QuickActivity(props: { readonly reader: ReadingRoom; readonly sideChats: () => void; readonly open: (id: string) => void; readonly children: JSX.Element }) {
  return <>
    <QuickAction icon="chat" label="Side chats" run={props.sideChats} />
    <h3>Recent activity</h3>
    <For each={props.reader.events().slice(-8).reverse()} fallback={<p class="companion__note">No activity yet.</p>}>{node =>
      <button class="quick-dock__event" type="button" onClick={() => node.sessionID ? props.open(node.sessionID) : props.reader.open(node)}>
        <strong>{node.label}</strong><span>{node.summary ?? node.state}</span>
      </button>
    }</For>
    <h3>Background tasks</h3>
    {props.children}
  </>
}
