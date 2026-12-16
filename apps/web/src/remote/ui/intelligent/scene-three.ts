import {
  AmbientLight, BoxGeometry, BufferGeometry, CatmullRomCurve3, Color, ConeGeometry, CylinderGeometry, DirectionalLight, EdgesGeometry, ExtrudeGeometry, Shape, Group, HemisphereLight,
  InstancedMesh, LineBasicMaterial, LineSegments, Matrix4, Mesh, MeshStandardMaterial, PerspectiveCamera, Raycaster, Scene, SphereGeometry,
  TorusGeometry, TubeGeometry, Vector2, Vector3, WebGLRenderer, type Object3D,
} from "three"
import { framing, member, sceneBounds, scaled, shown, type Camera, type Part, type RenderScene, type Primitive, type Visibility } from "./geometry"

export type Label = { readonly id: string; readonly x: number; readonly y: number; readonly visible: boolean }

const MAX_GEOMETRIES = 512

function geometry(shape: Primitive): BufferGeometry {
  if (shape.kind === "box") return new BoxGeometry(...shape.size)
  if (shape.kind === "cylinder") return new CylinderGeometry(shape.radius, shape.radius, shape.height, 32)
  if (shape.kind === "cone") return new ConeGeometry(shape.radius, shape.height, 32)
  if (shape.kind === "sphere") return new SphereGeometry(shape.radius, 32, 16)
  if (shape.kind === "torus") return new TorusGeometry(shape.radius, shape.tube, 12, 48).rotateX(Math.PI / 2)
  if (shape.kind === "extrude") return new ExtrudeGeometry(new Shape(shape.outline.map(([x, y]) => new Vector2(x, y))), { depth: shape.depth, bevelEnabled: false })
  const curve = new CatmullRomCurve3(shape.points.map(point => new Vector3(...point)), !!shape.closed, "centripetal")
  return new TubeGeometry(curve, Math.min(400, Math.max(16, shape.points.length * 8)), shape.radius, 8, !!shape.closed)
}

export function createSceneRenderer(canvas: HTMLCanvasElement, scene: RenderScene, events: { readonly lost: () => void }) {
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
  const owned: { dispose: () => void }[] = []
  const groups = new Map<string, { group: Group; materials: MeshStandardMaterial[]; edges: LineBasicMaterial[]; part: Part }>()
  const pickable: Object3D[] = []
  let geometries = 0
  for (const part of scene.parts) {
    const group = new Group()
    const materials: MeshStandardMaterial[] = []
    const edges: LineBasicMaterial[] = []
    for (const mesh of part.meshes) {
      if (geometries++ >= MAX_GEOMETRIES) break
      const shape = geometry(mesh.shape)
      const material = new MeshStandardMaterial({ color: new Color(mesh.color), roughness: 0.55, metalness: 0.25, transparent: true })
      const outline = new LineBasicMaterial({ color: 0x0c0f16, transparent: true, opacity: 0.35 })
      owned.push(shape, material, outline)
      materials.push(material)
      edges.push(outline)
      if (mesh.matrices.length === 1) {
        const object = new Mesh(shape, material)
        object.applyMatrix4(new Matrix4().fromArray([...mesh.matrices[0]!]))
        object.userData.part = part.id
        const lines = new LineSegments(new EdgesGeometry(shape, 30), outline)
        owned.push(lines.geometry)
        object.add(lines)
        group.add(object)
        pickable.push(object)
        continue
      }
      const instances = new InstancedMesh(shape, material, mesh.matrices.length)
      mesh.matrices.forEach((matrix, index) => instances.setMatrixAt(index, new Matrix4().fromArray([...matrix])))
      instances.userData.part = part.id
      instances.computeBoundingSphere()
      group.add(instances)
      pickable.push(instances)
    }
    world.add(group)
    groups.set(part.id, { group, materials, edges, part })
  }
  let view: Camera = framing(sceneBounds(scene, { hidden: [], isolated: false, explode: 0 }))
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
  return {
    resize(nextWidth: number, nextHeight: number) {
      width = Math.max(1, nextWidth)
      height = Math.max(1, nextHeight)
      renderer.setSize(width, height, false)
      camera.aspect = width / height
      paint()
    },
    camera: () => view,
    setCamera(next: Camera) { view = next; paint() },
    setVisibility(next: Visibility) {
      state = next
      const chosen = scene.parts.filter(part => member(part, next.selected))
      const connected = new Set(chosen.flatMap(part => part.connects))
      for (const [id, entry] of groups) {
        const picked = member(entry.part, next.selected)
        entry.group.visible = shown(entry.part, next)
        entry.group.position.set(...scaled(entry.part.explode, next.explode))
        const opacity = !next.selected || picked ? 1 : connected.has(id) || (!!entry.part.group && connected.has(entry.part.group)) ? 0.55 : 0.18
        for (const material of entry.materials) {
          material.opacity = opacity
          material.depthWrite = opacity === 1
          material.emissive.set(picked ? 0x2a5bd7 : entry.part.highlighted ? 0x7a3d00 : 0x000000)
          material.emissiveIntensity = picked ? 0.35 : entry.part.highlighted ? 0.45 : 0
        }
        for (const edge of entry.edges) edge.opacity = picked ? 0.9 : 0.35 * opacity
      }
      paint()
    },
    pick(x: number, y: number): string | undefined {
      ray.setFromCamera(new Vector2(x / width * 2 - 1, -(y / height) * 2 + 1), camera)
      const hit = ray.intersectObjects(pickable.filter(object => object.parent?.visible), false)[0]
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
    dispose() {
      cancelAnimationFrame(frame)
      canvas.removeEventListener("webglcontextlost", lost)
      for (const item of owned) item.dispose()
      for (const object of pickable) if (object instanceof InstancedMesh) object.dispose()
      renderer.dispose()
      renderer.forceContextLoss()
    },
  }
}

export type SceneRenderer = ReturnType<typeof createSceneRenderer>
