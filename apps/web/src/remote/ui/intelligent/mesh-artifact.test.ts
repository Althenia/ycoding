import { afterEach, expect, test } from "bun:test"
import { holdMeshes, meshLoads, meshState, meshUsage, parseStl, releaseMeshes, setMeshSource, type MeshSource } from "./mesh-artifact"

test("reads an ASCII STL into positions and bounds and refuses bytes that are not a mesh", () => {
  const ascii = new TextEncoder().encode("solid plate\nfacet normal 0 0 1\nouter loop\nvertex 0 0 0\nvertex 4 0 0\nvertex 0 2 -1\nendloop\nendfacet\nendsolid plate\n")
  expect(parseStl(ascii, "plate@rev")).toEqual({ status: "ready", key: "plate@rev", positions: new Float32Array([0, 0, 0, 4, 0, 0, 0, 2, -1]), min: [0, 0, -1], max: [4, 2, 0] })
  expect(parseStl(new TextEncoder().encode("not a mesh"), "notes@rev")).toEqual({ status: "failed", message: "it is not a readable STL mesh" })
})

function binary(triangles: number, seed = 0) {
  const bytes = new Uint8Array(84 + triangles * 50)
  new DataView(bytes.buffer).setUint32(80, triangles, true)
  const view = new DataView(bytes.buffer)
  for (let t = 0; t < triangles; t++) for (let v = 0; v < 9; v++) view.setFloat32(84 + t * 50 + 12 + v * 4, seed + t + v, true)
  return bytes
}

type Reply = { revision: string; bytes: Uint8Array; gate?: Promise<void>; stall?: Promise<void>; fail?: string }

const probe = { inflight: 0, peakInflight: 0 }

function source(replies: Record<string, Reply>, session = "s1"): MeshSource {
  const reply = (id: string | undefined) => replies[(id ?? "").replace("mesh:", "")]!
  return {
    deviceID: "d1", sessionID: session,
    resolve: async input => {
      const found = reply(input.artifactID)
      await found.gate
      if (found.fail) throw new Error(found.fail)
      return {
        artifactID: input.artifactID ?? "", ownerSessionID: session, displayName: "mesh", resolvedPath: "mesh", kind: "file", mime: "model/stl",
        size: found.bytes.length, modifiedMs: 0, revision: found.revision, status: "ready", actions: [],
      }
    },
    read: async input => {
      const found = reply(input.artifactID)
      probe.inflight++
      probe.peakInflight = Math.max(probe.peakInflight, probe.inflight)
      try {
        if (found.stall && input.offset >= 3 * 1024 * 1024) await found.stall
      } finally {
        probe.inflight--
      }
      return { data: found.bytes.slice(input.offset, input.offset + input.length), size: found.bytes.length }
    },
  }
}

const settle = async () => { for (let i = 0; i < 20; i++) await new Promise(done => setTimeout(done, 0)) }
const ready = (artifact: string) => {
  const state = meshState(artifact)
  return state?.status === "ready" ? state.key : state?.status
}

afterEach(() => setMeshSource(undefined))

test("A to B to A keeps the newer plate even when the first read finishes last", async () => {
  let open!: () => void
  const first = new Promise<void>(done => { open = done })
  const replies: Record<string, Reply> = { plate: { revision: "v1", bytes: binary(2), gate: first }, other: { revision: "o1", bytes: binary(1) } }
  setMeshSource(source(replies))
  const holder = {}
  holdMeshes(holder, ["plate"])
  expect(ready("plate")).toBe("loading")
  await settle()
  holdMeshes(holder, ["other"])
  expect(ready("other")).toBe("loading")
  await settle()
  replies.plate = { revision: "v2", bytes: binary(3) }
  holdMeshes(holder, ["plate"])
  expect(ready("plate")).toBe("loading")
  await settle()
  expect(ready("plate")).toBe("plate@v2")
  open()
  await settle()
  expect(ready("plate")).toBe("plate@v2")
  releaseMeshes(holder)
})

