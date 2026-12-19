import {
  AmbientLight, Box3, BoxGeometry, BufferAttribute, BufferGeometry, CatmullRomCurve3, Color, ConeGeometry, CylinderGeometry, DirectionalLight, EdgesGeometry, ExtrudeGeometry, Shape, Group, HemisphereLight,
  InstancedMesh, LineBasicMaterial, PMREMGenerator, LineSegments, Matrix4, Mesh, MeshStandardMaterial, PerspectiveCamera, Quaternion, Raycaster, Scene, SphereGeometry,
  TorusGeometry, TubeGeometry, Vector2, Vector3, WebGLRenderer,
} from "three"
import { RoomEnvironment } from "three/examples/jsm/environments/RoomEnvironment.js"
import { MODEL_MS, motionAllowed, settle } from "./settle"
import { onAnswerPurge } from "../../answer-purge"
import { framing, member, scaled, shown, type Camera, type Matrix, type Part, type RenderScene, type Primitive, type Solid, type Visibility } from "./geometry"

export type Label = { readonly id: string; readonly x: number; readonly y: number; readonly visible: boolean }

const MAX_GEOMETRIES = 512
const MAX_OUTLINED_TRIANGLES = 20_000

function geometry(shape: Primitive): BufferGeometry {
  if (shape.kind === "box") return new BoxGeometry(...shape.size)
  if (shape.kind === "cylinder") return new CylinderGeometry(shape.radius, shape.radius, shape.height, 32)
  if (shape.kind === "cone") return new ConeGeometry(shape.radius, shape.height, 32)
  if (shape.kind === "sphere") return new SphereGeometry(shape.radius, 32, 16)
  if (shape.kind === "torus") return new TorusGeometry(shape.radius, shape.tube, 12, 48).rotateX(Math.PI / 2)
  if (shape.kind === "mesh") {
    const mesh = new BufferGeometry().setAttribute("position", new BufferAttribute(shape.positions, 3))
    mesh.computeVertexNormals()
    return mesh
  }
  if (shape.kind === "extrude") return new ExtrudeGeometry(new Shape(shape.outline.map(([x, y]) => new Vector2(x, y))), { depth: shape.depth, bevelEnabled: false })
  const curve = new CatmullRomCurve3(shape.points.map(point => new Vector3(...point)), !!shape.closed, "centripetal")
  return new TubeGeometry(curve, Math.min(400, Math.max(16, shape.points.length * 8)), shape.radius, 8, !!shape.closed)
}

type Look = { readonly color?: string; readonly roughness: number; readonly metalness: number; readonly opacity: number; readonly emissive: number; readonly glow: number }
const LOOKS: Readonly<Record<string, Look>> = {
  glass: { color: "#8d93ff", roughness: 0.06, metalness: 0.05, opacity: 0.6, emissive: 0x3a3fa8, glow: 0.3 },
  rubber: { color: "#15171c", roughness: 0.4, metalness: 0.55, opacity: 1, emissive: 0, glow: 0 },
  metal: { color: "#c1c8d2", roughness: 0.25, metalness: 0.7, opacity: 1, emissive: 0, glow: 0 },
  accent: { color: "#d8a83f", roughness: 0.28, metalness: 0.75, opacity: 1, emissive: 0x4a3200, glow: 0.35 },
  warm: { color: "#ffb36b", roughness: 1, metalness: 0, opacity: 0.85, emissive: 0xffb36b, glow: 0.9 },
  muted: { roughness: 0.5, metalness: 0.6, opacity: 1, emissive: 0, glow: 0 },
}
const FALLBACK_LOOK: Look = { roughness: 0.55, metalness: 0.25, opacity: 1, emissive: 0, glow: 0 }
const lookOf = (solid: Solid): Look => LOOKS[solid.tone ?? ""] ?? FALLBACK_LOOK

type Shared = { readonly geometry: BufferGeometry; readonly edges?: EdgesGeometry; users: number }
type Glide = { readonly from: readonly Matrix[]; readonly to: readonly Matrix[]; readonly start: number }
type Piece = { readonly key: string; readonly count: number; readonly object: Mesh | InstancedMesh; readonly material: MeshStandardMaterial; readonly outline: LineBasicMaterial; look: Look; pose: readonly Matrix[]; glide?: Glide }

const sameMatrices = (a: readonly Matrix[], b: readonly Matrix[]) => a.length === b.length && a.every((matrix, index) => matrix.every((value, at) => value === b[index]![at]))
type Entry = { readonly group: Group; pieces: readonly Piece[]; part: Part }

