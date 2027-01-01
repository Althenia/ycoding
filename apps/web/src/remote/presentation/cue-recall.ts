import { escapeDisplayText } from "./tool-display"

export type RecallMethod = "explicit" | "cue" | "exact" | "bm25" | "semantic" | "rrf"
export type RecallStage = "candidate" | "rejected" | "selected" | "injected" | "restored"
export type RecallKind = "memory" | "skill"
export type RecallOutcome = "injected" | "abstained" | "restored"

export type RecallCue = {
  readonly id: string
  readonly kind: string
  readonly subject?: string
}

const routes = ["exact", "skipped", "unavailable", "pending", "missing", "failed", "evicted", "below_threshold", "measured", "semantic", "fused", "excluded"] as const

export type RecallItem = {
  readonly kind: RecallKind
  readonly id: string
  readonly stage: RecallStage
  readonly method: RecallMethod
  readonly scores?: {
    readonly bm25?: number
    readonly semantic?: number
    readonly rrf?: number
    readonly rank?: number
    readonly bm25Rank?: number
    readonly semanticRank?: number
    readonly exactRank?: number
    readonly startByte?: number
    readonly endByte?: number
    readonly chunk?: string
    readonly digest?: string
    readonly decision?: (typeof routes)[number]
  }
  readonly reason: string
  readonly rejection?: string
  readonly source: { readonly id: string; readonly revision: string }
  readonly okf?: {
    readonly type: string
    readonly trust: string
    readonly freshness: string
    readonly lifecycle: string
  }
  readonly tokens?: number
}

export type RecallEntry = {
  readonly id: string
  readonly key: string
  readonly created: number
  readonly trigger: string
  readonly cueID?: string
  readonly cue?: RecallCue
  readonly methods: readonly RecallMethod[]
  readonly outcome: RecallOutcome
  readonly abstention?: string
  readonly items: readonly RecallItem[]
  readonly elapsedMs: number
  readonly injectedTokens: number
  readonly budgetTokens?: number
}

export type RecallState = {
  readonly leftOut?: boolean
  readonly olderMissing?: boolean
  readonly whole?: boolean
  readonly cues: Readonly<Record<string, RecallCue & { readonly created?: number }>>
  readonly entries: readonly RecallEntry[]
}

export const emptyRecall: RecallState = { cues: {}, entries: [] }

export type RecallRow = { readonly label: string; readonly value: string }

export type RecallTarget = {
  readonly kind: RecallKind
  readonly id: string
  readonly sourceID: string
  readonly revision: string
}

export type RecallItemDetail = {
  readonly title: string
  readonly rows: readonly RecallRow[]
  readonly target: RecallTarget
}

export type RecallDetails = {
  readonly header: readonly RecallRow[]
  readonly items: readonly RecallItemDetail[]
  readonly withheld: readonly RecallItemDetail[]
  readonly counts: { readonly candidates: number; readonly selected: number; readonly injected: number }
}

export type RecallSummary = {
  readonly label: string
  readonly title: string
  readonly meta: string
  readonly memories: number
  readonly skills: number
  readonly elapsed: string
  readonly tokens: string
}

const methods: readonly string[] = ["explicit", "cue", "exact", "bm25", "semantic", "rrf"]
const stages: readonly string[] = ["candidate", "rejected", "selected", "injected", "restored"]
const delivered = new Set<RecallStage>(["injected", "restored"])
const chosen = new Set<RecallStage>(["selected", "injected", "restored"])
const cueLimit = 256
export const recallEntryLimit = 20_000

const record = (value: unknown): Record<string, unknown> | undefined =>
  typeof value === "object" && value !== null && !Array.isArray(value) ? (value as Record<string, unknown>) : undefined
const text = (value: unknown) => (typeof value === "string" && value.length > 0 ? value : undefined)
const count = (value: unknown) => (typeof value === "number" && Number.isFinite(value) && value >= 0 ? value : undefined)
const finite = (value: unknown) => (typeof value === "number" && Number.isFinite(value) ? value : undefined)

