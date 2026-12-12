import type {
  CoordinationBoard,
  CoordinationBoardNode,
  CoordinationInfo,
  CoordinationParticipant,
  CoordinationUpdateInput,
} from "@ycoding-ai/client"
import { isSessionDirectoryPath } from "../../../remote/src/session-directory"
import { createContext, createMemo, createSignal, onCleanup, onMount, useContext, type ParentProps } from "solid-js"
import { useClient } from "./client"
import { useConfig } from "../config"
import {
  externalNotificationAllowed,
  projectContextOf,
  projectOfSession,
  ProjectCreationError,
  roster,
  type DelegatedDecisionsView,
  type ExternalNotificationKind,
  type GlobalDelegationView,
  type NotificationFilter,
  type ProjectMemberView,
  type ProjectService,
  type ProjectSessionChoice,
  type ProjectView,
} from "../util/coordination"
import { errorMessage } from "../util/error"

const Context = createContext<ReturnType<typeof createCoordination>>()

type RootSession = Omit<ProjectSessionChoice, "projectName">

const rootRefreshEvents = new Set([
  "session.created",
  "session.deleted",
  "session.archived",
  "session.moved",
  "session.renamed",
])
const liveStateEvents = ["session.execution.", "form.", "permission.", "guardrail.", "coordination."]

export type BlockedSubagent = {
  id: string
  parentSessionID: string
  agent: string
  reason: string
  message?: string
}

export type SwarmNodeState =
  | "idle"
  | "starting"
  | "running"
  | "waiting"
  | "supervising"
  | "cancelling"
  | "cancelled"
  | "completed"
  | "failed"
  | "lost"

export type SwarmNode = {
  sessionID: string
  parentSessionID?: string
  role: "master" | "supervisor" | "member" | "subagent"
  title: string
  state: SwarmNodeState
  detail?: string
}

type SwarmSession = {
  title?: string
  parentID?: string
  execution: "idle" | "running" | "failed"
  task?: SwarmNodeState
  snapshotState?: SwarmNodeState
  stateEvent?: boolean
  pendingEvent?: boolean
  question?: string
  requests: Readonly<Record<string, string>>
}

type SwarmGroup = {
  masterID: string
  memberIDs: readonly string[]
  owners: Readonly<Record<string, string>>
  ownerEvents: readonly string[]
}

export type SwarmFeedEntry = {
  id: string
  type: string
  label: string
  sessionID: string
  created: number
  summary: string
  details: ReadonlyArray<readonly [string, string]>
  reason?: string
}

export type SwarmState = {
  groups: Readonly<Record<string, SwarmGroup>>
  sessions: Readonly<Record<string, SwarmSession>>
  blocked: readonly BlockedSubagent[]
  feed: readonly SwarmFeedEntry[]
}

export const swarmFeedLimit = 200

export const emptySwarm: SwarmState = { groups: {}, sessions: {}, blocked: [], feed: [] }

type SwarmEvent = { type: string; id: string; created?: number; data?: unknown }
type Fields = Readonly<Record<string, any>>

const taskStates: Readonly<Record<string, SwarmNodeState>> = {
  started: "running",
  resumed: "running",
  supervising: "supervising",
  cancel_requested: "cancelling",
  cancelled: "cancelled",
  completed: "completed",
  failed: "failed",
  lost: "lost",
}

const without = <T,>(record: Readonly<Record<string, T>>, key: string) =>
  Object.fromEntries(Object.entries(record).filter(([id]) => id !== key))

function touch(state: SwarmState, sessionID: string, change: (session: SwarmSession) => Partial<SwarmSession>): SwarmState {
  const current = state.sessions[sessionID] ?? { execution: "idle", requests: {} }
  return { ...state, sessions: { ...state.sessions, [sessionID]: { ...current, ...change(current) } } }
}

const ask = (state: SwarmState, sessionID: string, key: string, summary: string) =>
  touch(state, sessionID, (session) => ({ pendingEvent: true, requests: { ...session.requests, [key]: summary } }))

const settle = (state: SwarmState, sessionID: string, key: string) =>
  touch(state, sessionID, (session) => ({ pendingEvent: true, requests: without(session.requests, key) }))

