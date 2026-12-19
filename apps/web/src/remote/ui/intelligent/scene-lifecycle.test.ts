import { afterAll, beforeEach, expect, jest, spyOn, test } from "bun:test"
import * as three from "three"
import { IDENTITY, framing, type RenderScene } from "./geometry"
import { createScenePoolWith, createSceneRendererWith, type SceneDeps } from "./scene-three"

const stats = {
  renderers: 0,
  rendererDisposes: 0,
  contextLosses: 0,
  clears: 0,
  pmrems: 0,
  fromScenes: 0,
  pmremDisposes: 0,
  reflectionsDisposes: 0,
  rooms: 0,
  roomDisposes: 0,
  rafScheduled: 0,
  rafCancelled: 0,
}

const resetStats = () => {
  stats.renderers = 0
  stats.rendererDisposes = 0
  stats.contextLosses = 0
  stats.clears = 0
  stats.pmrems = 0
  stats.fromScenes = 0
  stats.pmremDisposes = 0
  stats.reflectionsDisposes = 0
  stats.rooms = 0
  stats.roomDisposes = 0
  stats.rafScheduled = 0
  stats.rafCancelled = 0
}

class FakeRenderer {
  info = { render: { triangles: 0 } }
  constructor() {
    stats.renderers++
  }
  setPixelRatio() {}
  setSize() {}
  render() {}
  clear() {
    stats.clears++
  }
  dispose() {
    stats.rendererDisposes++
  }
  forceContextLoss() {
    stats.contextLosses++
  }
}

class FakePMREMGenerator {
  constructor() {
    stats.pmrems++
  }
  fromScene() {
    stats.fromScenes++
    return {
      texture: new three.Texture(),
      dispose() {
        stats.reflectionsDisposes++
      },
    }
  }
  dispose() {
    stats.pmremDisposes++
  }
}

class FakeRoomEnvironment {
  constructor() {
    stats.rooms++
  }
  dispose() {
    stats.roomDisposes++
  }
}

type FakeCanvas = EventTarget & {
  readonly dataset: Record<string, string | undefined>
  readonly removed: () => number
  remove(): void
}

const makeCanvas = (): FakeCanvas => {
  const dataset: Record<string, string | undefined> = {}
  const state = { removed: 0 }
  return Object.assign(new EventTarget(), {
    dataset,
    remove() {
      state.removed++
    },
    removed: () => state.removed,
  })
}

const makeDeps = (overrides: Partial<SceneDeps<FakeRenderer, FakeCanvas, FakeRoomEnvironment>> = {}): SceneDeps<FakeRenderer, FakeCanvas, FakeRoomEnvironment> => ({
  createRenderer: overrides.createRenderer ?? (() => new FakeRenderer()),
  createBaker: overrides.createBaker ?? (() => new FakePMREMGenerator()),
  createRoom: overrides.createRoom ?? (() => new FakeRoomEnvironment()),
})

const pendingRaf = new Map<number, FrameRequestCallback>()
const hadRaf = "requestAnimationFrame" in globalThis
const realRaf = globalThis.requestAnimationFrame
const hadCancelRaf = "cancelAnimationFrame" in globalThis
const realCancelRaf = globalThis.cancelAnimationFrame
let nextRaf = 1
const disposeGeometry = spyOn(three.BufferGeometry.prototype, "dispose")
const disposeMaterial = spyOn(three.Material.prototype, "dispose")

globalThis.requestAnimationFrame = callback => {
  stats.rafScheduled++
  const id = nextRaf++
  pendingRaf.set(id, callback)
  return id
}
globalThis.cancelAnimationFrame = id => {
  stats.rafCancelled++
  pendingRaf.delete(id)
}

const sampleScene = (id: string, size: number): RenderScene => ({
  illustrative: true,
  unit: "mm",
  parts: [
    {
      id,
      label: id,
      description: id,
      connects: [],
      explode: [0, 0, 0],
      anchor: [0, 0, 0],
      meshes: [{ shape: { kind: "box", size: [size, size, size] }, color: "#4a6fa5", matrices: [IDENTITY] }],
    },
  ],
})

const wait = (ms: number) => new Promise<void>(resolve => setTimeout(resolve, ms))

beforeEach(() => {
  resetStats()
  pendingRaf.clear()
  nextRaf = 1
  disposeGeometry.mockClear()
  disposeMaterial.mockClear()
})

