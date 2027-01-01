import { createEffect, createMemo, createSignal, createUniqueId, For, Match, on, onCleanup, Show, Switch, type JSX, type Signal } from "solid-js"
import { Collapsible } from "../../../ui/collapsible"
import {
  addMemberInput, centralPolicyNote, changeMasterInput, delegatedCategories, delegationDraftIssue, effectiveDelegation, expiryAt, expiryChoices,
  externalKinds, filterLabel, liveCounts, liveLabel, maxMembers, parseConcurrency, parseList, parseProjectName, projectOf, removeMemberInput, renameInput,
  sessionTitle, sessionsLabel, setScope, settingsInput, statusLabel, summaryLine, toggleCategory, toggleMaster, type DelegatedCategory,
  type ParticipantView, type ProjectDetail, type SessionCandidate, type SettingsView,
} from "../../coordination"
import { matchesProjectContinuity, ProjectReadError } from "../../project-continuity"
import { createRemoteQuery } from "../../query"
import { describeOutcome } from "../../outcome"
import { isConversationRoot } from "../../session-collection"
import { readSessionInfo } from "../../store"
import { ProjectHomeView } from "../project-home"
import { readBrowsers, readRecipients, type NotifyBrowser, type ProjectRecipientsValue } from "../project-recipients"
import {
  categoryLabels, Meter, ProjectBoard, projectDirectoryTarget, projectDraftKey, projectDrafts, projectNotificationSettings, sameProject,
  shouldOfferDetachUndo, Sparkline, submitProjectCreate, type FormDraft, type SettingsDraft,
} from "../projects"
import { PhoneButton, PhoneIcon, PhoneInk, PhoneNotice, PhoneRow, PhoneSection } from "./controls"
import type { PanelProps } from "./desk"
import { PageList } from "./details/paging"
import { Confirm, dateLabel, Pick, Search, SwitchRow, useActionHold } from "./details/shared"
import type { PhonePage } from "./navigation"

type ProjectProps = PanelProps & { readonly current: ProjectDetail }
const identity = (project: ProjectDetail) => ({ projectID: project.id, revision: String(project.revision) })
const people = (project: ProjectDetail) => [project.master, ...project.members]
const focus = (event: MouseEvent) => { if (event.currentTarget instanceof HTMLElement) event.currentTarget.focus({ preventScroll: true }) }

function Folders(props: PanelProps & { readonly initial: string; readonly select: (directory: string) => void }) {
  const desk = props.desk
  const [path, visit] = createSignal(props.initial)
  const [filter, search] = createSignal("")
  const [hidden, showHidden] = createSignal(false)
  const listing = createRemoteQuery(desk.store.queryClient, () => desk.remote.queries.browseDirectory(desk.remote.scope(), desk.online(), { directory: path(), includeFiles: false, showHidden: hidden() }))
  const folder = () => listing().isError ? undefined : listing().data
  const open = (path: string) => { search(""); visit(path) }
  return <section aria-label="Folders on the connected machine">
    <PhoneSection title={desk.props.machine}/>
    <Show when={path()}><PhoneRow title="Home folder" icon="folder" onClick={() => open("")}/></Show>
    <Show when={listing().isFetching}><PhoneNotice>Reading folders…</PhoneNotice></Show>
    <Show when={listing().isError}>
      <PhoneNotice error>{listing().error?.message ?? "The folder could not be read."}</PhoneNotice>
      <PhoneRow title="Retry folder" icon="refresh" disabled={!desk.online()} onClick={() => void listing().refetch()}/>
    </Show>
    <Show when={folder()}>{current => <>
      <PhoneRow title="Use current folder" detail={current().directory} tone="accent" icon="check" disabled={!desk.online() || listing().isFetching} onClick={() => props.select(current().directory)}/>
      <Search label="Filter folders" value={filter()} onChange={search}/>
      <SwitchRow title="Show hidden folders" value={hidden()} onChange={showHidden}/>
      <Show when={current().parent}>{parent => <PhoneRow title="Parent folder" detail={parent()} icon="arrow-up" onClick={() => open(parent())}/>}</Show>
      <PageList items={current().entries.filter(row => row.type === "directory" && row.name.toLowerCase().includes(filter().trim().toLowerCase()))} fallback={<PhoneNotice>{filter() ? "No listed folders match this filter." : "No subfolders listed."}</PhoneNotice>}>{row =>
        <PhoneRow title={`${row.name}/`} icon="folder" tone="tool" onClick={() => open(row.path)}/>
      }</PageList>
      <Show when={current().truncated}><PhoneNotice>The machine returned only part of this folder list. If your folder is missing, enter its full path in Directory.</PhoneNotice></Show>
    </>}</Show>
  </section>
}

function DirectoryFields(props: PanelProps & {
  readonly title: string
  readonly changeTitle: (value: string) => void
  readonly workspace: string
  readonly path: string
  readonly changeDirectory: (path: string, workspace: string) => void
}) {
  const desk = props.desk
  const [browsing, browse] = createSignal(false)
  const chosen = () => desk.workspaces().find(row => row.id === props.workspace)
  const choices = () => [{ id: "", label: "Enter a path" }, ...desk.workspaces().map(row => ({ id: row.id, label: row.directory }))]
  const directory = () => chosen()?.directory ?? props.path
  let trigger: HTMLElement | undefined
  return <>
    <label class="phone__field">Session title<input value={props.title} maxlength={120} aria-label="Session title" placeholder={props.sheet ? "Optional" : "Defaults to the Project name"} onInput={event => props.changeTitle(event.currentTarget.value)}/></label>
    <Pick title="Known directory" value={props.workspace} onChange={id => props.changeDirectory(desk.workspaces().find(row => row.id === id)?.directory ?? "", id)} options={choices()}/>
    <label class="phone__field">Directory<input aria-label="Directory" value={directory()} spellcheck={false} autocapitalize="off" autocomplete="off" placeholder="Absolute path or ~/folder" onInput={event => props.changeDirectory(event.currentTarget.value, "")}/></label>
    <p class="pd-detail">On {desk.props.machine}. A missing folder is created with the Session. A Git repository is not required.</p>
    <Show when={props.workspace && !chosen()}><PhoneNotice error>Choose a workspace still listed on this machine.</PhoneNotice></Show>
    <Show when={desk.listed().isError}><PhoneRow title="Refresh workspaces" icon="refresh" detail={desk.listed().error?.message} disabled={!desk.online()} onClick={() => void desk.listed().refetch()}/></Show>
    <PhoneRow title={browsing() ? "Close folder browser" : "Browse folders"} icon="folder" disabled={!desk.online()} onClick={event => {
      if (event.currentTarget instanceof HTMLElement) trigger = event.currentTarget
      browse(open => !open)
    }}/>
    <Show when={browsing()}><Folders {...props} initial={directory()} select={path => {
      props.changeDirectory(path, "")
      browse(false)
      trigger?.focus({ preventScroll: true })
      trigger?.scrollIntoView({ block: "nearest" })
    }}/></Show>
  </>
}

type UndoDetach = { readonly id: string; readonly title: string; readonly revision: number }
const memberUndo = new WeakMap<PhonePage, Signal<UndoDetach | undefined>>()

