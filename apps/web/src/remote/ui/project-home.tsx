import { For, Show, createMemo, createUniqueId, onCleanup, type JSX } from "solid-js"
import { isServer } from "solid-js/web"
import { Icon } from "../../ui/icon"
import type { ParticipantView, ProjectDetail } from "../coordination"
import type { CoordinationContinuity, CoordinationOutcome, CoordinationWorker } from "../presentation/contracts"
import { matchesProjectContinuity, projectDecisionIdentity, ProjectReadError } from "../project-continuity"
import { createRemoteQuery } from "../query"
import type { ProjectsData } from "./projects"
import { scrollParent } from "./virtual-rows"
import "./access-pages.css"
import { FocusScenery } from "./workspace-overview"

function HomeSection(props: { readonly title: string; readonly kind: string; readonly children: JSX.Element }) {
  const id = createUniqueId()
  return <section class="project-home__section" data-section={props.kind} aria-labelledby={id}><h3 id={id}>{props.title}</h3>{props.children}</section>
}

function HomeRows<T>(props: { readonly rows: readonly T[]; readonly identity: (row: T) => string; readonly empty: string; readonly children: (row: () => T) => JSX.Element }) {
  const records = createMemo(() => new Map(props.rows.map((row) => [props.identity(row), row])))
  return <Show when={records().size > 0} fallback={<p class="field__hint">{props.empty}</p>}>
    <ul class="project-home__rows"><For each={[...records().keys()]}>{(id) => <li>{props.children(() => records().get(id)!)}</li>}</For></ul>
  </Show>
}

export function ProjectConversationAction(props: { readonly data: ProjectsData; readonly project: ProjectDetail; readonly label?: string; readonly primary?: boolean }) {
  const available = () => props.data.connected() && !props.data.query().isError
  return <button type="button" class={`button button--${props.primary ? "primary" : "secondary"} project-open`} aria-label={`Open Master conversation for ${props.project.name}`} aria-disabled={!available()} onClick={() => { if (available()) props.data.open(props.project.master.sessionID) }}>
    {props.label ?? "Open Master conversation"}<Show when={props.label === undefined}><Icon name="arrow-right" size={14} /></Show>
  </button>
}

function OutcomeRecord(props: { readonly entry: CoordinationOutcome; readonly titleFor: (sessionID: string) => string }) {
  const entry = () => props.entry
  return <>
    <strong>{entry().objective}</strong>
    <p class="project-home__meta" data-state={entry().state}>{entry().state} · {entry().kind} · Priority {entry().priority}</p>
    <p>Acceptance: {entry().acceptance}</p>
    <Show when={entry().evidence !== undefined}><p class="project-home__evidence">Recorded evidence: {entry().evidence}</p></Show>
    <details class="project-home__trace"><summary><Icon name="chevron-right" size={14} />Work provenance</summary><dl class="project-home__facts">
      <div><dt>Work</dt><dd>{entry().workID} · revision {entry().revision} · occurrence {entry().occurrence}</dd></div>
      <Show when={entry().sessionID}>{(id) => <div><dt>Session</dt><dd>{props.titleFor(id())}</dd></div>}</Show>
      <Show when={entry().ownerSessionID}>{(id) => <div><dt>Owner</dt><dd>{props.titleFor(id())}</dd></div>}</Show>
      <Show when={entry().taskID}>{(id) => <div><dt>Task</dt><dd>{id()}</dd></div>}</Show>
      <Show when={entry().nextDueAt !== undefined}><div><dt>Next due</dt><dd>{localTime(entry().nextDueAt!)}</dd></div></Show>
      <Show when={entry().dependsOnTaskIDs.length > 0}><div><dt>Depends on tasks</dt><dd>{entry().dependsOnTaskIDs.join(", ")}</dd></div></Show>
    </dl></details>
  </>
}