function transition(state: SwarmState, event: SwarmEvent): SwarmState {
  const data = (event.data ?? {}) as Fields
  switch (event.type) {
    case "session.created":
      return touch(state, data.sessionID, () => ({
        title: data.title,
        ...(data.parentID === undefined ? {} : { parentID: data.parentID }),
      }))
    case "session.deleted":
      return { ...state, sessions: without(state.sessions, data.sessionID) }
    case "session.execution.started":
      return touch(state, data.sessionID, () => ({ execution: "running", stateEvent: true }))
    case "session.execution.succeeded":
    case "session.execution.interrupted":
      return touch(state, data.sessionID, () => ({ execution: "idle", stateEvent: true }))
    case "session.execution.failed":
      return touch(state, data.sessionID, () => ({ execution: "failed", stateEvent: true }))
    case "session.task.updated": {
      const change = data.change as Fields
      if (change.type === "launched")
        return touch(state, data.sessionID, (session) => ({
          parentID: change.parentID,
          title: session.title ?? change.description,
          task: "starting",
          stateEvent: true,
        }))
      if (change.type === "question_asked")
        return touch(state, data.sessionID, () => ({ task: "waiting", question: change.question?.text, stateEvent: true }))
      if (change.type === "question_answered" || change.type === "question_timed_out")
        return touch(state, data.sessionID, () => ({ task: "running", question: undefined, stateEvent: true }))
      const task = taskStates[change.type]
      return task === undefined ? state : touch(state, data.sessionID, () => ({ task, question: undefined, stateEvent: true }))
    }
    case "permission.asked":
      return ask(state, data.sessionID, `permission:${data.id}`, `${data.action} ${(data.resources ?? []).join(", ")}`.trim())
    case "permission.replied":
    case "permission.cancelled":
      return settle(state, data.sessionID, `permission:${data.requestID}`)
    case "guardrail.asked":
      return ask(state, data.sessionID, `guardrail:${data.id}`, data.reason ?? data.action)
    case "guardrail.replied":
    case "guardrail.cancelled":
      return settle(state, data.sessionID, `guardrail:${data.requestID}`)
    case "question.asked":
      return ask(state, data.sessionID, `question:${data.id}`, data.questions?.[0]?.question ?? "Question")
    case "question.replied":
    case "question.rejected":
    case "question.timed_out":
      return settle(state, data.sessionID, `question:${data.requestID}`)
    case "form.created":
      return ask(state, data.form.sessionID, `form:${data.form.id}`, data.form.title)
    case "form.replied":
    case "form.cancelled":
    case "form.timed_out":
      return settle(state, data.sessionID, `form:${data.id}`)
    case "coordination.group.created":
    case "coordination.group.changed":
      return {
        ...state,
        groups: {
          ...state.groups,
          [data.groupID]: {
            masterID: data.masterSessionID,
            memberIDs: data.memberSessionIDs,
            owners: Object.fromEntries(
              Object.entries(state.groups[data.groupID]?.owners ?? {}).filter(([id]) =>
                (data.memberSessionIDs as string[]).includes(id),
              ),
            ),
            ownerEvents: (state.groups[data.groupID]?.ownerEvents ?? []).filter((id) => (data.memberSessionIDs as string[]).includes(id)),
          },
        },
      }
    case "coordination.group.deleted":
      return { ...state, groups: without(state.groups, data.groupID) }
    case "coordination.member.owner.changed": {
      const group = state.groups[data.groupID]
      if (!group) return state
      const owners =
        data.ownerSessionID === undefined
          ? without(group.owners, data.sessionID)
          : { ...group.owners, [data.sessionID]: data.ownerSessionID }
      return { ...state, groups: { ...state.groups, [data.groupID]: { ...group, owners, ownerEvents: [...new Set([...group.ownerEvents, data.sessionID])] } } }
    }
    case "coordination.subagent.request.blocked":
      return {
        ...state,
        blocked: [
          ...state.blocked.filter((entry) => entry.id !== event.id),
          {
            id: event.id,
            parentSessionID: data.sessionID,
            agent: data.agent,
            reason: data.reason,
            ...(data.message === undefined ? {} : { message: data.message }),
          },
        ],
      }
    default:
      return state
  }
}

const titleIn = (state: SwarmState, sessionID: string | undefined) =>
  sessionID === undefined ? "" : (state.sessions[sessionID]?.title ?? sessionID)

const taskLabels: Readonly<Record<string, string>> = {
  launched: "Subagent launched",
  started: "Subagent started",
  resumed: "Subagent resumed",
  supervising: "Subagent supervising",
  question_asked: "Subagent question",
  question_answered: "Subagent question answered",
  question_timed_out: "Subagent question timed out",
  cancel_requested: "Subagent cancelling",
  cancelled: "Subagent cancelled",
  completed: "Subagent completed",
  failed: "Subagent failed",
  lost: "Subagent lost",
}