function projectForm(props: PanelProps, project?: ProjectDetail) {
  const desk = props.desk
  const forms = projectDrafts(desk.remote).forms
  const key = projectDraftKey(props.sheet ?? "newproject", project)
  const empty = (): FormDraft => ({ source: props.sheet === "projectNew" ? "new" : "existing", name: "", outcome: "", query: "", title: "", path: "", workspace: desk.workspace() ?? "" })
  const fields = forms.get(key) ?? createSignal(empty())
  const [draft, update] = fields
  const [error, fail] = createSignal<string>()
  const [checking, setChecking] = createSignal(false)
  const controller = new AbortController()
  onCleanup(() => controller.abort())
  const retain = () => {
    if (!controller.signal.aborted || forms.get(key) === fields) forms.set(key, fields)
  }
  const edit = (change: Partial<FormDraft>) => {
    const next = { ...draft(), ...change }
    retain()
    update(next)
    fail(undefined)
  }
  const requestID = () => {
    const requested = `ses_${crypto.randomUUID().replaceAll("-", "")}`
    edit({ requested })
    return requested
  }
  const clear = () => { if (forms.get(key) === fields) forms.delete(key) }
  const existing = () => draft().source === "existing"
  const data = props.projects
  const rows = createRemoteQuery(desk.store.queryClient, () => desk.remote.queries.projectCandidates(desk.remote.scope(), data.connected() && existing() && !draft().created && !draft().uncertain, draft().query))
  const available = createMemo(() => (rows().data ?? []).filter(entry => desk.visible(entry.id) && !projectOf(data.ready()?.groups, entry.id)))
  const candidate = () => draft().candidate
  const selected = createMemo(() => available().find(row => row.id === candidate()?.id && row.directory === candidate()?.directory && row.title === candidate()?.title))
  const choose = (entry?: SessionCandidate) => edit({ candidate: entry })
  const selectedID = () => existing() ? selected()?.id : draft().created
  const valid = () => {
    const id = selectedID()
    if (existing() && (rows().isError || rows().isFetching)) return false
    if (id) return desk.visible(id) && !projectOf(data.ready()?.groups, id)
    return !existing() && (draft().workspace ? desk.workspaces().some(row => row.id === draft().workspace) : !!draft().path.trim())
  }
  const recover = async () => {
    const scope = desk.remote.scope()
    const start = draft()
    const id = start.source === "existing" ? start.candidate?.id : start.created ?? start.requested
    if (!scope || checking() || data.pending() || !start.uncertain || !id || !desk.liveScope()) return
    const owns = desk.ticket()
    const current = () => !controller.signal.aborted && owns() && desk.online() && start === draft() && forms.get(key) === fields
    setChecking(true)
    fail(undefined)
    const read = async () => {
      const checkCreated = async () => {
        const reply = await desk.store.link.request(scope, "session.get", { sessionID: id, signal: controller.signal, timeoutMs: 10_000 })
        if (!current()) return undefined
        if (reply.status !== "ok") { fail(describeOutcome(reply, "Check created Session")); return undefined }
        const session = reply.value && typeof reply.value === "object" ? readSessionInfo(Reflect.get(reply.value, "data")) : undefined
        if (!session || session.id !== id || session.archived || session.scope !== "bound" || !isConversationRoot(session) || !session.directory || !desk.visible(id)) {
          fail("The machine could not confirm this root Session. Check Chats before continuing.")
          return undefined
        }
        return session.directory
      }
      const checkingCreation = start.source === "new" && !!start.requested && !start.created
      const directory = checkingCreation ? await checkCreated() : undefined
      if (checkingCreation && !directory) return
      await desk.remote.queries.refreshCoordination(scope)
      if (!current() || data.query().isError || !data.ready()) return
      if (!desk.visible(id)) { fail("This chat is no longer available. Check Chats before continuing."); return }
      const group = projectOf(data.ready()?.groups, id)
      if (group && !desk.visible(group.detail.master.sessionID)) { fail("This project is no longer available. Check Chats before continuing."); return }
      if (!group && directory) {
        data.setNotice(undefined)
        edit({ created: id, confirmedDirectory: directory, uncertain: undefined })
        return
      }
      if (!group) { fail("The Session isn’t in a project on this machine. No action was sent again."); return }
      const matches = project ? group.role === "member" && group.detail.id === project.id && group.detail.created === project.created
        : group.role === "master" && group.detail.name === start.name.trim() && group.detail.outcome === (start.outcome.trim() || undefined)
      if (!matches) { fail("The Session’s current membership differs from the request. Check Projects."); return }
      data.setNotice(undefined)
      clear()
      if (project) return props.back()
      desk.nav.page().values.set("createdProject", group.detail.id)
      props.go("project", identity(group.detail))
    }
    await read().finally(() => setChecking(false))
  }
  const discard = () => { clear(); update(empty()); fail(undefined); data.setNotice(undefined) }
  const recovery = () => <Show when={draft().uncertain || draft().created}>
    <Show when={draft().uncertain}>
      <PhoneRow title={!existing() && draft().requested && !draft().created ? "Check created Session" : "Check project membership"} icon="refresh" disabled={checking() || data.pending() || !desk.liveScope()} onClick={() => void recover()}/>
    </Show>
    <PhoneRow title="Discard draft" detail="Keep any Session or project already created on the machine." icon="close" disabled={checking() || data.pending()} onClick={discard}/>
  </Show>
  const candidates = () => <>
    <Show when={rows().isError}><PhoneNotice error>{rows().error?.message ?? "Could not read the session list."}</PhoneNotice>
      <PhoneRow title="Retry sessions" icon="refresh" disabled={!desk.online()} onClick={() => void rows().refetch()}/></Show>
    <Show when={selected()} fallback={<>
      <Show when={candidate() && !rows().isFetching && !rows().isError}><PhoneNotice error>This Session is no longer available with the same details. Select the current Session.</PhoneNotice></Show>
      <Search label="Search sessions" value={draft().query} onChange={query => edit({ query, candidate: undefined })}/>
      <div role="group" aria-label="Eligible sessions" aria-busy={rows().isFetching}>
        <PageList items={available()} fallback={<PhoneNotice>{rows().isFetching ? "Looking for sessions…" : "No eligible chats in this list. Search by title or create a new one."}</PhoneNotice>}>{entry =>
          <PhoneRow title={entry.title} detail={entry.directory} icon="chat" label={`Choose ${entry.title}`} disabled={data.pending() || rows().isFetching || rows().isError} onClick={() => choose(entry)}/>
        }</PageList>
      </div>
    </>}>{entry => <PhoneRow title={entry().title} detail={entry().directory} icon="check" value="Change" disabled={data.pending()} onClick={() => choose()}/>}</Show>
  </>
  const controls = () => <>
    <Show when={!draft().created} fallback={<Show when={desk.visible(draft().created!)} fallback={<PhoneNotice error>The new Session is no longer available. Check Chats before continuing.</PhoneNotice>}>
      <PhoneNotice>The Session was created. Check its project membership before continuing. {draft().created} · {draft().confirmedDirectory || draft().path || desk.workspaces().find(row => row.id === draft().workspace)?.directory}</PhoneNotice>
    </Show>}>
      <Show when={!props.sheet}>
        <Pick title="Session" options={[{ id: "existing", label: "Existing session" }, { id: "new", label: "New session" }]} value={draft().source} onChange={source => edit({ source })}/>
      </Show>
      <Show when={existing()} fallback={<DirectoryFields {...props} path={draft().path} changeDirectory={(path, workspace) => edit({ path, workspace })} workspace={draft().workspace} title={draft().title} changeTitle={title => edit({ title })}/>}>
        {candidates()}
      </Show>
    </Show>
    <Show when={error()}>{text => <PhoneNotice error>{text()}</PhoneNotice>}</Show>
    <Show when={draft().uncertain}>{message => <PhoneNotice error>{data.notice()?.text === message() ? "" : `${message()} `}Check Projects and Chats before starting another request.</PhoneNotice>}</Show>
  </>
  const blocked = () => data.pending() || !data.ready() || !valid() || !!draft().uncertain || !desk.liveScope()
  const cancel = () => {
    if (!draft().uncertain && !draft().created && !checking() && !data.pending()) discard()
    props.back()
  }
  return { draft, edit, retain, requestID, clear, cancel, existing, selectedID, fail, blocked, controls, recovery, mounted: () => !controller.signal.aborted }
}

function ProjectIntro(props: { readonly text: string }) {
  return <p class="phone-project-intro"><PhoneInk text={props.text}/></p>
}