function WorkerRecord(props: { readonly worker: CoordinationWorker; readonly titleFor: (sessionID: string) => string; readonly onOpen: () => void }) {
  return <>
    <button type="button" class="project-home__worker" aria-label={`Open responsibility of ${props.titleFor(props.worker.sessionID)}`} onClick={props.onOpen}><Icon name="chevron-right" size={16} /><strong>{props.titleFor(props.worker.sessionID)}</strong></button>
    <p class="project-home__meta">{props.worker.state}<Show when={props.worker.pending}> · Pending</Show><Show when={props.worker.uncertain}> · Uncertain</Show><Show when={props.worker.stopped}> · Stopped</Show></p>
    <Show when={props.worker.note}>{(note) => <p>{note()}</p>}</Show>
    <details class="project-home__trace"><summary><Icon name="chevron-right" size={14} />Work provenance</summary>
    <dl class="project-home__facts">
      <div><dt>Session</dt><dd>{props.worker.sessionID}</dd></div>
      <Show when={props.worker.ownerSessionID}>{(id) => <div><dt>Owner</dt><dd>{props.titleFor(id())}</dd></div>}</Show>
      <Show when={props.worker.taskID}>{(id) => <div><dt>Task</dt><dd>{id()}</dd></div>}</Show>
    </dl>
    </details>
  </>
}

const localTime = (value: number) => new Date(value).toLocaleString()

function pendingRequests(project: ProjectDetail) {
  return [project.master, ...project.members].flatMap((participant: ParticipantView) => participant.pending.map((request) => ({ participant, request })))
}

export function ProjectHome(props: { readonly data: ProjectsData; readonly project: ProjectDetail; readonly active: boolean; readonly onNavigateSection?: (tab: "sessions" | "execution" | "settings") => void }) {
  const data = props.data
  const enabled = () => props.active && data.connected()
  const read = isServer ? undefined : createRemoteQuery(data.remote.store.queryClient, () => data.remote.queries.projectContinuity(data.remote.scope(), enabled(), props.project))
  return <ProjectHomeView data={data} project={props.project} deviceID={isServer ? undefined : data.remote.scope()?.deviceID} publication={read?.().data} error={read?.().error} fetching={read?.().isFetching} readAt={read?.().dataUpdatedAt} enabled={enabled()} onRefresh={() => { data.refresh(); void read?.().refetch() }} onNavigateSection={props.onNavigateSection} />
}

