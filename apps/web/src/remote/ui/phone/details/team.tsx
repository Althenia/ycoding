import { createEffect, createMemo, createSignal, For, Match, on, onCleanup, Show, Switch } from "solid-js"
import { appUpdate } from "../../../../pwa/update"
import { officeInputFromRemote } from "../../../office/adapter"
import { projectOffice } from "../../../office/model"
import { isRestartRecoveryPromptText, reviewItemsInScope, toolElapsed, toolShellID, type SessionView } from "../../../projection"
import type { RemoteStore } from "../../../store"
import { activityCounts, canCancelSubagent, createTeamShellReader, formatElapsed, isActiveSubagent, liveSwarmState, pinAction, shellExecution, shellOwnerLabel, swarmIndex, swarmRoster, taskExecution, taskRows, taskStateLabel, teamSwarmMembers, usageSlots, type TeamActionOutcome, type TeamPanelData, type TeamShell, type TeamSubagent } from "../../team-model"
import { createDocumentVisibility } from "../../visibility"
import type { PhoneProps, PhoneTarget } from "../contract"
import { PhoneButton, PhoneNotice, PhoneRow, PhoneSection, PhoneVista, type PhoneTone } from "../controls"
import { alphabetical, avatars } from "./display"
import { PendingRows, phoneDecisions } from "./decisions"
import { Code, Confirm, dateLabel, DraftField, NeedChat, Pick, Search, SignalPlot, SwitchRow, useActionHold, useDetail } from "./shared"

function statusTone(status: string): PhoneTone {
  if (["waiting", "cancelling", "blocked"].includes(status)) return "warning"
  if (["running", "starting", "supervising"].includes(status)) return "info"
  if (["failed", "timeout", "lost", "memory-limit"].includes(status)) return "danger"
  return status === "completed" ? "success" : "muted"
}

function statusWord(value: string) {
  return value.slice(0, 1).toUpperCase() + value.slice(1)
}

function shellStatus(shell: TeamShell) {
  return shell.status === "exited" && shell.exit !== undefined ? `Exit ${shell.exit}` : statusWord(shell.status)
}

export function selectedTeam(detail: ReturnType<typeof useDetail>) {
  const session = detail.session()
  const team = detail.state().team
  return session && (session.parentID ?? session.id) === team?.rootID ? team : undefined
}

export function taskRevision(task: TeamSubagent) {
  return JSON.stringify([taskExecution(task), task.revision, task.stoppedRecovery?.itemID])
}

export function recoveryPending(task: TeamSubagent, view?: SessionView) {
  return !task.stoppedRecovery && isRestartRecoveryPromptText(task.question?.text) || !!view && reviewItemsInScope(view).some(item => item.kind === "recovery" && item.sessionID === task.sessionID)
}

export function controlsReady(team: TeamPanelData) {
  return team.status === "ready" && !team.refreshing && (team.shellStatus === "ready" || team.sideChatStatus === "ready" || team.tasks.some(task => task.tokens !== undefined))
}

function agentTarget(id: string, row: TeamSubagent): PhoneTarget {
  return { sessionID: id, taskID: row.sessionID, revision: taskExecution(row) }
}

function shellTarget(id: string, row: TeamShell): PhoneTarget {
  return { sessionID: id, shellID: row.id, itemID: row.ownerID, revision: shellExecution(row) }
}

type TeamProps = { phone: PhoneProps; team: () => TeamPanelData; sessionID: string }

type Archive = Map<string, { id: string; owner: string; startedAt: number; revision: string }>
const archives = new WeakMap<RemoteStore, Map<string, Archive>>()

function teamArchive(store: RemoteStore, scope: string) {
  const entries = archives.get(store) ?? new Map<string, Archive>()
  archives.set(store, entries)
  const saved: Archive = entries.get(scope) ?? new Map()
  if (!entries.has(scope)) entries.set(scope, saved)
  if (entries.size > 32) entries.delete(entries.keys().next().value!)
  return saved
}

export function teamActions(phone: PhoneProps, key: () => string) {
  const detail = useDetail(phone)
  const store = detail.remote.store
  const target = () => JSON.stringify(["team", detail.state().owner?.id, detail.state().activeDeviceID, detail.session()?.parentID ?? detail.session()?.id, key()])
  const hold = useActionHold(store, target)
  const blocked = () => !detail.current() || !!hold.message()
  const submit = async (send: () => Promise<TeamActionOutcome>, success: (result: Extract<TeamActionOutcome, { status: "ok" }>) => void) => {
    if (blocked()) return
    const owns = detail.ticket()
    const finish = hold.begin()
    if (!finish) return
    const result = await send().catch((): TeamActionOutcome => ({ status: "unknown", message: "No receipt. Check the selected work on the machine." }))
    finish(result.status === "unknown" ? result.message || "Check the selected work before trying again." : undefined)
    if (!owns()) return
    if (result.status === "ok") success(result)
    else phone.notify(result.message, true)
  }
  return { store, pending: hold.pending, blocked, submit, held: hold.message }
}