function NewProject(props: PanelProps) {
  const desk = props.desk
  const data = props.projects
  const form = projectForm(props)
  const draft = form.draft
  const [finished, finish] = desk.nav.value("createdProject")
  const [creating, setCreating] = createSignal(false)
  const blocked = () => creating() || form.blocked() || !draft().name.trim() || !!finished()
  const create = async () => {
    if (blocked()) return
    const page = desk.nav.page()
    const account = desk.account()
    const session = desk.current()
    const owns = () => form.mounted() && account === desk.account() && session === desk.current() && page === desk.nav.page() && !desk.nav.sheet()
    form.fail(undefined)
    form.retain()
    setCreating(true)
    const result = await submitProjectCreate(data, {
      name: draft().name, outcome: draft().outcome, source: draft().source, masterSessionID: form.selectedID() ?? "",
      path: draft().path, workspace: draft().workspace, title: draft().title, createdSessionID: draft().created,
      requestedSessionID: form.existing() || draft().created ? undefined : form.requestID(),
    }, {
      isActive: owns,
      onCreatedSession: created => form.edit({ created }),
      onCreated: project => { form.clear(); finish(project.id); props.go("project", identity(project)) },
    }).finally(() => setCreating(false))
    if (result.status === "invalid") form.fail(result.error)
    if (result.status === "failed" && result.unconfirmed || result.status === "ignored") form.edit({ uncertain: owns() && data.notice()?.text || "The result is unconfirmed." })
  }
  const location = () => form.existing() ? form.selectedID() && draft().candidate?.directory : draft().confirmedDirectory || draft().path || desk.workspaces().find(row => row.id === draft().workspace)?.directory
  let fields: HTMLFieldSetElement | undefined
  const chooseLocation = () => {
    const target = fields?.querySelector<HTMLElement>(form.existing() ? 'select[aria-label="Session"]' : 'input[aria-label="Directory"]')
    target?.focus({ preventScroll: true })
    target?.scrollIntoView({ block: "nearest" })
  }
  return <Show when={!finished()} fallback={<PhoneRow title="Open created project" icon="layers" onClick={() => props.go("project", { projectID: finished() })}/>}>
    <form aria-label="Create project" aria-busy={creating()} onSubmit={event => { event.preventDefault(); void create() }}>
      <ProjectIntro text="One Master session coordinates the work."/>
      <fieldset ref={fields} disabled={creating() || data.pending() || !!draft().uncertain} class="phone-form">
        <label class="phone-project-field"><PhoneInk text="Name"/><input aria-label="Project name" maxlength={120} value={draft().name} onInput={event => form.edit({ name: event.currentTarget.value })}/></label>
        <label class="phone-project-field"><PhoneInk text="Outcome"/><textarea rows={1} aria-label="Outcome" maxlength={2000} value={draft().outcome} onInput={event => form.edit({ outcome: event.currentTarget.value })}/></label>
        <PhoneRow title="Location" icon="file" value={location() ?? desk.props.machine} disabled={!!draft().created} onClick={chooseLocation}/>
        <PhoneRow type="submit" title="Create project" icon="file" value={creating() ? "Creating…" : "Confirm"} disabled={blocked()} busy={creating()}/>
        <PhoneSection title="Master chat"/>
        {form.controls()}
      </fieldset>
      {form.recovery()}
      <PhoneButton tone="secondary" disabled={creating()} onClick={form.cancel}>Cancel</PhoneButton>
    </form>
  </Show>
}

function ProjectList(props: PanelProps) {
  const data = props.projects
  const [query, search] = props.desk.nav.value("projectQuery")
  const [windowSize, setWindowSize] = props.desk.nav.value("projectWindow", "40")
  const rows = createMemo(() => {
    const filter = query().trim().toLowerCase()
    const matches = data.groups().filter(group => !filter || [group.detail.name, group.detail.outcome, ...people(group.detail).map(person => person.title)].some(value => value?.toLowerCase().includes(filter)))
    return new Map(matches.map(group => [group.detail.id, group.detail]))
  })
  const choose = (event: MouseEvent, project: ProjectDetail) => {
    focus(event)
    props.go(props.id === "projects" ? "project" : props.id, identity(project))
  }
  return <>
    <ProjectIntro text={props.target.projectID ? "This project is no longer in the list. Choose another project." : props.id === "projects" ? "Organized by outcome" : "Choose a project."}/>
    <For each={[...rows().keys()].slice(0, Number(windowSize()))} fallback={<PhoneNotice>{query() ? "No project matches this search." : "No projects on this machine yet."}</PhoneNotice>}>{id => {
      const project = () => rows().get(id)!
      return <div data-project-id={id}>
        <PhoneRow title={project().name} icon="file" tone={project().active ? "muted" : "tool"}
          detail={[project().outcome, project().master.title, statusLabel(project().active, project().pausedReason)].filter(Boolean).join(" · ")}
          value={summaryLine(liveCounts(project()))} onClick={event => choose(event, project())}/>
      </div>
    }}</For>
    <Show when={rows().size > Number(windowSize())}><PhoneRow title="Show more projects" icon="more" value={`${windowSize()} / ${rows().size}`} onClick={() => setWindowSize(String(Number(windowSize()) + 40))}/></Show>
    <PhoneRow title="New project" icon="file" value="+" disabled={data.pending()} onClick={event => { focus(event); props.go("newproject") }}/>
    <Show when={data.groups().length > 0 || query()}><Search label="Search projects" value={query()} onChange={value => { setWindowSize("40"); search(value) }}/></Show>
    <PhoneRow title="Refresh projects" valueTone={data.freshness().stale ? "warning" : undefined} value={data.freshness().text} icon="refresh" disabled={!data.connected() || data.query().isFetching} onClick={data.refresh}/>
  </>
}

