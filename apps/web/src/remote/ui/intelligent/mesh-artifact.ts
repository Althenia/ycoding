import { createSignal } from "solid-js"
import { createStore } from "solid-js/store"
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

type Load = { readonly controller: AbortController }

const [source, setSource] = createSignal<MeshSource>()
const [states, setStates] = createStore<Record<string, MeshState | undefined>>({})
const loads = new Map<string, Load>()
const sizes = new Map<string, number>()
const holders = new Map<object, ReadonlySet<string>>()

const prefix = (current: MeshSource) => `${current.deviceID}/${current.sessionID}/`

function drop(key: string) {
  loads.get(key)?.controller.abort()
  loads.delete(key)
  sizes.delete(key)
  if (states[key]) setStates(key, undefined)
}

export function setMeshSource(next: MeshSource | undefined) {
  const current = source()
  if (current?.deviceID === next?.deviceID && current?.sessionID === next?.sessionID) return
  new Set([...loads.keys(), ...sizes.keys(), ...Object.keys(states)]).forEach(drop)
  setSource(next)
}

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
      const used = meshUsage()
      if (state.status !== "ready") return setStates(key, state)
      if (used.session + state.positions.byteLength > SESSION_BUDGET || used.process + state.positions.byteLength > PROCESS_BUDGET) {
        return setStates(key, { status: "failed", message: "the decoded meshes of this session already fill the memory budget" })
      }
      sizes.set(key, state.positions.byteLength)
      setStates(key, state)
    }
    queueMicrotask(() => {
      if (loads.get(key) !== started) return
      setStates(key, { status: "loading" })
      void load(current, artifact, started.controller.signal).then(finish, (error: unknown) => finish({ status: "failed", message: error instanceof Error ? error.message : String(error) }))
    })
  }
  return { status: "loading" }
}

async function load(current: MeshSource, artifact: string, signal: AbortSignal): Promise<MeshState> {
  const artifactID = `mesh:${artifact}`
  const resolved = await current.resolve({ deviceID: current.deviceID, sessionID: current.sessionID, artifactID }, signal)
  if (resolved.size > MAX_BYTES) return { status: "failed", message: `it is ${resolved.size} bytes and meshes are limited to ${MAX_BYTES} bytes` }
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
  return parseStl(bytes, `${artifact}@${resolved.revision}`)
}

function coordinates(bytes: Uint8Array): Float32Array | undefined {
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength)
  const count = bytes.length >= 84 ? view.getUint32(80, true) : -1
  if (count >= 0 && bytes.length === 84 + count * 50) {
    return Float32Array.from({ length: count * 9 }, (_, index) => view.getFloat32(84 + Math.floor(index / 9) * 50 + 12 + (index % 9) * 4, true))
  }
  const text = new TextDecoder().decode(bytes)
  if (!/^\s*solid\b/.test(text)) return undefined
  return Float32Array.from([...text.matchAll(/vertex\s+(\S+)\s+(\S+)\s+(\S+)/g)].flatMap(match => [Number(match[1]), Number(match[2]), Number(match[3])]))
}

export function parseStl(bytes: Uint8Array, key: string): MeshState {
  const positions = coordinates(bytes)
  if (!positions || positions.length === 0 || positions.length % 9 !== 0 || !positions.every(Number.isFinite)) return { status: "failed", message: "it is not a readable STL mesh" }
  if (positions.length / 9 > MAX_TRIANGLES) return { status: "failed", message: `it has more than ${MAX_TRIANGLES} triangles` }
  const axis = (index: number, pick: (left: number, right: number) => number) => positions.filter((_, at) => at % 3 === index).reduce((left, right) => pick(left, right))
  return { status: "ready", key, positions, min: [axis(0, Math.min), axis(1, Math.min), axis(2, Math.min)], max: [axis(0, Math.max), axis(1, Math.max), axis(2, Math.max)] }
}