function TaskRows(props: TeamProps & { rows: readonly TeamSubagent[]; compact?: boolean }) {
  const entries = createMemo(() => new Map(props.rows.map(item => [item.sessionID, item])))
  const ids = createMemo(() => taskRows(props.rows).filter(key => !key.startsWith("section:")))
  return <For each={ids()}>{id => {
    const task = () => entries().get(id)!
    return <div data-task-id={id} data-revision={task().revision}>
      <PhoneRow title={task().agent || task().description} icon={task().pinnedAt === undefined ? "team" : "pin"} tone="note"
        detail={task().agent ? task().description : props.compact ? undefined : id}
        value={statusWord(taskStateLabel(task()))} valueTone={statusTone(taskStateLabel(task()))}
        onClick={() => props.phone.go("agent", agentTarget(props.sessionID, task()))}/>
    </div>
  }}</For>
}

export function ShellRows(props: TeamProps & { rows: readonly TeamShell[] }) {
  const entries = createMemo(() => new Map(props.rows.map(item => [shellExecution(item), item])))
  return <For each={[...entries().keys()]}>{key => {
    const shell = () => entries().get(key)!
    return <div data-shell-id={shell().id} data-revision={key}>
      <PhoneRow title={shell().command.trim() || shell().id} icon="code" tone="tool" detail={shellOwnerLabel(shell(), props.team())}
        value={shellStatus(shell())} valueTone={shell().exit === 0 ? "success" : shell().exit !== undefined ? "danger" : statusTone(shell().status)}
        onClick={() => props.phone.go("shell", shellTarget(props.sessionID, shell()))}/>
    </div>
  }}</For>
}

function Activity(props: TeamProps) {
  const phone = props.phone
  const detail = useDetail(phone)
  const counts = createMemo(() => activityCounts(props.team()))
  const caption = () => {
    const current = counts()
    if (!detail.current()) return "Last reported activity · reconnecting"
    const parts = [current.subagents === undefined ? "Agents not reported" : `${current.subagents}${current.partialTasks ? "+" : ""} ${current.subagents === 1 ? "agent" : "agents"}`,
      current.shells === undefined ? "Shells not reported" : `${current.shells}${current.partialShells ? "+" : ""} ${current.shells === 1 ? "shell" : "shells"}`]
    return parts.join(" · ")
  }
  const todos = detail.remote.select(state => state.todos)
  const completed = () => todos()?.filter(row => row.status === "completed").length
  const durations = createMemo(() => detail.view()?.messages.flatMap(message => message.kind === "assistant" ? message.parts.flatMap(part => part.kind === "tool" && part.completed !== undefined ? [toolElapsed(part)] : []) : []).slice(-36) ?? [])
  const decisions = createMemo(() => phoneDecisions(detail.view(), props.team()))
  return <>
    <PhoneRow title={detail.session()?.title ?? "Current Session"} icon="run" tone="info" detail={caption()} onClick={() => phone.openSession(props.sessionID)}/>
    <section class="pd-runs" aria-label="Recorded work">
      <header><strong>Tool duration</strong><span>{durations().length ? `${durations().length} calls · ms` : "No timed calls"}</span></header>
      <SignalPlot label="Measured tool times in milliseconds" values={durations()} format={value => `${value} ms`} empty={detail.view()?.updatedAt ? `Last update · ${dateLabel(detail.view()?.updatedAt)}` : "No measurements yet"}/>
    </section>
    <PhoneSection title="Workers" action="Office" onClick={() => phone.go("office", { sessionID: props.sessionID })}/>
    <TaskRows {...props} rows={props.team().tasks.slice(0, 6)} compact/>
    <ShellRows {...props} rows={props.team().shells.slice(0, 4)}/>
    <Show when={!props.team().tasks.length && !props.team().shells.length && props.team().status === "ready" && props.team().shellStatus === "ready"}><PhoneNotice>No workers or shells in this family.</PhoneNotice></Show>
    <PhoneSection title="Review" action="Changes" onClick={() => phone.go("changes", { sessionID: props.sessionID })}/>
    <PendingRows phone={phone} items={decisions().slice(0, 4)} sessionID={props.sessionID}/>
    <PhoneRow title="Pending decisions" icon="shield" tone="warning" value={detail.view()?.review?.status === "ready" && detail.view()?.requestsStatus === "ready" ? String(decisions().length) : undefined} onClick={() => phone.go("reviews", { sessionID: props.sessionID })}/>
    <PhoneRow title="Running tasks" icon="run" tone="info" value={todos()?.length ? `${completed()} / ${todos()?.length} done` : undefined} onClick={() => phone.go("tasks", { sessionID: props.sessionID })}/>
    <PhoneRow title="Subagents" icon="team" tone="note" onClick={() => phone.go("subagents", { sessionID: props.sessionID })}/>
    <PhoneRow title="Shells" icon="terminal" tone="tool" onClick={() => phone.go("shells", { sessionID: props.sessionID })}/>
    <PhoneRow title="Swarm" icon="layers" onClick={() => phone.go("swarm", { sessionID: props.sessionID })}/>
    <PhoneRow title="Tools" icon="code" tone="tool" onClick={() => phone.go("tool", { sessionID: props.sessionID })}/>
  </>
}