function Overview(props: ProjectProps) {
  const data = props.projects
  const desk = props.desk
  const project = () => props.current
  const publication = createRemoteQuery(desk.store.queryClient, () => desk.remote.queries.projectContinuity(desk.remote.scope(), desk.online(), project()))
  const snapshot = createMemo(() => {
    const result = publication()
    if (!result.data || result.isPending || result.error instanceof ProjectReadError && result.error.clearsPublication || !matchesProjectContinuity(result.data, project())) return undefined
    const visible = (id?: string) => !id || desk.visible(id)
    const included = (row: { sessionID?: string; ownerSessionID?: string }) => visible(row.sessionID) && visible(row.ownerSessionID)
    const outcomes = result.data.outcomes.filter(included)
    const excluded = new Set(result.data.outcomes.filter(row => !included(row)).map(row => row.workID))
    return { ...result.data, outcomes, workers: result.data.workers.filter(included), decisions: result.data.decisions.filter(row => !row.workID || !excluded.has(row.workID)) }
  })
  const outcomes = () => snapshot()?.outcomes ?? []
  const evidence = createMemo(() => outcomes().filter(entry => entry.evidence))
  const title = (id: string) => people(project()).find(item => item.sessionID === id)?.title ?? id
  const sessionID = props.target.sessionID
  const membership = createMemo(() => sessionID ? projectOf(data.groups(), sessionID) : undefined)
  const recent = createMemo(() => people(project()).toSorted((a, b) => b.lastActivity - a.lastActivity))
  const [section, expand] = desk.nav.value("projectSection")
  const show = (name: string) => expand(section() === name ? "" : name)
  const refresh = () => { data.refresh(); void publication().refetch({ cancelRefetch: false }) }
  const current = () => data.connected() && !data.query().isError
  const master = () => project().master
  const go = (event: MouseEvent, id: "project" | "members" | "projectsettings", itemID?: string) => {
    focus(event)
    props.go(id, { ...identity(project()), itemID })
  }
  const activity = (event: MouseEvent) => {
    if (!sessionID) return show("activity")
    if (desk.current() !== sessionID || membership()?.detail.id !== project().id) return
    focus(event)
    props.go("team", { sessionID })
  }
  const masterLabel = () => statusLabel(project().active, project().pausedReason)
  return <>
    <ProjectIntro text={`${project().name} · ${project().outcome ?? masterLabel()}`}/>
    <Show when={sessionID}>
      <PhoneRow title="Project home" detail={membership()?.detail.id === project().id ? `${membership()?.role === "master" ? "Master" : "Member"} of ${project().name}` : "This chat no longer belongs to this project."} icon="layers" onClick={event => go(event, "project")}/>
    </Show>
    <PhoneRow title="Master chat" icon="chat" tone="info" detail={master().title} value={liveLabel(master())} disabled={!current() || !desk.visible(master().sessionID)} onClick={event => { focus(event); props.openSession(master().sessionID) }}/>
    <PhoneRow title="Members" icon="file" value={String(project().members.length)} onClick={event => go(event, "members")}/>
    <PhoneRow title="Milestones" icon="file" value={snapshot() ? `${outcomes().filter(item => item.state === "verified").length} / ${outcomes().length}` : publication().isFetching ? "Checking" : "Unknown"} onClick={() => show("work")}/>
    <Show when={section() === "work" && snapshot()}>
      <PageList items={outcomes()} fallback={<PhoneNotice>No milestones recorded yet.</PhoneNotice>}>{item => <article class="pd-fact"><strong>{item.objective}</strong>
        <p>Acceptance: {item.acceptance}</p><small>{item.state} · Priority {item.priority} · Revision {item.revision}</small>
        <Show when={item.nextDueAt !== undefined}><p>Next due · {dateLabel(item.nextDueAt)}</p></Show>
        <Show when={item.sessionID}>{id => <PhoneRow title={title(id())} icon="chat" disabled={!current()} onClick={() => props.openSession(id())}/>}</Show>
      </article>}</PageList>
    </Show>
    <PhoneRow title="Evidence" icon="file" value={snapshot() ? String(evidence().length) : publication().isFetching ? "Checking" : "Unknown"} onClick={() => show("evidence")}/>
    <Show when={section() === "evidence" && snapshot()}>
      <PageList items={evidence()} fallback={<PhoneNotice>No recorded evidence yet.</PhoneNotice>}>{item => <article class="pd-fact"><strong>{item.objective}</strong><p>{item.evidence}</p>
        <p class="pd-detail">{item.workID} · Revision {item.revision} · {item.state}</p>
        <Show when={item.sessionID}>{id => <PhoneRow title="Open source" detail={title(id())} icon="external" disabled={!current()} onClick={() => props.openSession(id())}/>}</Show>
      </article>}</PageList>
    </Show>
    <PhoneRow title="Project settings" icon="file" value="Edit" onClick={event => go(event, "projectsettings")}/>
    <PhoneRow title="Activity" icon="history" value={sessionID ? "Runs" : section() === "activity" ? "Hide" : "View"} disabled={!!sessionID && (desk.current() !== sessionID || membership()?.detail.id !== project().id)} onClick={activity}/>
    <Show when={!sessionID && section() === "activity"}>
      <PageList items={recent()}>{entry => <PhoneRow title={entry.title} value={liveLabel(entry)} detail={dateLabel(entry.lastActivity)} icon="chat" disabled={!current()} onClick={() => props.openSession(entry.sessionID)}/>}</PageList>
    </Show>
    <PhoneRow title="Execution" icon="run" value="Swarm Board" onClick={event => go(event, "project", "execution")}/>
    <PhoneRow title="Refresh project" value={`Revision ${project().revision}`} detail={`${masterLabel()} · ${data.freshness().text}`} valueTone={data.freshness().stale ? "warning" : undefined} icon="refresh" disabled={!desk.online() || publication().isFetching || data.query().isFetching} onClick={refresh}/>
    <Show when={!sessionID} fallback={<>
      <Show when={people(project()).some(person => person.pending.length)}><PhoneSection title="Inbox"/>
        <For each={people(project()).filter(person => person.pending.length)}>{person => <For each={person.pending}>{request =>
          <PhoneRow title={request.summary} detail={person.title} icon="shield" tone="warning" value={request.kind} disabled={!current()} onClick={() => props.openSession(person.sessionID)}/>
        }</For>}</For>
      </Show>
      <Show when={publication().isError}><PhoneNotice error>{publication().error?.message} {snapshot() ? "Showing the last confirmed outcomes." : ""}</PhoneNotice></Show>
      <Show when={snapshot()?.truncated}><PhoneNotice>More work may exist beyond this list.</PhoneNotice></Show>
    </>}>
      <ProjectHomeView data={data} project={project()} deviceID={desk.device()} publication={snapshot()} error={publication().error} fetching={publication().isFetching} readAt={publication().dataUpdatedAt} enabled={desk.online()} onRefresh={refresh}/>
      <PhoneRow title="All projects" icon="arrow-left" onClick={() => desk.nav.previous("projects")}/>
    </Show>
  </>
}

function Execution(props: ProjectProps) {
  const project = () => props.current
  const requests = createMemo(() => people(project()).flatMap(person => person.pending.map(request => ({ person, request }))))
  const available = () => props.projects.connected() && !props.projects.query().isError
  return <section aria-label="Swarm Board">
    <PhoneSection title="Swarm Board"/>
    <p class="pd-detail">{project().name} · Master: {project().master.title}</p>
    <ProjectBoard data={props.projects} project={project()} onOpenSession={id => { if (available() && props.desk.visible(id)) props.openSession(id) }}/>
    <PhoneSection title="Pending requests"/>
    <PageList items={requests()} fallback={<PhoneNotice>No pending requests reported.</PhoneNotice>}>{item =>
      <PhoneRow title={item.request.summary} detail={item.person.title} icon="shield" tone="warning" value={item.request.kind} disabled={!available()} onClick={() => props.openSession(item.person.sessionID)}/>
    }</PageList>
    <PhoneRow title="Members" icon="team" value={sessionsLabel(project())} onClick={() => props.go("members", identity(project()))}/>
    <PhoneRow title="Project Home" icon="layers" onClick={() => props.go("project", identity(project()))}/>
  </section>
}

function AddMember(props: ProjectProps) {
  const desk = props.desk
  const data = props.projects
  const original = props.current
  const form = projectForm(props, original)
  const draft = form.draft
  const scopeKey = desk.scope()
  const stale = () => props.target.revision !== String(original.revision) || scopeKey !== desk.scope() || !desk.liveScope() || !sameProject(original, props.current) || (data.ready()?.groups.find(group => group.detail.id === original.id)?.detail.members.length ?? maxMembers) >= maxMembers
  const attach = async () => {
    const scope = desk.remote.scope()
    if (!scope || stale() || form.blocked()) return
    const owns = desk.ticket()
    form.retain()
    const title = sessionTitle(draft().title)
    if ("error" in title) { form.fail(title.error); return }
    if (!form.selectedID()) {
      const directory = projectDirectoryTarget(draft().path, draft().workspace)
      if ("error" in directory) { form.fail(directory.error); return }
      data.setPending(true)
      data.setNotice(undefined)
      const result = await desk.remote.queries.createProjectSession(scope, directory.target, form.requestID(), title.value).finally(() => data.setPending(false))
      if (!result.reached) {
        if (result.unconfirmed) form.edit({ uncertain: result.message })
        if (owns()) data.report(result, "")
        return
      }
      form.edit({ created: result.sessionID })
    }
    const id = form.selectedID()
    if (!form.mounted() || !owns() || !id || stale() || form.blocked()) return
    const reached = await data.run("coordination.attach", addMemberInput(original, id), "Session attached. Its history stays in this chat.")
    const membership = projectOf(data.groups(), id)
    if (reached || scopeKey === desk.scope() && membership?.role === "member" && membership.detail.id === original.id && membership.detail.created === original.created) {
      form.clear()
      if (owns()) props.back()
      return
    }
    if (data.notice()?.tone === "attention" || scopeKey !== desk.scope()) form.edit({ uncertain: "Attachment was not confirmed." })
  }
  return <>
    <PhoneNotice>{original.name} · {desk.props.machine}. {form.existing() ? "Attach a running root Session from any directory without restarting it." : "Create a Session on this machine and attach it as a member."}</PhoneNotice>
    <fieldset class="phone-form" disabled={data.pending() || !!draft().uncertain || stale()}>{form.controls()}</fieldset>
    {form.recovery()}
    <Show when={stale()}><PhoneNotice error>The roster or connection changed. Cancel and review it before adding a member.</PhoneNotice></Show>
    <PhoneButton tone="secondary" disabled={data.pending() && data.connected() && !data.query().isError} onClick={form.cancel}>Cancel</PhoneButton>
    <PhoneButton disabled={form.blocked() || stale()} onClick={() => void attach()}>{form.existing() || draft().created ? "Attach session" : "Create and attach"}</PhoneButton>
  </>
}

