import { createSignal } from "solid-js"
import { createStore } from "solid-js/store"
import { onAnswerPurge } from "../../answer-purge"
import type { RemoteStore } from "../../store"
import type { Vec3 } from "./geometry"

export type MeshSource = { readonly deviceID: string; readonly sessionID: string; readonly resolve: RemoteStore["resolveArtifact"]; readonly read: RemoteStore["readArtifact"] }
export type MeshState =
  | { readonly status: "loading" }
  | { readonly status: "ready"; readonly key: string; readonly positions: Float32Array; readonly min: Vec3; readonly max: Vec3 }
  | { readonly status: "failed"; readonly message: string }

const MAX_BYTES = 4 * 1024 * 1024
const MAX_TRIANGLES = 200_000
const CHUNK = 1024 * 1024
const SESSION_BUDGET = 32 * 1024 * 1024
const PROCESS_BUDGET = 64 * 1024 * 1024
const MAX_ACTIVE = 2
const MAX_QUEUED = 32

type Load = { readonly controller: AbortController }
type Reservation = { readonly prefix: string; readonly bytes: number }

// A ready mesh keeps its positions plus what the renderer derives from them: vertex normals (1x) and edge lines (at most 2x).
const RETAINED_FACTOR = 4
// Raw bytes, the decoded ASCII text (up to 2x), the decoded positions and their trimmed copy (1x each) can coexist while decoding.
const DECODE_FACTOR = 5

const [source, setSource] = createSignal<MeshSource>()
const [states, setStates] = createStore<Record<string, MeshState | undefined>>({})
const loads = new Map<string, Load>()
const sizes = new Map<string, number>()
const holders = new Map<object, ReadonlySet<string>>()
const reserved = new Map<Load, Reservation>()
const waiting: Array<() => void> = []
const budgetWaiters = new Set<() => void>()
let active = 0

export const meshLoads = () => ({ active, queued: waiting.length, reserved: [...reserved.values()].reduce((sum, item) => sum + item.bytes, 0) })

const wake = () => [...budgetWaiters].forEach(notify => notify())

const fits = (prefix: string, bytes: number) => {
  const held = [...reserved.values()]
  const committed = [...sizes]
  const session = committed.filter(([key]) => key.startsWith(prefix)).reduce((sum, [, size]) => sum + size, 0) + held.filter(item => item.prefix === prefix).reduce((sum, item) => sum + item.bytes, 0)
  const process = committed.reduce((sum, [, size]) => sum + size, 0) + held.reduce((sum, item) => sum + item.bytes, 0)
  return session + bytes <= SESSION_BUDGET && process + bytes <= PROCESS_BUDGET
}

async function reserve(load: Load, prefix: string, bytes: number) {
  const signal = load.controller.signal
  while (!fits(prefix, bytes)) {
    if (reserved.size === 0) throw new Error(full)
    await new Promise<void>((resume, refuse) => {
      const done = () => { signal.removeEventListener("abort", cancel); budgetWaiters.delete(done); resume() }
      const cancel = () => { budgetWaiters.delete(done); refuse(signal.reason) }
      budgetWaiters.add(done)
      signal.addEventListener("abort", cancel, { once: true })
    })
    signal.throwIfAborted()
  }
  reserved.set(load, { prefix, bytes })
}

async function slot(signal: AbortSignal) {
  signal.throwIfAborted()
  if (active < MAX_ACTIVE) {
    active++
    return
  }
  if (waiting.length >= MAX_QUEUED) throw new Error("too many meshes are loading at once; close some views and reopen this one")
  await new Promise<void>((granted, refused) => {
    const grant = () => { signal.removeEventListener("abort", cancel); granted() }
    const cancel = () => { waiting.splice(waiting.indexOf(grant), 1); refused(signal.reason) }
    waiting.push(grant)
    signal.addEventListener("abort", cancel, { once: true })
  })
}

function vacate() {
  const next = waiting.shift()
  if (next) return next()
  active--
}

const prefix = (current: MeshSource) => `${current.deviceID}/${current.sessionID}/`

function drop(key: string) {
  loads.get(key)?.controller.abort()
  loads.delete(key)
  sizes.delete(key)
  if (states[key]) setStates(key, undefined)
  wake()
}

export function setMeshSource(next: MeshSource | undefined) {
  const current = source()
  if (current?.deviceID === next?.deviceID && current?.sessionID === next?.sessionID) return
  new Set([...loads.keys(), ...sizes.keys(), ...Object.keys(states)]).forEach(drop)
  setSource(next)
}

onAnswerPurge((deviceID, sessionID) => {
  const purgedPrefix = `${deviceID}/${sessionID}/`
  new Set([...loads.keys(), ...sizes.keys(), ...Object.keys(states)])
    .forEach(key => { if (key.startsWith(purgedPrefix)) drop(key) })
  const current = source()
  if (current && prefix(current) === purgedPrefix) holders.clear()
})