function MoreWork(props: TeamProps & { shells?: boolean }) {
  const detail = useDetail(props.phone)
  return <>
    <Show when={!props.shells && props.team().next}><PhoneButton tone="secondary" busy={props.team().pageLoading} disabled={!detail.current()} onClick={() => void detail.remote.store.loadMoreTeam()}>Load more subagents</PhoneButton></Show>
    <Show when={props.shells && props.team().shellTruncated}><PhoneNotice>The machine sent only part of the shell list.</PhoneNotice></Show>
    <Show when={props.shells && props.team().shellStatus !== "ready"}><PhoneNotice error={props.team().shellStatus === "error"}>{props.team().shellStatus === "loading" ? "Loading shell inventory…" : props.team().shellStatus === "unsupported" ? "Update YCoding on the connected machine to inspect shells." : "Could not load shells. Check the connection and retry."}</PhoneNotice></Show>
    <Show when={props.team().status === "ready" && (!props.shells || props.team().shellStatus !== "unsupported")}>
      <PhoneRow title={props.shells ? "Refresh shells" : "Refresh work details"} icon="refresh" disabled={!detail.current() || props.team().refreshing} onClick={() => void detail.remote.store.loadTeamControls(props.shells ? "shells" : true)}/>
    </Show>
  </>
}

function WorkList(props: TeamProps) {
  const detail = useDetail(props.phone)
  const [search, change] = createSignal("")
  const [filter, setFilter] = createSignal(props.phone.id === "tasks" ? "running" : "all")
  const matches = (text: string, running: boolean) => text.toLowerCase().includes(search().trim().toLowerCase()) && (filter() === "all" || running === (filter() === "running"))
  const tasks = createMemo(() => props.team().tasks.filter(item => matches(`${item.agent ?? ""} ${item.description} ${item.sessionID}`, isActiveSubagent(item.state))))
  const shells = createMemo(() => props.team().shells.filter(item => matches(`${item.id} ${item.ownerID} ${item.command}`, item.status === "running")))
  const [start, page] = createSignal(0)
  const rows = () => props.phone.id === "shells" ? shells().length : props.phone.id === "tasks" ? Math.max(tasks().length, shells().length) : tasks().length
  const size = 40
  createEffect(on([filter, search], () => page(0)))
  return <>
    <Search label="Filter work" value={search()} onChange={change}/>
    <Pick title="Status" value={filter()} options={[{ id: "all", label: "All" }, { id: "running", label: "Active" }, { id: "stopped", label: "Finished" }]} onChange={setFilter}/>
    <Show when={props.phone.id !== "shells"}>
      <PhoneSection title="Subagents" action="Swarm" onClick={() => props.phone.go("swarm", { sessionID: props.sessionID })}/>
      <TaskRows {...props} rows={tasks().slice(start(), start() + size)}/>
      <Show when={!tasks().length && props.team().status === "ready"}><PhoneNotice>No matching subagents.</PhoneNotice></Show>
      <MoreWork {...props}/>
    </Show>
    <Show when={props.phone.id !== "subagents"}>
      <PhoneSection title="Shells" action="Archived" onClick={() => props.phone.go("shellarchive", { sessionID: props.sessionID })}/>
      <ShellRows {...props} rows={shells().slice(start(), start() + size)}/>
      <Show when={!shells().length && props.team().shellStatus === "ready"}><PhoneNotice>No matching shells.</PhoneNotice></Show>
      <MoreWork {...props} shells/>
    </Show>
    <Show when={start() || rows() > size}><div class="pd-actions">
      <PhoneButton tone="secondary" disabled={!start()} onClick={() => page(n => Math.max(0, n - size))}>Previous</PhoneButton>
      <PhoneButton tone="secondary" disabled={start() + size >= rows()} onClick={() => page(n => n + size)}>Next</PhoneButton>
    </div></Show>
    <Show when={props.phone.id === "tasks"}>
      <PhoneSection title="Session tasks" action="Open chat" onClick={() => props.phone.openSession(props.sessionID)}/>
      <For each={detail.state().todos} fallback={<PhoneNotice>No tasks reported by this Session.</PhoneNotice>}>{row => <PhoneRow title={row.content} detail={row.priority} icon="list" value={row.status.replace("_", " ")}/>}</For>
    </Show>
  </>
}