const PICK_TOLERANCE = 3
const PICK_DIRECTIONS: readonly (readonly [number, number])[] = [[1, 0], [Math.SQRT1_2, Math.SQRT1_2], [0, 1], [-Math.SQRT1_2, Math.SQRT1_2], [-1, 0], [-Math.SQRT1_2, -Math.SQRT1_2], [0, -1], [Math.SQRT1_2, -Math.SQRT1_2]]

const keyOf = (shape: Primitive) => shape.kind === "mesh" ? `mesh:${shape.key}` : JSON.stringify(shape)

const IDLE_DISPOSE_MS = 15_000

export type SceneCanvas = EventTarget & { readonly dataset?: Record<string, string | undefined>; remove?: () => void }
export type SceneHost<C extends SceneCanvas = HTMLCanvasElement> = { prepend(node: C): void }
export type RendererBackend = {
  readonly info: { readonly render: { readonly triangles: number } }
  setPixelRatio(ratio: number): void
  setSize(width: number, height: number, updateStyle?: boolean): void
  render(scene: Scene, camera: PerspectiveCamera): void
  clear(): void
  dispose(): void
  forceContextLoss(): void
}
export type EnvironmentHandle = { readonly texture: Scene["environment"]; dispose(): void }
export type EnvironmentSource = { dispose(): void }
export type EnvironmentBaker<E extends EnvironmentSource = RoomEnvironment> = {
  fromScene(scene: E, sigma?: number): EnvironmentHandle
  dispose(): void
}
export type SceneDeps<
  R extends RendererBackend = WebGLRenderer,
  C extends SceneCanvas = HTMLCanvasElement,
  E extends EnvironmentSource = RoomEnvironment,
> = {
  readonly createRenderer: (canvas: C) => R
  readonly createBaker: (renderer: R) => EnvironmentBaker<E>
  readonly createRoom: () => E
}

const defaultDeps: SceneDeps = {
  createRenderer: canvas => new WebGLRenderer({ canvas, antialias: true, alpha: true, powerPreference: "low-power", preserveDrawingBuffer: false }),
  createBaker: renderer => new PMREMGenerator(renderer),
  createRoom: () => new RoomEnvironment(),
}

const copyCamera = (value: Camera): Camera => ({ ...value, target: [value.target[0], value.target[1], value.target[2]] })