test("a late failure of a superseded read does not replace the current mesh", async () => {
  let fail!: () => void
  const gate = new Promise<void>(done => { fail = done })
  const replies: Record<string, Reply> = { plate: { revision: "v1", bytes: binary(2), gate, fail: "denied" } }
  setMeshSource(source(replies))
  const holder = {}
  holdMeshes(holder, ["plate"])
  ready("plate")
  await settle()
  holdMeshes(holder, [])
  replies.plate = { revision: "v2", bytes: binary(2) }
  holdMeshes(holder, ["plate"])
  ready("plate")
  await settle()
  fail()
  await settle()
  expect(ready("plate")).toBe("plate@v2")
  releaseMeshes(holder)
})

test("a denied read fails only its own artifact", async () => {
  setMeshSource(source({ locked: { revision: "v1", bytes: binary(1), fail: "Session unavailable" }, open: { revision: "v1", bytes: binary(1) } }))
  const holder = {}
  holdMeshes(holder, ["locked", "open"])
  ready("locked")
  ready("open")
  await settle()
  expect(meshState("locked")).toEqual({ status: "failed", message: "Session unavailable" })
  expect(ready("open")).toBe("open@v1")
  releaseMeshes(holder)
})

test("decoded bytes stay within the session budget and are released with their holder", async () => {
  const replies: Record<string, Reply> = {}
  const names = Array.from({ length: 16 }, (_, index) => `m${index}`)
  names.forEach((name, index) => { replies[name] = { revision: "v1", bytes: binary(80_000, index) } })
  setMeshSource(source(replies))
  const holder = {}
  holdMeshes(holder, names)
  names.forEach(ready)
  await settle()
  const states = names.map(name => meshState(name)?.status)
  expect(states.filter(state => state === "ready").length).toBeGreaterThan(0)
  expect(states.filter(state => state === "failed").length).toBeGreaterThan(0)
  expect(meshUsage().session).toBeLessThanOrEqual(32 * 1024 * 1024)
  expect(meshUsage().process).toBeLessThanOrEqual(64 * 1024 * 1024)
  releaseMeshes(holder)
  expect(meshUsage()).toEqual({ session: 0, process: 0 })
})

test("repeated scene switches and a session change leave nothing retained", async () => {
  const replies: Record<string, Reply> = { a: { revision: "v1", bytes: binary(50) }, b: { revision: "v1", bytes: binary(60) } }
  setMeshSource(source(replies))
  const holder = {}
  for (let round = 0; round < 25; round++) {
    holdMeshes(holder, [round % 2 ? "a" : "b"])
    ready(round % 2 ? "a" : "b")
    await settle()
  }
  expect(meshUsage().session).toBe(60 * 9 * 4 * 4)
  setMeshSource(source(replies, "s2"))
  expect(meshUsage()).toEqual({ session: 0, process: 0 })
  releaseMeshes(holder)
})

test("leaving a session and coming back keeps the newer plate when the first read finishes last", async () => {
  let open!: () => void
  const first = new Promise<void>(done => { open = done })
  setMeshSource(source({ plate: { revision: "v1", bytes: binary(2), gate: first } }))
  expect(ready("plate")).toBe("loading")
  await settle()
  setMeshSource(source({ plate: { revision: "x", bytes: binary(1) } }, "s2"))
  setMeshSource(source({ plate: { revision: "v2", bytes: binary(3) } }))
  expect(ready("plate")).toBe("loading")
  await settle()
  open()
  await settle()
  expect(ready("plate")).toBe("plate@v2")
})