function Swarm(props: TeamProps) {
  const detail = useDetail(props.phone)
  const rows = createMemo(() => {
    const root = detail.state().sessions.find(item => item.id === props.team().rootID) ?? (detail.session()?.id === props.team().rootID ? detail.session() : undefined)
    return swarmRoster(swarmIndex(teamSwarmMembers(props.team(), root?.title).map(member => liveSwarmState(member, detail.state().sessionStatus))))
  })
  return <>
    <For each={rows().slice(0, 100)}>{row => {
      const member = row.member
      const task = () => props.team().tasks.find(item => item.sessionID === member.id)
      return <div class="pd-tree" data-child={row.depth > 0 || undefined}>
        <PhoneRow title={member.title} icon={row.depth ? "team" : "chat"} tone={row.depth ? "note" : "info"} detail={[member.role, member.agent, member.reason].filter(Boolean).join(" · ")} value={member.state ?? "State unknown"} onClick={() => {
          const child = task()
          if (child) return props.phone.go("agent", agentTarget(props.sessionID, child))
          if (member.id === props.team().rootID) props.phone.openSession(member.id)
        }}/>
      </div>
    }}</For>
    <Show when={rows().length > 100}><PhoneRow title="Browse all workers" icon="list" onClick={() => props.phone.go("subagents")}/></Show>
    <MoreWork {...props}/>
    <PhoneRow title="Team office" icon="office" onClick={() => props.phone.go("office", { sessionID: props.sessionID })}/>
    <PhoneRow title="Deferred reviews" icon="shield" tone="warning" onClick={() => props.phone.go("reviews", { sessionID: props.sessionID })}/>
  </>
}

function Office(props: TeamProps) {
  const detail = useDetail(props.phone)
  const preferences = props.phone.office.preferences
  const office = createMemo(() => projectOffice(officeInputFromRemote(detail.state()), preferences()))
  const index = createMemo(() => {
    const people = office().actors.toSorted((a, b) => {
      const selected = preferences().followSelected ? Number(b.selected) - Number(a.selected) : 0
      if (selected) return selected
      if (alphabetical.value()) return a.title.localeCompare(b.title)
      return Number(a.kind === "task") - Number(b.kind === "task") || a.sessionID.localeCompare(b.sessionID)
    })
    return new Map(people.map(row => [row.id, row]))
  })
  return <>
    <div class="pd-vista"><PhoneVista/></div>
    <PhoneSection title="Workspace floor" action="Layout" onClick={() => props.phone.go("setoffice")}/>
    <For each={[...index().keys()]}>{id => {
      const actor = () => index().get(id)!
      return <PhoneRow title={actor().title} detail={preferences().labels ? [actor().role, actor().bubble].filter(Boolean).join(" · ") : undefined} icon={avatars.value() ? actor().kind === "session" ? "chat" : "team" : undefined} tone="note" value={actor().statusText} onClick={() => {
        const owner = actor().sessionID
        const task = props.team().tasks.find(item => item.sessionID === owner)
        if (task) return props.phone.go("agent", agentTarget(props.sessionID, task))
        if (owner === props.team().rootID) props.phone.openSession(owner)
      }}/>
    }}</For>
    <Show when={office().overflow || office().team.more}><PhoneRow title="More workers" icon="team" onClick={() => props.phone.go("subagents", { sessionID: props.sessionID })}/></Show>
    <ShellRows {...props} rows={props.team().shells.slice(0, 6)}/>
    <PhoneRow title="All shells" icon="code" tone="tool" onClick={() => props.phone.go("shells", { sessionID: props.sessionID })}/>
  </>
}