function ReviewMember(props: ProjectProps & { readonly offer: (entry: UndoDetach) => void }) {
  const desk = props.desk
  const data = props.projects
  const initial = props.current
  const entry = initial.members.find(row => row.sessionID === props.target.taskID)
  const scope = desk.scope()
  const master = props.target.itemID === "master"
  const deletion = props.target.itemID === "delete"
  const [stop, setStop] = createSignal(false)
  const [busy, setBusy] = createSignal(false)
  if (!entry || !master && !deletion && props.target.itemID !== "detach") return <>
    <PhoneNotice error>This session is no longer available as a member of {initial.name}.</PhoneNotice>
    <PhoneButton tone="secondary" autofocus onClick={props.back}>Cancel</PhoneButton>
  </>
  const valid = () => {
    const member = props.current.members.find(row => row.sessionID === entry.sessionID)
    if (master && data.ready()?.groups.find(group => group.detail.id === initial.id)?.detail.members.length !== initial.members.length) return false
    return scope === desk.scope() && desk.liveScope() && String(initial.revision) === props.target.revision && sameProject(initial, props.current)
      && desk.visible(entry.sessionID) && member?.directory === entry.directory && member.title === entry.title && member.workspaceID === entry.workspaceID && member.state === entry.state
  }
  const confirm = async () => {
    if (data.pending() || busy() || !valid()) return
    const id = entry.sessionID
    const owns = desk.ticket()
    const machine = desk.remote.scope()
    if (!machine) return
    setBusy(true)
    if (deletion) {
      data.setPending(true)
      data.setNotice(undefined)
      const source = desk.nav.page()
      const removal = desk.remote.queries.deleteProjectSession(machine, id)
      if (desk.nav.page() === source) desk.nav.reset("sessions")
      const result = await removal.finally(() => { setBusy(false); data.setPending(false) })
      if (!result.reached && scope === desk.scope() && !desk.state().mutations.some(item => item.kind === "remove" && item.sessionID === id)) props.notify(result.message, true)
      return
    }
    const request = master ? data.run("coordination.update", changeMasterInput(initial, id), "Master changed. The previous Master remains a member.")
      : data.run("coordination.detach", { ...removeMemberInput(initial, id), ...(stop() ? { stop: true } : {}) }, "Member detached. The chat and its history are unchanged.")
    const reached = await request.finally(() => setBusy(false))
    if (scope !== desk.scope()) return
    const updated = data.groups().find(group => group.detail.id === initial.id)?.detail
    const unconfirmed = data.notice()?.tone === "attention"
    if (!master && updated && updated.created === initial.created && updated.master.sessionID === initial.master.sessionID && updated.revision > initial.revision && shouldOfferDetachUndo({ reached, unconfirmed, groups: data.groups(), projectID: initial.id, sessionID: id })) {
      props.offer({ id, title: entry.title, revision: updated.revision })
    }
    if (!owns()) return
    if (!reached && !master && !stop() && data.notice()?.stopAndRemove && valid()) { setStop(true); return }
    if (reached || unconfirmed || !valid()) props.back()
  }
  const action = () => deletion ? "Delete Session" : master ? "Change Master" : stop() ? "Stop and detach" : "Detach member"
  const title = () => deletion ? `Delete ${entry.title} permanently?` : master ? `Make ${entry.title} Master?` : `${stop() ? "Stop and detach" : "Detach"} ${entry.title}?`
  return <Show when={action()} keyed>{verb => <Confirm title={title()} submit={verb} busy={busy()} disabled={!valid() || data.pending()} onCancel={props.back} onConfirm={() => void confirm()}>
    <p>{initial.name} · {desk.props.machine} · {entry.directory} · {entry.sessionID}</p>
    <p>{!valid() ? "The roster or connection changed. Cancel and review the member again." : deletion ? "This stops running work and permanently deletes the Session, its descendants and their histories. Independent forks and project files stay. This cannot be undone." : master ? `${initial.master.title} becomes a member.` : stop() ? "This stops the member’s work and detaches it. Its chat stays available." : "Only project membership changes. The chat keeps its history."}</p>
  </Confirm>}</Show>
}

function Disclosure(props: { readonly label: string; readonly open: boolean; readonly toggle: () => void; readonly title: string; readonly children: JSX.Element }) {
  const id = createUniqueId()
  return <>
    <button type="button" class="phone-project-fold" aria-label={props.label} aria-controls={id} aria-expanded={props.open} onClick={props.toggle}>
      <span>{props.title}</span><PhoneIcon name={props.open ? "chevron-up" : "chevron-down"} size={17}/>
    </button>
    <Collapsible id={id} open={props.open}>{props.children}</Collapsible>
  </>
}

function MemberDetails(props: ProjectProps & { readonly member: ParticipantView }) {
  const row = () => props.member
  return <>
    <p class="pd-detail">{row().directory}</p>
    <p class="pd-detail">{liveLabel(row())} · {dateLabel(row().lastActivity)}</p>
    <Show when={row().drivenBy}>{owner => <Show when={props.desk.visible(owner().sessionID)}><p class="pd-detail">driven by {owner().title} · master subagent</p></Show>}</Show>
    <For each={row().pending}>{request => <PhoneRow title={request.summary} value={request.kind} icon="shield" tone="warning" disabled={props.projects.pending()} onClick={() => props.openSession(row().sessionID)}/>}</For>
    <Show when={props.current.master.sessionID !== row().sessionID}>
      <div class="phone-member__actions">
        <button type="button" disabled={props.projects.pending()} aria-label={`Make ${row().title} Master`} aria-haspopup="dialog" onClick={event => { focus(event); props.showSheet("projectReview", { ...identity(props.current), taskID: row().sessionID, itemID: "master" }) }}>Make Master</button>
        <button type="button" disabled={props.projects.pending()} aria-label={`Manage ${row().title}`} aria-haspopup="dialog" onClick={event => { focus(event); props.showSheet("manage", { sessionID: row().sessionID }) }}>Manage</button>
        <button type="button" disabled={props.projects.pending()} aria-label={`Delete session ${row().title}`} aria-haspopup="dialog" onClick={event => { focus(event); props.showSheet("projectReview", { ...identity(props.current), sessionID: row().sessionID, taskID: row().sessionID, itemID: "delete" }) }}>Delete…</button>
      </div>
    </Show>
  </>
}

function Member(props: ProjectProps & { readonly member: ParticipantView }) {
  const row = () => props.member
  const id = row().sessionID
  const master = () => id === props.current.master.sessionID
  const [details, select] = props.desk.nav.value(`member:${id}`)
  const expanded = () => details() === "open"
  const region = createUniqueId()
  const title = () => row().title
  const inspect = (event: MouseEvent) => {
    focus(event)
    props.go("members", { ...identity(props.current), taskID: id })
  }
  return <li class="phone-member" data-task-id={id} data-master={String(master())} data-state={row().state}>
    <div class="phone-member__head">
      <button type="button" class="phone-member__inspect" data-action="inspect-member" aria-label={`Inspect ${title()}`} aria-description={`${master() ? "Master" : "Member"} · ${liveLabel(row())}`} aria-current={props.desk.current() === id ? "true" : undefined} onClick={inspect}>
        <span class="phone-row__icon" data-tone={master() ? "muted" : "note"}><PhoneIcon name="file"/></span>
        <span class="phone-row__text"><strong>{title()}</strong><small><span data-role={master() ? "master" : "member"}>{master() ? "Master" : "Member"}</span> · {liveLabel(row())}</small></span>
      </button>
      <button type="button" aria-label={`Open session ${title()}`} disabled={props.projects.pending()} onClick={event => { focus(event); props.openSession(id) }}><PhoneIcon name="arrow-up-right"/></button>
      <Show when={!master()}><button type="button" aria-label={`Detach ${title()}`} aria-haspopup="dialog" disabled={props.projects.pending()} onClick={event => { focus(event); props.showSheet("projectReview", { ...identity(props.current), taskID: id, itemID: "detach" }) }}><PhoneIcon name="minus"/></button></Show>
      <button type="button" aria-label={`Details for ${title()}`} aria-controls={region} aria-expanded={expanded()} onClick={() => select(expanded() ? "" : "open")}><PhoneIcon name={expanded() ? "chevron-up" : "more"}/></button>
    </div>
    <Collapsible id={region} open={expanded()}><MemberDetails {...props}/></Collapsible>
  </li>
}

