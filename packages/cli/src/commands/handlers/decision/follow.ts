import { createHash } from "node:crypto"
import { FollowError, followID, followDefaultReaders, followReaderLimit, followPageLimit, followLedgerLimit, followRequestKey, requestKinds, type FollowRequest, type FollowState } from "./follow-state"
import { ClientError, isSessionNotFoundError } from "@ycoding-ai/client/promise"
import { V5ClientError } from "@ycoding-ai/client/v5"

export type FollowEvent = { type: string; id?: string; created?: number; sourceEpoch?: string; aggregateID?: string; seq?: number;
  durable?: { aggregateID: string; seq: number }; data?: unknown }
type ReadOptions = { signal: AbortSignal }
export type FollowClient = {
  event: { subscribe(options: ReadOptions): AsyncIterable<FollowEvent> }
  decision: { list(options: ReadOptions): Promise<readonly FollowRequest[]> }
  coordination: {
    list(options: ReadOptions): Promise<readonly { id: string; masterSessionID: string }[]>
    get(input: { groupID: string }, options: ReadOptions): Promise<{ id: string; revision: number; members: readonly { sessionID: string; owner?: { sessionID: string } }[] }>
  }
  session: {
    get(input: { sessionID: string }, options: ReadOptions): Promise<{ id: string; parentID?: string }>
    active(options: ReadOptions): Promise<Record<string, unknown>>
    outstanding(input: { failures?: boolean } | undefined, options: ReadOptions): Promise<{ data: readonly string[]; running: readonly string[]; lost: readonly string[]; failed?: readonly string[] }>
    todo?: { list(input: { sessionID: string }, options: ReadOptions): Promise<readonly { content: string; status: string }[]> }
    subagent: { list(input: { parentID: string; limit: number; cursor?: string }, options: ReadOptions): Promise<{ data: readonly { sessionID: string; parentID?: string; state: string; revision: number; question?: { id: string; deferred?: boolean } }[]; cursor: { next?: string | null } }> }
    list(input: { parentID: string; limit: number; cursor?: string }, options: ReadOptions): Promise<{ data: readonly { id: string; parentID?: string; agent?: string }[]; cursor: { next?: string | null } }>
    snapshot(input: { sessionID: string; limit: number }, options: ReadOptions): Promise<{ sourceEpoch: string; watermark: { seq?: number }; session?: { agent?: string } }>
    log(input: { sessionID: string; after?: number; follow: boolean }, options: ReadOptions): AsyncIterable<FollowEvent>
  }
}
export type FollowReceipt = {
  kind: "ready" | "pending" | "request-observed" | "reply-observed" | "request-ended-observed" | "no-longer-pending" | "durable" | "heartbeat" | "closed" | "activity" | "gap" | "ownership" | "project-escalation" | "reconciliation" | "interruption"
  sessionID: string
  id?: string
  requestKind?: string
  type?: string
  seq?: number
  rootActive?: boolean
  activity?: "running" | "needs-decision" | "supervising" | "outstanding" | "idle" | "unknown"
  fingerprint?: string
  revision?: number
  groupID?: string
  ownerSessionID?: string
  removed?: true
  snapshot?: true
  parentID?: string
  operation?: "session.subagent.answer"
  reason?: string
  evidence?: string
  compaction?: true
  unrecovered?: true
  resolution?: "unknown" | "reply-observed" | "cancelled" | "timed_out" | "rejected"
}
type Entry = { id: string; epoch: string; after?: number; baselineAfter?: number; controller: AbortController; task?: Promise<void>; live: boolean; restart: boolean; failures: number; backoff: number; synced: boolean; sync: { promise: Promise<void>; resolve(value: void): void; reject(reason?: unknown): void } }
const transport = (error: unknown) => error instanceof ClientError && error.reason === "Transport"
const record = (value: unknown): Record<string, unknown> => typeof value === "object" && value !== null ? value as Record<string, unknown> : {}
const identity = (item: FollowRequest): FollowRequest => {
  const data = record(item)
  const fingerprint = typeof data.fingerprint === "string" && /^[a-f0-9]{64}$/.test(data.fingerprint) ? data.fingerprint
    : data.options !== undefined || data.decide !== undefined ? createHash("sha256").update(JSON.stringify([data.options, data.decide])).digest("hex") : undefined
  const revision = typeof data.revision === "number" && Number.isSafeInteger(data.revision) && data.revision >= 0 ? data.revision : undefined
  return { kind: item.kind, sessionID: item.sessionID, id: item.id, ...(fingerprint === undefined ? {} : { fingerprint }), ...(revision === undefined ? {} : { revision }), ...(item.parentID === undefined ? {} : { parentID: item.parentID }) }
}

export function ownedFollowAbort(error: unknown, signal: AbortSignal): boolean {
  for (let depth = 0; signal.aborted && depth < 8; depth++) {
    if (error === signal.reason || error instanceof V5ClientError) return true
    if (typeof error !== "object" || error === null) break
    error = Reflect.get(error, "cause")
  }
  return false
}