function Agent(props: TeamProps & { row: () => TeamSubagent }) {
  const phone = props.phone
  const detail = useDetail(phone)
  const row = props.row
  const [draft, edit] = createSignal("")
  const [delivery, setDelivery] = createSignal<"steer" | "queue">("steer")
  const [restart, setRestart] = createSignal<string>()
  const actions = teamActions(phone, () => taskRevision(row()))
  const store = actions.store
  const active = () => isActiveSubagent(row().state)
  const blocked = () => actions.blocked() || !controlsReady(props.team()) || row().parentID !== props.team().rootID
  const owns = (expected: string) => !blocked() && props.team().tasks.some(item => taskRevision(item) === expected)
  const work = createMemo(() => props.team().shells.filter(item => item.ownerID === row().sessionID))
  const recovery = () => recoveryPending(row(), detail.view())
  const decisions = createMemo(() => phoneDecisions(detail.view(), props.team()).filter(item => item.source === "review" ? item.item.sessionID === row().sessionID : item.kind === "subagent_question" && item.task.sessionID === row().sessionID))
  const canWork = () => !row().stoppedRecovery && !recovery() && detail.view()?.review?.status === "ready" && canCancelSubagent(row().state)
  const canResume = () => !recovery() && detail.view()?.review?.status === "ready" && (row().stoppedRecovery !== undefined || !active())
  const send = () => {
    const agent = row()
    const text = draft().trim()
    if (!text || !owns(taskRevision(agent)) || !canWork()) return
    void actions.submit(() => store.messageSubagent(agent.sessionID, text, delivery()), () => {
      if (draft().trim() === text) edit("")
      phone.notify("Guidance accepted.")
    })
  }
  onCleanup(appUpdate.holdWhile(() => !!draft().trim()))
  return <div data-task-id={row().sessionID} data-revision={row().revision}>
    <p class="pd-prose">{[row().agent, row().modelLabel, row().machineName].filter(Boolean).join(" · ")}</p>
    <article class="pd-fact" data-note><strong>Assignment · {taskStateLabel(row())}</strong>{row().description}</article>
    <PhoneRow title="Latest activity" icon="run" tone="info" detail={dateLabel(row().updatedAt)} value={formatElapsed(row().startedAt, active() && detail.current() ? phone.projects.now() : row().updatedAt)} onClick={() => phone.openSession(row().sessionID)}/>
    <ShellRows {...props} rows={work()}/>
    <PendingRows phone={phone} sessionID={props.sessionID} items={decisions()}/>
    <Show when={!decisions().length && (row().question || recovery() || detail.view()?.review?.status !== "ready")}><PhoneRow title="Check pending decisions" icon="shield" tone="warning" detail={row().question?.text} onClick={() => phone.go("reviews", { sessionID: props.sessionID })}/></Show>
    <Show when={!controlsReady(props.team())}><PhoneNotice>{props.team().shellStatus === "unsupported" && props.team().sideChatStatus === "unsupported" ? "Update YCoding on this machine to manage workers." : "Waiting for the latest worker controls."}</PhoneNotice></Show>
    <Show when={canWork()}>
      <DraftField label="Guidance" limit={8192} text={draft()} update={edit} disabled={actions.pending()}/>
      <Pick title="Delivery" value={delivery()} options={[{ id: "steer", label: "Steer" }, { id: "queue", label: "Queue" }]} onChange={setDelivery} disabled={actions.pending()}/>
      <PhoneButton disabled={blocked() || !draft().trim()} onClick={send}>Send guidance</PhoneButton>
    </Show>
    <PhoneRow title="Open child chat" icon="chat" detail={row().sessionID} onClick={() => phone.openSession(row().sessionID)}/>
    <PhoneRow title={pinAction(row()).title} icon="pin" disabled={blocked()} onClick={() => {
      const task = row()
      if (owns(taskRevision(task))) void actions.submit(() => store.pinSubagent(task.sessionID, !pinAction(task).pinned), () => phone.notify(task.pinnedAt === undefined ? "Pinned." : "Unpinned."))
    }}/>
    <Show when={canWork()}><PhoneRow title="Stop agent" icon="stop" tone="danger" value="Review" disabled={blocked()} onClick={event => {
      if (event.currentTarget instanceof HTMLElement) event.currentTarget.focus({ preventScroll: true })
      phone.go("stop", { ...agentTarget(props.sessionID, row()), revision: taskRevision(row()) })
    }}/></Show>
    <Show when={canResume()}>
      <Show when={restart()} fallback={<PhoneRow title={row().stoppedRecovery ? "Continue recovery" : "Restart agent"} icon="play" disabled={blocked()} onClick={() => setRestart(taskRevision(row()))}/>}>
        {revision => <Confirm title="Resume this worker?" submit="Resume" disabled={!owns(revision())} busy={actions.pending()} onCancel={() => setRestart(undefined)} onConfirm={() => {
          if (!owns(revision()) || !canResume()) return
          const task = row()
          void actions.submit(() => task.stoppedRecovery ? store.continueRecovery(task.sessionID) : store.resumeSubagent(task.sessionID), () => { setRestart(undefined); phone.notify("Resume accepted.") })
        }}>{row().description} · {row().sessionID}. Resuming can use model quota.</Confirm>}
      </Show>
    </Show>
    <Show when={actions.held()}>{message => <PhoneNotice error={!actions.pending()}>{message()}</PhoneNotice>}</Show>
    <PhoneSection title="Worker details"/>
    <article class="pd-fact"><strong>Location</strong>{row().directory ?? "Worker directory unknown"}</article>
    <PhoneRow title="Branch" value={row().branch ?? "No branch name"}/>
    <For each={usageSlots(row(), { loading: props.team().economicsLoading, accountingUnsupported: props.team().accountingUnsupported })}>{slot => <PhoneRow title={slot.label} value={slot.value}/>}</For>
    <PhoneRow title="Parent chat" icon="chat" onClick={() => phone.openSession(row().parentID)}/>
  </div>
}

