import { createSignal } from "solid-js"
import { createStore, reconcile } from "solid-js/store"
import { browserStorage, readStored, writeStored } from "../../../lib/storage"
import { onAnswerPurge } from "../../answer-purge"
import { isScenarioCamera, isScenarioExplode, isScenarioHidden, isScenarioValues, type ScenarioOutcome } from "../../scenario-sync"
import type { Camera } from "./geometry"

export type Value = number | string | boolean
export type Values = Readonly<Record<string, Value>>
export type Schema = Readonly<Record<string, string>>
export type Reading = { readonly id: string; readonly label: string; readonly value: string; readonly amount?: number }
export type InputText = { readonly id: string; readonly label: string; readonly text: string }
export type Saved = {
  readonly id: string
  readonly label: string
  readonly values: Values
  readonly revision: number
  readonly selected?: string | null
  readonly hidden?: readonly string[]
  readonly isolated?: boolean
  readonly explode?: number
  readonly camera?: Camera | null
  readonly inputs: readonly InputText[]
  readonly result?: Reading
  readonly from?: string
  readonly action?: "save" | "fork" | "restore"
}
export type SaveOutcome = ScenarioOutcome

export type BlockState = {
  readonly selected?: string
  readonly hidden: readonly string[]
  readonly isolated: boolean
  readonly explode: number
  readonly camera?: Camera
  readonly values: Values
  readonly baseline?: Values
  readonly history: readonly Values[]
  readonly schema?: Schema
  readonly inspect?: number
  readonly viewing?: string
}

type Persisted = Pick<BlockState, "selected" | "values" | "baseline" | "schema"> & Partial<Pick<BlockState, "hidden" | "isolated" | "explode" | "camera">>
type Owner = { readonly sourceEpoch?: string; readonly accountID: string; readonly deviceID: string; readonly sessionID: string }

export const BLOCK_STATE_KEY = "ycoding.remote.answer-state.v1"
export const LEGACY_SAVED_KEY = "ycoding.remote.answer-state.legacy-saved.v1"
const LIMIT = 48
const blank = (): BlockState => ({ hidden: [], isolated: false, explode: 1, values: {}, history: [] })
const record = (value: unknown): value is Record<string, unknown> => !!value && typeof value === "object" && !Array.isArray(value)
const isSchema = (value: unknown): value is Schema => record(value) && Object.values(value).every(entry => typeof entry === "string")

const decode = (raw: string): Record<string, Persisted> | undefined => {
  const parsed: unknown = JSON.parse(raw)
  if (!record(parsed)) return undefined
  return Object.fromEntries(Object.entries(parsed).flatMap(([scope, entry]) => {
    if (!record(entry) || !isScenarioValues(entry.values)) return []
    if (entry.selected !== undefined && entry.selected !== null && typeof entry.selected !== "string") return []
    if (entry.hidden !== undefined && !isScenarioHidden(entry.hidden)) return []
    if (entry.isolated !== undefined && typeof entry.isolated !== "boolean") return []
    if (entry.explode !== undefined && !isScenarioExplode(entry.explode)) return []
    if (entry.camera !== undefined && entry.camera !== null && !isScenarioCamera(entry.camera)) return []
    return [[scope, {
      selected: typeof entry.selected === "string" ? entry.selected : undefined,
      values: entry.values,
      baseline: isScenarioValues(entry.baseline) ? entry.baseline : undefined,
      schema: isSchema(entry.schema) ? entry.schema : undefined,
      ...(entry.hidden !== undefined ? { hidden: [...entry.hidden] } : {}),
      ...(entry.isolated !== undefined ? { isolated: entry.isolated } : {}),
      ...(entry.explode !== undefined ? { explode: entry.explode } : {}),
      ...(isScenarioCamera(entry.camera) ? { camera: { ...entry.camera, target: [...entry.camera.target] as [number, number, number] } } : {}),
    }]]
  }))
}

const decodeLegacy = (raw: string): Record<string, readonly unknown[]> | undefined => {
  const parsed: unknown = JSON.parse(raw)
  if (!record(parsed)) return undefined
  return Object.fromEntries(Object.entries(parsed).flatMap(([scope, entry]) => record(entry) && Array.isArray(entry.saved) && entry.saved.length ? [[scope, entry.saved as readonly unknown[]]]
    : Array.isArray(entry) && entry.length ? [[scope, entry as readonly unknown[]]] : []))
}

let persisted: Record<string, Persisted> = readStored(browserStorage(), BLOCK_STATE_KEY, decode) ?? {}
let legacy: Record<string, readonly unknown[]> = { ...readStored(browserStorage(), BLOCK_STATE_KEY, decodeLegacy), ...readStored(browserStorage(), LEGACY_SAVED_KEY, decodeLegacy) }
const writeLegacy = () => writeStored(browserStorage(), LEGACY_SAVED_KEY, JSON.stringify(legacy))
let legacyDurable = Object.keys(legacy).length === 0 || writeLegacy()