export async function followFamily(client: FollowClient, options: {
  state: FollowState; signal: AbortSignal; heartbeatSeconds: number
  maxReaders?: number; maxPages?: number
  save(state: FollowState): Promise<void>
  emit(receipt: FollowReceipt): Promise<void>
  companion?: Promise<void>
  onReady?(): void
}) {
  const maxReaders = options.maxReaders ?? followDefaultReaders
  const maxPages = options.maxPages ?? followPageLimit
  if (!Number.isSafeInteger(maxReaders) || maxReaders < 1 || maxReaders > followReaderLimit || !Number.isSafeInteger(maxPages) || maxPages < 1 || maxPages > followPageLimit) throw new FollowError("invalid-native-data")
  const state = structuredClone(options.state)
  let committed = structuredClone(state)
  const local = new AbortController()
  const signal = AbortSignal.any([options.signal, local.signal])
  const root = state.rootSessionID
  const entries = new Map<string, Entry>()
  const seen = new Set(state.seen)
  const requestSeen = new Set(state.requestSeen)
  const terminalSeen = new Set(state.terminalSeen)
  const key = followRequestKey
  const pending = new Map(state.pending.map((request) => [key(request), request]))
  let scope = new Set([root])
  let baseline = state.sourceEpoch !== undefined
  let epoch = state.sourceEpoch
  let rootActive: boolean | undefined
  let activity: FollowReceipt["activity"]
  let activityOutstanding = false
  let needed = new Set<string>()
  let taskStates = new Map<string, string>()
  let childQuestions = new Map<string, FollowRequest>()
  let scopeChanged = false
  const settling = new Set<string>()
  const ownership = new Map(state.ownership?.map((item) => [`${item.groupID}\0${item.sessionID}`, item]))
  const compactions = new Set<string>()
  let lost: string[] = []
  let failedSessions: string[] = []
  let progressing = false
  let completion: number | undefined
  let superseded = -1
  let activityRevision = state.reconciliation?.activity ?? 0
  let interrupted: { id: string; seq: number } | undefined
  let rootLifecycleSeq = -1
  let rootHistoryRead = false
  const reconciliation = { ...state.reconciliation }
  let ownershipSnapshot = state.ownership === undefined
  let failure: unknown
  let dirty = false
  let notify: (() => void) | undefined
  let output = Promise.resolve()
  let graceful = false
  let ready = false
  let queued = 0
  let globalBackoff = 0
  let reviewDirty = false
  const classify = () => {
    activity = rootActive ? "running" : pending.size > 0 || [...taskStates.values()].includes("waiting") ? "needs-decision"
      : [...taskStates.values()].includes("supervising") ? "supervising"
      : activityOutstanding ? "outstanding" : "idle"
  }
  const wake = () => { dirty = true; notify?.(); notify = undefined }
  const send = (receipt: FollowReceipt, delivered = false) => {
    if (queued >= maxReaders + 3) throw new FollowError("budget-exhausted", `output admission exceeds ${maxReaders + 3}; verify the output consumer before resuming retained state`)
    queued++
    const sourceEpoch = epoch
    const reconciliationCheckpoint = { ...reconciliation }
    const baselines = [...entries.values()].map(({ id, baselineAfter }) => ({ sessionID: id, ...(baselineAfter === undefined ? {} : { after: baselineAfter }) }))
    output = output.then(async () => {
      if (!delivered) await options.emit(receipt)
      const checkpoint = structuredClone(committed)
      checkpoint.sourceEpoch = sourceEpoch
      checkpoint.reconciliation = reconciliationCheckpoint
      const cursors = new Map(checkpoint.cursors.map((cursor) => [cursor.sessionID, cursor]))
      for (const cursor of baselines) if (!cursors.has(cursor.sessionID)) cursors.set(cursor.sessionID, cursor)
      if (cursors.size > followLedgerLimit) throw new FollowError("budget-exhausted", `retained cursors exceed ${followLedgerLimit}; retain state and use a runtime with a larger supported recovery budget`)
      checkpoint.cursors = [...cursors.values()]
      const append = (ledger: string[], value: string) => {
        if (ledger.includes(value)) return
        if (ledger.length >= followLedgerLimit) throw new FollowError("budget-exhausted")
        ledger.push(value)
      }
      if (receipt.kind === "durable" && receipt.id !== undefined && receipt.seq !== undefined) {
        const cursor = checkpoint.cursors.find((cursor) => cursor.sessionID === receipt.sessionID)
        if (!cursor) throw new FollowError("invalid-native-data")
        cursor.after = receipt.seq
      }
      if (receipt.requestKind !== undefined && receipt.id !== undefined) {
        const request = identity({ ...receipt, kind: receipt.requestKind, id: receipt.id })
        const requestKey = key(request)
        const active = new Map(checkpoint.pending.map((item) => [key(item), item]))
        if (receipt.kind === "project-escalation") append(checkpoint.requestSeen, `project-escalation:${requestKey}`)
        else if (receipt.kind === "pending" || receipt.kind === "request-observed") {
          active.set(requestKey, request)
          append(checkpoint.requestSeen, requestKey)
        } else {
          active.delete(requestKey)
          if (receipt.kind !== "no-longer-pending") append(checkpoint.terminalSeen, requestKey)
        }
        checkpoint.pending = [...active.values()]
      }
      if (receipt.kind === "ownership" && receipt.groupID !== undefined && receipt.revision !== undefined) {
        const item = { groupID: receipt.groupID, sessionID: receipt.sessionID, revision: receipt.revision,
          ...(receipt.ownerSessionID === undefined ? {} : { ownerSessionID: receipt.ownerSessionID }) }
        const members = new Map(checkpoint.ownership?.map((item) => [`${item.groupID}\0${item.sessionID}`, item]))
        if (receipt.removed) members.delete(`${item.groupID}\0${item.sessionID}`)
        else members.set(`${item.groupID}\0${item.sessionID}`, item)
        if (members.size > followLedgerLimit) throw new FollowError("budget-exhausted")
        checkpoint.ownership = [...members.values()]
      }
      checkpoint.seen = checkpoint.seen.filter((value) => {
        const [sessionID, , seq] = value.split("\0")
        const after = checkpoint.cursors.find((cursor) => cursor.sessionID === sessionID)?.after
        return after === undefined || Number(seq) > after
      })
      await options.save(checkpoint)
      committed = checkpoint
      for (const value of seen) if (!checkpoint.seen.includes(value)) seen.delete(value)
      if (receipt.kind === "durable" || receipt.requestKind !== undefined) {
        globalBackoff = 0
        const entry = entries.get(receipt.sessionID)
        if (entry) entry.backoff = 0
      }
    }).catch((error: unknown) => { failure = error; wake(); throw error }).finally(() => { queued-- })
    return output
  }
  const remember = (ledger: Set<string>, value: string) => {
    if (ledger.has(value)) return false
    if (ledger.size >= followLedgerLimit) throw new FollowError("budget-exhausted")
    ledger.add(value)
    return true
  }
  const stop = async (entry: Entry) => { entry.controller.abort(); await entry.task }
  const delay = (attempt: number) => pause(100 * 2 ** Math.min(attempt - 1, 4))
  const read = async <T>(operation: () => Promise<T>): Promise<T> => {
    for (let failures = 0; ; ) {
      try { return await operation() } catch (error) {
        if (ownedFollowAbort(error, signal) || !transport(error)) throw error
        if (++failures >= 10) throw new FollowError("budget-exhausted")
        await delay(failures)
        if (signal.aborted) throw signal.reason
      }
    }
  }
  const discover = async () => {
    const found = new Set([root])
    const queue = [root]
    let pages = 0
    while (queue.length) {
      const parentID = queue.shift()!
      let cursor: string | undefined
      const visited = new Set<string>()
      do {
        if (++pages > maxPages) throw new FollowError("budget-exhausted", `discovery exceeds --max-pages ${maxPages}; retain state and increase --max-pages up to ${followPageLimit} before resuming`)
        const page = await read(() => client.session.list({ parentID, limit: 200, ...(cursor === undefined ? {} : { cursor }) }, { signal }))
        for (const child of page.data) {
          if (child.parentID !== parentID || found.has(child.id)) continue
          if (!followID(child.id) || !child.id.startsWith("ses")) throw new FollowError("invalid-native-data")
          if (found.size >= followLedgerLimit) throw new FollowError("budget-exhausted", `family identities exceed ${followLedgerLimit}; retain state and use a runtime with a larger supported recovery budget`)
          found.add(child.id)
          if (child.agent === "compaction") compactions.add(child.id)
          queue.push(child.id)
        }
        cursor = page.cursor.next ?? undefined
        if (cursor !== undefined && visited.has(cursor)) throw new FollowError("invalid-native-data")
        if (cursor !== undefined) visited.add(cursor)
      } while (cursor !== undefined)
    }
    return found
  }
  const refreshActivity = async (tasks = false) => {
    const work = await read(() => client.session.outstanding({ failures: true }, { signal }))
    const family = new Set([...scope, ...[...ownership.values()].map((item) => item.sessionID)])
    rootActive = work.running.some((id) => family.has(id))
    activityOutstanding = work.data.some((id) => family.has(id))
    lost = work.lost.filter((id) => family.has(id)).toSorted()
    failedSessions = (work.failed ?? []).filter((id) => family.has(id) && !compactions.has(id)).toSorted()
    needed = new Set([...work.data, ...work.running, ...work.lost].filter((id) => family.has(id)))
    if (tasks) {
      scopeChanged = false
      const states = new Map<string, string>()
      const questions = new Map<string, FollowRequest>()
      let pages = 0
      for (const parentID of family) {
        let cursor: string | undefined
        const visited = new Set<string>()
        do {
          if (++pages > maxPages) throw new FollowError("budget-exhausted", `task reconciliation exceeds --max-pages ${maxPages}; retain state and increase --max-pages up to ${followPageLimit} before resuming`)
          const page = await read(() => client.session.subagent.list({ parentID, limit: 10, ...(cursor === undefined ? {} : { cursor }) }, { signal })).catch((error: unknown) => {
            if (!scope.has(parentID) && isSessionNotFoundError(error) && error.sessionID === parentID) return undefined
            throw error
          })
          if (page === undefined) break
          for (const task of page.data) {
            if (!followID(task.sessionID) || task.parentID !== undefined && task.parentID !== parentID) throw new FollowError("invalid-native-data")
            if (!family.has(task.sessionID) && scope.has(parentID)) { scopeChanged = true; continue }
            states.set(task.sessionID, task.state)
            if (task.state !== "waiting" || !task.question || task.question.deferred === true) continue
            if (!followID(task.question.id) || !Number.isSafeInteger(task.revision) || task.revision < 0) throw new FollowError("invalid-native-data")
            questions.set(task.sessionID, { kind: "child-question", sessionID: task.sessionID, parentID, id: task.question.id, revision: task.revision })
          }
          cursor = page.cursor.next ?? undefined
          if (cursor !== undefined && visited.has(cursor)) throw new FollowError("invalid-native-data")
          if (cursor !== undefined) visited.add(cursor)
        } while (cursor !== undefined)
      }
      taskStates = states
      childQuestions = questions
    }
    const active = rootActive || [...taskStates.values()].some((value) => ["starting", "running", "cancelling"].includes(value))
    if (active && !progressing) activityRevision++
    reconciliation.activity = activityRevision
    progressing = active
    rootActive = active
    classify()
  }
  const summarize = async () => {
    if (interrupted && !progressing && !activityOutstanding) {
      const key = createHash("sha256").update(JSON.stringify(interrupted)).digest("hex")
      if (reconciliation.interruption !== key) {
        reconciliation.interruption = key
        await send({ kind: "interruption", sessionID: root, type: "session.execution.interrupted", ...interrupted, unrecovered: true, rootActive: false, activity })
      }
    }
    const recovery = createHash("sha256").update(JSON.stringify([lost, failedSessions])).digest("hex")
    const announceRecovery = (lost.length > 0 || failedSessions.length > 0) && reconciliation.recovery !== recovery
    if (!lost.length && !failedSessions.length) delete reconciliation.recovery
    if ((progressing || rootActive) && !announceRecovery) return
    const todos = progressing || rootActive || client.session.todo === undefined ? [] : await read(() => client.session.todo!.list({ sessionID: root }, { signal }))
    const open = todos.filter((item) => !["completed", "cancelled"].includes(item.status))
    const next = open.find((item) => item.status === "in_progress") ?? open[0]
    const failed = [...new Set([...failedSessions, ...[...taskStates].filter(([, value]) => ["failed", "lost"].includes(value)).map(([id]) => id)])].toSorted()
    const settled = failed.filter((id) => !lost.includes(id) && !failedSessions.includes(id))
    const current = completion !== undefined && completion > superseded
    const reason = lost.length || failed.length ? "recovery-needed" : pending.size ? "open-questions" : current ? "completed" : "unfinished-idle"
    const members = new Set([...ownership.values()].map((item) => item.sessionID))
    const groups = [...new Set([...ownership.values()].map((item) => item.groupID))].toSorted()
    const actionable = [...lost.map((id) => `lost ${id}`), ...failedSessions.filter((id) => !lost.includes(id)).map((id) => `failed ${id}`)]
    const shown = actionable.slice(0, 3).filter((_, index, values) => values.slice(0, index + 1).join(", ").length <= 320)
    const evidence = [
      `State: ${lost.length || failedSessions.length ? `current Session recovery required${progressing ? "; other work is progressing; do not interrupt it" : ""}`
        : settled.length ? "idle; no current lost/failed Sessions; settled child failures need review"
        : pending.size ? "idle; pending decisions need attention" : current ? "task complete" : "idle; no current work.completed receipt"}${current ? `; work.completed seq=${completion}` : ""}`,
      progressing || rootActive ? "Work: inspect affected Sessions; leave progressing work alone; root todos not read while work is active"
        : `Work: open root todos: ${open.length}${next ? `; ${next.status.slice(0, 32)}: ${next.content.replaceAll(/[\u0000-\u001f\u007f;]/g, " ").slice(0, 180)}${next.content.length > 180 ? "…" : ""}` : "; no open root todo"}`,
      `Counts: pending requests: ${pending.size}; lost sessions: ${lost.length}; failed sessions: ${failedSessions.length}; settled failed/lost child tasks: ${settled.length}; ${progressing ? "Project members" : "idle Project members"}: ${members.size}`,
      ...(actionable.length ? [`Action: ${shown.join(", ")}${actionable.length > shown.length ? ` (+${actionable.length - shown.length} more; inspect family)` : ""}`] : []),
      ...(!current && activityOutstanding && !progressing ? ["Action: outstanding work with zero active workers"] : []),
      ...(taskStates.size || actionable.length ? [`Read tasks: ycoding api session.subagent.list --param parentID=${root}`] : []),
      ...(groups.length ? [`Read members: ycoding api coordination.${groups.length === 1 ? `get --param groupID=${groups[0]}` : "list"}`] : []),
    ].join("; ").replaceAll(/[\u0000-\u001f\u007f]/g, " ")
    if (announceRecovery) {
      reconciliation.recovery = recovery
      await send({ kind: "reconciliation", sessionID: root, id: `watch_${recovery}`, reason: "recovery-needed", evidence })
    }
    if (progressing || rootActive) return
    const watermark = [...entries.values()].map((entry) => [entry.id, entry.after]).sort(([a], [b]) => String(a).localeCompare(String(b)))
    const idle = createHash("sha256").update(JSON.stringify([watermark, reason, evidence, activityRevision])).digest("hex")
    if (reconciliation.idle === idle) return
    reconciliation.idle = idle
    if (lost.length || failedSessions.length) return
    await send({ kind: "reconciliation", sessionID: root, id: `watch_${idle}`, reason, evidence })
  }
  const refreshOwnership = async (groupID?: string) => {
    const snapshot = ownershipSnapshot && groupID === undefined
    const groups = await read(() => client.coordination.list({ signal }))
    if (groups.length > 128) throw new FollowError("budget-exhausted")
    const eligible = new Set(groups.filter((group) => scope.has(group.masterSessionID)).map((group) => group.id))
    for (const [memberKey, previous] of ownership) {
      if (eligible.has(previous.groupID)) continue
      ownership.delete(memberKey)
      await send({ kind: "ownership", type: "owner-released", groupID: previous.groupID, sessionID: previous.sessionID,
        revision: previous.revision, removed: true, resolution: "unknown" }, previous.ownerSessionID === undefined)
    }
    for (const group of groups) {
      if (!scope.has(group.masterSessionID) || groupID !== undefined && group.id !== groupID) continue
      const detail = await read(() => client.coordination.get({ groupID: group.id }, { signal }))
      for (const member of detail.members) {
        const memberKey = `${group.id}\0${member.sessionID}`
        const previous = ownership.get(memberKey)
        const ownerSessionID = member.owner?.sessionID
        if (previous && previous.ownerSessionID === ownerSessionID) continue
        if (!followID(group.id) || !followID(member.sessionID) || ownerSessionID !== undefined && !followID(ownerSessionID) || !Number.isSafeInteger(detail.revision) || detail.revision < 0) throw new FollowError("invalid-native-data")
        const item = { groupID: group.id, sessionID: member.sessionID, revision: detail.revision, ...(ownerSessionID === undefined ? {} : { ownerSessionID }) }
        ownership.set(memberKey, item)
        await send({ ...item, kind: "ownership", type: ownerSessionID === undefined ? "owner-released" : "owner-changed", resolution: "unknown", ...(snapshot ? { snapshot: true as const } : {}) })
      }
      for (const [memberKey, previous] of ownership) {
        if (previous.groupID !== group.id || detail.members.some((member) => member.sessionID === previous.sessionID)) continue
        const item = { groupID: group.id, sessionID: previous.sessionID, revision: detail.revision }
        ownership.delete(memberKey)
        await send({ ...item, kind: "ownership", type: "owner-released", removed: true, resolution: "unknown" }, previous.ownerSessionID === undefined)
      }
    }
    if (groupID === undefined) ownershipSnapshot = false
  }
  const observeRoot = (event: FollowEvent) => {
    if (event.durable?.aggregateID !== root) return
    if (!followID(event.id) || !Number.isSafeInteger(event.durable.seq) || event.durable.seq < 0) throw new FollowError("invalid-native-data")
    if (event.type === "session.work.completed") completion = Math.max(completion ?? -1, event.durable.seq)
    if (/^session\.(execution\.started|input\.(admitted|promoted|consumed))$/.test(event.type)) superseded = Math.max(superseded, event.durable.seq)
    if (!event.type.startsWith("session.execution.") || event.durable.seq <= rootLifecycleSeq) return
    rootLifecycleSeq = event.durable.seq
    interrupted = event.type === "session.execution.interrupted" ? { id: event.id, seq: event.durable.seq } : undefined
  }
  const material = async (entry: Entry, event: FollowEvent) => {
    if (!event.durable || event.durable.aggregateID !== entry.id || event.durable.seq <= (entry.after ?? -1)) return
    if (!followID(event.id) || !Number.isSafeInteger(event.durable.seq) || event.durable.seq < 0) throw new FollowError("invalid-native-data")
    entry.after = event.durable.seq
    if (!/^session\.(execution\.(started|succeeded|failed|interrupted)|step\.(started|ended|failed)|input\.(admitted|promoted|consumed|rejected)|work\.completed|task\.updated|shell\.(started|ended)|review\.(deferred|decided|withdrawn|consumed))$/.test(event.type)) return
    if (event.type === "session.task.updated") {
      const change = record(record(event.data).change)
      const answer = record(change.answer)
      if (change.type === "question_answered") {
        for (const [requestKey, request] of pending) {
          if (request.kind !== "child-question" || request.sessionID !== entry.id || request.id !== answer.questionID) continue
          pending.delete(requestKey)
          if (remember(terminalSeen, requestKey)) await send({ ...request, kind: "reply-observed", requestKind: request.kind, resolution: "reply-observed" })
        }
      }
    }
    observeRoot(event)
    if (event.type === "session.execution.started") { activityRevision++; progressing = true; settling.delete(entry.id); rootActive = true; activity = "running" }
    reconciliation.activity = activityRevision
    if (/^session\.execution\.(succeeded|failed|interrupted)$/.test(event.type)) settling.add(entry.id)
    if (/^session\.execution\.(failed|interrupted)$/.test(event.type)) await refreshActivity()
    if (/^session\.(task\.updated|shell\.)/.test(event.type)) await refreshActivity(event.type === "session.task.updated")
    await send({ kind: "durable", sessionID: entry.id, id: event.id, seq: event.durable.seq, type: event.type, rootActive, activity,
      ...(compactions.has(entry.id) ? { compaction: true as const } : {}) }, seen.has(`${entry.id}\0${event.id}\0${event.durable.seq}`))
    if (event.type === "session.work.completed" || /^session\.(execution\.(succeeded|failed|interrupted)|shell\.|task\.updated)/.test(event.type)) { reviewDirty = true; wake() }
    if (event.type.startsWith("session.review.")) { reviewDirty = true; wake() }
  }
  const pump = async (entry: Entry) => {
    const reading = AbortSignal.any([signal, entry.controller.signal])
    try {
      const hydrate = entry.id === root && !rootHistoryRead
      for await (const event of client.session.log({ sessionID: entry.id, after: hydrate ? undefined : entry.after, follow: entry.live }, { signal: reading })) {
        if (reading.aborted || entries.get(entry.id) !== entry) return
        if (event.sourceEpoch !== entry.epoch) continue
        if (event.type === "log.synced") {
          if (event.aggregateID !== entry.id) throw new FollowError("invalid-native-data")
          if (event.aggregateID === entry.id && event.seq !== undefined) {
            if (!Number.isSafeInteger(event.seq) || event.seq < (entry.after ?? 0)) throw new FollowError("invalid-native-data")
            entry.after = event.seq
          }
          if (hydrate) rootHistoryRead = true
          entry.failures = 0
          entry.synced = true
          entry.sync.resolve(undefined)
          if (!entry.live) return
          continue
        }
        if (hydrate) observeRoot(event)
        if (!event.durable || event.durable.aggregateID !== entry.id || event.durable.seq <= (entry.after ?? -1)) continue
        if (!followID(event.id) || !Number.isSafeInteger(event.durable.seq) || event.durable.seq < 0) throw new FollowError("invalid-native-data")
        if (entry.synced && event.durable.seq > (entry.after ?? 0) + 1) {
          await send({ kind: "gap", sessionID: entry.id, resolution: "unknown", activity: "unknown" })
          let count = 0
          for await (const retained of client.session.log({ sessionID: entry.id, after: entry.after, follow: false }, { signal: reading })) {
            if (++count > followLedgerLimit) throw new FollowError("budget-exhausted")
            if (retained.sourceEpoch !== entry.epoch) throw new FollowError("epoch-mismatch")
            if (retained.type !== "log.synced") {
              if (retained.durable && retained.durable.seq > event.durable.seq) break
              await material(entry, retained)
              if ((entry.after ?? -1) >= event.durable.seq) break
            }
          }
        }
        await material(entry, event)
      }
      if (reading.aborted || !entry.live && entry.synced) return
    } catch (error) {
      if (ownedFollowAbort(error, reading)) return
      if (!transport(error) || reading.aborted || failure !== undefined) throw error
    }
    if (++entry.failures >= 10) throw new FollowError("budget-exhausted")
    entry.backoff++
    entry.restart = true
    wake()
  }
  const reconcile = async (reset: boolean, child?: string, pendingOnly = false, discoveries = 0): Promise<void> => {
    ready = false
    if (child !== undefined) scope.add(child)
    else if (!pendingOnly) {
      scope = await discover()
      await read(() => client.session.active({ signal }))
    }
    if (scope.size > followLedgerLimit) throw new FollowError("budget-exhausted", `family identities exceed ${followLedgerLimit}; retain state and use a runtime with a larger supported recovery budget`)
    if (new Set([...committed.cursors.map((cursor) => cursor.sessionID), ...scope]).size > followLedgerLimit) throw new FollowError("budget-exhausted", `retained cursors exceed ${followLedgerLimit}; retain state and use a runtime with a larger supported recovery budget`)
    for (const [id, entry] of entries) if (!scope.has(id)) { entries.delete(id); await stop(entry) }
    if (reset) for (const entry of entries.values()) await stop(entry)
    const starting: Entry[] = []
    for (const id of scope) {
      let entry = entries.get(id)
      if (entry && !reset && !entry.restart) continue
      if (entry) await stop(entry)
      const projection = await read(() => client.session.snapshot({ sessionID: id, limit: 1 }, { signal }))
      if (projection.session?.agent === "compaction") compactions.add(id)
      if (!followID(projection.sourceEpoch)) throw new FollowError("invalid-native-data")
      if (epoch !== undefined && projection.sourceEpoch !== epoch) throw new FollowError("epoch-mismatch")
      epoch = projection.sourceEpoch
      const cursor = committed.cursors.find((cursor) => cursor.sessionID === id)
      const after = entry ? entry.after : cursor ? cursor.after : baseline ? undefined : projection.watermark.seq
      if (after !== undefined && (projection.watermark.seq === undefined || after > projection.watermark.seq)) throw new FollowError("cursor-ahead")
      if (entry?.restart) await delay(entry.backoff)
      entry = { id, epoch, after, baselineAfter: cursor?.after ?? after, controller: new AbortController(), live: false, restart: false, failures: entry?.failures ?? 0, backoff: entry?.backoff ?? 0, synced: false, sync: Promise.withResolvers<void>() }
      starting.push(entry)
    }
    await refreshActivity(true)
    if (scopeChanged) {
      if (discoveries >= 2) throw new FollowError("invalid-native-data")
      return reconcile(reset, undefined, false, discoveries + 1)
    }
    const next = new Map<string, FollowRequest>()
    const deferredChildren = new Set<string>()
    for (const item of await read(() => client.decision.list({ signal }))) {
      if (!scope.has(item.sessionID) && ![...ownership.values()].some((member) => member.sessionID === item.sessionID)) continue
      if (!requestKinds.includes(item.kind) || !followID(item.id)) throw new FollowError("invalid-native-data")
      const request = identity(item)
      if (item.kind === "review" && record(record(item).options).type === "subagent_question") deferredChildren.add(item.sessionID)
      next.set(key(request), request)
      if (next.size > followLedgerLimit) throw new FollowError("budget-exhausted")
    }
    for (const request of childQuestions.values()) if (!deferredChildren.has(request.sessionID)) next.set(key(request), request)
    if (next.size > followLedgerLimit) throw new FollowError("budget-exhausted")
    const receipts: FollowReceipt[] = []
    for (const [id, request] of pending) if (!next.has(id) && !terminalSeen.has(id)) receipts.push({ ...request, kind: "no-longer-pending", requestKind: request.kind, resolution: "unknown" })
    for (const [id, request] of next) if (!pending.has(id) && remember(requestSeen, id)) receipts.push({ ...request, kind: "pending", requestKind: request.kind,
      ...(request.kind === "child-question" ? { operation: "session.subagent.answer" as const } : {}) })
    pending.clear()
    for (const [id, request] of next) pending.set(id, request)
    const requested = new Set([...pending.values()].map((request) => request.sessionID))
    const live = new Set([root, ...[...scope].filter((id) => id !== root && (needed.has(id) || requested.has(id) || ["starting", "running", "waiting", "cancelling", "supervising"].includes(taskStates.get(id) ?? "")))].slice(0, maxReaders))
    for (const id of scope) {
      const candidate = starting.find((entry) => entry.id === id)
      if (candidate) { candidate.live = live.has(id); continue }
      const entry = entries.get(id)!
      if (entry.live === live.has(id)) continue
      await stop(entry)
      starting.push({ ...entry, controller: new AbortController(), live: live.has(id), task: undefined, synced: false, sync: Promise.withResolvers<void>() })
    }
    baseline = true
    classify()
    if (!pendingOnly) settling.clear()
    for (const entry of starting) entries.set(entry.id, entry)
    for (const receipt of receipts) await send(receipt)
    const launch = (entry: Entry) => {
      entry.task = pump(entry).catch((error: unknown) => { failure = error; wake() }).finally(() => {
        if (!entry.synced) entry.sync.reject(failure ?? (signal.aborted ? signal.reason : new ClientError("Transport")))
      })
    }
    const syncing = starting.filter((entry) => entry.live).map(async (entry) => { launch(entry); await entry.sync.promise })
    await Promise.all([...syncing, (async () => {
      for (const entry of starting.filter((entry) => !entry.live)) {
        if (signal.aborted || failure !== undefined) break
        launch(entry)
        await entry.sync.promise
        await entry.task
      }
    })()])
    if (failure !== undefined) throw failure
    ready = !signal.aborted
  }
  const pause = async (ms: number) => {
    if (signal.aborted) return
    await new Promise<void>((resolve) => {
      const done = () => { clearTimeout(timer); signal.removeEventListener("abort", done); resolve() }
      const timer = setTimeout(done, ms)
      signal.addEventListener("abort", done, { once: true })
    })
  }
  const aborted = () => wake()
  signal.addEventListener("abort", aborted, { once: true })
  options.companion?.catch((error: unknown) => { failure ??= error; wake() })
  let heartbeatPending = false
  const heartbeat = setInterval(() => {
    if (!ready || heartbeatPending) return
    heartbeatPending = true
    reviewDirty = true
    wake()
    send({ kind: "heartbeat", sessionID: root, rootActive, activity }).catch((error: unknown) => { failure = error; wake() }).finally(() => { heartbeatPending = false })
  }, options.heartbeatSeconds * 1000)
  try {
    const target = await read(() => client.session.get({ sessionID: root }, { signal }))
    if (target.id !== root || target.parentID !== undefined) throw new FollowError("root-required")
    let globalFailures = 0
    let reconnect = false
    while (!signal.aborted) {
      if (reconnect) await delay(globalBackoff)
      if (signal.aborted) break
      const stream = new AbortController()
      const reading = AbortSignal.any([signal, stream.signal])
      let iterator: AsyncIterator<FollowEvent> | undefined
      let volatileError: unknown
      let connected = false
      let dropped = false
      try {
      try { iterator = client.event.subscribe({ signal: reading })[Symbol.asyncIterator]() }
      catch (error) { volatileError = error; throw error }
      const current = iterator
      const readNext = () => current.next().then((result) => ({ result, error: undefined }), (error: unknown) => { volatileError = error; return { result: undefined, error } })
      let next: ReturnType<typeof readNext> | undefined
      try {
        const first = await iterator.next().catch((error: unknown) => { volatileError = error; throw error })
        if (signal.aborted) break
        if (first.done) {
          if (++globalFailures >= 10) throw new FollowError("budget-exhausted")
          globalBackoff++
          reconnect = true
          continue
        }
        if (first.value.type !== "server.connected") throw new FollowError("invalid-native-data")
        if (first.value.sourceEpoch !== undefined) {
          if (!followID(first.value.sourceEpoch)) throw new FollowError("invalid-native-data")
          epoch = first.value.sourceEpoch
        }
        await reconcile(reconnect)
        if (signal.aborted) break
        await refreshOwnership()
        if ([...ownership.values()].some((member) => !scope.has(member.sessionID))) await reconcile(false, undefined, true)
        await refreshActivity()
        if (first.value.sourceEpoch !== undefined && first.value.sourceEpoch !== epoch) throw new FollowError("epoch-mismatch")
        connected = true
        await send({ kind: "ready", sessionID: root, rootActive, activity })
        options.onReady?.()
        await summarize()
        next = readNext()
        while (!signal.aborted) {
          if (failure !== undefined) throw failure
          if (dirty) {
            dirty = false
            const pendingOnly = reviewDirty && ![...entries.values()].some((entry) => entry.restart)
            reviewDirty = false
            await reconcile(false, undefined, pendingOnly)
            await refreshOwnership()
            await refreshActivity()
            await summarize()
            continue
          }
          const changed = new Promise<{ kind: "dirty" }>((resolve) => { notify = () => resolve({ kind: "dirty" }) })
          const item = await Promise.race([next.then((result) => ({ kind: "global" as const, result })), changed])
          notify = undefined
          if (signal.aborted) break
          if (item.kind === "dirty") continue
          if (item.result.error !== undefined) throw item.result.error
          if (!item.result.result || item.result.result.done) break
          next = readNext()
          const event = item.result.result.value
          if (event.sourceEpoch !== undefined && event.sourceEpoch !== epoch) continue
          const data = record(event.data)
          if (/^shell\.(created|exited|deleted)$/.test(event.type)) {
            const before = `${rootActive}:${activity}`
            await refreshActivity()
            if (`${rootActive}:${activity}` !== before) await send({ kind: "activity", sessionID: root, rootActive, activity })
            await summarize()
            continue
          }
          if (event.type === "coordination.updated" && followID(data.groupID)) {
            await refreshOwnership(data.groupID)
            await refreshActivity(true)
            await summarize()
            continue
          }
          if (event.type === "coordination.request.escalated" && (scope.has(String(data.rootSessionID)) || scope.has(String(data.sessionID)))) {
            if (!followID(data.requestID) || !followID(data.sessionID) || typeof data.kind !== "string" || !requestKinds.includes(data.kind)) throw new FollowError("invalid-native-data")
            const request = { kind: data.kind, sessionID: data.sessionID, id: data.requestID,
              fingerprint: createHash("sha256").update(JSON.stringify(data.coordinationEscalation)).digest("hex") }
            if (remember(requestSeen, `project-escalation:${key(request)}`)) await send({ ...request, kind: "project-escalation", requestKind: request.kind,
              type: event.type, resolution: "unknown" })
            await reconcile(false, undefined, true)
            continue
          }
          const form = event.type === "form.created" ? record(data.form) : undefined
          const id = form ? form.sessionID : data.sessionID
          if (typeof id === "string" && !scope.has(id) && [...ownership.values()].some((member) => member.sessionID === id) &&
            /^session\.(status|execution\.(started|succeeded|failed|interrupted))$/.test(event.type)) {
            await refreshActivity(true)
            if (event.type === "session.execution.started" || event.type === "session.status" && ["busy", "retry"].includes(String(record(data.status).type))) {
              if (!progressing) activityRevision++
              reconciliation.activity = activityRevision
              progressing = true
              rootActive = true
              activity = "running"
            }
            await summarize()
            continue
          }
          if (!(typeof id === "string" && (scope.has(id) || [...ownership.values()].some((member) => member.sessionID === id))) && !(event.type === "session.created" && typeof data.parentID === "string" && scope.has(data.parentID))) continue
          const [requestKind, phase] = event.type.split(".")
          let usable = false
          if (event.type === "session.deleted" && typeof id === "string" && id !== root) {
            scope.delete(id)
            const entry = entries.get(id)
            if (entry) { entries.delete(id); await stop(entry) }
            await reconcile(false, undefined, true)
            continue
          }
          const retired = typeof id === "string" ? entries.get(id) : undefined
          if (retired && !retired.live && event.durable?.aggregateID === retired.id && event.durable.seq > (retired.after ?? -1)) {
            retired.synced = false
            retired.sync = Promise.withResolvers<void>()
            retired.task = pump(retired).catch((error: unknown) => { failure = error; wake() }).finally(() => {
              if (!retired.synced) retired.sync.reject(failure ?? (signal.aborted ? signal.reason : new ClientError("Transport")))
            })
            await retired.sync.promise
            await retired.task
            if (failure !== undefined) throw failure
            usable = true
          }
          if (["form", "question", "guardrail", "permission"].includes(requestKind!) && typeof id === "string") {
            const asked = phase === "asked" || event.type === "form.created"
            const terminal = ["replied", "cancelled", "timed_out", "rejected"].includes(phase!)
            const requestID = asked ? form ? form.id : data.id : requestKind === "form" ? data.id : data.requestID
            if (followID(requestID) && (asked || terminal)) {
              usable = true
              const observed = identity({ ...data, kind: requestKind!, sessionID: id, id: requestID })
              const request = observed.fingerprint !== undefined || observed.revision !== undefined ? observed
                : [...pending.values()].find((item) => item.kind === requestKind && item.sessionID === id && item.id === requestID) ?? observed
              const requestKey = key(request)
              if (remember(asked ? requestSeen : terminalSeen, requestKey)) {
                const previouslyPending = pending.has(requestKey)
                if (asked) pending.set(requestKey, request)
                else pending.delete(requestKey)
                classify()
                if (!asked || !previouslyPending) await send({ kind: asked ? "request-observed" : phase === "replied" ? "reply-observed" : "request-ended-observed",
                  sessionID: id, id: requestID, requestKind, ...(request.fingerprint === undefined ? {} : { fingerprint: request.fingerprint }), ...(request.revision === undefined ? {} : { revision: request.revision }),
                  resolution: asked ? "unknown" : phase === "replied" ? "reply-observed" : phase as "cancelled" | "timed_out" | "rejected" })
              }
            }
          }
          if (event.type === "session.created" && typeof id === "string" && !scope.has(id)) {
            if (!followID(id) || !id.startsWith("ses")) throw new FollowError("invalid-native-data")
            await reconcile(false, id)
            usable = true
          }
          if (/^session\.review\./.test(event.type)) { await reconcile(false, undefined, true); usable = true }
          if (event.type === "session.status" && typeof id === "string") {
            const status = record(data.status)
            if (status.type === "idle" || ["busy", "retry"].includes(String(status.type)) && settling.has(id)) {
              settling.delete(id); await reconcile(false, undefined, true); await send({ kind: "activity", sessionID: root, rootActive, activity }); usable = true
            } else if (["busy", "retry"].includes(String(status.type))) { await reconcile(false, undefined, true); rootActive = true; activity = pending.size > 0 ? "needs-decision" : "running"; usable = true }
          }
          if (usable) await summarize()
          if (usable && event.sourceEpoch === epoch) globalFailures = 0
        }
      } finally {
        stream.abort()
        try {
          const pendingRead = await next
          if (pendingRead?.error !== undefined && !ownedFollowAbort(pendingRead.error, reading)) throw pendingRead.error
        } finally {
          try { await current.return?.() } catch (error) { if (!ownedFollowAbort(error, reading)) throw error }
        }
      }
      } catch (error) {
        const oversizedWake = error === volatileError && error instanceof ClientError && error.reason === "SseEventTooLarge"
        const resync = error === volatileError && error instanceof V5ClientError && error.status === "resync"
        if (ownedFollowAbort(error, signal) || !transport(error) && !oversizedWake && !resync || failure !== undefined) throw error
        dropped = (oversizedWake || resync) && connected
      } finally { stream.abort() }
      if (signal.aborted) break
      if (!dropped && ++globalFailures >= 10) throw new FollowError("budget-exhausted")
      globalBackoff = dropped ? Math.min(globalBackoff + 1, 4) : globalBackoff + 1
      reconnect = true
    }
    graceful = true
  } catch (error) { if (!ownedFollowAbort(error, signal)) throw error; graceful = true }
  finally {
    clearInterval(heartbeat)
    signal.removeEventListener("abort", aborted)
    local.abort()
    for (const entry of entries.values()) entry.controller.abort()
    await Promise.all([...entries.values()].map(stop))
    await output
    if (graceful && ready && failure === undefined && epoch !== undefined && entries.has(root)) await send({ kind: "closed", sessionID: root, rootActive, activity })
    if (failure !== undefined) throw failure
  }
}