function ShellOutput(props: TeamProps & { row: () => TeamShell }) {
  const phone = props.phone
  const detail = useDetail(phone)
  const row = props.row
  const execution = shellExecution(row())
  const actions = teamActions(phone, () => execution)
  const archive = teamArchive(actions.store, JSON.stringify([detail.state().owner?.id, detail.state().activeDeviceID, props.team().rootID]))
  const reader = createTeamShellReader(actions.store.teamShellOutput)
  const visible = createDocumentVisibility()
  const selected = () => props.team().shells.find(item => shellExecution(item) === execution)
  const enabled = createMemo(() => visible() && detail.current() && !!selected() && props.team().shellStatus === "ready")
  const [command, expand] = createSignal(false)
  const [action, setAction] = createSignal<"rerun" | "archive">()
  const [wrap, setWrap] = createSignal(true)
  const content = () => reader.state()?.page
  const ready = () => !actions.blocked() && enabled() && !props.team().refreshing
  const live = () => selected()?.status === "running" && (!content()?.status || content()?.status === "running")
  const canRead = () => enabled() && !reader.state()?.loading
  const origin = createMemo(() => detail.view()?.id === row().ownerID ? detail.view()?.messages.flatMap(message => message.kind === "assistant" ? message.parts.flatMap(part => part.kind === "tool" && toolShellID(part) === row().id ? [{ messageID: message.id, callID: part.callID }] : []) : []) : undefined)
  createEffect(on(enabled, can => {
    if (!can) return
    if (!reader.state()) void reader.open(row())
    else if (reader.pending()) void reader.refresh(selected())
  }))
  createEffect(on(() => selected()?.status, () => { if (enabled() && reader.pending()) void reader.refresh(selected()) }, { defer: true }))
  onCleanup(reader.close)
  const apply = () => {
    const job = selected()
    if (!ready() || !job || job.status === "running" || !action()) return
    if (action() === "archive") {
      void actions.submit(async () => {
        const result = await actions.store.removeTeamShell(job.id)
        if (result.status === "ok") {
          archive.set(job.id, { id: job.id, owner: job.ownerID, startedAt: job.startedAt, revision: execution })
          if (archive.size > 100) archive.delete(archive.keys().next().value!)
        }
        return result
      }, () => {
        phone.go("shellarchive", { sessionID: props.sessionID })
      })
      return
    }
    void actions.submit(() => actions.store.restartTeamShell(job.id, job.pid), result => {
      const next = props.team().shells.find(item => item.id === result.shellID && item.ownerID === job.ownerID && item.id !== job.id)
      if (next) return phone.go("shell", shellTarget(props.sessionID, next))
      setAction(undefined)
      phone.notify(`Started ${result.shellID ?? "a new shell"}. Check the shell inventory.`)
    })
  }
  return <div data-shell-id={row().id} data-revision={execution}>
    <Code title={reader.state()?.page?.command ?? row().command} text={content()?.text || (reader.state()?.loading ? "Reading output…" : "No output reported.")} wrap={wrap()}/>
    <Show when={reader.state()?.error}>{error => <PhoneNotice error>{error()}</PhoneNotice>}</Show>
    <Show when={content()?.truncated}><PhoneNotice>Showing a bounded tail. Earlier lines were omitted.</PhoneNotice></Show>
    <PhoneRow title="Show command" icon="code" tone="tool" value={command() ? "Hide" : "Inspect"} onClick={() => expand(open => !open)}/>
    <Show when={command()}><article class="pd-fact"><strong>Command</strong>{content()?.command ?? row().command}</article>
      <PhoneRow title="Copy command" icon="copy" onClick={() => void detail.copy(content()?.command ?? row().command)}/>
    </Show>
    <PhoneRow title={reader.state()?.error ? "Retry output" : (content()?.cursor ?? 0) < (content()?.size ?? 0) ? "Read next page" : "Refresh output"} icon="refresh" value={content() ? `${content()?.cursor} / ${content()?.size} B` : undefined} disabled={!canRead()} onClick={() => void reader.retry(selected())}/>
    <PhoneRow title="Copy output" icon="copy" disabled={!content()?.text} onClick={() => void detail.copy(content()?.text ?? "")}/>
    <SwitchRow title="Wrap lines" value={wrap()} onChange={setWrap}/>
    <Show when={selected() && row().status !== "running"}>
      <PhoneRow title="Rerun" value="Review" icon="play" disabled={!ready()} onClick={() => setAction("rerun")}/>
      <PhoneRow title="Archive shell" icon="archive" disabled={!ready()} onClick={() => setAction("archive")}/>
      <Show when={action()}>{item => <Confirm title={item() === "archive" ? "Archive this shell?" : "Run this command again?"} submit={item() === "archive" ? "Archive" : "Rerun command"} disabled={!ready()} busy={actions.pending()} onCancel={() => setAction(undefined)} onConfirm={apply}>
        {row().id} · {row().ownerID}{"\n"}{row().command}{"\n"}{row().cwd ?? "Working directory not reported"}{item() === "archive" ? "\nRestore is available in this tab while it stays open." : ""}
      </Confirm>}</Show>
    </Show>
    <Show when={live()}><PhoneRow title="Stop shell" value="Review" icon="stop" tone="danger" disabled={!ready()} onClick={() => phone.go("stop", shellTarget(props.sessionID, row()))}/></Show>
    <Show when={actions.held()}>{message => <PhoneNotice error={!actions.pending()}>{message()}</PhoneNotice>}</Show>
    <PhoneRow title="Status" detail={`${row().id} · ${dateLabel(row().startedAt)}`} value={content()?.status && content()?.status !== "running" ? content()?.status : selected() ? shellStatus(row()) : "No longer listed"}/>
    <article class="pd-fact"><strong>Directory</strong>{row().cwd ?? "Working directory unknown"}</article>
    <For each={origin()}>{attempt => <PhoneRow title="Tool details" icon="terminal" detail={attempt.callID} onClick={() => phone.go("tool", { ...attempt, sessionID: row().ownerID })}/>}</For>
    <PhoneRow title="Open owner" icon="chat" detail={row().ownerTitle || row().ownerID} onClick={() => phone.openSession(row().ownerID)}/>
    <PhoneRow title="Shells" icon="list" onClick={() => phone.go("shells", { sessionID: props.sessionID })}/>
  </div>
}