const detail = (...pairs: ReadonlyArray<readonly [string, unknown]>) =>
  pairs.flatMap(([key, value]) =>
    value === undefined || value === "" ? [] : [[key, String(value)] as const],
  )

type Described = Omit<SwarmFeedEntry, "id" | "type" | "created">

/** One feed line per execution-relevant event, described with the titles known before the event applied. */
function describe(before: SwarmState, after: SwarmState, event: SwarmEvent): Described | undefined {
  const data = (event.data ?? {}) as Fields
  const title = (sessionID: string) => titleIn(after, sessionID)
  const session = (label: string, sessionID: string, summary: string, extra: Partial<Described> = {}): Described => ({
    label,
    sessionID,
    summary,
    details: [],
    ...extra,
  })
  switch (event.type) {
    case "session.created": {
      const parent = data.parentID === undefined ? undefined : titleIn(before, data.parentID)
      return session("Session created", data.sessionID, `${data.title} created${parent ? ` under ${parent}` : ""}`, {
        details: detail(["Parent", parent], ["Agent", data.agent], ["Directory", data.location?.directory]),
      })
    }
    case "session.deleted":
      return session("Session deleted", data.sessionID, `${titleIn(before, data.sessionID)} deleted`)
    case "session.execution.started":
      return session("Execution started", data.sessionID, `${title(data.sessionID)} started running`)
    case "session.execution.succeeded":
      return session("Execution finished", data.sessionID, `${title(data.sessionID)} finished`)
    case "session.execution.interrupted":
      return session("Execution interrupted", data.sessionID, `${title(data.sessionID)} was interrupted`, {
        details: detail(["Reason", data.reason]),
      })
    case "session.execution.failed":
      return session("Execution failed", data.sessionID, `${title(data.sessionID)} failed`, {
        details: detail(["Error", data.error?.message]),
      })
    case "session.task.updated": {
      const change = (data.change ?? {}) as Fields
      const label = taskLabels[change.type]
      if (label === undefined) return undefined
      const name = title(data.sessionID)
      const parent = change.type === "launched" ? titleIn(before, change.parentID) : undefined
      const summary =
        change.type === "launched"
          ? `${name} launched under ${parent}`
          : change.type === "failed"
            ? `${name} failed: ${change.error}`
            : change.type === "question_asked"
              ? `${name} asked: ${change.question?.text}`
              : `${name} ${change.type.replaceAll("_", " ")}`
      return session(label, data.sessionID, summary, {
        details: detail(
          ["Parent", parent],
          ["Agent", change.agent],
          ["Model", change.model && `${change.model.providerID}/${change.model.id}`],
          ["Task", change.description],
          ["Error", change.error],
          ["Question", change.question?.text],
        ),
      })
    }
    case "permission.asked":
      return session("Permission requested", data.sessionID, `${title(data.sessionID)} is waiting for permission: ${data.action}`, {
        details: detail(["Action", data.action], ["Resources", (data.resources ?? []).join(", ")], ["Request", data.id]),
      })
    case "permission.replied":
    case "permission.cancelled":
      return session("Permission settled", data.sessionID, `${title(data.sessionID)} permission request settled`, {
        details: detail(["Request", data.requestID], ["Reply", data.reply]),
      })
    case "guardrail.asked":
      return session("Review requested", data.sessionID, `${title(data.sessionID)} is waiting for review: ${data.reason ?? data.action}`, {
        details: detail(["Action", data.action], ["Reason", data.reason], ["Request", data.id]),
      })
    case "guardrail.replied":
    case "guardrail.cancelled":
      return session("Review settled", data.sessionID, `${title(data.sessionID)} review request settled`, {
        details: detail(["Request", data.requestID]),
      })
    case "question.asked":
      return session("Question asked", data.sessionID, `${title(data.sessionID)} is waiting for an answer`, {
        details: detail(["Question", data.questions?.[0]?.question], ["Request", data.id]),
      })
    case "question.replied":
    case "question.rejected":
    case "question.timed_out":
      return session("Question settled", data.sessionID, `${title(data.sessionID)} question settled`, {
        details: detail(["Request", data.requestID]),
      })
    case "form.created":
      return session("Form requested", data.form.sessionID, `${title(data.form.sessionID)} is waiting for a form: ${data.form.title}`, {
        details: detail(["Form", data.form.title], ["Request", data.form.id]),
      })
    case "form.replied":
    case "form.cancelled":
    case "form.timed_out":
      return session("Form settled", data.sessionID, `${title(data.sessionID)} form settled`, {
        details: detail(["Request", data.id]),
      })
    case "coordination.group.created":
    case "coordination.group.changed": {
      const count = (data.memberSessionIDs ?? []).length
      return session(
        event.type.endsWith("created") ? "Project created" : "Project changed",
        data.masterSessionID,
        `Project ${data.name}: master ${title(data.masterSessionID)}, ${count} ${count === 1 ? "member" : "members"}`,
        { details: detail(["Project", data.groupID], ["Concurrency", data.settings?.concurrency]) },
      )
    }
    case "coordination.group.deleted": {
      const group = before.groups[data.groupID]
      return group
        ? session("Project deleted", group.masterID, `Project ${data.groupID} deleted`)
        : undefined
    }
    case "coordination.member.owner.changed":
      return session(
        "Member ownership changed",
        data.sessionID,
        `${titleIn(before, data.sessionID)} is now owned by ${data.ownerSessionID === undefined ? "the Master" : titleIn(before, data.ownerSessionID)}`,
      )
    case "coordination.subagent.request.blocked":
      return session(
        "Subagent blocked",
        data.sessionID,
        `${data.agent} blocked under ${titleIn(before, data.sessionID)}: ${data.reason}`,
        {
          reason: data.reason,
          details: detail(["Agent", data.agent], ["Requested by", titleIn(before, data.sessionID)], ["Reason", data.reason], ["Message", data.message]),
        },
      )
    default:
      return undefined
  }
}