test("17 distinct 4 MiB requests stalled at the first read hold bounded buffers, a bounded queue and release everything", async () => {
  const shared = new Uint8Array(4 * 1024 * 1024)
  let open!: () => void
  const stall = new Promise<void>(done => { open = done })
  const names = Array.from({ length: 17 }, (_, index) => `big${index}`)
  const base = source({})
  const stalled: MeshSource = {
    ...base,
    resolve: async input => ({
      artifactID: input.artifactID ?? "", ownerSessionID: "s1", displayName: "m", resolvedPath: "m", kind: "file", mime: "model/stl",
      size: shared.length, modifiedMs: 0, revision: "v1", status: "ready", actions: [],
    }),
    read: async input => { await stall; return { data: shared.slice(input.offset, input.offset + input.length), size: shared.length } },
  }
  setMeshSource(stalled)
  const Native = globalThis.Uint8Array
  const buffers: WeakRef<Uint8Array>[] = []
  let allocated = 0
  globalThis.Uint8Array = new Proxy(Native, {
    construct(target, args, receiver) {
      const made = Reflect.construct(target, args, receiver)
      if (typeof args[0] === "number" && args[0] >= 1024 * 1024) { allocated += args[0]; buffers.push(new WeakRef(made)) }
      return made
    },
  })
  const holder = {}
  try {
    holdMeshes(holder, names)
    names.forEach(ready)
    await settle()
  } finally {
    globalThis.Uint8Array = Native
  }
  const peak = allocated
  expect(peak).toBeLessThan(12 * 1024 * 1024)
  expect(meshLoads().active).toBeLessThanOrEqual(2)
  expect(meshLoads().queued).toBeLessThanOrEqual(32)
  expect(meshLoads().active + meshLoads().queued).toBe(17)
  expect(meshLoads().reserved).toBeLessThanOrEqual(32 * 1024 * 1024)
  releaseMeshes(holder)
  open()
  await settle()
  await settle()
  Bun.gc(true)
  expect(meshLoads()).toEqual({ active: 0, queued: 0, reserved: 0 })
  expect(buffers.filter(ref => ref.deref()).length).toBe(0)
})

test("requests beyond the queue limit fail with an actionable capacity message", async () => {
  let open!: () => void
  const stall = new Promise<void>(done => { open = done })
  const names = Array.from({ length: 40 }, (_, index) => `q${index}`)
  setMeshSource({
    ...source({}),
    resolve: async input => { await stall; return { artifactID: input.artifactID ?? "", ownerSessionID: "s1", displayName: "m", resolvedPath: "m", kind: "file", mime: "model/stl", size: 134, modifiedMs: 0, revision: "v1", status: "ready", actions: [] } },
    read: async input => ({ data: binary(1).slice(input.offset, input.offset + input.length), size: 134 }),
  })
  const holder = {}
  holdMeshes(holder, names)
  names.forEach(ready)
  await settle()
  expect(meshLoads().queued).toBe(32)
  expect(names.map(name => meshState(name)).filter(state => state?.status === "failed" && state.message.includes("close some views")).length).toBe(6)
  open()
  await settle()
  expect(names.filter(name => ready(name) !== "failed").length).toBe(34)
  releaseMeshes(holder)
  expect(meshLoads()).toEqual({ active: 0, queued: 0, reserved: 0 })
})

const countAllocations = () => {
  const Native = globalThis.Uint8Array
  const counted = { raw: 0, floats: 0 }
  const NativeFloats = globalThis.Float32Array
  globalThis.Uint8Array = new Proxy(Native, { construct(target, args, receiver) { if (typeof args[0] === "number" && args[0] >= 1024 * 1024) counted.raw++; return Reflect.construct(target, args, receiver) } })
  globalThis.Float32Array = new Proxy(NativeFloats, { construct(target, args, receiver) { if (typeof args[0] === "number" && args[0] * 4 >= 1024 * 1024) counted.floats++; return Reflect.construct(target, args, receiver) } })
  return { counted, restore() { globalThis.Uint8Array = Native; globalThis.Float32Array = NativeFloats } }
}

test("a binary mesh over the triangle limit fails without allocating decoded positions", () => {
  const header = new Uint8Array(84 + 200_001 * 50)
  new DataView(header.buffer).setUint32(80, 200_001, true)
  const watch = countAllocations()
  const state = parseStl(header, "huge@v1")
  watch.restore()
  expect(state).toEqual({ status: "failed", message: "it has more than 200000 triangles" })
  expect(watch.counted.floats).toBe(0)
})