afterAll(() => {
  disposeGeometry.mockRestore()
  disposeMaterial.mockRestore()
  if (hadRaf) globalThis.requestAnimationFrame = realRaf
  else Reflect.deleteProperty(globalThis, "requestAnimationFrame")
  if (hadCancelRaf) globalThis.cancelAnimationFrame = realCancelRaf
  else Reflect.deleteProperty(globalThis, "cancelAnimationFrame")
})

test("five sequential reflective mounts within the idle window reuse one WebGL context and one PMREM bake while clearing state", () => {
  const created: FakeCanvas[] = []
  const pool = createScenePoolWith({
    idleMs: 200,
    makeCanvas: () => {
      const canvas = makeCanvas()
      created.push(canvas)
      return canvas
    },
    deps: makeDeps(),
  })

  try {
    const initialCamera = framing(undefined)
    for (let cycle = 0; cycle < 5; cycle++) {
      const handle = pool.acquire({ reflections: true, lost() {} })
      expect(handle.canvas).toBe(created[0]!)
      expect(handle.canvas.dataset.environment).toBe("true")
      expect(handle.geometries()).toBe(0)
      expect(handle.camera()).toEqual(initialCamera)

      handle.setScene(sampleScene(`part-${cycle}`, cycle + 1))
      expect(handle.geometries()).toBe(1)
      handle.setCamera({ yaw: 1.5, pitch: 0.4, distance: 42, target: [1, 2, 3] })
      handle.canvas.dataset.modelGlide = "true"
      handle.dispose()

      expect(handle.canvas.dataset.modelGlide).toBeUndefined()
      expect(created[0]!.removed()).toBe(cycle + 1)
      expect(pendingRaf.size).toBe(0)
    }

    expect(stats.renderers).toBe(1)
    expect(stats.pmrems).toBe(1)
    expect(stats.fromScenes).toBe(1)
    expect(stats.rooms).toBe(1)
    expect(stats.roomDisposes).toBe(1)
    expect(stats.pmremDisposes).toBe(1)
    expect(stats.reflectionsDisposes).toBe(0)
    expect(stats.contextLosses).toBe(0)
    expect(stats.clears).toBe(5)
    expect(stats.rafCancelled).toBeGreaterThanOrEqual(5)
    expect(disposeGeometry.mock.calls.length).toBeGreaterThanOrEqual(5)
    expect(disposeMaterial.mock.calls.length).toBeGreaterThanOrEqual(5)
  } finally {
    pool.dispose()
  }

  expect(stats.reflectionsDisposes).toBe(1)
  expect(stats.rendererDisposes).toBe(1)
  expect(stats.contextLosses).toBe(1)
})

test("labels cancels the pending paint frame so no callback survives labels and release", () => {
  const pool = createScenePoolWith({ idleMs: 200, makeCanvas, deps: makeDeps() })
  try {
    const handle = pool.acquire({ reflections: true, lost() {} })
    handle.setScene(sampleScene("lens", 2))
    expect(pendingRaf.size).toBe(1)

    const labels = handle.labels()
    expect(labels.length).toBe(1)
    expect(pendingRaf.size).toBe(0)

    handle.dispose()
    expect(pendingRaf.size).toBe(0)
  } finally {
    pool.dispose()
  }
})

test("idle expiration disposes the pooled renderer and forces context loss once, then the next acquire builds fresh", async () => {
  const pool = createScenePoolWith({ idleMs: 25, makeCanvas, deps: makeDeps() })
  try {
    const first = pool.acquire({ reflections: true, lost() {} })
    first.setScene(sampleScene("a", 1))
    first.dispose()
    expect(stats.contextLosses).toBe(0)

    await wait(60)
    expect(stats.reflectionsDisposes).toBe(1)
    expect(stats.rendererDisposes).toBe(1)
    expect(stats.contextLosses).toBe(1)

    const second = pool.acquire({ reflections: true, lost() {} })
    expect(second.canvas).not.toBe(first.canvas)
    expect(stats.renderers).toBe(2)
    expect(stats.pmrems).toBe(2)
    expect(stats.fromScenes).toBe(2)
    second.dispose()
  } finally {
    pool.dispose()
  }
})