function ShellArchive(props: TeamProps) {
  const detail = useDetail(props.phone)
  const [choice, choose] = createSignal<string>()
  const archive = teamArchive(detail.remote.store, JSON.stringify([detail.state().owner?.id, detail.state().activeDeviceID, props.team().rootID]))
  const [items, show] = createSignal([...archive.values()])
  const selected = () => items().find(item => item.id === choice())
  const actions = teamActions(props.phone, () => selected()?.revision ?? "")
  const conflict = () => props.team().shells.some(item => item.id === choice())
  const restore = () => {
    const target = selected()
    if (!target || archive.get(target.id) !== target || props.team().shellStatus !== "ready" || conflict()) return
    void actions.submit(async () => {
      const result = await actions.store.restoreTeamShell(target.id)
      if (result.status === "ok" && archive.get(target.id) === target) archive.delete(target.id)
      return result
    }, () => {
      show([...archive.values()])
      choose(undefined)
      props.phone.notify("Shell restored.")
    })
  }
  return <>
    <p class="pd-prose">Shells archived from this family in this tab. The machine does not list other hidden shells.</p>
    <For each={items()} fallback={<PhoneNotice>No archived shells in this tab.</PhoneNotice>}>{item => <PhoneRow title={item.id} detail={item.owner} value={choice() === item.id ? "Selected" : dateLabel(item.startedAt)} icon="terminal" onClick={() => choose(item.id)}/>}</For>
    <Show when={selected()}>{item => <>
      <Show when={conflict()} fallback={<Confirm title="Restore shell?" submit="Restore shell" busy={actions.pending()} disabled={actions.blocked() || props.team().shellStatus !== "ready"} onCancel={() => choose(undefined)} onConfirm={restore}>{item().id} · {item().owner}. The command won’t run again.</Confirm>}><PhoneNotice>This shell is already listed. Check Shells for its current status.</PhoneNotice></Show>
      <Show when={actions.held()}>{message => <PhoneNotice>{message()}</PhoneNotice>}</Show>
    </>}</Show>
    <PhoneRow title="Shells" icon="list" onClick={() => props.phone.go("shells", { sessionID: props.sessionID })}/>
  </>
}

