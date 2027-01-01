import type { RemoteRequestOutcome } from "../../../shared/src/remote/transport"

export type ScenarioKey = { readonly messageID: string; readonly part: number; readonly blockID: string }
export type ScenarioAction = "save" | "fork" | "restore"
export type ScenarioEntry = {
  readonly id: string
  readonly action: ScenarioAction
  readonly from?: string
  readonly label: string
  readonly revision: number
  readonly content: string
  readonly created: number
}
export type ScenarioBlock = ScenarioKey & { readonly head: number; readonly current?: string; readonly entries: readonly ScenarioEntry[] }
export type ScenarioIndex = Readonly<Record<string, ScenarioBlock>>
export type ScenarioOutcome = "saved" | "count" | "bytes" | "conflict" | "offline" | "stale" | "unknown" | "failed"
export type ScenarioCamera = {
  readonly target: readonly [number, number, number]
  readonly yaw: number
  readonly pitch: number
  readonly distance: number
}
export type ScenarioContent = {
  readonly values: Readonly<Record<string, number | string | boolean>>
  readonly selected?: string | null
  readonly inputs: readonly { readonly id: string; readonly label: string; readonly text: string }[]
  readonly result?: { readonly id: string; readonly label: string; readonly value: string; readonly amount?: number }
  readonly hidden?: readonly string[]
  readonly isolated?: boolean
  readonly explode?: number
  readonly camera?: ScenarioCamera | null
}

const record = (value: unknown): value is Record<string, unknown> => typeof value === "object" && value !== null && !Array.isArray(value)

export const scenarioKey = (key: ScenarioKey) => `${key.messageID}/${key.part}/${key.blockID}`

export const newScenarioID = () => `scn_${crypto.randomUUID().replaceAll("-", "")}`

export function encodeScenarioContent(content: ScenarioContent): string {
  return JSON.stringify(content)
}

const isInput = (value: unknown): value is ScenarioContent["inputs"][number] =>
  record(value) && typeof value.id === "string" && typeof value.label === "string" && typeof value.text === "string"

const isResult = (value: unknown): value is NonNullable<ScenarioContent["result"]> =>
  record(value) && typeof value.id === "string" && typeof value.label === "string" && typeof value.value === "string" &&
  (value.amount === undefined || typeof value.amount === "number" && Number.isFinite(value.amount))

const none = (value: unknown) => value === undefined || value === null
const isFiniteNumber = (value: unknown): value is number => typeof value === "number" && Number.isFinite(value)

export const isScenarioValues = (value: unknown): value is ScenarioContent["values"] =>
  record(value) && Object.values(value).every(entry => typeof entry === "string" || typeof entry === "boolean" || isFiniteNumber(entry))

export const isScenarioHidden = (value: unknown): value is readonly string[] =>
  Array.isArray(value) && value.every(entry => typeof entry === "string")

export const isScenarioExplode = (value: unknown): value is number =>
  isFiniteNumber(value) && value >= 0 && value <= 1

export const isScenarioCamera = (value: unknown): value is ScenarioCamera =>
  record(value) &&
  Array.isArray(value.target) && value.target.length === 3 && value.target.every(isFiniteNumber) &&
  isFiniteNumber(value.yaw) &&
  isFiniteNumber(value.pitch) &&
  isFiniteNumber(value.distance) && value.distance > 0

const copyCamera = (camera: ScenarioCamera): ScenarioCamera => ({
  target: [camera.target[0], camera.target[1], camera.target[2]],
  yaw: camera.yaw,
  pitch: camera.pitch,
  distance: camera.distance,
})

export function decodeScenarioContent(text: string): ScenarioContent | undefined {
  const parsed: unknown = (() => {
    try {
      return JSON.parse(text)
    } catch {
      return undefined
    }
  })()
  if (!record(parsed) || !record(parsed.values)) return undefined
  const values = Object.entries(parsed.values).flatMap(([id, value]) =>
    typeof value === "string" || typeof value === "boolean" || typeof value === "number" && Number.isFinite(value) ? [[id, value] as const] : [])
  if (values.length !== Object.keys(parsed.values).length) return undefined
  if (!none(parsed.inputs) && (!Array.isArray(parsed.inputs) || !parsed.inputs.every(isInput))) return undefined
  if (!none(parsed.selected) && typeof parsed.selected !== "string") return undefined
  if (!none(parsed.result) && !isResult(parsed.result)) return undefined
  if (parsed.hidden !== undefined && !isScenarioHidden(parsed.hidden)) return undefined
  if (parsed.isolated !== undefined && typeof parsed.isolated !== "boolean") return undefined
  if (parsed.explode !== undefined && !isScenarioExplode(parsed.explode)) return undefined
  if (parsed.camera !== undefined && parsed.camera !== null && !isScenarioCamera(parsed.camera)) return undefined
  return {
    values: Object.fromEntries(values),
    ...(parsed.selected === null || typeof parsed.selected === "string" ? { selected: parsed.selected } : {}),
    inputs: Array.isArray(parsed.inputs) ? parsed.inputs.filter(isInput) : values.map(([id, value]) => ({ id, label: id, text: String(value) })),
    ...(isResult(parsed.result) ? { result: parsed.result } : {}),
    ...(parsed.hidden !== undefined ? { hidden: [...parsed.hidden] } : {}),
    ...(parsed.isolated !== undefined ? { isolated: parsed.isolated } : {}),
    ...(parsed.explode !== undefined ? { explode: parsed.explode } : {}),
    ...(parsed.camera === null ? { camera: null } : isScenarioCamera(parsed.camera) ? { camera: copyCamera(parsed.camera) } : {}),
  }
}