test("idle pool keeps at most one idle slot per reflections setting", () => {
  const pool = createScenePoolWith({ idleMs: 200, makeCanvas, deps: makeDeps() })
  try {
    const first = pool.acquire({ reflections: true, lost() {} })
    const second = pool.acquire({ reflections: true, lost() {} })
    first.dispose()
    expect(stats.contextLosses).toBe(0)

    second.dispose()
    expect(stats.contextLosses).toBe(1)
    expect(stats.rendererDisposes).toBe(1)
    expect(stats.reflectionsDisposes).toBe(1)

    const reused = pool.acquire({ reflections: true, lost() {} })
    expect(reused.canvas).toBe(first.canvas)
    expect(stats.renderers).toBe(2)
    reused.dispose()
  } finally {
    pool.dispose()
  }
})

test("concurrent acquires stay isolated, double release is safe, and a released camera never reads a new owner's view", () => {
  const pool = createScenePoolWith({ idleMs: 200, makeCanvas, deps: makeDeps() })
  try {
    let firstLost = 0
    let secondLost = 0
    const first = pool.acquire({ reflections: true, lost: () => { firstLost++ } })
    const second = pool.acquire({ reflections: true, lost: () => { secondLost++ } })
    expect(first.canvas).not.toBe(second.canvas)
    expect(stats.renderers).toBe(2)

    const firstView = { yaw: 1.2, pitch: 0.3, distance: 35, target: [1, 2, 3] as const }
    const nextView = { yaw: 2.4, pitch: -0.4, distance: 80, target: [9, 8, 7] as const }
    first.setScene(sampleScene("first", 1))
    first.setCamera(firstView)
    second.setScene(sampleScene("second", 2))
    first.dispose()
    first.dispose()
    expect(second.geometries()).toBe(1)
    expect(stats.clears).toBe(1)

    const third = pool.acquire({ reflections: true, lost() {} })
    expect(third.canvas).toBe(first.canvas)
    third.setCamera(nextView)
    expect(first.camera()).toEqual(firstView)
    expect(third.camera()).toEqual(nextView)
    third.dispose()

    first.canvas.dispatchEvent(new Event("webglcontextlost"))
    expect(firstLost).toBe(0)
    expect(secondLost).toBe(0)
    expect(stats.contextLosses).toBe(1)

    second.canvas.dispatchEvent(new Event("webglcontextlost"))
    expect(secondLost).toBe(1)
    second.dispose()
    expect(stats.contextLosses).toBe(2)
  } finally {
    pool.dispose()
  }
})

test("reflective and non-reflective slots stay separated and never leak data-environment", () => {
  const pool = createScenePoolWith({ idleMs: 200, makeCanvas, deps: makeDeps() })
  try {
    const reflective = pool.acquire({ reflections: true, lost() {} })
    expect(reflective.canvas.dataset.environment).toBe("true")
    reflective.dispose()

    const plain = pool.acquire({ reflections: false, lost() {} })
    expect(plain.canvas).not.toBe(reflective.canvas)
    expect(plain.canvas.dataset.environment).toBeUndefined()
    expect(stats.renderers).toBe(2)
    expect(stats.pmrems).toBe(1)
    plain.dispose()
    expect(stats.contextLosses).toBe(0)
  } finally {
    pool.dispose()
  }
})

test("context loss poisons an active slot so release disposes immediately and never reuses it", () => {
  const pool = createScenePoolWith({ idleMs: 200, makeCanvas, deps: makeDeps() })
  try {
    let lostCalls = 0
    const first = pool.acquire({ reflections: true, lost: () => { lostCalls++ } })
    first.canvas.dispatchEvent(new Event("webglcontextlost"))
    expect(lostCalls).toBe(1)
    first.dispose()

    expect(stats.reflectionsDisposes).toBe(1)
    expect(stats.rendererDisposes).toBe(1)
    expect(stats.contextLosses).toBe(1)

    const replacement = pool.acquire({ reflections: true, lost() {} })
    expect(replacement.canvas).not.toBe(first.canvas)
    expect(stats.renderers).toBe(2)
    replacement.dispose()
  } finally {
    pool.dispose()
  }
})