function Work(props: TeamProps) {
  const phone = props.phone
  const selectedAgent = createMemo(() => props.team().tasks.find(item => item.sessionID === phone.target.taskID && (!phone.target.revision || taskExecution(item) === phone.target.revision)))
  const selectedShell = createMemo<TeamShell | undefined>(last => {
    const current = props.team().shells.find(item => item.id === phone.target.shellID && item.ownerID === phone.target.itemID)
    if (current) return !phone.target.revision || shellExecution(current) === phone.target.revision ? current : undefined
    return last && last.id === phone.target.shellID && last.ownerID === phone.target.itemID && shellExecution(last) === phone.target.revision ? last : undefined
  })
  return <>
    <Switch>
      <Match when={phone.id === "team"}><Activity {...props}/></Match>
      <Match when={phone.id === "swarm"}><Swarm {...props}/></Match>
      <Match when={phone.id === "office"}><Office {...props}/></Match>
      <Match when={phone.id === "agent"}><Show when={selectedAgent()} fallback={<><PhoneNotice>Choose a worker from the current family.</PhoneNotice><TaskRows {...props} rows={props.team().tasks.slice(0, 40)}/><PhoneRow title="Subagents" icon="team" onClick={() => phone.go("subagents")}/></>}>{row => <Agent {...props} row={row}/>}</Show></Match>
      <Match when={phone.id === "shell"}><Show when={selectedShell()} fallback={<><PhoneNotice>Choose an execution to inspect its output.</PhoneNotice><ShellRows {...props} rows={props.team().shells.slice(0, 40)}/><PhoneRow title="Shells" icon="terminal" onClick={() => phone.go("shells")}/></>}>{row => <ShellOutput {...props} row={row}/>}</Show></Match>
      <Match when={phone.id === "shellarchive"}><ShellArchive {...props}/></Match>
      <Match when={phone.id === "tasks" || phone.id === "subagents" || phone.id === "shells"}><WorkList {...props}/></Match>
    </Switch>
  </>
}

export function Team(props: PhoneProps) {
  const detail = useDetail(props)
  const team = createMemo(() => selectedTeam(detail))
  const choices = createMemo(() => detail.state().sessions.filter(item => !item.archived && !item.removed && !detail.state().hiddenSessionIDs?.includes(item.id) && !detail.state().deletedSessionIDs?.includes(item.id) && !item.parentID && (item.running || item.attention)).slice(0, 24))
  const choose = () => <>
    <Show when={props.id === "office"}><div class="pd-vista"><PhoneVista/></div></Show>
    <NeedChat phone={props} reason={props.id === "shellarchive" ? "Choose the chat where you archived a shell in this tab." : "Select a chat to inspect its workers, tasks and shells."}/>
    <For each={choices()}>{item => <PhoneRow title={item.title} value={item.attention ? "Waiting" : "Running"} icon="run" tone="info" onClick={() => props.openSession(item.id)}/>}</For>
    <PhoneRow title="Workspace" icon="folder" popup onClick={() => props.showSheet("spaces")}/>
  </>
  const reading = () => detail.current() && (team()?.status === "loading" || team()?.status === "ready" && (team()?.shellStatus === "loading" || !!team()?.economicsLoading))
  return <Show when={detail.session()} fallback={choose()}>{session => <div aria-busy={reading()}>
    <Show when={!detail.current()}><PhoneNotice>Last confirmed work. Reconnect to check the latest state.</PhoneNotice></Show>
    <Show when={team()} fallback={<PhoneNotice>Reading the selected family…</PhoneNotice>}>{data => <>
      <Show when={data().status !== "ready"}><PhoneNotice error={data().status === "error"}>{data().status === "loading" ? "Loading workers…" : data().status === "unsupported" ? "Update YCoding on the connected machine to inspect workers." : "Cannot read workers. Check the connection and reopen the chat."}</PhoneNotice></Show>
      <Work phone={props} team={data} sessionID={session().id}/>
    </>}</Show>
  </div>}</Show>
}