/** Pure read model of the swarm: every transition comes from an event the client already receives. */
export function reduceSwarm(state: SwarmState, event: SwarmEvent): SwarmState {
  const next = transition(state, event)
  const described = describe(state, next, event)
  if (described === undefined) return next
  const entry: SwarmFeedEntry = { id: event.id, type: event.type, created: event.created ?? 0, ...described }
  return { ...next, feed: [...next.feed, entry].slice(-swarmFeedLimit) }
}

/** Fills sessions and groups the events have not described yet; recorded events always win. */
export function seedSwarm(state: SwarmState, infos: ReadonlyArray<CoordinationInfo>): SwarmState {
  return infos.reduce((current, info) => {
    const participants = [info.master, ...info.members]
    const sessions = participants.reduce(
      (all, participant) =>
        participant.sessionID in all
          ? all
          : {
              ...all,
              [participant.sessionID]: {
                title: participant.title,
                execution: participant.state === "running" || participant.state === "failed" ? participant.state : "idle",
                requests: Object.fromEntries(
                  participant.pending.map((pending) => [
                    `${pending.kind === "review" ? "guardrail" : pending.kind}:${pending.requestID}`,
                    pending.summary,
                  ]),
                ),
              } satisfies SwarmSession,
            },
      current.sessions,
    )
    return {
      ...current,
      sessions,
      groups:
        info.id in current.groups
          ? current.groups
          : {
              ...current.groups,
              [info.id]: {
                masterID: info.master.sessionID,
                memberIDs: info.members.map((member) => member.sessionID),
                owners: Object.fromEntries(
                  info.members.flatMap((member) => (member.owner ? [[member.sessionID, member.owner.sessionID]] : [])),
                ),
                ownerEvents: [],
              },
            },
    }
  }, state)
}

export function seedSwarmBoard(state: SwarmState, board: Pick<CoordinationBoard, "groupID"> & { readonly nodes: ReadonlyArray<CoordinationBoardNode> }): SwarmState {
  const group = state.groups[board.groupID]
  if (!group || !board.nodes.some((node) => node.role === "master" && node.sessionID === group.masterID)) return state
  const sessions = { ...state.sessions }
  const owners = { ...group.owners }
  for (const node of board.nodes) {
    if (node.role === "member" && group.memberIDs.includes(node.sessionID) && !group.ownerEvents.includes(node.sessionID)) {
      if (node.parentSessionID && node.parentSessionID !== group.masterID) owners[node.sessionID] = node.parentSessionID
      else delete owners[node.sessionID]
    }
    if (sessions[node.sessionID] === undefined) {
      sessions[node.sessionID] = {
        title: node.title,
        ...(node.role === "supervisor" || node.role === "subagent" ? { parentID: node.parentSessionID } : {}),
        execution: node.state === "running" || node.state === "failed" ? node.state : "idle",
        snapshotState: node.state,
        requests: {},
      }
    } else {
      const current = sessions[node.sessionID]!
      sessions[node.sessionID] = {
        ...current,
        title: current.title ?? node.title,
        snapshotState: node.state,
        ...((node.role === "supervisor" || node.role === "subagent") && current.parentID === undefined ? { parentID: node.parentSessionID } : {}),
      }
    }
  }
  return { ...state, sessions, groups: { ...state.groups, [board.groupID]: { ...group, owners } } }
}