function Members(props: ProjectProps) {
  const data = props.projects
  const desk = props.desk
  const project = () => props.current
  const page = desk.nav.page()
  const undoSlot = memberUndo.get(page) ?? createSignal<UndoDetach | undefined>(undefined)
  memberUndo.set(page, undoSlot)
  const [undo, offer] = undoSlot
  if (props.sheet === "projectReview") return <ReviewMember {...props} offer={offer}/>
  if (props.sheet === "projectNew" || props.sheet === "projectAdd") return <AddMember {...props}/>
  const inspected = createMemo(() => people(project()).find(row => row.sessionID === props.target.taskID))
  if (props.target.taskID) return <section data-member-details={props.target.taskID}>
    <PhoneRow title="Back to members" icon="arrow-left" onClick={props.back}/>
    <Show when={inspected()} fallback={<PhoneNotice>This session is no longer a member of {project().name}.</PhoneNotice>}>{member => <>
      <PhoneSection title={member().title}/>
      <MemberDetails {...props} member={member()}/>
      <PhoneRow title="Open session" icon="chat" disabled={!desk.visible(member().sessionID) || data.pending()} onClick={() => props.openSession(member().sessionID)}/>
    </>}</Show>
  </section>
  const [query, search] = desk.nav.value("peopleFilter")
  const [closed, collapse] = desk.nav.value("rosterClosed")
  const counts = createMemo(() => liveCounts(project()))
  const participants = createMemo(() => new Map(people(project()).map(person => [person.sessionID, person])))
  const members = createMemo(() => [...participants()].filter(([, row]) => `${row.title} ${row.directory}`.toLowerCase().includes(query().trim().toLowerCase())).map(([id]) => id))
  const limit = () => (data.ready()?.groups.find(group => group.detail.id === project().id)?.detail.members.length ?? project().members.length) >= maxMembers
  const restore = async (entry: UndoDetach) => {
    if (entry !== undo() || limit() || data.pending() || !desk.liveScope() || entry.revision !== project().revision || projectOf(data.ready()?.groups, entry.id) || !desk.visible(entry.id)) return
    const reached = await data.run("coordination.attach", addMemberInput(project(), entry.id), "Member restored.")
    if (entry === undo() && (reached || data.notice()?.tone === "attention")) offer(undefined)
  }
  const available = createMemo(() => {
    const item = undo()
    return item && desk.visible(item.id) && !projectOf(data.ready()?.groups, item.id) && project().revision === item.revision ? item : undefined
  })
  const forms = projectDrafts(desk.remote).forms
  const allowAdd = (kind: "projectAdd" | "projectNew") => !limit() || forms.has(projectDraftKey(kind, project()))
  const showOverview = () => data.overviewOpen(project().id)
  return <>
    <ProjectIntro text={`Execution profiles and assignments · ${project().name}`}/>
    <Show when={available()}>{entry => <PhoneRow title="Undo detach" icon="undo" detail={entry().title} disabled={limit() || data.pending() || !desk.liveScope()} onClick={() => void restore(entry())}/>}</Show>
    <Disclosure label="Project sessions" title={`Sessions ${participants().size}   ${counts().waiting} waiting`} open={!closed()} toggle={() => collapse(closed() ? "" : "yes")}>
      <Show when={participants().size > 6 || query()}><Search label="Find a member" value={query()} onChange={search}/></Show>
      <ul aria-label={`Sessions in ${project().name}`}>
        <For each={members()} fallback={<li><PhoneNotice>No member matches the search.</PhoneNotice></li>}>{id => <Member {...props} member={participants().get(id)!}/>}</For>
      </ul>
      <PhoneRow title="Add member" value={limit() ? "Full" : "+"} icon="file" tone="note" popup disabled={!allowAdd("projectAdd") || data.pending()} onClick={event => { focus(event); props.showSheet("projectAdd", identity(project())) }}/>
      <PhoneRow title="New session…" value={limit() ? "Full" : undefined} icon="plus" popup disabled={!allowAdd("projectNew") || data.pending()} onClick={event => { focus(event); props.showSheet("projectNew", identity(project())) }}/>
    </Disclosure>
    <Disclosure label="Project overview details" title="Overview details" open={showOverview()} toggle={() => data.toggleOverview(project().id)}>
      <div class="phone-project-report">
        <p>{statusLabel(project().active, project().pausedReason)} · {data.freshness().text}</p>
        <p>{summaryLine(counts())} · {counts().idle} idle</p>
        <Meter project={project()}/>
        <Sparkline project={project()} now={data.now()}/>
      </div>
    </Disclosure>
    <PhoneRow title="Project coordination" label="Expand project coordination" icon="run" onClick={event => { focus(event); props.go("project", { ...identity(project()), itemID: "execution" }) }}/>
    <PhoneRow title="Project settings" icon="settings" onClick={event => { focus(event); props.go("projectsettings", identity(project())) }}/>
    <PhoneRow title="Project Home" icon="layers" onClick={() => props.go("project", identity(project()))}/>
  </>
}

function Alerts(props: ProjectProps & { readonly blocked: boolean }) {
  const desk = props.desk
  const projectID = props.current.id
  const [value, setValue] = createSignal<ProjectRecipientsValue>()
  const [browsers, setBrowsers] = createSignal<readonly NotifyBrowser[]>()
  const [feedback, report] = createSignal<string>()
  const requestKey = JSON.stringify(["project-recipients", desk.account(), desk.device(), projectID, props.current.created])
  const hold = useActionHold(desk.store, () => requestKey)
  const [saved, setSaved] = createSignal(false)
  const [read, reload] = createSignal(0)
  let submitting = false
  const blocked = () => props.blocked || !!hold.message() || !value() || !desk.online()
  const categories = [["question", "Questions"], ["permission", "Permissions"], ["completion", "Completions"], ["failure", "Failures"]] as const
  const toggled = (values: readonly string[], key: string, present: boolean) => present ? [...new Set([...values, key])] : values.filter(item => item !== key)
  let active = true
  onCleanup(() => { active = false })
  createEffect(on([read, desk.scope, desk.online], () => {
    setValue(undefined)
    setBrowsers(undefined)
    setSaved(false)
    report(undefined)
    const scope = desk.remote.scope()
    if (!scope || !desk.online()) return
    const request = new AbortController()
    const signal = request.signal
    onCleanup(() => request.abort())
    void desk.store.link.request(scope, "coordination.recipients.get", { input: { groupID: projectID }, signal, timeoutMs: 10_000 }).then(result => {
      if (signal.aborted) return
      if (result.status !== "ok") { report(describeOutcome(result, "Notification recipients")); return }
      const recipients = readRecipients(result.value)
      if (!recipients) { report("The machine returned unreadable recipients. Check this project again."); return }
      setValue(recipients)
    })
    void fetch("/api/push/subscriptions", { credentials: "same-origin", signal }).then(response => response.ok ? response.json() : undefined).then(result => {
      if (!signal.aborted) setBrowsers(result ? readBrowsers(result) : undefined)
    }, () => undefined)
  }))
  const save = async (change: Partial<ProjectRecipientsValue>) => {
    const scope = desk.remote.scope()
    const previous = value()
    if (!scope || !previous || blocked()) return
    const owns = desk.ticket()
    setSaved(false)
    report(undefined)
    const finish = hold.begin()
    if (!finish) return
    submitting = true
    const requested = { ...previous, ...change }
    const outcome = await desk.store.link.request(scope, "coordination.recipients.set", { input: { groupID: projectID, ...requested }, timeoutMs: 10_000 }).finally(() => { finish(); submitting = false })
    if (!active || !owns() || previous !== value()) return
    if (outcome.status === "ok") {
      const confirmed = readRecipients(outcome.value)
      const same = (left: readonly string[], right: readonly string[]) => left.length === right.length && left.every(item => right.includes(item))
      if (confirmed && confirmed.machine === requested.machine && confirmed.master === requested.master && confirmed.scope === requested.scope
        && same(confirmed.categories, requested.categories) && same(confirmed.excludedSubscriptionIDs, requested.excludedSubscriptionIDs)) {
        setValue(confirmed)
        setSaved(true)
        return
      }
    }
    if (outcome.status !== "failed") setValue(undefined)
    report(outcome.status === "ok" ? "The saved recipients could not be verified. Check this project again." : describeOutcome(outcome, "Save recipients"))
  }
  createEffect(on(hold.pending, pending => { if (!pending && !submitting) reload(previous => previous + 1) }, { defer: true }))
  return <>
    <Show when={hold.message()}>{message => <PhoneNotice>{message()}</PhoneNotice>}</Show>
    <Show when={feedback()}>{message => <PhoneNotice error>{message()}</PhoneNotice>}</Show>
    <Show when={value()} fallback={<Show when={!feedback()}><PhoneNotice>{desk.online() ? "Checking notification recipients…" : "Reconnect to check this project’s notifications."}</PhoneNotice></Show>}>
      {current => <>
        <Pick title="Delivery scope" disabled={blocked()} value={current().scope} options={[{ id: "all", label: "All sessions" }, { id: "master", label: "Master only" }]} onChange={scope => void save({ scope })}/>
        <For each={browsers()}>{browser => <SwitchRow title={`${browser.name}${browser.current ? " (this browser)" : ""} · ${dateLabel(browser.lastUsedAt)}`} value={!current().excludedSubscriptionIDs.includes(browser.id)} disabled={blocked()} onChange={on => void save({ excludedSubscriptionIDs: toggled(current().excludedSubscriptionIDs, browser.id, !on) })}/>}</For>
        <Show when={!browsers()}><PhoneNotice>Browser subscriptions haven’t been received.</PhoneNotice></Show>
        <SwitchRow title="Terminal on this machine" disabled={blocked()} value={current().machine} onChange={machine => void save({ machine })}/>
        <SwitchRow title="Master" disabled={blocked()} value={current().master} onChange={master => void save({ master })}/>
        <PhoneSection title="Project alert types"/>
        <For each={categories}>{item => <SwitchRow title={item[1]} value={current().categories.includes(item[0])} disabled={blocked()} onChange={on => void save({ categories: toggled(current().categories, item[0], on) })}/>}</For>
        <PhoneNotice>Each choice saves immediately. Decisions still appear in the terminal and reach your browsers if no other alert would.</PhoneNotice>
      </>}
    </Show>
    <Show when={saved()}><PhoneNotice>Recipients saved.</PhoneNotice></Show>
    <PhoneRow title="Refresh recipients" icon="refresh" disabled={hold.pending() || !desk.online()} onClick={() => reload(previous => previous + 1)}/>
  </>
}