export const legacySaved = (scope: string): readonly unknown[] => legacy[scope] ?? []
const [states, setStates] = createStore<Record<string, BlockState | undefined>>({})
const [owner, setOwner] = createSignal<Owner>()
let pending: ReturnType<typeof setTimeout> | undefined

const live = () => Object.entries(states).flatMap(([scope, entry]) => entry ? [[scope, entry] as const] : [])

const flush = (keep: (scope: string) => boolean = () => true) => {
  clearTimeout(pending)
  pending = undefined
  const current = live().filter(entry => keep(entry[0])).map(([scope, entry]) => [scope, {
    selected: entry.selected,
    values: entry.values,
    baseline: entry.baseline,
    schema: entry.schema,
    ...(entry.hidden.length > 0 ? { hidden: [...entry.hidden] } : {}),
    ...(entry.isolated ? { isolated: true } : {}),
    ...(entry.explode !== 1 ? { explode: entry.explode } : {}),
    ...(entry.camera !== undefined ? { camera: { ...entry.camera, target: [...entry.camera.target] as [number, number, number] } } : {}),
  }] as const)
  legacyDurable ||= writeLegacy()
  const entries = Object.entries({ ...persisted, ...Object.fromEntries(current) }).filter(entry => keep(entry[0]))
  const kept = (scope: string) => !legacyDurable && legacy[scope] !== undefined
  const held = legacyDurable ? [] : Object.entries(legacy).filter(([scope]) => keep(scope) && !entries.some(entry => entry[0] === scope)).map(([scope]) => [scope, { values: {} } as Persisted] as const)
  const all = [...entries, ...held].map(([scope, entry]) => [scope, kept(scope) ? { ...entry, saved: legacy[scope] } : entry] as const)
  const next = Object.fromEntries([...all.filter(entry => kept(entry[0])), ...all.filter(entry => !kept(entry[0])).slice(-LIMIT)])
  const written = writeStored(browserStorage(), BLOCK_STATE_KEY, JSON.stringify(next))
  if (written) persisted = next
  return written
}

const flushPending = () => {
  if (pending !== undefined) flush()
}
globalThis.addEventListener?.("pagehide", flushPending)
globalThis.document?.addEventListener("visibilitychange", () => {
  if (document.visibilityState === "hidden") flushPending()
})

const segments = (scope: string) => scope.split("/").map(decodeURIComponent)

onAnswerPurge((deviceID, sessionID) => {
  const owned = (scope: string) => segments(scope)[1] === deviceID && segments(scope)[2] === sessionID
  legacy = Object.fromEntries(Object.entries(legacy).filter(([scope]) => !owned(scope)))
  legacyDurable = writeLegacy()
  flush(scope => !owned(scope))
  for (const [scope] of live()) if (owned(scope)) setStates(scope, undefined)
  for (const scope of seededSelections) if (owned(scope)) seededSelections.delete(scope)
})

export const answerOwner = owner

export function setAnswerOwner(next: Owner | undefined) {
  setOwner(next)
}

export function blockScope(messageID: string, part: number, blockID: string): string {
  const current = owner()
  return [current?.accountID ?? "local", current?.deviceID ?? "local", current?.sessionID ?? "local", messageID, String(part), blockID].map(encodeURIComponent).join("/")
}

export function blockState(scope: string): BlockState {
  return states[scope] ?? (persisted[scope] ? { ...blank(), ...persisted[scope] } : blank())
}

export function updateBlock(scope: string, patch: Partial<BlockState>, durable = false) {
  setStates(scope, reconcile({ ...blockState(scope), ...patch }))
  const extra = live().length - LIMIT
  if (extra > 0) {
    flush()
    for (const [old] of live().filter(entry => entry[0] !== scope).slice(0, extra)) {
      setStates(old, undefined)
      seededSelections.delete(old)
    }
  }
  if (!durable) return
  clearTimeout(pending)
  pending = setTimeout(() => flush(), 250)
}

const seededSelections = new Set<string>()

export function seedSelection(scope: string, part: string | undefined, assembled = false) {
  if (seededSelections.has(scope) || persisted[scope] !== undefined) return
  seededSelections.add(scope)
  const current = blockState(scope)
  updateBlock(scope, { selected: current.selected ?? part, explode: assembled ? 0 : current.explode })
}

function cloneState(entry: BlockState): BlockState {
  return {
    ...entry,
    hidden: [...entry.hidden],
    values: { ...entry.values },
    ...(entry.baseline ? { baseline: { ...entry.baseline } } : {}),
    ...(entry.schema ? { schema: { ...entry.schema } } : {}),
    ...(entry.camera ? { camera: { ...entry.camera, target: [...entry.camera.target] as [number, number, number] } } : {}),
    history: entry.history.map(item => ({ ...item })),
  }
}

export function commitBlock(scope: string, patch: Partial<BlockState>): boolean {
  const before = cloneState(blockState(scope))
  updateBlock(scope, patch)
  if (flush()) return true
  setStates(scope, reconcile(before))
  return false
}