test("concurrent loads never reserve plus retain more than the session budget and the third big mesh is refused before allocating", async () => {
  const names = Array.from({ length: 6 }, (_, index) => `big${index}`)
  const replies: Record<string, Reply> = {}
  names.forEach((name, index) => { replies[name] = { revision: "v1", bytes: binary(80_000, index) } })
  const base = source(replies)
  let worst = 0
  setMeshSource({ ...base, read: async (input, signal) => { worst = Math.max(worst, meshLoads().reserved + meshUsage().session); return base.read(input, signal) } })
  const watch = countAllocations()
  const holder = {}
  holdMeshes(holder, names)
  names.forEach(ready)
  await settle()
  watch.restore()
  const states = names.map(name => meshState(name)?.status)
  expect(states.filter(state => state === "ready").length).toBe(2)
  expect(states.filter(state => state === "failed").length).toBe(4)
  expect(worst).toBeLessThanOrEqual(32 * 1024 * 1024)
  expect(watch.counted.raw).toBe(2)
  expect(meshUsage().session).toBe(2 * 80_000 * 36 * 4)
  releaseMeshes(holder)
  expect(meshUsage()).toEqual({ session: 0, process: 0 })
  expect(meshLoads()).toEqual({ active: 0, queued: 0, reserved: 0 })
})

test("failed decode, cancellation and replacement release every reservation and retained byte", async () => {
  let open!: () => void
  const gate = new Promise<void>(done => { open = done })
  const replies: Record<string, Reply> = { junk: { revision: "v1", bytes: new Uint8Array(4096).fill(7) }, slow: { revision: "v1", bytes: binary(10), gate }, fine: { revision: "v1", bytes: binary(10) } }
  setMeshSource(source(replies))
  const holder = {}
  holdMeshes(holder, ["junk", "slow", "fine"])
  ;["junk", "slow", "fine"].forEach(ready)
  await settle()
  expect(meshState("junk")).toEqual({ status: "failed", message: "it is not a readable STL mesh" })
  expect(meshLoads().active).toBe(1)
  holdMeshes(holder, ["fine"])
  open()
  await settle()
  expect(meshLoads()).toEqual({ active: 0, queued: 0, reserved: 0 })
  expect(meshUsage().session).toBe(10 * 36 * 4)
  setMeshSource(source(replies, "s2"))
  expect(meshUsage()).toEqual({ session: 0, process: 0 })
  releaseMeshes(holder)
})

test("17 distinct 4 MiB reads stalled on their last chunk reserve before reading, never exceed the budgets and settle at zero", async () => {
  const stall = Promise.withResolvers<void>()
  const bytes = binary(83_884)
  const names = Array.from({ length: 17 }, (_, index) => `last${index}`)
  const replies: Record<string, Reply> = Object.fromEntries(names.map(name => [name, { revision: "v1", bytes, stall: stall.promise }]))
  Object.assign(probe, { inflight: 0, peakInflight: 0 })
  setMeshSource(source(replies))
  const holder = {}
  holdMeshes(holder, names)
  names.forEach(ready)
  await settle()
  expect(probe.inflight).toBeGreaterThan(0)
  expect(probe.inflight).toBeLessThanOrEqual(2)
  expect(meshLoads().reserved).toBeGreaterThanOrEqual(3 * bytes.length)
  expect(meshLoads().reserved).toBeLessThanOrEqual(32 * 1024 * 1024)
  stall.resolve()
  await settle()
  const finished = names.map(name => meshState(name)?.status)
  expect(finished.every(state => state === "ready" || state === "failed")).toBe(true)
  expect(finished.filter(state => state === "ready").length).toBeGreaterThan(0)
  expect(meshUsage().session).toBeLessThanOrEqual(32 * 1024 * 1024)
  expect(meshUsage().process).toBeLessThanOrEqual(64 * 1024 * 1024)
  releaseMeshes(holder)
  expect(meshUsage()).toEqual({ session: 0, process: 0 })
  expect(meshLoads()).toEqual({ active: 0, queued: 0, reserved: 0 })
})