const integer = (value: unknown, minimum: number): value is number =>
  typeof value === "number" && Number.isSafeInteger(value) && value >= minimum

const hexDigest = (value: unknown): value is string => typeof value === "string" && /^[0-9a-f]{64}$/.test(value)

function readScores(value: unknown): RecallItem["scores"] {
  const scores = record(value)
  if (!scores) return undefined
  const bm25 = finite(scores.bm25)
  const semantic = finite(scores.semantic)
  const rrf = finite(scores.rrf)
  const bm25Rank = bm25 !== undefined && integer(scores.bm25Rank, 1) ? scores.bm25Rank : undefined
  const semanticRank = semantic !== undefined && integer(scores.semanticRank, 1) ? scores.semanticRank : undefined
  const decision = routes.find(route => route === scores.decision &&
    (route !== "semantic" || semanticRank !== undefined) &&
    (route !== "fused" || rrf !== undefined && semanticRank !== undefined && bm25Rank !== undefined))
  const chunk = hexDigest(scores.chunk) ? scores.chunk : undefined
  const passage = chunk && hexDigest(scores.digest) && integer(scores.startByte, 0) && integer(scores.endByte, 1) && scores.startByte < scores.endByte
    ? { startByte: scores.startByte, endByte: scores.endByte, digest: scores.digest }
    : undefined
  const read = {
    ...(bm25 !== undefined && { bm25 }),
    ...(semantic !== undefined && { semantic }),
    ...(rrf !== undefined && { rrf }),
    ...(integer(scores.rank, 0) && { rank: scores.rank }),
    ...(bm25Rank !== undefined && { bm25Rank }),
    ...(semanticRank !== undefined && { semanticRank }),
    ...(integer(scores.exactRank, 1) && { exactRank: scores.exactRank }),
    ...(chunk && { chunk }),
    ...(decision && { decision }),
    ...passage,
  }
  return Object.keys(read).length === 0 ? undefined : read
}

function readItem(value: unknown): RecallItem | undefined {
  const item = record(value)
  const id = text(item?.id)
  const stage = text(item?.stage)
  const method = text(item?.method)
  const source = record(item?.source)
  const sourceID = text(source?.id)
  const revision = text(source?.revision)
  if (!item || !id || !sourceID || !revision) return undefined
  if (item.kind !== "memory" && item.kind !== "skill") return undefined
  if (!stage || !stages.includes(stage) || !method || !methods.includes(method)) return undefined
  const okf = record(item.okf)
  const scores = readScores(item.scores)
  return {
    kind: item.kind,
    id,
    stage: stage as RecallStage,
    method: method as RecallMethod,
    ...(scores ? { scores } : {}),
    reason: typeof item.reason === "string" ? item.reason : "",
    ...(text(item.rejection) ? { rejection: text(item.rejection)! } : {}),
    source: { id: sourceID, revision },
    ...(okf && text(okf.type) && text(okf.trust) && text(okf.freshness) && text(okf.lifecycle)
      ? { okf: { type: text(okf.type)!, trust: text(okf.trust)!, freshness: text(okf.freshness)!, lifecycle: text(okf.lifecycle)! } }
      : {}),
    ...(count(item.tokens) === undefined ? {} : { tokens: count(item.tokens)! }),
  }
}

function readCue(data: Record<string, unknown>): RecallCue | undefined {
  const id = text(data.cueID)
  const kind = text(data.kind)
  if (!id || !kind) return undefined
  return { id, kind, ...(text(data.subject) ? { subject: text(data.subject)! } : {}) }
}

