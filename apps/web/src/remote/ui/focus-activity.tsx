import { For, Show, createMemo, createSignal, createUniqueId, onCleanup, onMount, type JSX } from "solid-js"
import { Collapsible } from "../../ui/collapsible"
import { Icon } from "../../ui/icon"
import { useRemote } from "../context"
import { boardLive } from "../live-control"
import type { ReadingRoom } from "./reading-room"
import { appendTeamShellOutput, isActiveSubagent, taskStateLabel, type TeamShell, type TeamShellOutput } from "./team-model"

function ShellOutput(props: { readonly shell: TeamShell; readonly close: () => void }): JSX.Element {
  const remote = useRemote()
  const [page, setPage] = createSignal<TeamShellOutput>()
  const [pending, setPending] = createSignal(false)
  const [failure, setFailure] = createSignal<string>()
  let disposed = false
  onCleanup(() => { disposed = true })
  const read = async () => {
    if (pending()) return
    setPending(true)
    setFailure(undefined)
    const fence = remote.store.selectionFence()
    const generation = remote.state().generation
    const result = await remote.store.teamShellOutput(props.shell.ownerID, props.shell.id, page()?.cursor)
      .catch((error: unknown) => error instanceof Error ? error.message : "Shell output unavailable.")
    if (disposed) return
    setPending(false)
    if (generation !== remote.state().generation || fence !== remote.store.selectionFence()) {
      setFailure("Connection changed. Refresh shell output.")
      return
    }
    if (typeof result === "string") {
      setFailure(result)
      return
    }
    setPage(previous => ({ ...result, text: appendTeamShellOutput(previous?.text ?? "", result.text) }))
  }
  onMount(() => { void read() })
  return <div class="focus-output">
    <h3>Shell output</h3>
    <Show when={page()}>{output => <>
      <Show when={output().status}><p>{output().status}</p></Show>
      <pre tabindex="0">{output().text || "No shell output."}</pre>
    </>}</Show>
    <Show when={pending()}><p role="status">Reading shell output…</p></Show>
    <Show when={failure()}><p role="alert">{failure()}</p></Show>
    <Show when={failure() || page()?.truncated || page() && page()!.cursor < page()!.size}>
      <button class="button button--secondary button--small" type="button" disabled={pending()} onClick={() => void read()}>{failure() ? "Retry" : "Load more shell output"}</button>
    </Show>
    <button class="button button--secondary button--small" type="button" onClick={props.close}>Close shell output</button>
  </div>
}