export function holdMeshes(holder: object, artifacts: Iterable<string>) {
  const next = new Set(artifacts)
  const before = holders.get(holder) ?? new Set<string>()
  if (next.size === 0) holders.delete(holder)
  else holders.set(holder, next)
  const current = source()
  if (!current) return
  const wanted = new Set([...holders.values()].flatMap(set => [...set]))
  before.forEach(artifact => { if (!wanted.has(artifact)) drop(`${prefix(current)}${artifact}`) })
}

export const releaseMeshes = (holder: object) => holdMeshes(holder, [])

export function meshUsage() {
  const current = source()
  const total = [...sizes.values()].reduce((sum, size) => sum + size, 0)
  const session = current ? [...sizes].filter(([key]) => key.startsWith(prefix(current))).reduce((sum, [, size]) => sum + size, 0) : 0
  return { session, process: total }
}

export function meshState(artifact: string): MeshState | undefined {
  const current = source()
  if (!current) return undefined
  const key = `${prefix(current)}${artifact}`
  const known = states[key]
  if (known) return known
  if (!loads.has(key)) {
    const started: Load = { controller: new AbortController() }
    loads.set(key, started)
    const finish = (state: MeshState) => {
      if (loads.get(key) !== started) return
      loads.delete(key)
      setStates(key, state)
    }
    queueMicrotask(() => {
      if (loads.get(key) !== started) return
      setStates(key, { status: "loading" })
      void load(current, key, artifact, started).then(finish, (error: unknown) => finish({ status: "failed", message: error instanceof Error ? error.message : String(error) }))
    })
  }
  return { status: "loading" }
}

async function load(current: MeshSource, key: string, artifact: string, started: Load): Promise<MeshState> {
  const signal = started.controller.signal
  await slot(signal)
  try {
    const artifactID = `mesh:${artifact}`
    const resolved = await current.resolve({ deviceID: current.deviceID, sessionID: current.sessionID, artifactID }, signal)
    signal.throwIfAborted()
    if (resolved.size > MAX_BYTES) return { status: "failed", message: `it is ${resolved.size} bytes and meshes are limited to ${MAX_BYTES} bytes` }
    await reserve(started, prefix(current), resolved.size * DECODE_FACTOR)
    const bytes = new Uint8Array(resolved.size)
    for (let offset = 0; offset < resolved.size; offset += CHUNK) {
      signal.throwIfAborted()
      const chunk = await current.read({
        deviceID: current.deviceID, sessionID: current.sessionID, path: artifact, artifactID, expectedRevision: resolved.revision,
        offset, length: Math.min(CHUNK, resolved.size - offset),
      }, signal)
      bytes.set(chunk.data, offset)
    }
    signal.throwIfAborted()
    const state = parseStl(bytes, `${artifact}@${resolved.revision}`)
    if (state.status === "ready" && loads.get(key) === started) sizes.set(key, state.positions.byteLength * RETAINED_FACTOR)
    return state
  } finally {
    reserved.delete(started)
    wake()
    vacate()
  }
}

const full = "the decoded meshes of this session already fill the memory budget"

function coordinates(bytes: Uint8Array): Float32Array | undefined | "overflow" {
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength)
  const count = bytes.length >= 84 ? view.getUint32(80, true) : -1
  if (count >= 0 && bytes.length === 84 + count * 50) {
    if (count > MAX_TRIANGLES) return "overflow"
    const out = new Float32Array(count * 9)
    for (let index = 0; index < out.length; index++) out[index] = view.getFloat32(84 + Math.floor(index / 9) * 50 + 12 + (index % 9) * 4, true)
    return out
  }
  const text = new TextDecoder().decode(bytes)
  if (!/^\s*solid\b/.test(text)) return undefined
  const out = new Float32Array(Math.min(MAX_TRIANGLES * 9 + 9, Math.ceil(bytes.length / 4)))
  let length = 0
  for (const match of text.matchAll(/vertex\s+(\S+)\s+(\S+)\s+(\S+)/g)) {
    if (length + 3 > out.length) return "overflow"
    for (let at = 1; at <= 3; at++) out[length++] = Number(match[at])
  }
  return out.slice(0, length)
}

export function parseStl(bytes: Uint8Array, key: string): MeshState {
  const positions = coordinates(bytes)
  if (positions === "overflow") return { status: "failed", message: `it has more than ${MAX_TRIANGLES} triangles` }
  if (!positions || positions.length === 0 || positions.length % 9 !== 0 || !positions.every(Number.isFinite)) return { status: "failed", message: "it is not a readable STL mesh" }
  const min: [number, number, number] = [Infinity, Infinity, Infinity]
  const max: [number, number, number] = [-Infinity, -Infinity, -Infinity]
  positions.forEach((value, at) => {
    min[at % 3] = Math.min(min[at % 3]!, value)
    max[at % 3] = Math.max(max[at % 3]!, value)
  })
  return { status: "ready", key, positions, min, max }
}
