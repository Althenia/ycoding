import type { AtelierSpec } from "@ycoding-ai/remote/atelier"
import { IDENTITY, apply, compose, multiply, type Matrix, type Part, type Primitive, type RenderScene, type Solid, type Vec3 } from "./geometry"
import { meshState, type MeshState } from "./mesh-artifact"

export type Bound = { readonly highlight?: boolean; readonly visible?: boolean; readonly rotation?: number; readonly label?: string }

const TONES: Readonly<Record<AtelierSpec.Tone, string>> = {
  frame: "#4a6fa5", metal: "#a3adb8", rubber: "#2d3036", accent: "#e08a3c", muted: "#7f8792", glass: "#9fd0e3", warm: "#c9774b", cool: "#5f93bd",
}

const translate = (vector: Vec3): Matrix => compose({ position: vector })

function primitive(shape: AtelierSpec.Shape, meshes: (artifact: string) => MeshState | undefined): Primitive | undefined {
  if (shape.type === "mesh") {
    const mesh = meshes(shape.artifact)
    return mesh?.status === "ready" ? { kind: "mesh", key: mesh.key, positions: mesh.positions, min: mesh.min, max: mesh.max } : undefined
  }
  if (shape.type === "box") return { kind: "box", size: shape.size }
  if (shape.type === "cylinder") return { kind: "cylinder", radius: shape.radius, height: shape.height }
  if (shape.type === "cone") return { kind: "cone", radius: shape.radius, height: shape.height }
  if (shape.type === "sphere") return { kind: "sphere", radius: shape.radius }
  if (shape.type === "torus") return { kind: "torus", radius: shape.radius, tube: shape.tube }
  if (shape.type === "tube") return { kind: "tube", points: shape.points, radius: shape.radius, closed: shape.closed }
  if (shape.type === "extrude") return { kind: "extrude", outline: shape.outline, depth: shape.depth }
  return undefined
}

function missing(shape: AtelierSpec.Shape, meshes: (artifact: string) => MeshState | undefined): string | undefined {
  if (shape.type !== "mesh") return undefined
  const mesh = meshes(shape.artifact)
  if (!mesh) return `its mesh artifact ${shape.artifact} is not available here, so the part has no geometry in this view.`
  if (mesh.status === "loading") return `its mesh artifact ${shape.artifact} is loading.`
  return mesh.status === "failed" ? `its mesh artifact ${shape.artifact} could not be loaded: ${mesh.message}.` : undefined
}

function around(axis: Vec3, degrees: number): Matrix {
  const length = Math.hypot(axis[0], axis[1], axis[2]) || 1
  const x = axis[0] / length, y = axis[1] / length, z = axis[2] / length
  const angle = degrees * Math.PI / 180
  const c = Math.cos(angle), s = Math.sin(angle), t = 1 - c
  return [
    t * x * x + c, t * x * y + s * z, t * x * z - s * y, 0,
    t * x * y - s * z, t * y * y + c, t * y * z + s * x, 0,
    t * x * z + s * y, t * y * z - s * x, t * z * z + c, 0,
    0, 0, 0, 1,
  ]
}

function local(part: AtelierSpec.Part, turn: number): Matrix {
  const pivot = part.pivot
  const placed = multiply(translate(part.position), translate(pivot))
  const turned = turn ? multiply(placed, around(part.axis, turn)) : placed
  return multiply(multiply(turned, compose({ rotation: part.rotation, scale: part.scale })), translate([-pivot[0], -pivot[1], -pivot[2]]))
}

function copies(instances: AtelierSpec.Instances): readonly Matrix[] {
  if (instances.type === "single") return [IDENTITY]
  if (instances.type === "offsets") return instances.offsets.map(translate)
  return Array.from({ length: instances.count }, (_, index) => {
    const degrees = 360 * index / instances.count
    const spin: Vec3 = instances.axis === "x" ? [degrees, 0, 0] : instances.axis === "y" ? [0, degrees, 0] : [0, 0, degrees]
    const offset: Vec3 = instances.axis === "x" ? [0, instances.radius, 0] : [instances.radius, 0, 0]
    return multiply(compose({ rotation: spin }), translate(offset))
  })
}

export function renderScene(scene: AtelierSpec.Scene, bound: ReadonlyMap<string, Bound>, meshes: (artifact: string) => MeshState | undefined = meshState): RenderScene {
  const byID = new Map(scene.parts.map(part => [part.id, part]))
  const world = new Map<string, Matrix>()
  const offsets = new Map<string, Vec3>()
  const resolve = (part: AtelierSpec.Part): Matrix => {
    const known = world.get(part.id)
    if (known) return known
    const parent = part.parent ? byID.get(part.parent) : undefined
    const own = local(part, bound.get(part.id)?.rotation ?? 0)
    const matrix = parent ? multiply(resolve(parent), own) : own
    world.set(part.id, matrix)
    return matrix
  }
  const explode = (part: AtelierSpec.Part): Vec3 => {
    const known = offsets.get(part.id)
    if (known) return known
    const parent = part.parent ? byID.get(part.parent) : undefined
    const base = parent ? explode(parent) : [0, 0, 0] as const
    const total: Vec3 = [base[0] + part.explode[0], base[1] + part.explode[1], base[2] + part.explode[2]]
    offsets.set(part.id, total)
    return total
  }
  const parts = scene.parts.flatMap((part): Part[] => {
    const binding = bound.get(part.id)
    if (binding?.visible === false) return []
    const shape = primitive(part.shape, meshes)
    const matrix = resolve(part)
    const solids: Solid[] = shape ? [{ shape, color: TONES[part.tone], tone: part.tone, matrices: copies(part.instances).map(copy => multiply(matrix, copy)) }] : []
    return [{
      id: part.id, label: part.label, group: part.group, description: part.text ?? "", connects: part.connects, meshes: solids, explode: explode(part),
      anchor: apply(matrix, part.anchor), value: binding?.label, highlighted: binding?.highlight,
      missing: missing(part.shape, meshes),
    }]
  })
  return { parts, illustrative: true, unit: scene.units }
}