function BrowserNotifications(props: ProjectProps & { readonly blocked: boolean }) {
  const preference = projectNotificationSettings({ data: props.projects, get project() { return props.current } })
  const filter = preference.filter
  const [saving, setSaving] = createSignal(false)
  const blocked = () => props.blocked || saving()
  const save = async (next: ReturnType<typeof filter>) => {
    if (blocked()) return
    setSaving(true)
    await preference.apply(next).finally(() => setSaving(false))
  }
  return <>
    <PhoneSection title="This browser"/>
    <Pick title="Notify" value={filter().scope} options={[{ id: "all", label: "All sessions" }, { id: "coordinators", label: "All masters" }, { id: "selected", label: "Selected masters" }]} disabled={blocked()} onChange={scope => void save(setScope(filter(), scope))}/>
    <p class="pd-detail">{filterLabel(filter(), preference.masters())}</p>
    <Show when={filter().scope === "selected"}>
      <SwitchRow title={props.current.master.title} value={filter().sessionIDs?.includes(props.current.master.sessionID) === true} disabled={blocked()} onChange={() => void save(toggleMaster(filter(), props.current.master.sessionID))}/>
    </Show>
    <For each={externalKinds}>{kind => <SwitchRow title={categoryLabels[kind]} value={filter().categories?.includes(kind) ?? true} disabled={blocked()} onChange={() => void save(toggleCategory(filter(), kind))}/>}</For>
    <PhoneNotice>{preference.scopeNote()}</PhoneNotice>
    <Show when={preference.status()}>{message => <PhoneNotice>{message()}</PhoneNotice>}</Show>
  </>
}

function SettingsForm(props: ProjectProps) {
  const data = props.projects
  const desk = props.desk
  const current = () => props.current
  const central = () => data.ready()?.central
  const drafts = projectDrafts(desk.remote).settings
  const key = projectDraftKey("settings", current())
  const initialDraft = (project = current()): SettingsDraft => {
    const base = { id: project.id, created: project.created, revision: project.revision, name: project.name, master: { sessionID: project.master.sessionID }, settings: project.settings }
    const initial = base.settings.delegatedDecisions
    return {
      base, name: base.name, limit: base.settings.concurrency?.toString() ?? "", narrow: !!initial,
      categories: initial?.categories ?? central()?.categories ?? [], actions: initial?.actions?.join("\n") ?? "", resources: initial?.resources?.join("\n") ?? "",
      expiry: initial?.expiresAt === undefined ? "none" : "keep",
    }
  }
  const fields = drafts.get(key) ?? createSignal(initialDraft())
  const [draft, update] = fields
  const [alerts, setAlerts] = createSignal(false)
  const [access, setAccess] = desk.nav.value("reviewSettings")
  const [error, fail] = createSignal<string>()
  const [saving, setSaving] = createSignal(false)
  const reset = () => {
    drafts.delete(key)
    update(initialDraft())
    fail(undefined)
  }
  const initial = () => draft().base.settings.delegatedDecisions
  const active = createMemo(() => effectiveDelegation(central(), current().settings.delegatedDecisions))
  const policy = (now: number) => {
    if (!draft().narrow) return { value: undefined }
    const patterns = (noun: "action" | "resource", text: string, previous: readonly string[] | undefined) => {
      if (text === previous?.join("\n")) return { value: previous }
      const parsed = parseList(text, { limit: 32, length: 512, noun })
      return "error" in parsed || parsed.value.length ? parsed : { value: undefined }
    }
    const a = patterns("action", draft().actions, initial()?.actions)
    const r = patterns("resource", draft().resources, initial()?.resources)
    if ("error" in a) return a
    if ("error" in r) return r
    const choice = draft().expiry
    const expiresAt = choice === "keep" ? initial()?.expiresAt : expiryAt(choice, now)
    return { value: { categories: draft().categories, ...(a.value ? { actions: a.value } : {}), ...(r.value ? { resources: r.value } : {}), ...(expiresAt !== undefined ? { expiresAt } : {}) } }
  }
  const validate = (): { error: string; changed?: never } | { title: string; settings: SettingsView; changed: boolean; error?: never } => {
    const base = draft().base
    const title = parseProjectName(draft().name)
    const cap = draft().limit.trim() ? parseConcurrency(draft().limit) : { value: null }
    if ("error" in title || !title.value) return { error: title.error ?? "Enter a project name." }
    if ("error" in cap) return { error: cap.error ?? "Enter a positive number." }
    const now = Date.now()
    const rules = policy(now)
    if ("error" in rules) return rules
    const changed = JSON.stringify(rules.value) !== JSON.stringify(initial())
    if (changed && !central()?.enabled) return { error: centralPolicyNote(central()) }
    if (changed && rules.value) {
      const issue = delegationDraftIssue(central(), rules.value, now)
      if (issue) return { error: issue }
    }
    const settings = { concurrency: cap.value, ...(rules.value ? { delegatedDecisions: rules.value } : {}) }
    return { title: title.value, settings, changed: changed || settings.concurrency !== base.settings.concurrency || title.value !== base.name }
  }
  const form = createMemo(validate)
  const edit = (change: Partial<SettingsDraft>) => {
    const next = { ...draft(), ...change }
    update(next)
    fail(undefined)
    if (next.unknown || form().changed || form().error) { drafts.set(key, fields); return }
    drafts.delete(key)
  }
  const stale = () => !desk.liveScope() || !sameProject(draft().base, current())
  const blocked = () => saving() || data.pending() || stale() || !!draft().unknown
  createEffect(on(() => current().revision, () => {
    if (!saving() && !form().changed && !form().error && !draft().unknown) reset()
  }, { defer: true }))
  const save = async () => {
    const value = validate()
    if (blocked()) return
    if (value.error) { fail(value.error); return }
    if (!value.changed || !value.title || !value.settings) return
    const base = current()
    const owns = desk.ticket()
    fail(undefined)
    setSaving(true)
    const updated = await data.run("coordination.update", { ...renameInput(base, value.title), ...settingsInput(base, value.settings) }, "Project settings saved.").finally(() => setSaving(false))
    const confirmed = data.groups().find(group => group.detail.id === base.id && group.detail.created === base.created)?.detail
    if (updated && confirmed && confirmed.revision > base.revision && confirmed.name === value.title && JSON.stringify(confirmed.settings) === JSON.stringify(value.settings)) {
      if (drafts.get(key) === fields) {
        drafts.delete(key)
        update(initialDraft(confirmed))
      }
      if (owns()) fail(undefined)
      return
    }
    if (drafts.get(key) !== fields) return
    if (updated || data.notice()?.tone === "attention" || !owns() && !data.notice()) {
      edit({ unknown: true })
      if (updated) {
        data.setNotice({ tone: "attention", text: "The device accepted the changes, but the latest settings differ. Refresh the project to check its revision." })
      }
    }
  }
  const toggle = (kind: DelegatedCategory, include: boolean) => {
    if (!central()?.enabled || include && !central()?.categories.includes(kind)) return
    edit({ categories: delegatedCategories.filter(key => key === kind ? include : draft().categories.includes(key)) })
  }
  return <>
    <ProjectIntro text={`Changes apply to ${current().name} only.`}/>
    <fieldset class="phone-form" disabled={blocked()}>
      <label class="phone-project-field"><PhoneInk text="Name"/><input aria-label="Project name" maxlength={120} value={draft().name} onInput={event => edit({ name: event.currentTarget.value })}/></label>
      <PhoneRow title="Member access" description={`${sessionsLabel(current())}. Open a chat to review its permissions.`} value={sessionsLabel(current())} onClick={event => { focus(event); props.go("members", identity(current())) }}/>
      <label class="phone-project-field"><PhoneInk text="Parallel work"/><input inputmode="numeric" aria-label="Parallel work" placeholder="No limit" value={draft().limit} onInput={event => edit({ limit: event.currentTarget.value })}/></label>
      <PhoneRow title="Review" icon="file" value={active().state} pressed={!!access()} onClick={() => setAccess(access() ? "" : "open")}/>
      <Show when={access()}>
        <PhoneNotice>{centralPolicyNote(central())}</PhoneNotice>
        <p class="pd-detail">Effective categories: {active().categories.join(" · ") || "None"}</p>
        <SwitchRow title="Narrow delegated decisions" disabled={!central()?.enabled} value={draft().narrow} onChange={narrow => edit({ narrow })}/>
        <Show when={draft().narrow}>
          <For each={delegatedCategories}>{kind => <SwitchRow title={categoryLabels[kind]} value={draft().categories.includes(kind)} disabled={!central()?.enabled || !central()?.categories.includes(kind) && !draft().categories.includes(kind)} onChange={value => toggle(kind, value)}/>}</For>
          <label class="phone__field">Actions<textarea rows={2} value={draft().actions} disabled={!central()?.enabled} placeholder="One pattern per line" onInput={event => edit({ actions: event.currentTarget.value })}/></label>
          <label class="phone__field">Resources<textarea rows={2} value={draft().resources} disabled={!central()?.enabled} placeholder="One pattern per line" onInput={event => edit({ resources: event.currentTarget.value })}/></label>
          <Pick title="Expires" value={draft().expiry} disabled={!central()?.enabled} onChange={expiry => edit({ expiry })} options={[...(initial()?.expiresAt === undefined ? [] : [{ id: "keep" as const, label: dateLabel(initial()?.expiresAt) }]), ...expiryChoices]}/>
        </Show>
      </Show>
    </fieldset>
    <Show when={form().error || error()}>{issue => <PhoneNotice error>{issue()}</PhoneNotice>}</Show>
    <Show when={stale() || draft().unknown}><PhoneNotice error>Review the latest settings before making more changes.</PhoneNotice>
      <PhoneRow title="Refresh project" icon="refresh" disabled={!data.connected() || data.query().isFetching} onClick={data.refresh}/>
      <Show when={!desk.liveScope()}><PhoneRow title="Reopen project" icon="layers" onClick={() => props.go("project", identity(current()))}/></Show>
    </Show>
    <Show when={stale() || draft().unknown || form().changed || form().error}>
      <PhoneRow title="Discard changes" detail="Use the latest settings from this machine" icon="undo" disabled={data.pending() || data.query().isFetching} onClick={() => { reset(); data.setNotice(undefined) }}/>
    </Show>
    <PhoneRow title="Remove project" icon="file" tone="danger" value="Review" valueTone="warning" disabled={blocked()} onClick={event => { focus(event); props.go("remove", identity(current())) }}/>
    <PhoneButton disabled={blocked() || !form().changed} busy={saving()} onClick={() => void save()}>Save changes</PhoneButton>
    <PhoneRow title="Notifications" icon="bell" value={alerts() ? "Hide" : "Recipients"} onClick={() => setAlerts(open => !open)}/>
    <Show when={alerts()}>
      <Alerts {...props} blocked={blocked()}/>
      <BrowserNotifications {...props} blocked={blocked()}/>
    </Show>
  </>
}