export function readScenarioEntry(value: unknown): ScenarioEntry | undefined {
  if (!record(value)) return undefined
  if (typeof value.id !== "string" || typeof value.label !== "string" || typeof value.content !== "string") return undefined
  if (value.action !== "save" && value.action !== "fork" && value.action !== "restore") return undefined
  if (!Number.isInteger(value.revision) || typeof value.revision !== "number" || value.revision < 0) return undefined
  if (typeof value.created !== "number" || !Number.isFinite(value.created)) return undefined
  if (value.from !== undefined && typeof value.from !== "string") return undefined
  return { id: value.id, action: value.action, ...(value.from === undefined ? {} : { from: value.from }), label: value.label, revision: value.revision, content: value.content, created: value.created }
}

function readBlock(value: unknown): ScenarioBlock | undefined {
  if (!record(value) || typeof value.messageID !== "string" || typeof value.blockID !== "string" || typeof value.part !== "number" || typeof value.head !== "number") return undefined
  if (!Array.isArray(value.entries)) return undefined
  const entries = value.entries.flatMap((entry) => readScenarioEntry(entry) ?? [])
  if (entries.length !== value.entries.length || !Number.isInteger(value.part) || !Number.isInteger(value.head)) return undefined
  return { messageID: value.messageID, part: value.part, blockID: value.blockID, head: value.head, ...(typeof value.current === "string" ? { current: value.current } : {}), entries }
}

export function readScenarioBlocks(value: unknown): readonly ScenarioBlock[] {
  const blocks = record(value) ? value.blocks : undefined
  return Array.isArray(blocks) ? blocks.flatMap((block) => readBlock(block) ?? []) : []
}

export function scenarioEntries(index: ScenarioIndex | undefined, key: ScenarioKey): readonly ScenarioEntry[] {
  return index?.[scenarioKey(key)]?.entries ?? []
}

export function applyScenarioEntry(index: ScenarioIndex | undefined, key: ScenarioKey, entry: ScenarioEntry, head: number, current?: string): ScenarioIndex {
  const known = index?.[scenarioKey(key)]
  if (known?.entries.some((saved) => saved.id === entry.id)) return index ?? {}
  const next: ScenarioBlock = {
    ...key,
    head: Math.max(known?.head ?? 0, head),
    ...(head >= (known?.head ?? 0) ? (current === undefined ? {} : { current }) : known?.current === undefined ? {} : { current: known.current }),
    entries: [...(known?.entries ?? []), entry],
  }
  return { ...index, [scenarioKey(key)]: next }
}

export function applyScenarioEvent(index: ScenarioIndex | undefined, data: Record<string, unknown>): ScenarioIndex | undefined {
  const entry = readScenarioEntry(data.entry)
  if (entry === undefined || typeof data.messageID !== "string" || typeof data.blockID !== "string" || typeof data.part !== "number" || typeof data.head !== "number") return index
  return applyScenarioEntry(index, { messageID: data.messageID, part: data.part, blockID: data.blockID }, entry, data.head, typeof data.current === "string" ? data.current : undefined)
}

function mergeBlock(known: ScenarioBlock, listed: ScenarioBlock): ScenarioBlock {
  const authoritative = listed.head >= known.head
  const listedIDs = new Set(listed.entries.map((entry) => entry.id))
  const local = known.entries.filter((entry) => !listedIDs.has(entry.id))
  const entries = authoritative
    ? [...listed.entries, ...local.sort((left, right) => left.created - right.created)]
    : [...listed.entries, ...known.entries.filter((entry) => !listedIDs.has(entry.id))].sort((left, right) => left.created - right.created)
  const current = authoritative ? listed.current ?? known.current : known.current
  return { messageID: known.messageID, part: known.part, blockID: known.blockID, head: Math.max(known.head, listed.head), ...(current === undefined ? {} : { current }), entries }
}

export function replaceScenarios(index: ScenarioIndex | undefined, blocks: readonly ScenarioBlock[]): ScenarioIndex {
  return blocks.reduce<ScenarioIndex>((all, block) => {
    const known = all[scenarioKey(block)]
    return { ...all, [scenarioKey(block)]: known === undefined ? block : mergeBlock(known, block) }
  }, index ?? {})
}

export type ScenarioAck = { readonly entry: ScenarioEntry; readonly head: number; readonly current?: string }

const dataOf = (value: unknown): unknown => (record(value) ? value.data : undefined)

export function readScenarioAck(value: unknown): ScenarioAck | undefined {
  const data = dataOf(value)
  if (!record(data)) return undefined
  const entry = readScenarioEntry(data.entry)
  if (entry === undefined || typeof data.head !== "number" || !Number.isInteger(data.head) || data.head < 1) return undefined
  return { entry, head: data.head, ...(typeof data.current === "string" ? { current: data.current } : {}) }
}

export const readScenarioList = (value: unknown): readonly ScenarioBlock[] => readScenarioBlocks(dataOf(value))

export function scenarioOutcome(outcome: RemoteRequestOutcome): ScenarioOutcome {
  if (outcome.status === "ok") return "saved"
  if (outcome.status === "unavailable") return "offline"
  if (outcome.status === "unknown") return "unknown"
  if (outcome.error.code === "conflict") return "conflict"
  if (outcome.error.message.includes("limit: count")) return "count"
  if (outcome.error.message.includes("limit: bytes")) return "bytes"
  if (outcome.error.message.includes("Scenario head is") || outcome.error.message.includes("different content")) return "conflict"
  return "failed"
}
