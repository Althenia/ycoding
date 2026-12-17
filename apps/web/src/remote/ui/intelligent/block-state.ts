import { createSignal } from "solid-js"
import { createStore, reconcile } from "solid-js/store"
import { browserStorage, readStored, writeStored } from "../../../lib/storage"
import { onAnswerPurge } from "../../answer-purge"
import type { Camera } from "./geometry"

export type Value = number | string | boolean
export type Values = Readonly<Record<string, Value>>
export type Schema = Readonly<Record<string, string>>
export type Reading = { readonly id: string; readonly label: string; readonly value: string; readonly amount?: number }
export type InputText = { readonly id: string; readonly label: string; readonly text: string }
export type Saved = { readonly id: string; readonly label: string; readonly values: Values; readonly revision: number; readonly selected?: string; readonly inputs: readonly InputText[]; readonly result?: Reading }
export type SaveOutcome = "saved" | "count" | "bytes" | "storage"

export type BlockState = {
  readonly selected?: string
  readonly hidden: readonly string[]
  readonly isolated: boolean
  readonly explode: number
  readonly camera?: Camera
  readonly values: Values
  readonly baseline?: Values
  readonly history: readonly Values[]
  readonly saved: readonly Saved[]
  readonly schema?: Schema
  readonly inspect?: number
  readonly viewing?: string
}

type Persisted = Pick<BlockState, "selected" | "values" | "baseline" | "saved" | "schema">
type Owner = { readonly accountID: string; readonly deviceID: string; readonly sessionID: string }

export const BLOCK_STATE_KEY = "ycoding.remote.answer-state.v1"
const LIMIT = 48
export const SAVED_COUNT = 24
export const SAVED_BYTES = 16_384
const blank: BlockState = { hidden: [], isolated: false, explode: 0, values: {}, history: [], saved: [] }
const record = (value: unknown): value is Record<string, unknown> => !!value && typeof value === "object" && !Array.isArray(value)
const isValues = (value: unknown): value is Values => record(value) && Object.values(value).every(entry => ["number", "string", "boolean"].includes(typeof entry))
const isSchema = (value: unknown): value is Schema => record(value) && Object.values(value).every(entry => typeof entry === "string")
const isReading = (value: unknown): value is Reading => record(value) && typeof value.id === "string" && typeof value.label === "string" && typeof value.value === "string" && (value.amount === undefined || typeof value.amount === "number")
const isInputText = (value: unknown): value is InputText => record(value) && typeof value.id === "string" && typeof value.label === "string" && typeof value.text === "string"
const isSaved = (value: unknown): value is Saved => record(value) && typeof value.id === "string" && typeof value.label === "string" && typeof value.revision === "number" && isValues(value.values) && (value.selected === undefined || typeof value.selected === "string") &&
  (value.result === undefined || isReading(value.result)) && (value.inputs === undefined || Array.isArray(value.inputs) && value.inputs.every(isInputText))
const savedEntry = (value: Saved): Saved => ({ ...value, inputs: value.inputs ?? [] })

const decode = (raw: string): Record<string, Persisted> | undefined => {
  const parsed: unknown = JSON.parse(raw)
  if (!record(parsed)) return undefined
  return Object.fromEntries(Object.entries(parsed).flatMap(([scope, entry]) => record(entry) && isValues(entry.values) && Array.isArray(entry.saved)
    ? [[scope, { selected: typeof entry.selected === "string" ? entry.selected : undefined, values: entry.values, baseline: isValues(entry.baseline) ? entry.baseline : undefined, saved: entry.saved.filter(isSaved).map(savedEntry), schema: isSchema(entry.schema) ? entry.schema : undefined }]] : []))
}

let persisted: Record<string, Persisted> = readStored(browserStorage(), BLOCK_STATE_KEY, decode) ?? {}
const [states, setStates] = createStore<Record<string, BlockState | undefined>>({})
const [owner, setOwner] = createSignal<Owner>()
let pending: ReturnType<typeof setTimeout> | undefined

const live = () => Object.entries(states).flatMap(([scope, entry]) => entry ? [[scope, entry] as const] : [])

const flush = (keep: (scope: string) => boolean = () => true) => {
  clearTimeout(pending)
  pending = undefined
  const current = live().filter(entry => keep(entry[0])).map(([scope, entry]) => [scope, { selected: entry.selected, values: entry.values, baseline: entry.baseline, saved: entry.saved, schema: entry.schema }] as const)
  const next = Object.fromEntries(Object.entries({ ...persisted, ...Object.fromEntries(current) }).filter(entry => keep(entry[0])).slice(-LIMIT))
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
  flush(scope => !owned(scope))
  for (const [scope] of live()) if (owned(scope)) setStates(scope, undefined)
})

export function setAnswerOwner(next: Owner | undefined) {
  setOwner(next)
}

export function blockScope(messageID: string, part: number, blockID: string): string {
  const current = owner()
  return [current?.accountID ?? "local", current?.deviceID ?? "local", current?.sessionID ?? "local", messageID, String(part), blockID].map(encodeURIComponent).join("/")
}

export function blockState(scope: string): BlockState {
  return states[scope] ?? (persisted[scope] ? { ...blank, ...persisted[scope] } : blank)
}

export function updateBlock(scope: string, patch: Partial<BlockState>, durable = false) {
  setStates(scope, reconcile({ ...blockState(scope), ...patch }))
  const extra = live().length - LIMIT
  if (extra > 0) {
    flush()
    for (const [old] of live().filter(entry => entry[0] !== scope).slice(0, extra)) setStates(old, undefined)
  }
  if (!durable) return
  clearTimeout(pending)
  pending = setTimeout(() => flush(), 250)
}

export function savedBytes(saved: readonly Saved[]): number {
  return new TextEncoder().encode(JSON.stringify(saved)).length
}

export function saveScenario(scope: string, entry: Saved): SaveOutcome {
  const before = blockState(scope)
  const saved = [...before.saved, entry]
  if (saved.length > SAVED_COUNT) return "count"
  if (savedBytes(saved) > SAVED_BYTES) return "bytes"
  return commitBlock(scope, { saved }) ? "saved" : "storage"
}

export function commitBlock(scope: string, patch: Partial<BlockState>): boolean {
  const before = blockState(scope)
  updateBlock(scope, patch)
  if (flush()) return true
  setStates(scope, reconcile(before))
  return false
}
