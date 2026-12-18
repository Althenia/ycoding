import { afterAll, afterEach, expect, mock, spyOn, test } from "bun:test"
import * as three from "three"
import { AtelierStream } from "@ycoding-ai/remote/atelier"

const disposeGeometry = spyOn(three.BufferGeometry.prototype, "dispose")
class FakeRenderer {
  info = { render: { triangles: 0 } }
  setPixelRatio() {}
  setSize() {}
  render() {}
  dispose() {}
  forceContextLoss() {}
}
await mock.module("three", () => ({ ...three, WebGLRenderer: FakeRenderer }))
globalThis.requestAnimationFrame = () => 1
globalThis.cancelAnimationFrame = () => {}

const { holdMeshes, meshUsage, releaseMeshes, setMeshSource } = await import("./mesh-artifact")
const { renderScene } = await import("./scene-adapter")
const { createSceneRenderer } = await import("./scene-three")

// oxlint-disable-next-line typescript-eslint/no-unsafe-type-assertion
const canvas = new EventTarget() as HTMLCanvasElement

function binary(triangles: number) {
  const bytes = new Uint8Array(84 + triangles * 50)
  const view = new DataView(bytes.buffer)
  view.setUint32(80, triangles, true)
  for (let t = 0; t < triangles; t++) for (let v = 0; v < 9; v++) view.setFloat32(84 + t * 50 + 12 + v * 4, t * 3 + v + (v % 3 === 0 ? 0 : 1), true)
  return bytes
}

const scene = (artifact: string) => {
  const part = JSON.stringify({ v: 2, op: "create", id: "plate", kind: "assembly", title: "Plate", fallback: "A plate.", scene: { units: "mm", parts: [{ id: "plate", label: "Plate", shape: { type: "mesh", artifact } }] }, views: [{ id: "model", type: "scene" }] })
  return AtelierStream.compile("```ycoding-ui\n" + part + "\n```").blocks[0]!.spec.scene!
}

const settle = async () => { for (let i = 0; i < 20; i++) await new Promise(done => setTimeout(done, 0)) }

afterEach(() => setMeshSource(undefined))
afterAll(() => disposeGeometry.mockRestore())

test("repeated scene switches dispose each replaced mesh geometry and keep one decoded mesh", async () => {
  const meshes = new Map([["a", binary(40)], ["b", binary(50)]])
  const bytesOf = (id: string | undefined) => meshes.get((id ?? "").replace("mesh:", ""))!
  setMeshSource({
    deviceID: "d1", sessionID: "s1",
    resolve: async input => ({
      artifactID: input.artifactID ?? "", ownerSessionID: "s1", displayName: "m", resolvedPath: "m", kind: "file", mime: "model/stl",
      size: bytesOf(input.artifactID).length, modifiedMs: 0, revision: "v1", status: "ready", actions: [],
    }),
    read: async input => ({ data: bytesOf(input.artifactID).slice(input.offset, input.offset + input.length), size: bytesOf(input.artifactID).length }),
  })
  const renderer = createSceneRenderer(canvas, { lost() {} })
  const holder = {}
  const show = async (artifact: string) => {
    holdMeshes(holder, [artifact])
    renderer.setScene(renderScene(scene(artifact), new Map()))
    await settle()
    renderer.setScene(renderScene(scene(artifact), new Map()))
  }
  const switches = 25
  for (let round = 0; round < switches; round++) {
    await show(round % 2 ? "a" : "b")
    expect(renderer.geometries()).toBe(1)
    expect(meshUsage().session).toBe((round % 2 ? 40 : 50) * 36 * 4)
  }
  expect(disposeGeometry.mock.calls.length).toBe(2 * (switches - 1))
  releaseMeshes(holder)
  renderer.setScene(renderScene(scene("a"), new Map()))
  expect(renderer.geometries()).toBe(0)
  expect(meshUsage()).toEqual({ session: 0, process: 0 })
  expect(disposeGeometry.mock.calls.length).toBe(2 * switches)
  renderer.dispose()
})