function nodeState(session: SwarmSession): Pick<SwarmNode, "state" | "detail"> {
  const request = Object.values(session.requests)[0]
  if (request !== undefined) return { state: "waiting", detail: request }
  if (session.task === "waiting") return { state: "waiting", ...(session.question ? { detail: session.question } : {}) }
  const snapshot = session.pendingEvent && session.snapshotState === "waiting" ? undefined : session.snapshotState
  return { state: session.task ?? (session.stateEvent ? session.execution : snapshot ?? session.execution) }
}

/** The Master, its members and every descendant session of those roots, parents before children. */
export function swarmNodes(state: SwarmState, sessionID: string): SwarmNode[] | undefined {
  const rootOf = (id: string) => {
    const seen = new Set<string>()
    let current = id
    while (!seen.has(current) && state.sessions[current]?.parentID !== undefined) {
      seen.add(current)
      current = state.sessions[current]!.parentID!
    }
    return current
  }
  const root = rootOf(sessionID)
  const group = Object.values(state.groups).find(
    (item) => item.masterID === root || item.memberIDs.includes(root),
  )
  if (!group) return undefined
  const roots = [group.masterID, ...group.memberIDs]
  const describe = (id: string, parent: string | undefined, role: SwarmNode["role"]): SwarmNode => {
    const session = state.sessions[id] ?? { execution: "idle" as const, requests: {} }
    return {
      sessionID: id,
      ...(parent === undefined ? {} : { parentSessionID: parent }),
      role,
      title: session.title ?? id,
      ...nodeState(session),
    }
  }
  const nodes: SwarmNode[] = []
  const visit = (id: string) => {
    Object.entries(state.sessions)
      .filter(([child, session]) => session.parentID === id && !roots.includes(child))
      .forEach(([child]) => {
        nodes.push(describe(child, id, Object.values(group.owners).includes(child) ? "supervisor" : "subagent"))
        visit(child)
      })
  }
  roots.forEach((id) => {
    nodes.push(
      describe(id, id === group.masterID ? undefined : (group.owners[id] ?? group.masterID), id === group.masterID ? "master" : "member"),
    )
    visit(id)
  })
  return nodes
}

function memberView(participant: CoordinationParticipant, role: ProjectMemberView["role"]): ProjectMemberView {
  return {
    sessionID: participant.sessionID,
    title: participant.title,
    role,
    state: participant.state,
    directory: participant.location.directory,
    lastActivity: participant.lastActivity,
    pending: participant.pending.length,
    ...(participant.drivenBy === undefined ? {} : { drivenBy: participant.drivenBy.title }),
    ...(participant.owner === undefined ? {} : { owner: participant.owner }),
  }
}

function typedDirectory(input: string) {
  const directory = input.trim()
  if (!isSessionDirectoryPath(directory)) throw new Error("Choose an absolute directory")
  return directory
}

function projectView(info: CoordinationInfo): ProjectView {
  return {
    id: info.id,
    name: info.name,
    revision: info.revision,
    active: info.active,
    ...(info.pausedReason === undefined ? {} : { pausedReason: info.pausedReason }),
    concurrency: info.settings.concurrency,
    ...(info.settings.delegatedDecisions === undefined ? {} : { delegatedDecisions: info.settings.delegatedDecisions }),
    created: info.time.created,
    master: memberView(info.master, "master"),
    members: info.members.map((member) => memberView(member, "member")),
  }
}