function buildSceneRenderer<R extends RendererBackend, C extends SceneCanvas, E extends EnvironmentSource>(
  canvas: C,
  events: { readonly lost: () => void; readonly reflections?: boolean },
  deps: SceneDeps<R, C, E>,
) {
  const renderer = deps.createRenderer(canvas)
  const world = new Scene()
  const camera = new PerspectiveCamera(40, 1, 0.01, 1000)
  const shared = new Map<string, Shared>()
  const entries = new Map<string, Entry>()
  const gliders = new Set<Piece>()
  const scratch = new Matrix4()
  let scene: RenderScene = { parts: [], illustrative: true, unit: "" }
  let reflections: EnvironmentHandle | undefined
  let view: Camera = framing(undefined)
  let state: Visibility = { hidden: [], isolated: false, explode: 0 }
  let frame = 0
  let gliding = 0
  let width = 1
  let height = 1
  let disposed = false
  let ready = false
  let lost: ((event: Event) => void) | undefined

  const acquire = (shape: Primitive): Shared => {
    const known = shared.get(keyOf(shape))
    if (known) {
      known.users++
      return known
    }
    const made = geometry(shape)
    const outlined = shape.kind !== "mesh" || shape.positions.length / 9 <= MAX_OUTLINED_TRIANGLES
    const item = { geometry: made, edges: outlined ? new EdgesGeometry(made, 30) : undefined, users: 1 }
    shared.set(keyOf(shape), item)
    return item
  }
  const release = (id: string) => {
    const item = shared.get(id)
    if (!item || --item.users > 0) return
    item.geometry.dispose()
    item.edges?.dispose()
    shared.delete(id)
  }
  const from = new Matrix4()
  const to = new Matrix4()
  const position = new Vector3()
  const scale = new Vector3()
  const turn = new Quaternion()
  const aim = new Quaternion()
  const aimPosition = new Vector3()
  const aimScale = new Vector3()
  const blend = (start: Matrix, end: Matrix, progress: number): Matrix => {
    from.fromArray([...start]).decompose(position, turn, scale)
    to.fromArray([...end]).decompose(aimPosition, aim, aimScale)
    return from.compose(position.lerp(aimPosition, progress), turn.slerp(aim, progress), scale.lerp(aimScale, progress)).toArray()
  }
  const glide = (now: number) => {
    gliding = 0
    const moving = motionAllowed()
    for (const piece of gliders) {
      const motion = piece.glide!
      const progress = moving ? settle(0, 1, now - motion.start, MODEL_MS) : 1
      place(piece, progress >= 1 ? motion.to : motion.to.map((matrix, index) => blend(motion.from[index]!, matrix, progress)))
      if (progress < 1) continue
      piece.glide = undefined
      gliders.delete(piece)
    }
    if (gliders.size) gliding = requestAnimationFrame(glide)
    else if (canvas.dataset) delete canvas.dataset.modelGlide
    paint()
  }
  const retarget = (piece: Piece, matrices: readonly Matrix[]) => {
    if (sameMatrices(piece.glide?.to ?? piece.pose, matrices)) return
    if (!motionAllowed()) {
      piece.glide = undefined
      gliders.delete(piece)
      return place(piece, matrices)
    }
    piece.glide = { from: piece.pose, to: matrices, start: performance.now() }
    gliders.add(piece)
    if (canvas.dataset) canvas.dataset.modelGlide = "true"
    gliding ||= requestAnimationFrame(glide)
  }
  const place = (piece: Piece, matrices: readonly Matrix[]) => {
    piece.pose = matrices
    if (piece.object instanceof InstancedMesh) {
      const instances = piece.object
      matrices.forEach((matrix, index) => instances.setMatrixAt(index, scratch.fromArray([...matrix])))
      instances.instanceMatrix.needsUpdate = true
      instances.computeBoundingSphere()
      return
    }
    piece.object.matrix.fromArray([...matrices[0]!])
    piece.object.matrixWorldNeedsUpdate = true
  }
  const build = (solid: Solid, part: string): Piece => {
    const item = acquire(solid.shape)
    const look = lookOf(solid)
    const material = new MeshStandardMaterial({ color: new Color(look.color ?? solid.color), roughness: look.roughness, metalness: look.metalness, transparent: true, opacity: look.opacity })
    const outline = new LineBasicMaterial({ color: 0x0c0f16, transparent: true, opacity: 0.35 })
    const object = solid.matrices.length === 1 ? new Mesh(item.geometry, material) : new InstancedMesh(item.geometry, material, solid.matrices.length)
    object.matrixAutoUpdate = false
    object.userData.part = part
    if (!(object instanceof InstancedMesh) && item.edges) object.add(new LineSegments(item.edges, outline))
    const piece: Piece = { key: keyOf(solid.shape), count: solid.matrices.length, object, material, outline, look, pose: solid.matrices }
    place(piece, solid.matrices)
    return piece
  }
  const drop = (piece: Piece) => {
    gliders.delete(piece)
    piece.object.removeFromParent()
    piece.material.dispose()
    piece.outline.dispose()
    if (piece.object instanceof InstancedMesh) piece.object.dispose()
    release(piece.key)
  }
  const update = (entry: Entry, solids: readonly Solid[]) => {
    const pieces = solids.map((solid, index) => {
      const old = entry.pieces[index]
      if (old && old.key === keyOf(solid.shape) && old.count === solid.matrices.length) {
        old.look = lookOf(solid)
        old.material.color.set(old.look.color ?? solid.color)
        old.material.roughness = old.look.roughness
        old.material.metalness = old.look.metalness
        retarget(old, solid.matrices)
        return old
      }
      if (old) drop(old)
      const made = build(solid, entry.part.id)
      entry.group.add(made.object)
      return made
    })
    entry.pieces.slice(solids.length).forEach(drop)
    entry.pieces = pieces
  }
  const objects = () => [...entries.values()].flatMap(entry => entry.pieces.map(piece => piece.object))
  const clearScene = () => {
    if (frame) cancelAnimationFrame(frame)
    frame = 0
    if (gliding) cancelAnimationFrame(gliding)
    gliding = 0
    for (const entry of entries.values()) {
      entry.pieces.forEach(drop)
      entry.group.removeFromParent()
    }
    entries.clear()
    gliders.clear()
    if (canvas.dataset) delete canvas.dataset.modelGlide
  }
  const disposeController = () => {
    if (disposed) return
    disposed = true
    clearScene()
    if (lost) canvas.removeEventListener("webglcontextlost", lost)
    world.environment = null
    if (events.reflections && canvas.dataset) delete canvas.dataset.environment
    reflections?.dispose()
    renderer.dispose()
    renderer.forceContextLoss()
  }
  const draw = () => {
    if (frame) cancelAnimationFrame(frame)
    frame = 0
    const flat = Math.cos(view.pitch) * view.distance
    camera.position.set(view.target[0] + Math.sin(view.yaw) * flat, view.target[1] + Math.sin(view.pitch) * view.distance, view.target[2] + Math.cos(view.yaw) * flat)
    camera.near = Math.max(0.001, view.distance / 200)
    camera.far = view.distance * 50
    camera.updateProjectionMatrix()
    camera.lookAt(...view.target)
    renderer.render(world, camera)
  }
  const paint = () => { frame ||= requestAnimationFrame(draw) }
  const ray = new Raycaster()
  const show = (next: Visibility) => {
    state = next
    const chosen = scene.parts.filter(part => member(part, next.selected))
    const connected = new Set(chosen.flatMap(part => part.connects))
    for (const [id, entry] of entries) {
      const picked = member(entry.part, next.selected)
      entry.group.visible = shown(entry.part, next)
      entry.group.position.set(...scaled(entry.part.explode, next.explode))
      const opacity = !next.selected || picked ? 1 : connected.has(id) || (!!entry.part.group && connected.has(entry.part.group)) ? 0.55 : 0.18
      for (const piece of entry.pieces) {
        piece.material.opacity = piece.look.opacity * opacity
        piece.material.depthWrite = piece.material.opacity === 1
        piece.material.emissive.set(picked ? 0x2a5bd7 : entry.part.highlighted ? 0x7a3d00 : piece.look.emissive)
        piece.material.emissiveIntensity = picked ? 0.8 : entry.part.highlighted ? 0.45 : piece.look.glow
        piece.outline.color.set(picked ? 0x2a5bd7 : 0x0c0f16)
        piece.outline.opacity = picked ? 0.9 : 0.35 * opacity
      }
    }
    paint()
  }
  try {
    renderer.setPixelRatio(Math.min(2, globalThis.devicePixelRatio || 1))
    world.add(new HemisphereLight(0xf4f6ff, 0x30333c, 0.7), new AmbientLight(0xffffff, 0.15))
    if (events.reflections) {
      const studio = deps.createBaker(renderer)
      let room: E | undefined
      try {
        room = deps.createRoom()
        reflections = studio.fromScene(room, 0.04)
      } finally {
        room?.dispose()
        studio.dispose()
      }
      world.environment = reflections.texture
      world.environmentIntensity = 0.95
      if (canvas.dataset) canvas.dataset.environment = "true"
    }
    const key = new DirectionalLight(0xffffff, 2.1)
    key.position.set(4, 8, 6)
    const rim = new DirectionalLight(0xbcd4ff, 0.8)
    rim.position.set(-6, 3, -5)
    world.add(key, rim)
    lost = (event: Event) => { event.preventDefault(); events.lost() }
    canvas.addEventListener("webglcontextlost", lost)
    const api = {
    setScene(next: RenderScene) {
      scene = next
      let budget = MAX_GEOMETRIES
      for (const part of next.parts) {
        const entry = entries.get(part.id) ?? { group: new Group(), pieces: [], part }
        if (!entries.has(part.id)) {
          world.add(entry.group)
          entries.set(part.id, entry)
        }
        entry.part = part
        const solids = part.meshes.slice(0, Math.max(0, budget))
        budget -= solids.length
        update(entry, solids)
      }
      const present = new Set(next.parts.map(part => part.id))
      for (const [id, entry] of entries) {
        if (present.has(id)) continue
        entry.pieces.forEach(drop)
        entry.group.removeFromParent()
        entries.delete(id)
      }
      show(state)
    },
    resize(nextWidth: number, nextHeight: number) {
      width = Math.max(1, nextWidth)
      height = Math.max(1, nextHeight)
      renderer.setPixelRatio(Math.min(2, globalThis.devicePixelRatio || 1))
      renderer.setSize(width, height, false)
      camera.aspect = width / height
      paint()
    },
    camera: () => view,
    setCamera(next: Camera) { view = next; paint() },
    setVisibility: show,
    pick(x: number, y: number): string | undefined {
      world.updateMatrixWorld()
      const live = objects().filter(object => object.parent?.visible)
      const cast = (at: Vector2) => {
        ray.setFromCamera(new Vector2(at.x / width * 2 - 1, -(at.y / height) * 2 + 1), camera)
        return ray.intersectObjects(live, false)[0]
      }
      const named = (hit: ReturnType<typeof cast>) => typeof hit?.object.userData.part === "string" ? hit.object.userData.part : undefined
      const exact = cast(new Vector2(x, y))
      if (exact) return named(exact)
      const around = (center: Vector2, radius: number) => PICK_DIRECTIONS.map(([dx, dy]) => new Vector2(center.x + dx * radius, center.y + dy * radius))
      const thin = (hit: NonNullable<ReturnType<typeof cast>>) => {
        const at = hit.point.clone().project(camera)
        const same = around(new Vector2((at.x + 1) / 2 * width, (1 - at.y) / 2 * height), PICK_TOLERANCE * 2).filter(point => cast(point)?.object === hit.object)
        return same.length <= 2
      }
      for (let radius = 1; radius <= PICK_TOLERANCE; radius++) {
        for (const point of around(new Vector2(x, y), radius)) {
          const hit = cast(point)
          if (hit && thin(hit)) return named(hit)
        }
      }
      return undefined
    },
    labels(): readonly Label[] {
      draw()
      return scene.parts.map(part => {
        const point = new Vector3(...part.anchor).add(new Vector3(...scaled(part.explode, state.explode))).project(camera)
        return { id: part.id, x: (point.x + 1) / 2 * width, y: (1 - point.y) / 2 * height, visible: shown(part, state) && point.z < 1 }
      })
    },
    extent(): readonly [number, number, number, number] | undefined {
      world.updateMatrixWorld()
      const points = [...entries.values()].filter(entry => entry.group.visible).flatMap(entry => {
        const box = new Box3().expandByObject(entry.group)
        return box.isEmpty() ? [] : [0, 1].flatMap(x => [0, 1].flatMap(y => [0, 1].map(z => new Vector3(x ? box.max.x : box.min.x, y ? box.max.y : box.min.y, z ? box.max.z : box.min.z).project(camera))))
      })
      if (!points.length) return undefined
      const xs = points.map(point => (point.x + 1) / 2 * width), ys = points.map(point => (1 - point.y) / 2 * height)
      return [Math.min(...xs), Math.min(...ys), Math.max(...xs), Math.max(...ys)]
    },
    triangles: () => renderer.info.render.triangles,
    geometries: () => shared.size,
    reset() {
      clearScene()
      scene = { parts: [], illustrative: true, unit: "" }
      view = framing(undefined)
      state = { hidden: [], isolated: false, explode: 0 }
      width = 1
      height = 1
      renderer.clear()
    },
    dispose: disposeController,
    }
    ready = true
    return api
  } finally {
    if (!ready) disposeController()
  }
}