export function FocusActivity(props: { readonly onOpenSession: (sessionID: string) => void; readonly room: ReadingRoom; readonly running: boolean; readonly output?: string; readonly onOutput: (id?: string) => void }): JSX.Element {
  const remote = useRemote()
  const team = remote.select(state => state.team)
  const tasks = createMemo(() => team()?.tasks ?? [])
  const active = createMemo(() => tasks().filter(task => isActiveSubagent(task.state)))
  const done = createMemo(() => tasks().filter(task => !isActiveSubagent(task.state)))
  const shells = createMemo(() => team()?.shells.filter(shell => !props.running || shell.status === "running") ?? [])
  const history = () => props.room.events().filter(node => node.kind === "tool" || node.kind === "fork" || node.kind === "merge")
  const totals = () => [team()?.activeTotal === undefined ? undefined : `${team()?.activeTotal} active`, team()?.total === undefined ? undefined : `${team()?.total} reported`].filter(Boolean).join(" · ")
  const live = createMemo(() => {
    const status = remote.state().interaction?.status
    const device = remote.state().devices.find((entry) => entry.id === remote.state().activeDeviceID)
    return status === undefined || typeof status === "string" ? undefined : boardLive(status, device === undefined ? undefined : remote.deviceName(device))
  })
  const [refreshing, setRefreshing] = createSignal(false)
  const refresh = async () => {
    if (refreshing()) return
    setRefreshing(true)
    await remote.store.reloadMessages().finally(() => setRefreshing(false))
  }
  const group = (label: string, rows: typeof tasks) => <>
    <p class="focus-meta">{props.running ? `${rows().length} active loaded` : `${label} · ${rows().length} loaded`}</p>
    <Show when={!rows().length}><p class="focus-row">No {label === "Active" ? "active" : "finished"} subagents in the loaded results.</p></Show>
    <For each={rows().map(task => task.sessionID)}>{id => {
      const task = () => rows().find(entry => entry.sessionID === id)!
      const [open, setOpen] = createSignal(false)
      const body = createUniqueId()
      return <section class="focus-row" data-session-id={id}>
        <button type="button" class="focus-task" aria-expanded={open()} aria-controls={body} onClick={() => setOpen(!open())}>
          <Icon name={open() ? "chevron-down" : "chevron-right"} size={14} />
          <span>{task().description}</span><span class="focus-status" data-state={taskStateLabel(task())}>{taskStateLabel(task())}</span>
        </button>
        <Collapsible id={body} open={open()}>
          <p class="focus-meta">{[task().agent, task().modelLabel].filter(Boolean).join(" · ")}</p>
          <Show when={task().question}><p>{task().question?.text}</p></Show>
          <button type="button" onClick={() => props.onOpenSession(id)}>Open child session</button>
        </Collapsible>
        <Show when={props.running && !open() && task().question}><p>{task().question?.text}</p></Show>
      </section>
    }}</For>
  </>
  return <div class="focus-activity" classList={{ "focus-activity--running": props.running }}>
    <div class="focus-row focus-heading"><h3>{props.running ? "Live work" : "History"}</h3>
      <button class="button button--secondary button--small" type="button" disabled={refreshing() || remote.state().connection.kind !== "connected"} onClick={() => void refresh()}>{refreshing() ? "Refreshing…" : "Refresh"}</button>
    </div>
    <Show when={live()}>{(current) => <section class="focus-row" aria-labelledby="focus-live-control" data-live-state={current().state}>
      <h3 id="focus-live-control">Live control</h3>
      <p role="status">{current().label}</p>
      <Show when={current().machine}><p class="focus-meta">{current().machine}</p></Show>
      <Show when={current().detail}><p class="focus-meta">{current().detail}</p></Show>
    </section>}</Show>
    <Show when={!team() || team()?.status === "loading"}><p class="focus-row" role="status">{props.running ? "Reading running work…" : "Reading activity…"}</p></Show>
    <Show when={team()?.status === "error"}><p class="focus-row" role="alert">Failed to read subagents.</p></Show>
    <Show when={team()?.status === "unsupported"}><p class="focus-row">Subagents unavailable on this machine.</p></Show>
    <Show when={team()?.status === "ready" || tasks().length}>
      <div class="focus-row focus-totals">Subagents<Show when={totals()}><span class="focus-meta">{totals()}</span></Show></div>
      {group("Active", active)}
      <Show when={!props.running}>{group("Done", done)}</Show>
      <Show when={team()?.next}><div class="focus-row"><button class="button button--secondary button--small" type="button" disabled={team()?.pageLoading} onClick={() => void remote.store.loadMoreTeam()}>Load more subagents</button></div></Show>
    </Show>
    <Show when={team()}>
      <h3 class="focus-meta">Shells</h3>
      <Show when={team()?.shellStatus === "loading"}><p class="focus-row" role="status">Reading shells…</p></Show>
      <Show when={team()?.shellStatus === "error"}><p class="focus-row" role="alert">Failed to read shells.</p></Show>
      <Show when={team()?.shellStatus === "unsupported"}><p class="focus-row">Shells unavailable on this machine.</p></Show>
      <Show when={team()?.shellStatus === "ready" && !shells().length}><p class="focus-row">No {props.running ? "running " : ""}shells in the loaded results.</p></Show>
      <For each={shells().map(shell => shell.id)}>{id => {
        const shell = () => shells().find(entry => entry.id === id)!
        const open = () => !props.running && props.output === id
        const body = createUniqueId()
        let trigger: HTMLButtonElement | undefined
        const close = () => { props.onOutput(undefined); trigger?.focus() }
        const status = <span class="focus-status" data-state={shell().status}>{shell().status}</span>
        return <section data-shell-id={id}>
          <div class="focus-row"><Show when={props.running} fallback={
            <button ref={trigger} type="button" class="focus-task" aria-expanded={open()} aria-controls={body} onClick={() => props.onOutput(open() ? undefined : id)}>
              <Icon name={open() ? "chevron-down" : "chevron-right"} size={14} /><span>{shell().command}</span>{status}
            </button>}>
            <div class="focus-heading"><span>{shell().command} {status}</span><button class="button button--secondary button--small" type="button" onClick={() => props.onOutput(id)}>Open output</button></div>
          </Show></div>
          <Show when={!props.running}><Collapsible id={body} open={open()}><Show when={open()}><ShellOutput shell={shell()} close={close} /></Show></Collapsible></Show>
        </section>
      }}</For>
      <Show when={props.running ? team()?.shellRunningTruncated ?? team()?.shellTruncated : team()?.shellTruncated}><p class="focus-row">More shells may be available.</p></Show>
    </Show>
    <Show when={!props.running}>
      <h3 class="focus-meta">Child sessions</h3>
      <Show when={team()?.sideChatStatus === "ready" && !team()?.sideChats.length}><p class="focus-row">No side chats.</p></Show>
      <For each={team()?.sideChats}>{chat => <div class="focus-row"><button class="button button--secondary button--small" type="button" onClick={() => props.onOpenSession(chat.id)}>{chat.title}</button></div>}</For>
      <Show when={team()?.sideChatStatus === "loading"}><div class="focus-row"><button class="button button--secondary button--small" type="button" onClick={() => void remote.store.loadTeamControls()}>Load side chats</button></div></Show>
      <Show when={team()?.sideChatStatus === "unsupported" || team()?.sideChatStatus === "error"}><p class="focus-row">Side chats unavailable.</p></Show>
      <Show when={team()?.sideChatNext}><div class="focus-row"><button class="button button--secondary button--small" type="button" disabled={team()?.sideChatLoading} onClick={() => void remote.store.loadMoreSideChats()}>Load more side chats</button></div></Show>
    </Show>
    <div class="focus-row focus-heading"><h3>Bridge activity</h3><span>Not sent by this machine</span></div>
    <Show when={!props.running && history().length}><h3 class="focus-meta">Recorded activity</h3>
      <For each={history()}>{node => <div class="focus-row">{node.label} · {node.state}<Show when={node.summary}><p>{node.summary}</p></Show></div>}</For>
    </Show>
  </div>
}
