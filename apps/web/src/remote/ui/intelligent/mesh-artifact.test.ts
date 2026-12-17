import { afterEach, expect, test } from "bun:test"
import { holdMeshes, meshState, meshUsage, parseStl, releaseMeshes, setMeshSource, type MeshSource } from "./mesh-artifact"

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

type Reply = { revision: string; bytes: Uint8Array; gate?: Promise<void>; fail?: string }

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
  expect(meshUsage().session).toBe(60 * 9 * 4)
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