type ManagedRenderer = {
  setScene(next: RenderScene): void
  resize(width: number, height: number): void
  camera(): Camera
  setCamera(next: Camera): void
  setVisibility(next: Visibility): void
  pick(x: number, y: number): string | undefined
  labels(): readonly Label[]
  extent(): readonly [number, number, number, number] | undefined
  triangles(): number
  geometries(): number
  reset(): void
  dispose(): void
}

const wrapController = (controller: ManagedRenderer) => ({
  setScene: (next: RenderScene) => controller.setScene(next),
  resize: (width: number, height: number) => controller.resize(width, height),
  camera: () => controller.camera(),
  setCamera: (next: Camera) => controller.setCamera(next),
  setVisibility: (next: Visibility) => controller.setVisibility(next),
  pick: (x: number, y: number) => controller.pick(x, y),
  labels: () => controller.labels(),
  extent: () => controller.extent(),
  triangles: () => controller.triangles(),
  geometries: () => controller.geometries(),
  dispose: () => controller.dispose(),
})

export function createSceneRendererWith<R extends RendererBackend, C extends SceneCanvas, E extends EnvironmentSource>(
  canvas: C,
  events: { readonly lost: () => void; readonly reflections?: boolean },
  deps: SceneDeps<R, C, E>,
) {
  return wrapController(buildSceneRenderer(canvas, events, deps))
}

