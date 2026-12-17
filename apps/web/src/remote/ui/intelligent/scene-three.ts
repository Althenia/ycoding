import {
  AmbientLight, BoxGeometry, BufferAttribute, BufferGeometry, CatmullRomCurve3, Color, ConeGeometry, CylinderGeometry, DirectionalLight, EdgesGeometry, ExtrudeGeometry, Shape, Group, HemisphereLight,
  InstancedMesh, LineBasicMaterial, LineSegments, Matrix4, Mesh, MeshStandardMaterial, PerspectiveCamera, Raycaster, Scene, SphereGeometry,
  TorusGeometry, TubeGeometry, Vector2, Vector3, WebGLRenderer,
} from "three"
import { framing, member, scaled, shown, type Camera, type Matrix, type Part, type RenderScene, type Primitive, type Solid, type Visibility } from "./geometry"

export type Label = { readonly id: string; readonly x: number; readonly y: number; readonly visible: boolean }

const MAX_GEOMETRIES = 512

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

type Shared = { readonly geometry: BufferGeometry; readonly edges: EdgesGeometry; users: number }
type Piece = { readonly key: string; readonly count: number; readonly object: Mesh | InstancedMesh; readonly material: MeshStandardMaterial; readonly outline: LineBasicMaterial }
type Entry = { readonly group: Group; pieces: readonly Piece[]; part: Part }

const keyOf = (shape: Primitive) => shape.kind === "mesh" ? `mesh:${shape.key}` : JSON.stringify(shape)

export function createSceneRenderer(canvas: HTMLCanvasElement, events: { readonly lost: () => void }) {
  const renderer = new WebGLRenderer({ canvas, antialias: true, alpha: true, powerPreference: "low-power", preserveDrawingBuffer: false })
  renderer.setPixelRatio(Math.min(2, globalThis.devicePixelRatio || 1))
  const world = new Scene()
  const camera = new PerspectiveCamera(40, 1, 0.01, 1000)
  world.add(new HemisphereLight(0xf4f6ff, 0x30333c, 1.4), new AmbientLight(0xffffff, 0.35))
  const key = new DirectionalLight(0xffffff, 2.1)
  key.position.set(4, 8, 6)
  const rim = new DirectionalLight(0xbcd4ff, 0.8)
  rim.position.set(-6, 3, -5)
  world.add(key, rim)
  const shared = new Map<string, Shared>()
  const entries = new Map<string, Entry>()
  const scratch = new Matrix4()
  let scene: RenderScene = { parts: [], illustrative: true, unit: "" }

  const acquire = (shape: Primitive): Shared => {
    const known = shared.get(keyOf(shape))
    if (known) {
      known.users++
      return known
    }
    const made = geometry(shape)
    const item = { geometry: made, edges: new EdgesGeometry(made, 30), users: 1 }
    shared.set(keyOf(shape), item)
    return item
  }
  const release = (id: string) => {
    const item = shared.get(id)
    if (!item || --item.users > 0) return
    item.geometry.dispose()
    item.edges.dispose()
    shared.delete(id)
  }
  const place = (piece: Piece, matrices: readonly Matrix[]) => {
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
    const material = new MeshStandardMaterial({ color: new Color(solid.color), roughness: 0.55, metalness: 0.25, transparent: true })
    const outline = new LineBasicMaterial({ color: 0x0c0f16, transparent: true, opacity: 0.35 })
    const object = solid.matrices.length === 1 ? new Mesh(item.geometry, material) : new InstancedMesh(item.geometry, material, solid.matrices.length)
    object.matrixAutoUpdate = false
    object.userData.part = part
    if (!(object instanceof InstancedMesh)) object.add(new LineSegments(item.edges, outline))
    const piece = { key: keyOf(solid.shape), count: solid.matrices.length, object, material, outline }
    place(piece, solid.matrices)
    return piece
  }
  const drop = (piece: Piece) => {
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
        old.material.color.set(solid.color)
        place(old, solid.matrices)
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
  let view: Camera = framing(undefined)
  let state: Visibility = { hidden: [], isolated: false, explode: 0 }
  let frame = 0
  let width = 1
  let height = 1
  const draw = () => {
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
  const lost = (event: Event) => { event.preventDefault(); events.lost() }
  canvas.addEventListener("webglcontextlost", lost)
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
        piece.material.opacity = opacity
        piece.material.depthWrite = opacity === 1
        piece.material.emissive.set(picked ? 0x2a5bd7 : entry.part.highlighted ? 0x7a3d00 : 0x000000)
        piece.material.emissiveIntensity = picked ? 0.35 : entry.part.highlighted ? 0.45 : 0
        piece.outline.opacity = picked ? 0.9 : 0.35 * opacity
      }
    }
    paint()
  }
  return {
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
      renderer.setSize(width, height, false)
      camera.aspect = width / height
      paint()
    },
    camera: () => view,
    setCamera(next: Camera) { view = next; paint() },
    setVisibility: show,
    pick(x: number, y: number): string | undefined {
      world.updateMatrixWorld()
      ray.setFromCamera(new Vector2(x / width * 2 - 1, -(y / height) * 2 + 1), camera)
      const hit = ray.intersectObjects(objects().filter(object => object.parent?.visible), false)[0]
      return typeof hit?.object.userData.part === "string" ? hit.object.userData.part : undefined
    },
    labels(): readonly Label[] {
      draw()
      return scene.parts.map(part => {
        const point = new Vector3(...part.anchor).add(new Vector3(...scaled(part.explode, state.explode))).project(camera)
        return { id: part.id, x: (point.x + 1) / 2 * width, y: (1 - point.y) / 2 * height, visible: shown(part, state) && point.z < 1 }
      })
    },
    triangles: () => renderer.info.render.triangles,
    geometries: () => shared.size,
    dispose() {
      cancelAnimationFrame(frame)
      canvas.removeEventListener("webglcontextlost", lost)
      for (const entry of entries.values()) entry.pieces.forEach(drop)
      entries.clear()
      renderer.dispose()
      renderer.forceContextLoss()
    },
  }
}

export type SceneRenderer = ReturnType<typeof createSceneRenderer>