test("a cancelled read that ignores cancellation keeps its reservation and slot until the transport settles", async () => {
  const stall = Promise.withResolvers<void>()
  setMeshSource(source({ plate: { revision: "v1", bytes: binary(83_884), stall: stall.promise } }))
  const holder = {}
  holdMeshes(holder, ["plate"])
  ready("plate")
  await settle()
  const held = meshLoads()
  expect(held.reserved).toBeGreaterThan(0)
  releaseMeshes(holder)
  expect(meshLoads()).toEqual(held)
  stall.resolve()
  await settle()
  expect(meshLoads()).toEqual({ active: 0, queued: 0, reserved: 0 })
  expect(meshUsage()).toEqual({ session: 0, process: 0 })
})

test("A to B to A over a stalled read keeps the stalled reservation until it settles and then retains only the newer plate", async () => {
  const stall = Promise.withResolvers<void>()
  const replies: Record<string, Reply> = { plate: { revision: "v1", bytes: binary(83_884), stall: stall.promise } }
  setMeshSource(source(replies))
  const holder = {}
  holdMeshes(holder, ["plate"])
  ready("plate")
  await settle()
  const stalled = meshLoads().reserved
  expect(stalled).toBeGreaterThan(0)
  holdMeshes(holder, ["other"])
  expect(meshLoads().reserved).toBe(stalled)
  replies.plate = { revision: "v2", bytes: binary(4) }
  holdMeshes(holder, ["plate"])
  ready("plate")
  await settle()
  stall.resolve()
  await settle()
  expect(ready("plate")).toBe("plate@v2")
  expect(meshLoads()).toEqual({ active: 0, queued: 0, reserved: 0 })
  expect(meshUsage().session).toBe(4 * 36 * 4)
  releaseMeshes(holder)
  expect(meshUsage()).toEqual({ session: 0, process: 0 })
})

test("repeated A to B to A cancellation over a stalled transport never exceeds the budgets or the read bound and settles at zero", async () => {
  const stall = Promise.withResolvers<void>()
  const bytes = binary(83_884)
  const replies: Record<string, Reply> = { a: { revision: "v1", bytes, stall: stall.promise }, b: { revision: "v1", bytes, stall: stall.promise } }
  Object.assign(probe, { inflight: 0, peakInflight: 0 })
  setMeshSource(source(replies))
  const holder = {}
  for (let round = 0; round < 24; round++) {
    const artifact = round % 2 ? "a" : "b"
    holdMeshes(holder, [artifact])
    ready(artifact)
    await settle()
    expect(meshLoads().reserved).toBeLessThanOrEqual(32 * 1024 * 1024)
    expect(meshLoads().active).toBeLessThanOrEqual(2)
    expect(probe.inflight).toBeLessThanOrEqual(2)
  }
  expect(probe.peakInflight).toBeLessThanOrEqual(2)
  stall.resolve()
  await settle()
  releaseMeshes(holder)
  await settle()
  expect(probe.inflight).toBe(0)
  expect(meshLoads()).toEqual({ active: 0, queued: 0, reserved: 0 })
  expect(meshUsage()).toEqual({ session: 0, process: 0 })
})

test("the first read of a mesh already has at least three times its size reserved before any buffer is allocated", async () => {
  const bytes = binary(1000)
  const seen: number[] = []
  const base = source({ plate: { revision: "v1", bytes } })
  setMeshSource({ ...base, read: async (input, signal) => { seen.push(meshLoads().reserved); return base.read(input, signal) } })
  const holder = {}
  holdMeshes(holder, ["plate"])
  ready("plate")
  await settle()
  expect(seen.length).toBeGreaterThan(0)
  expect(Math.min(...seen)).toBeGreaterThanOrEqual(3 * bytes.length)
  expect(meshLoads().reserved).toBe(0)
  releaseMeshes(holder)
})