test("failed construction or PMREM bake removes the prepended canvas and disposes created resources", () => {
  const cases: { readonly name: string; readonly deps: SceneDeps<FakeRenderer, FakeCanvas, FakeRoomEnvironment>; readonly check: () => void }[] = [
    {
      name: "renderer throw",
      deps: makeDeps({ createRenderer: () => { throw new Error("renderer failed") } }),
      check: () => {
        expect(stats.rendererDisposes).toBe(0)
        expect(stats.contextLosses).toBe(0)
      },
    },
    {
      name: "baker throw",
      deps: makeDeps({ createBaker: () => { throw new Error("baker failed") } }),
      check: () => {
        expect(stats.pmremDisposes).toBe(0)
        expect(stats.roomDisposes).toBe(0)
        expect(stats.rendererDisposes).toBe(1)
        expect(stats.contextLosses).toBe(1)
      },
    },
    {
      name: "room throw",
      deps: makeDeps({ createRoom: () => { throw new Error("room failed") } }),
      check: () => {
        expect(stats.pmremDisposes).toBe(1)
        expect(stats.roomDisposes).toBe(0)
        expect(stats.rendererDisposes).toBe(1)
        expect(stats.contextLosses).toBe(1)
      },
    },
    {
      name: "fromScene throw",
      deps: makeDeps({
        createBaker: () => {
          stats.pmrems++
          return {
            fromScene() { throw new Error("bake failed") },
            dispose() { stats.pmremDisposes++ },
          }
        },
      }),
      check: () => {
        expect(stats.pmremDisposes).toBe(1)
        expect(stats.roomDisposes).toBe(1)
        expect(stats.rendererDisposes).toBe(1)
        expect(stats.contextLosses).toBe(1)
      },
    },
  ]

  for (const scenario of cases) {
    resetStats()
    const created: FakeCanvas[] = []
    const nodes: FakeCanvas[] = []
    const host = {
      nodes,
      prepend(node: FakeCanvas) {
        nodes.unshift(node)
      },
    }
    const pool = createScenePoolWith({
      idleMs: 200,
      makeCanvas: () => {
        const canvas = makeCanvas()
        created.push(canvas)
        return canvas
      },
      deps: scenario.deps,
    })
    expect(() => pool.acquire({ reflections: true, host, lost() {} })).toThrow()
    expect(host.nodes.length).toBe(1)
    expect(created[0]!.removed()).toBe(1)
    expect(created[0]!.dataset.environment).toBeUndefined()
    scenario.check()
    pool.dispose()
  }
})

test("direct createSceneRendererWith frees bake helpers immediately and makes dispose idempotent", () => {
  const canvas = makeCanvas()
  const renderer = createSceneRendererWith(canvas, { reflections: true, lost() {} }, makeDeps())
  expect(canvas.dataset.environment).toBe("true")
  expect(stats.roomDisposes).toBe(1)
  expect(stats.pmremDisposes).toBe(1)
  expect(stats.reflectionsDisposes).toBe(0)

  renderer.dispose()
  renderer.dispose()
  expect(canvas.dataset.environment).toBeUndefined()
  expect(stats.reflectionsDisposes).toBe(1)
  expect(stats.rendererDisposes).toBe(1)
  expect(stats.contextLosses).toBe(1)
})

test("default idle window survives brief view switches before evicting and forcing context loss", () => {
  jest.useFakeTimers()
  const pool = createScenePoolWith({ makeCanvas, deps: makeDeps() })
  try {
    const first = pool.acquire({ reflections: true, lost() {} })
    first.setScene(sampleScene("a", 1))
    first.dispose()

    jest.advanceTimersByTime(10_000)
    expect(stats.reflectionsDisposes).toBe(0)
    expect(stats.rendererDisposes).toBe(0)
    expect(stats.contextLosses).toBe(0)

    const reused = pool.acquire({ reflections: true, lost() {} })
    expect(reused.canvas).toBe(first.canvas)
    expect(stats.renderers).toBe(1)
    expect(stats.pmrems).toBe(1)
    expect(stats.fromScenes).toBe(1)
    reused.dispose()

    jest.advanceTimersByTime(20_000)
    expect(stats.reflectionsDisposes).toBe(1)
    expect(stats.rendererDisposes).toBe(1)
    expect(stats.contextLosses).toBe(1)

    const fresh = pool.acquire({ reflections: true, lost() {} })
    expect(fresh.canvas).not.toBe(first.canvas)
    expect(stats.renderers).toBe(2)
    expect(stats.pmrems).toBe(2)
    expect(stats.fromScenes).toBe(2)
    fresh.dispose()
  } finally {
    pool.dispose()
    jest.useRealTimers()
  }
})