function createCoordination() {
  const client = useClient()
  const config = useConfig()
  const [projects, setProjects] = createSignal<ProjectView[]>()
  const [roots, setRoots] = createSignal<readonly RootSession[]>([])
  const [error, setError] = createSignal<string>()
  const [globalDelegation, setGlobalDelegation] = createSignal<GlobalDelegationView>()
  const [loadedAt, setLoadedAt] = createSignal<number>()
  const [swarm, setSwarm] = createSignal<SwarmState>(emptySwarm)
  const [boardStatus, setBoardStatus] = createSignal<Readonly<Record<string, "loading" | "ready" | "unavailable">>>({})
  const records = new Map<string, CoordinationInfo>()
  let generation = 0
  let rootGeneration = 0
  let disposed = false
  let scheduled: ReturnType<typeof setTimeout> | undefined
  let projectRefresh: Promise<boolean> | undefined
  let boardGeneration = 0
  const attemptedBoards = new Map<string, string>()
  const boardRequests = new Map<string, number>()
  const creations = new Map<string, { sessionID?: string; submitted?: boolean }>()

  function loadBoard(detail: CoordinationInfo) {
    const token = boardGeneration
    const version = (boardRequests.get(detail.id) ?? 0) + 1
    boardRequests.set(detail.id, version)
    if (attemptedBoards.get(detail.id) !== detail.master.sessionID) {
      attemptedBoards.set(detail.id, detail.master.sessionID)
      setBoardStatus((current) => ({ ...current, [detail.id]: "loading" }))
    }
    const current = () => !disposed && token === boardGeneration && boardRequests.get(detail.id) === version && records.get(detail.id)?.master.sessionID === detail.master.sessionID
    void client.api.coordination.board({ groupID: detail.id }).then((board) => {
      if (!current()) return
      if (board.groupID !== detail.id || !board.nodes.some((node) => node.role === "master" && node.sessionID === detail.master.sessionID)) {
        setBoardStatus((value) => ({ ...value, [detail.id]: "unavailable" }))
        return
      }
      setSwarm((value) => seedSwarmBoard(value, board))
      setBoardStatus((value) => ({ ...value, [detail.id]: "ready" }))
    }).catch(() => {
      if (current()) setBoardStatus((value) => ({ ...value, [detail.id]: "unavailable" }))
    })
  }

  async function loadProjects() {
    const token = ++generation
    try {
      const settings = Promise.resolve()
        .then(() => client.api.coordination.settings())
        .catch(() => undefined)
      const list = await client.api.coordination.list()
      const details = await Promise.all(list.map((summary) => client.api.coordination.get({ groupID: summary.id })))
      if (disposed || token !== generation) return false
      records.clear()
      details.forEach((detail) => records.set(detail.id, detail))
      setProjects(details.map(projectView))
      setSwarm((current) => seedSwarm(current, details))
      for (const detail of details) {
        if (attemptedBoards.get(detail.id) === detail.master.sessionID) continue
        loadBoard(detail)
      }
      void settings.then((value) => {
        if (!disposed && token === generation) setGlobalDelegation(value)
      })
      setLoadedAt(Date.now())
      setError(undefined)
      return true
    } catch (cause) {
      if (!disposed && token === generation) setError(errorMessage(cause))
      return false
    }
  }

  function refreshProjects(): Promise<boolean> {
    const pending: Promise<boolean> = loadProjects().then(async (loaded) => {
      if (!disposed && projectRefresh !== pending && projectRefresh) return await projectRefresh
      return loaded
    })
    projectRefresh = pending
    return pending
  }

  async function refreshRoots() {
    const token = ++rootGeneration
    try {
      const found: RootSession[] = []
      let cursor: string | undefined
      do {
        const page = await client.api.session.list({
          parentID: null,
          background: "exclude",
          limit: 200,
          ...(cursor === undefined ? {} : { cursor }),
        })
        if (disposed || token !== rootGeneration) return
        found.push(
          ...page.data
            .filter((session) => session.time.archived === undefined)
            .map((session) => ({
              sessionID: session.id,
              title: session.title,
              directory: session.location.directory,
              updated: session.time.updated,
            })),
        )
        cursor = page.cursor.next ?? undefined
      } while (cursor !== undefined)
      setRoots(found)
    } catch (cause) {
      if (!disposed && token === rootGeneration) setError(errorMessage(cause))
    }
  }

  const swarmReadStatus = (sessionID: string) => {
    const nodes = swarmNodes(swarm(), sessionID)
    const master = nodes?.find((node) => node.role === "master")
    const group = Object.entries(swarm().groups).find(([, value]) => value.masterID === master?.sessionID)
    return group === undefined ? undefined : boardStatus()[group[0]]
  }
  const swarmOf = (sessionID: string) => {
    const status = swarmReadStatus(sessionID)
    return status === "loading" || status === "unavailable" ? undefined : swarmNodes(swarm(), sessionID)
  }
  const feedOf = (nodes: ReadonlyArray<SwarmNode>) =>
    swarm().feed.filter((entry) => nodes.some((node) => node.sessionID === entry.sessionID))
  const blockedIn = (nodes: ReadonlyArray<SwarmNode>) =>
    swarm().blocked.filter((entry) => nodes.some((node) => node.sessionID === entry.parentSessionID))

  const refresh = () => Promise.all([refreshProjects(), refreshRoots()]).then(() => undefined)
  const schedule = () => {
    if (scheduled !== undefined) return
    scheduled = setTimeout(() => {
      scheduled = undefined
      if (!disposed) void refreshProjects()
    }, 150)
  }

  const sessions = createMemo<readonly ProjectSessionChoice[]>(() =>
    roots().map((session) => {
      const owner = projectOfSession(projects(), session.sessionID)
      return owner ? { ...session, projectName: owner.project.name } : session
    }),
  )

  const record = (projectID: string) => {
    const value = records.get(projectID)
    if (!value) throw new Error("Refresh Projects before changing this Project")
    return value
  }
  const memberIDs = (projectID: string) => record(projectID).members.map((member) => member.sessionID)
  const settingsOf = (projectID: string) => record(projectID).settings
  const mutate = async <T,>(operation: () => Promise<T>) => {
    try {
      return await operation()
    } finally {
      await Promise.all([refreshProjects(), refreshRoots()])
    }
  }
  const update = (projectID: string, change: Omit<CoordinationUpdateInput, "groupID" | "revision">) =>
    mutate(() =>
      client.api.coordination.update({ groupID: projectID, revision: record(projectID).revision, ...change }),
    )
  const createSession = async (directory: string, title?: string) => {
    const created = await client.api.session.create({
      location: { directory },
      ...(title?.trim() ? { title: title.trim() } : {}),
    })
    return created.id
  }
  const createForProject = async (key: string, input: string, title?: string) => {
    const directory = typedDirectory(input)
    const prior = creations.get(key)
    if (prior?.sessionID) return prior.sessionID
    if (prior)
      throw new ProjectCreationError(
        "Session creation outcome unknown. Check Sessions before choosing an existing Session; creation will not be repeated.",
      )
    const pending: { sessionID?: string; submitted?: boolean } = {}
    creations.set(key, pending)
    try {
      pending.sessionID = await createSession(directory, title)
      return pending.sessionID
    } catch (cause) {
      if (
        typeof cause === "object" &&
        cause !== null &&
        "_tag" in cause &&
        ["InvalidRequestError", "SessionNotFoundError", "UnauthorizedError"].includes(String(cause._tag))
      ) {
        creations.delete(key)
        throw cause
      }
      throw new ProjectCreationError(
        "Session creation outcome unknown. Check Sessions before choosing an existing Session; creation will not be repeated.",
      )
    }
  }
  const creationFailure = (sessionID: string, cause: unknown) =>
    new ProjectCreationError(
      `Session created: ${sessionID}. Project membership not confirmed: ${errorMessage(cause)}. Retry reuses this Session.`,
      sessionID,
    )

  const service: ProjectService = {
    create: (input) => {
      const key = JSON.stringify(["master", input])
      return mutate(async () => {
        const masterSessionID =
          "sessionID" in input.master
            ? input.master.sessionID
            : await createForProject(key, input.master.directory, input.master.title ?? input.name)
        const attempt = creations.get(key) ?? { sessionID: masterSessionID, submitted: false }
        creations.set(key, attempt)
        try {
          if (!(await refreshProjects())) throw new Error("Projects could not be refreshed")
          const owner = [...records.values()].find(
            (record) =>
              record.master.sessionID === masterSessionID ||
              record.members.some((member) => member.sessionID === masterSessionID),
          )
          if (owner) {
            if (attempt.submitted && owner.master.sessionID === masterSessionID && owner.name === input.name) {
              creations.delete(key)
              return masterSessionID
            }
            throw new Error("The Session belongs to another Project")
          }
          attempt.submitted = true
          const created = await client.api.coordination.create({
            name: input.name,
            masterSessionID,
            memberSessionIDs: [],
          })
          creations.delete(key)
          return created.master.sessionID
        } catch (cause) {
          if ("sessionID" in input.master) throw cause
          throw creationFailure(masterSessionID, cause)
        }
      })
    },
    rename: (projectID, name) => update(projectID, { name }).then(() => undefined),
    setMaster: (projectID, sessionID) => {
      const current = record(projectID)
      if (current.master.sessionID === sessionID) return Promise.resolve()
      const members = [current.master.sessionID, ...memberIDs(projectID).filter((id) => id !== sessionID)]
      return update(projectID, { masterSessionID: sessionID, memberSessionIDs: members }).then(() => undefined)
    },
    setConcurrency: (projectID, value) => {
      const { delegatedDecisions } = settingsOf(projectID)
      return update(projectID, {
        settings: { concurrency: value, ...(delegatedDecisions === undefined ? {} : { delegatedDecisions }) },
      }).then(() => undefined)
    },
    setDelegation: (projectID, value: DelegatedDecisionsView | null) =>
      update(projectID, {
        settings: {
          concurrency: settingsOf(projectID).concurrency,
          ...(value === null ? {} : { delegatedDecisions: value }),
        },
      }).then(() => undefined),
    addMember: (projectID, sessionID) => {
      if (roster(projectView(record(projectID))).some((member) => member.sessionID === sessionID))
        return Promise.reject(new Error("A Session can belong to a Project once"))
      return mutate(() => client.api.coordination.attach({ groupID: projectID, sessionID })).then(() => undefined)
    },
    newMember: async (projectID, directory, title) => {
      const key = JSON.stringify(["member", projectID, directory, title])
      const sessionID = await createForProject(key, directory, title)
      try {
        if (!(await refreshProjects())) throw new Error("Projects could not be refreshed")
        const owner = [...records.values()].find(
          (record) =>
            record.master.sessionID === sessionID || record.members.some((member) => member.sessionID === sessionID),
        )
        if (owner && (owner.id !== projectID || owner.master.sessionID === sessionID))
          throw new Error("The Session belongs to another Project")
        if (!owner) await mutate(() => client.api.coordination.attach({ groupID: projectID, sessionID }))
        creations.delete(key)
        return sessionID
      } catch (cause) {
        throw creationFailure(sessionID, cause)
      }
    },
    removeMember: (projectID, sessionID) => {
      if (record(projectID).master.sessionID === sessionID)
        return Promise.reject(new Error("Change the Master in Settings before removing it"))
      return mutate(() => client.api.coordination.detach({ groupID: projectID, sessionID })).then(() => undefined)
    },
    deleteMember: (projectID, sessionID) => {
      if (!memberIDs(projectID).includes(sessionID))
        return Promise.reject(new Error("Only a member Session can be deleted from its Project"))
      return mutate(() => client.api.session.remove({ sessionID }))
    },
    deleteProject: (projectID) => mutate(() => client.api.coordination.delete({ groupID: projectID })),
  }

  const filter = (): NotificationFilter => config.data.attention.coordination
  const setFilter = async (next: NotificationFilter) => {
    await config.update((draft) => {
      draft.attention ??= {}
      draft.attention.coordination = next
    })
  }
  const externalAllowed = (sessionID: string, kind: ExternalNotificationKind) =>
    externalNotificationAllowed(filter(), projects(), sessionID, kind)
  const projectOf = (sessionID: string) => projectOfSession(projects(), sessionID)
  const contextOf = (sessionID: string) => projectContextOf(projects(), sessionID)

  const cleanups = [
    client.event.listen(({ details }) => {
      if (details.type === "server.connected") {
        boardGeneration += 1
        attemptedBoards.clear()
        boardRequests.clear()
        setBoardStatus({})
        setSwarm(emptySwarm)
        return void refresh()
      }
      setSwarm((current) => reduceSwarm(current, details))
      if (details.type === "coordination.group.changed" && attemptedBoards.has(details.data.groupID) && attemptedBoards.get(details.data.groupID) !== details.data.masterSessionID) {
        boardRequests.set(details.data.groupID, (boardRequests.get(details.data.groupID) ?? 0) + 1)
        setBoardStatus((current) => ({ ...current, [details.data.groupID]: "loading" }))
      }
      if (details.type === "coordination.updated") {
        const detail = records.get(details.data.groupID)
        if (detail && (details.data.sessionID === undefined || details.data.sessionID === detail.master.sessionID)) loadBoard(detail)
      }
      if (rootRefreshEvents.has(details.type)) void refreshRoots()
      if (rootRefreshEvents.has(details.type) || liveStateEvents.some((prefix) => details.type.startsWith(prefix)))
        schedule()
    }),
  ]
  onMount(() => void refresh())
  onCleanup(() => {
    disposed = true
    generation += 1
    rootGeneration += 1
    boardGeneration += 1
    if (scheduled !== undefined) clearTimeout(scheduled)
    cleanups.forEach((cleanup) => cleanup())
  })
  return {
    projects,
    sessions,
    error,
    globalDelegation,
    loadedAt,
    service,
    filter,
    setFilter,
    externalAllowed,
    projectOf,
    contextOf,
    refresh,
    swarmOf,
    swarmReadStatus,
    blockedIn,
    feedOf,
  }
}

export function CoordinationProvider(props: ParentProps) {
  const value = createCoordination()
  return <Context.Provider value={value}>{props.children}</Context.Provider>
}

export function useCoordination() {
  const value = useContext(Context)
  if (!value) throw new Error("CoordinationProvider is missing")
  return value
}

export function useCoordinationOptional() {
  return useContext(Context)
}