function readRecall(event: Record<string, unknown>, data: Record<string, unknown>): RecallEntry | undefined {
  const id = text(event.id)
  const key = text(data.key)
  const trigger = text(data.trigger)
  const outcome = text(data.outcome)
  const elapsedMs = count(data.elapsedMs)
  const injectedTokens = count(data.injectedTokens)
  if (!id || !key || !trigger || elapsedMs === undefined || injectedTokens === undefined) return undefined
  if (outcome !== "injected" && outcome !== "abstained" && outcome !== "restored") return undefined
  if (typeof event.created !== "number" || !Array.isArray(data.items) || !Array.isArray(data.methods)) return undefined
  const cueID = text(data.cueID)
  return {
    id,
    key,
    created: event.created,
    trigger,
    ...(cueID === undefined ? {} : { cueID }),
    methods: data.methods.filter((method): method is RecallMethod => typeof method === "string" && methods.includes(method)),
    outcome,
    ...(text(data.abstention) ? { abstention: text(data.abstention)! } : {}),
    items: data.items.flatMap((item) => readItem(item) ?? []),
    elapsedMs,
    injectedTokens,
    ...(count(data.budgetTokens) === undefined ? {} : { budgetTokens: count(data.budgetTokens)! }),
  }
}

export function foldRecallEvents(events: readonly unknown[], state: RecallState = emptyRecall): RecallState {
  const cues = new Map(Object.entries(state.cues))
  const added: RecallEntry[] = []
  let cued = false
  let leftOut = state.leftOut === true
  let olderMissing = state.olderMissing === true
  let whole = state.whole === true
  for (const value of events) {
    const event = record(value)
    if (event?.type === "session.recall.older_left_out") leftOut = true
    if (event?.type === "session.recall.older_missing") olderMissing = true
    if (event?.type === "session.recall.older_reading") whole = false
    if (event?.type === "session.recall.older_read") {
      olderMissing = false
      whole = true
    }
    const data = record(event?.data)
    if (!event || !data) continue
    if (event.type === "session.cue.detected") {
      const cue = readCue(data)
      if (!cue) continue
      cues.set(cue.id, { ...cue, ...(typeof event.created === "number" ? { created: event.created } : {}) })
      cued = true
      continue
    }
    if (event.type !== "session.recall.recorded") continue
    const entry = readRecall(event, data)
    if (entry) added.push(entry)
  }
  const missingChanged = olderMissing !== (state.olderMissing === true)
  if (added.length === 0 && !cued && !missingChanged && whole === (state.whole === true) && leftOut === (state.leftOut === true)) return state
  const known = new Map(state.entries.flatMap((entry) => (entry.cue ? [[entry.cue.id, entry.cue] as const] : [])))
  const withCue = (entry: RecallEntry) => {
    if (entry.cue || entry.cueID === undefined) return entry
    const found = cues.get(entry.cueID)
    const cue = found ? { id: found.id, kind: found.kind, ...(found.subject ? { subject: found.subject } : {}) } : known.get(entry.cueID)
    return cue ? { ...entry, cue } : entry
  }
  const next = cued ? Object.fromEntries(newestCues([...cues.values()]).map((cue) => [cue.id, cue])) : state.cues
  const flags = { ...(leftOut ? { leftOut } : {}), ...(olderMissing ? { olderMissing } : {}), ...(whole ? { whole } : {}) }
  if (added.length === 0) {
    const attached = state.entries.map(withCue)
    const same = attached.every((entry, index) => entry === state.entries[index])
    return { ...flags, cues: next, entries: same ? state.entries : attached }
  }
  const ids = new Set<string>()
  const keys = new Set<string>()
  const entries = [...state.entries, ...added]
    .reverse()
    .filter((entry) => {
      const fresh = !ids.has(entry.id) && !keys.has(entry.key)
      ids.add(entry.id)
      keys.add(entry.key)
      return fresh
    })
    .map(withCue)
    .sort((a, b) => a.created - b.created || a.id.localeCompare(b.id))
  if (entries.length > recallEntryLimit) return { ...flags, leftOut: true, cues: next, entries: entries.slice(-recallEntryLimit) }
  return { ...flags, cues: next, entries }
}

const newestCues = (cues: (RecallCue & { readonly created?: number })[]) =>
  cues.length <= cueLimit ? cues : cues.sort((a, b) => (a.created ?? 0) - (b.created ?? 0)).slice(-cueLimit)

export function recallNotice(state: RecallState) {
  return recallReading(state) ?? (state.leftOut ? "Older recalls are not listed here." : undefined)
}

