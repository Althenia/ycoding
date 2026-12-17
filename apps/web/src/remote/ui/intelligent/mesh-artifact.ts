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

const [source, setSource] = createSignal<MeshSource>()
const [states, setStates] = createStore<Record<string, MeshState | undefined>>({})
const started = new Set<string>()

export function setMeshSource(next: MeshSource | undefined) {
  const current = source()
  if (current?.deviceID === next?.deviceID && current?.sessionID === next?.sessionID) return
  started.clear()
  setStates(Object.fromEntries(Object.keys(states).map(key => [key, undefined])))
  setSource(next)
}

export function meshState(artifact: string): MeshState | undefined {
  const current = source()
  if (!current) return undefined
  const key = `${current.deviceID}/${current.sessionID}/${artifact}`
  const known = states[key]
  if (known) return known
  if (!started.has(key)) {
    started.add(key)
    queueMicrotask(() => {
      setStates(key, { status: "loading" })
      void load(current, artifact).then(state => setStates(key, state), (error: unknown) => setStates(key, { status: "failed", message: error instanceof Error ? error.message : String(error) }))
    })
  }
  return { status: "loading" }
}

async function load(current: MeshSource, artifact: string): Promise<MeshState> {
  const signal = new AbortController().signal
  const artifactID = `mesh:${artifact}`
  const resolved = await current.resolve({ deviceID: current.deviceID, sessionID: current.sessionID, artifactID }, signal)
  if (resolved.size > MAX_BYTES) return { status: "failed", message: `it is ${resolved.size} bytes and meshes are limited to ${MAX_BYTES} bytes` }
  const chunks = await Promise.all(Array.from({ length: Math.ceil(resolved.size / CHUNK) }, (_, index) => current.read({
    deviceID: current.deviceID, sessionID: current.sessionID, path: artifact, artifactID, expectedRevision: resolved.revision,
    offset: index * CHUNK, length: Math.min(CHUNK, resolved.size - index * CHUNK),
  }, signal)))
  const bytes = new Uint8Array(resolved.size)
  chunks.forEach((chunk, index) => bytes.set(chunk.data, index * CHUNK))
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