function RemoveProject(props: ProjectProps) {
  const desk = props.desk
  const data = props.projects
  const original = props.current
  const [saving, setSaving] = createSignal(false)
  const [unconfirmed, setUnconfirmed] = desk.nav.value("unknownRemoval")
  const scope = desk.scope()
  const stale = () => !desk.liveScope() || scope !== desk.scope() || props.target.revision !== String(original.revision) || !sameProject(original, props.current) || original.name !== props.current.name
  const locked = () => stale() || !!unconfirmed() || data.pending() || saving()
  const remove = async () => {
    if (locked()) return
    const owns = desk.ticket()
    setSaving(true)
    const reached = await data.run("coordination.delete", { groupID: original.id }, "Project removed. Its sessions are still available.").finally(() => setSaving(false))
    if (!owns()) return
    if (reached) {
      const cache = projectDrafts(desk.remote)
      cache.settings.delete(projectDraftKey("settings", original))
      for (const sheet of ["projectAdd", "projectNew"]) cache.forms.delete(projectDraftKey(sheet, original))
      desk.nav.previous("projects")
      return
    }
    if (data.notice()?.tone === "attention") setUnconfirmed("check")
  }
  return <Confirm title={`Remove ${original.name}?`} submit="Remove project" busy={saving()} disabled={locked()} onCancel={props.back} onConfirm={() => void remove()}>
    <p>{desk.props.machine} · Master: {original.master.title} · {sessionsLabel(original)}</p>
    <p>Remove the project association. Keep the checkout, its files and the session histories. Running sessions continue.</p>
    <Show when={stale() || unconfirmed()}><PhoneNotice error>Check Projects and select the current revision before removing it.</PhoneNotice></Show>
  </Confirm>
}

export function Projects(props: PanelProps) {
  const data = props.projects
  const selected = createMemo(() => data.groups().find(row => row.detail.id === props.target.projectID)?.detail)
  const stale = () => data.query().isError || !data.connected()
  return <div aria-busy={data.connected() && (data.query().isFetching || !data.ready() && !stale())}>
    <Show when={stale()}>
      <PhoneNotice error>{data.query().error?.message ?? "Reconnect to the selected machine to refresh projects."} {data.ready() ? "Showing the last confirmed revision." : ""}</PhoneNotice>
      <PhoneRow title={data.connected() ? "Retry projects" : "Choose a machine"} icon="refresh" disabled={data.query().isFetching} onClick={() => data.connected() ? data.refresh() : props.go("machines")}/>
    </Show>
    <Show when={props.target.taskID && !props.sheet ? undefined : data.notice()}>{notice => <PhoneNotice error={notice().tone !== "success"}>{notice().text}</PhoneNotice>}</Show>
    <Show when={data.ready()} fallback={<Show when={!stale()}><PhoneNotice>Loading projects…</PhoneNotice></Show>}>
      <Switch fallback={<Show when={!props.sheet} fallback={<><PhoneNotice error>This project is no longer available.</PhoneNotice><PhoneButton tone="secondary" autofocus onClick={props.back}>Cancel</PhoneButton></>}><ProjectList {...props}/></Show>}>
        <Match when={props.id === "newproject"}><NewProject {...props}/></Match>
        <Match when={selected()}>{project => <section data-project-id={project().id} data-revision={project().revision} aria-label={project().name}>
          <Switch>
            <Match when={props.id === "project" && props.target.itemID === "execution"}><Execution {...props} current={project()}/></Match>
            <Match when={props.id === "project"}><Overview {...props} current={project()}/></Match>
            <Match when={props.id === "members"}><Members {...props} current={project()}/></Match>
            <Match when={props.id === "projectsettings"}><SettingsForm {...props} current={project()}/></Match>
            <Match when={props.id === "remove"}><RemoveProject {...props} current={project()}/></Match>
          </Switch>
        </section>}</Match>
      </Switch>
    </Show>
  </div>
}