export function recallReading(state: RecallState) {
  const held = state.entries.filter((entry) => entry.outcome !== "abstained" || entry.cue !== undefined).length
  if (state.olderMissing) return held ? "Some recalls could not be read." : "Recalls could not be read"
  if (state.whole) return undefined
  return held ? `Still loading recalls · ${held} so far` : "Recalls are still loading"
}

export function recallHint(state: RecallState) {
  const entries = state.entries.length
  const cues = Object.keys(state.cues).length
  const counts = entries ? `${plural(entries, "recall event", "recall events")} · ${plural(cues, "cue", "cues")}` : undefined
  const reading = recallReading(state)
  if (!reading) return counts ?? "No recall events recorded in this session yet."
  return state.olderMissing && counts ? `${counts} · ${reading}` : reading
}

export const foldRecallEvent = (state: RecallState, value: unknown) => foldRecallEvents([value], state)

export const recallVisible = (entry: RecallEntry) =>
  entry.outcome === "abstained" ? entry.cue !== undefined : entry.outcome !== "restored" && entry.items.some((item) => delivered.has(item.stage))

const plural = (amount: number, singular: string, many: string) => `${amount} ${amount === 1 ? singular : many}`

const formatElapsed = (ms: number) => (ms < 1000 ? `${Math.round(ms)} ms` : `${(ms / 1000).toFixed(1)} s`)

const shownNames = 3

const cueName = (kind: string) => (kind === "tool_error" ? "tool error" : kind === "path" ? "file path" : kind)

const reasonName = (reason: string) => (reason === "tool-error" ? "tool error" : reason === "path" ? "file path" : reason)

const cueLabel = (cue: RecallCue) => [cueName(cue.kind), cue.subject].filter(Boolean).join(cue.kind === "tool_error" ? " in " : " ")

const nothingShownReasons: Readonly<Record<string, string>> = {
  denied: "no permission",
  below_threshold: "too little evidence",
  out_of_budget: "no space",
  explicit_unavailable: "the requested item is unavailable",
  offline: "offline",
}

export const recallNothingShown = (entry: RecallEntry) =>
  entry.outcome === "abstained" && entry.cue === undefined && entry.cueID === undefined
    ? `Nothing shown: ${nothingShownReasons[entry.abstention ?? ""] ?? "no hit"}`
    : undefined

const explicitReuse = (entry: RecallEntry) =>
  entry.outcome === "abstained" && entry.trigger === "explicit" && entry.items.length > 0 &&
  entry.items.every((item) => item.kind === "skill" && item.rejection === "duplicate")

function outcomeTitle(entry: RecallEntry, injected: readonly RecallItem[], memories: number, skills: number) {
  if (explicitReuse(entry)) return "Already present"
  if (entry.outcome === "abstained")
    return entry.abstention && entry.abstention !== "no_match" ? `No match (${entry.abstention.replaceAll("_", " ")})` : "No match"
  const parts = [
    ...(memories > 0 ? [plural(memories, "memory", "memories")] : []),
    ...(skills > 0 ? [plural(skills, "skill", "skills")] : []),
  ]
  const ordered = [...injected.filter((item) => item.kind === "memory"), ...injected.filter((item) => item.kind === "skill")]
  const names = ordered.slice(0, shownNames).map((item) => item.id)
  const more = ordered.length > shownNames ? ` +${ordered.length - shownNames} more` : ""
  const verb = entry.outcome === "restored" ? "Restored" : entry.trigger === "explicit" ? "Loaded" : "Recalled"
  return parts.length > 0 ? `${verb} ${parts.join(" · ")}: ${names.join(", ")}${more}` : verb
}

export function recallSummary(entry: RecallEntry): RecallSummary {
  const injected = entry.items.filter((item) => delivered.has(item.stage))
  const memories = injected.filter((item) => item.kind === "memory").length
  const skills = injected.filter((item) => item.kind === "skill").length
  const elapsed = formatElapsed(entry.elapsedMs)
  const tokens = `~${plural(entry.injectedTokens, "token", "tokens")}`
  const outcome = outcomeTitle(entry, injected, memories, skills)
  const title = escapeDisplayText(entry.cue ? `${outcome} · ${cueLabel(entry.cue)}` : outcome)
  const meta = `${elapsed} · ${tokens}`
  return { label: `${title} · ${meta}`, title, meta, memories, skills, elapsed, tokens }
}