export const createSceneRenderer = (canvas: HTMLCanvasElement, events: { readonly lost: () => void; readonly reflections?: boolean }) =>
  createSceneRendererWith(canvas, events, defaultDeps)

export type SceneRenderer = ReturnType<typeof createSceneRenderer>
export type SceneHandle<C extends SceneCanvas = HTMLCanvasElement> = SceneRenderer & { readonly canvas: C }
export type ScenePoolOptions = { readonly idleMs?: number; readonly makeCanvas?: () => HTMLCanvasElement }

type PoolEntry<C extends SceneCanvas> = { readonly canvas: C; readonly reflections: boolean; readonly controller: ManagedRenderer; broken: boolean; ownerLost?: () => void }
type IdleEntry<C extends SceneCanvas> = { readonly entry: PoolEntry<C>; readonly timer: ReturnType<typeof setTimeout> }

export function createScenePoolWith<R extends RendererBackend, C extends SceneCanvas, E extends EnvironmentSource>(
  options: { readonly idleMs?: number; readonly makeCanvas: () => C; readonly deps: SceneDeps<R, C, E> },
) {
  const idleMs = options.idleMs ?? IDLE_DISPOSE_MS
  const idle = new Map<boolean, IdleEntry<C>>()

  const evict = (entry: PoolEntry<C>) => {
    const existing = idle.get(entry.reflections)
    if (existing?.entry === entry) {
      idle.delete(entry.reflections)
      clearTimeout(existing.timer)
    }
    entry.ownerLost = undefined
    entry.controller.dispose()
  }

  const createEntry = (reflections: boolean, host?: SceneHost<C>): PoolEntry<C> => {
    const canvas = options.makeCanvas()
    host?.prepend(canvas)
    const box: { entry?: PoolEntry<C> } = {}
    let attached = false
    try {
      const controller = buildSceneRenderer(canvas, {
        reflections,
        lost: () => {
          const current = box.entry
          if (!current) return
          current.broken = true
          if (current.ownerLost) {
            current.ownerLost()
            return
          }
          evict(current)
        },
      }, options.deps)
      const entry: PoolEntry<C> = { canvas, reflections, controller, broken: false }
      box.entry = entry
      attached = true
      return entry
    } finally {
      if (!attached) canvas.remove?.()
    }
  }

  return {
    acquire(events: { readonly lost: () => void; readonly reflections?: boolean; readonly host?: SceneHost<C> }): SceneHandle<C> {
      const wantReflections = Boolean(events.reflections)
      const reused = idle.get(wantReflections)
      const entry = reused && !reused.entry.broken ? (() => {
        idle.delete(wantReflections)
        clearTimeout(reused.timer)
        return reused.entry
      })() : createEntry(wantReflections, events.host)
      entry.ownerLost = events.lost
      let released = false
      let releasedCamera = copyCamera(entry.controller.camera())
      const controller = entry.controller
      return {
        canvas: entry.canvas,
        setScene(next) { if (!released) controller.setScene(next) },
        resize(width, height) { if (!released) controller.resize(width, height) },
        camera: () => released ? copyCamera(releasedCamera) : controller.camera(),
        setCamera(next) { if (!released) controller.setCamera(next) },
        setVisibility(next) { if (!released) controller.setVisibility(next) },
        pick: (x, y) => released ? undefined : controller.pick(x, y),
        labels: () => released ? [] : controller.labels(),
        extent: () => released ? undefined : controller.extent(),
        triangles: () => released ? 0 : controller.triangles(),
        geometries: () => released ? 0 : controller.geometries(),
        dispose() {
          if (released) return
          releasedCamera = copyCamera(controller.camera())
          released = true
          entry.ownerLost = undefined
          controller.reset()
          entry.canvas.remove?.()
          if (entry.broken || idleMs <= 0 || idle.has(entry.reflections)) {
            evict(entry)
            return
          }
          idle.set(entry.reflections, { entry, timer: setTimeout(() => evict(entry), idleMs) })
        },
      }
    },
    dispose() {
      for (const item of idle.values()) {
        clearTimeout(item.timer)
        item.entry.ownerLost = undefined
        item.entry.controller.dispose()
      }
      idle.clear()
    },
  }
}

export const createScenePool = (options: ScenePoolOptions = {}) =>
  createScenePoolWith({
    idleMs: options.idleMs,
    makeCanvas: options.makeCanvas ?? (() => document.createElement("canvas")),
    deps: defaultDeps,
  })

const defaultPool = createScenePool()

if (typeof window !== "undefined") {
  window.addEventListener("pagehide", () => defaultPool.dispose())
}
onAnswerPurge(() => defaultPool.dispose())

export const acquireSceneRenderer = (events: { readonly lost: () => void; readonly reflections?: boolean; readonly host?: SceneHost }): SceneHandle => defaultPool.acquire(events)