export function ProjectHomeView(props: {
  readonly data: ProjectsData
  readonly project: ProjectDetail
  readonly deviceID?: string
  readonly publication?: CoordinationContinuity
  readonly error?: Error | null
  readonly fetching?: boolean
  readonly readAt?: number
  readonly enabled: boolean
  readonly onRefresh: () => void
  readonly onNavigateSection?: (tab: "sessions" | "execution" | "settings") => void
}) {
  const data = props.data
  const stale = () => !data.connected() || data.query().isError || !!props.error
  const snapshot = () => {
    const publication = props.publication
    if (publication === undefined || !matchesProjectContinuity(publication, props.project) || props.error instanceof ProjectReadError && props.error.clearsPublication) return undefined
    return publication
  }
  const outcomes = () => snapshot()?.outcomes ?? []
  const responsibility = (entry: CoordinationOutcome) => entry.state === "watching" || entry.state === "scheduled"
  const outcome = () => snapshot()?.outcomes[0]
  const inbox = createMemo(() => pendingRequests(props.project))
  const titleFor = (id: string) => props.project.master.sessionID === id ? props.project.master.title : props.project.members.find((member) => member.sessionID === id)?.title ?? id
  const inboxCurrent = () => data.connected() && !data.query().isError
  const message = () => {
    if (props.error) return props.error.message
    if (!data.connected()) return snapshot() ? "Disconnected. Showing the last confirmed Project publication." : "Reconnect the machine to read Project outcomes."
    if (snapshot() && data.query().isError) return "The Project roster refresh failed. This is the last confirmed Project publication."
    if (props.fetching && snapshot()) return "Refreshing the Project publication…"
    if (!snapshot()) return "Loading Project outcomes…"
    return props.readAt === undefined ? "Project publication confirmed." : `Publication read at ${localTime(props.readAt)}.`
  }
  const missing = (empty: string) => snapshot() ? empty : "Project publication unavailable."
  let stopAnchoring: (() => void) | undefined
  const releaseAnchor = () => {
    stopAnchoring?.()
    stopAnchoring = undefined
  }
  onCleanup(releaseAnchor)
  const anchorAction = (event: FocusEvent) => {
    releaseAnchor()
    const action = event.target
    if (!(action instanceof HTMLElement)) return
    const port = scrollParent(action)
    if (!port) return
    const position = () => action.getBoundingClientRect().top - port.getBoundingClientRect().top
    let wanted = position()
    let settled = port.scrollTop
    const readerScrolled = () => {
      const top = port.scrollTop
      return top < settled && top >= port.scrollHeight - port.clientHeight - 1 ? 0 : top - settled
    }
    const remember = () => {
      if (readerScrolled() !== 0) wanted = position()
      settled = port.scrollTop
    }
    const observer = new MutationObserver(() => {
      if (!action.isConnected || action !== document.activeElement) return releaseAnchor()
      const target = wanted - readerScrolled()
      const visible = target >= 0 && target + action.offsetHeight <= port.clientHeight
      const top = position()
      if (visible && Math.abs(top - target) >= 1) port.scrollTop += top - target
      wanted = visible ? target : position()
      settled = port.scrollTop
    })
    port.addEventListener("scroll", remember, { passive: true })
    observer.observe(port, { childList: true, characterData: true, subtree: true })
    stopAnchoring = () => {
      observer.disconnect()
      port.removeEventListener("scroll", remember)
    }
  }
  return <div class="project-home" onFocusIn={anchorAction} onFocusOut={releaseAnchor}>
    <HomeSection title="Outcome" kind="outcome">
      <div class="focus-scenery">
        <FocusScenery />
        <div class="focus-scenery__copy">
          <Show when={props.project.outcome}>{(note) => <p class="project-home__objective" data-project-outcome>{note()}</p>}</Show>
          <Show when={outcome()} fallback={<p class={props.project.outcome ? "field__hint" : "project-home__objective"}>{snapshot() ? (props.project.outcome ? "No continuity outcome in this publication." : "No outcome in this publication") : (props.project.outcome ? "Continuity outcome not confirmed." : "Outcome not confirmed")}</p>}>
            {(entry) => <p class="project-home__objective">{entry().objective}</p>}
          </Show>
          <p class="project-home__next">Next · {inboxCurrent() && inbox().length > 0 ? "Review the pending requests in Inbox." : outcome() ? "Review acceptance in the Master conversation." : "Discuss the next outcome in the Master conversation."}</p>
        </div>
      </div>
      <Show when={outcome()}>{(entry) => <p class="project-home__acceptance">Acceptance: {entry().acceptance}</p>}</Show>
      <p class="project-home__freshness field__hint" data-stale={stale()} role="status">{message()}<Show when={snapshot() && props.error}> Showing the last confirmed publication.</Show></p>
      <Show when={snapshot()?.truncated}><p class="field__hint">The runtime returned a partial publication. More records may exist.</p></Show>
    </HomeSection>
    <HomeSection title="Next" kind="next">
      <div class="project-actions">
        <ProjectConversationAction data={data} project={props.project} label="Open Master" primary />
        <button type="button" class="button button--secondary button--small" onClick={(event) => {
          const section = event.currentTarget.closest(".project-home")?.querySelector<HTMLElement>('[data-section="inbox"]')
          section?.scrollIntoView({ block: "nearest" })
          section?.querySelector<HTMLElement>("button, [tabindex]")?.focus({ preventScroll: true })
        }}>Inbox</button>
        <Show when={props.onNavigateSection}>{(go) => <>
          <button type="button" class="button button--secondary button--small" onClick={() => go()("sessions")}>Members</button>
          <button type="button" class="button button--secondary button--small" onClick={() => go()("settings")}>Settings</button>
        </>}</Show>
      </div>
      <Show when={!props.project.active}><p class="field__hint">This Project is paused. Opening the conversation does not resume it.</p></Show>
    </HomeSection>
    <HomeSection title="Priorities & blocks" kind="priorities">
      <HomeRows rows={outcomes().filter((entry) => entry.state !== "verified" && entry.state !== "cancelled" && !responsibility(entry))} identity={(entry) => entry.workID} empty={missing("No current priorities or blocks reported.")}>
        {(entry) => <OutcomeRecord entry={entry()} titleFor={titleFor} />}
      </HomeRows>
      <Show when={props.onNavigateSection}>{(go) => <div class="project-actions"><button type="button" class="button button--secondary button--small" onClick={() => go()("execution")}>Open board</button></div>}</Show>
    </HomeSection>
    <HomeSection title="Responsibilities" kind="responsibilities">
      <Show when={outcomes().some(responsibility)}><HomeRows rows={outcomes().filter(responsibility)} identity={(entry) => entry.workID} empty="">
        {(entry) => <OutcomeRecord entry={entry()} titleFor={titleFor} />}
      </HomeRows></Show>
      <Show when={(snapshot()?.workers ?? []).length > 0 || !outcomes().some(responsibility)}>
        <HomeRows rows={snapshot()?.workers ?? []} identity={(entry) => entry.sessionID} empty={missing("No worker responsibilities reported.")}>
          {(entry) => <WorkerRecord worker={entry()} titleFor={titleFor} onOpen={() => { if (inboxCurrent()) data.open(entry().sessionID) }} />}
        </HomeRows>
      </Show>
    </HomeSection>
    <HomeSection title="Verified results" kind="verified">
      <HomeRows rows={outcomes().filter((entry) => entry.state === "verified")} identity={(entry) => entry.workID} empty={missing("No verified results reported.")}>
        {(entry) => <OutcomeRecord entry={entry()} titleFor={titleFor} />}
      </HomeRows>
    </HomeSection>
    <HomeSection title="Inbox" kind="inbox">
      <Show when={!inboxCurrent()}><p class="field__hint">{inbox().length ? "These requests were last reported by the machine. Their current state is unknown." : "Current requests are unavailable."}</p></Show>
      <HomeRows rows={inbox()} identity={(row) => JSON.stringify([row.participant.sessionID, row.request.requestID])} empty={inboxCurrent() ? "No pending requests reported." : "No retained requests."}>
        {(row) => <><strong>{row().request.summary}</strong><p class="project-home__meta">{row().participant.title} · {row().request.kind}</p><button type="button" class="button button--secondary button--small" aria-label={`Open session ${row().participant.title} to review`} aria-disabled={!inboxCurrent()} onClick={() => { if (inboxCurrent()) data.open(row().participant.sessionID) }}>Open session to review<Icon name="arrow-right" size={14} /></button></>}
      </HomeRows>
    </HomeSection>
    <HomeSection title="Recorded decisions" kind="decisions">
      <HomeRows rows={snapshot()?.decisions ?? []} identity={projectDecisionIdentity} empty={missing("No recorded Project decisions reported.")}>
        {(entry) => <><strong>{entry().key}</strong><p>{entry().value}</p><p class="project-home__meta">Revision {entry().revision}<Show when={entry().workID}>{(id) => <> · Work {id()}</>}</Show><Show when={entry().supersedes !== undefined}> · Supersedes revision {entry().supersedes}</Show></p></>}
      </HomeRows>
    </HomeSection>
    <HomeSection title="Project context" kind="context">
      <Show when={snapshot()}>{(entry) => <dl class="project-home__facts">
        <div><dt>Source</dt><dd>Runtime Project publication</dd></div>
        <Show when={props.deviceID}>{(id) => <div><dt>Machine</dt><dd>{id()}</dd></div>}</Show>
        <div><dt>Project</dt><dd>{entry().groupID} · revision {entry().groupRevision}</dd></div>
        <div><dt>Master Session</dt><dd>{entry().masterSessionID}</dd></div>
        <div><dt>Publication</dt><dd>{entry().revision}</dd></div>
      </dl>}</Show>
      <Show when={outcomes().some((entry) => entry.state === "cancelled")}>
        <details class="project-home__trace"><summary><Icon name="chevron-right" size={14} />Cancelled outcomes</summary><HomeRows rows={outcomes().filter((entry) => entry.state === "cancelled")} identity={(entry) => entry.workID} empty="">
          {(entry) => <OutcomeRecord entry={entry()} titleFor={titleFor} />}
        </HomeRows></details>
      </Show>
      <p class="field__hint">Inbox uses the machine’s Project roster. Review and replies stay in the named Session.</p>
      <button type="button" class="button button--secondary button--small" aria-disabled={!props.enabled || props.fetching === true} onClick={() => { if (props.enabled && !props.fetching) props.onRefresh() }}>Refresh publication</button>
    </HomeSection>
  </div>
}