function relevance(item: RecallItem) {
  const scores = item.scores
  if (!scores) return undefined
  const parts = [
    scores.bm25 === undefined ? undefined : `bm25 ${scores.bm25}`,
    scores.semantic === undefined ? undefined : `semantic ${scores.semantic}`,
    scores.rrf === undefined ? undefined : `rrf ${scores.rrf}`,
    scores.rank === undefined ? undefined : `rank ${scores.rank + 1}`,
  ].filter(Boolean)
  return parts.join(" · ") || undefined
}

function sourceRanks(scores: RecallItem["scores"]) {
  if (!scores) return undefined
  return [
    scores.bm25Rank === undefined ? undefined : `BM25 ${scores.bm25Rank}`,
    scores.semanticRank === undefined ? undefined : `semantic ${scores.semanticRank}`,
    scores.exactRank === undefined ? undefined : `exact ${scores.exactRank}`,
  ].filter(Boolean).join(" · ") || undefined
}

function itemDetail(item: RecallItem, withheld: boolean): RecallItemDetail {
  const outcome = item.kind === "skill" && item.rejection === "duplicate"
    ? "already present"
    : [item.stage, item.rejection?.replaceAll("_", " ")].filter(Boolean).join(" · ")
  const rows: [string, string | undefined][] = [
    ["outcome", withheld ? outcome : undefined],
    ["method", item.method],
    ["route", item.scores?.decision?.replaceAll("_", " ")],
    ["relevance", relevance(item)],
    ["source ranks", sourceRanks(item.scores)],
    ["reason", item.reason ? reasonName(item.reason) : undefined],
    ["source", `${item.source.id} @ ${item.source.revision}`],
    ["chunk", item.scores?.chunk],
    ["digest", item.scores?.digest],
    ["UTF-8 bytes", item.scores?.startByte !== undefined && item.scores.endByte !== undefined
      ? `[${item.scores.startByte}, ${item.scores.endByte})` : undefined],
    ["type", item.okf?.type],
    ["trust", item.okf?.trust],
    ["freshness", item.okf?.freshness],
    ["lifecycle", item.okf?.lifecycle],
    ["tokens", item.tokens === undefined ? undefined : `~${item.tokens}`],
  ]
  return {
    title: escapeDisplayText(`${item.kind} ${item.id}`),
    rows: rows.flatMap(([label, value]) => (value === undefined ? [] : [{ label, value: escapeDisplayText(value) }])),
    target: { kind: item.kind, id: item.id, sourceID: item.source.id, revision: item.source.revision },
  }
}

export function recallDetails(entry: RecallEntry): RecallDetails {
  const cue = entry.cue ? [cueName(entry.cue.kind), entry.cue.subject].filter(Boolean).join(" · ") : undefined
  const used = entry.methods.join(", ")
  const header: [string, string | undefined][] = [
    ["outcome", explicitReuse(entry) ? "already present" : entry.outcome === "abstained" ? ["no match", entry.abstention].filter(Boolean).join(" · ") : undefined],
    ["trigger", entry.trigger],
    ["cue", cue],
    ["method", used || undefined],
    ["budget", entry.budgetTokens === undefined || entry.trigger === "explicit" ? undefined : `${entry.injectedTokens} of ${entry.budgetTokens} tokens`],
  ]
  return {
    header: header.flatMap(([label, value]) => (value === undefined ? [] : [{ label, value: escapeDisplayText(value) }])),
    items: entry.items.filter((item) => delivered.has(item.stage)).map((item) => itemDetail(item, false)),
    withheld: entry.items.filter((item) => !delivered.has(item.stage)).map((item) => itemDetail(item, true)),
    counts: {
      candidates: entry.items.length,
      selected: entry.items.filter((item) => chosen.has(item.stage)).length,
      injected: entry.items.filter((item) => delivered.has(item.stage)).length,
    },
  }
}
