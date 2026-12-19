import type { Spec } from "./engine"
import { apply, type Matrix, type Part, type Primitive, type RenderScene, type Vec3 } from "./geometry"

export type DialShape = { readonly id: string; readonly d: string; readonly color: string; readonly width?: number }
export type Dial = { readonly viewBox: string; readonly shapes: readonly DialShape[] }
export type DialView = Dial & { readonly part: string; readonly label: string }

type Piece = { readonly id: string; readonly color: string; readonly rings: readonly (readonly Vec3[])[]; readonly width?: number }

const circle = (radius: number, plane: "xz" | "xy", at = 0): readonly Vec3[] =>
  Array.from({ length: 32 }, (_, index) => {
    const angle = index / 32 * Math.PI * 2
    const a = Math.cos(angle) * radius, b = Math.sin(angle) * radius
    return plane === "xz" ? [a, at, b] as const : [a, b, at] as const
  })

function outlines(shape: Primitive): { readonly rings: readonly (readonly Vec3[])[]; readonly width?: number } {
  if (shape.kind === "extrude") return { rings: [shape.outline.map(([x, y]) => [x, y, 0] as const)] }
  if (shape.kind === "torus") return { rings: [circle(shape.radius, "xz")], width: shape.tube * 2 }
  if (shape.kind === "tube") return { rings: [shape.points], width: shape.radius * 2 }
  if (shape.kind === "sphere") return { rings: [circle(shape.radius, "xz"), circle(shape.radius, "xy")] }
  if (shape.kind === "cylinder" || shape.kind === "cone") return { rings: [circle(shape.radius, "xz", -shape.height / 2), circle(shape.kind === "cone" ? 0 : shape.radius, "xz", shape.height / 2)] }
  const [x, y, z] = shape.kind === "box" ? shape.size.map(value => value / 2) as [number, number, number] : [(shape.max[0] - shape.min[0]) / 2, (shape.max[1] - shape.min[1]) / 2, (shape.max[2] - shape.min[2]) / 2]
  return { rings: [[[-x, -y, -z], [x, -y, -z], [x, y, -z], [-x, y, -z], [-x, -y, z], [x, -y, z], [x, y, z], [-x, y, z]]] }
}

const hull = (points: readonly (readonly [number, number])[]): readonly (readonly [number, number])[] => {
  const sorted = [...points].sort((a, b) => a[0] - b[0] || a[1] - b[1])
  const cross = (o: readonly [number, number], a: readonly [number, number], b: readonly [number, number]) => (a[0] - o[0]) * (b[1] - o[1]) - (a[1] - o[1]) * (b[0] - o[0])
  const chain = (list: readonly (readonly [number, number])[]) => list.reduce<(readonly [number, number])[]>((kept, point) => {
    while (kept.length >= 2 && cross(kept.at(-2)!, kept.at(-1)!, point) <= 0) kept.pop()
    kept.push(point)
    return kept
  }, [])
  const lower = chain(sorted)
  const upper = chain([...sorted].reverse())
  return [...lower.slice(0, -1), ...upper.slice(0, -1)]
}

const placed = (part: Part): readonly Piece[] => part.meshes.flatMap(solid => {
  const { rings, width } = outlines(solid.shape)
  return solid.matrices.map((matrix: Matrix) => ({ id: part.id, color: solid.color, rings: rings.map(ring => ring.map(point => apply(matrix, point))), width }))
})

export function dial(scene: RenderScene, part: string): Dial | undefined {
  const group = scene.parts.find(entry => entry.id === part)?.group
  if (!group) return undefined
  const pieces = scene.parts.filter(entry => entry.group === group).flatMap(placed)
  const points = pieces.flatMap(piece => piece.rings.flat())
  if (!points.length) return undefined
  const span = [0, 1, 2].map(axis => Math.max(...points.map(point => point[axis]!)) - Math.min(...points.map(point => point[axis]!)))
  const drop = span.indexOf(Math.min(...span))
  const flat = (point: Vec3): readonly [number, number] => drop === 2 ? [point[0], -point[1]] : drop === 0 ? [point[2], -point[1]] : [point[0], point[2]]
  const projected = points.map(flat)
  const xs = projected.map(point => point[0]), ys = projected.map(point => point[1])
  const side = Math.max(Math.max(...xs) - Math.min(...xs), Math.max(...ys) - Math.min(...ys)) * 1.16 || 1
  const cx = (Math.max(...xs) + Math.min(...xs)) / 2, cy = (Math.max(...ys) + Math.min(...ys)) / 2
  const path = (ring: readonly (readonly [number, number])[], closed: boolean) => `M${ring.map(point => `${point[0].toFixed(3)} ${point[1].toFixed(3)}`).join("L")}${closed ? "Z" : ""}`
  const shapes = pieces.flatMap((piece): DialShape[] => piece.rings.map(ring => {
    const flattened = ring.map(flat)
    return piece.width === undefined
      ? { id: piece.id, d: path(piece.rings.length === 1 && ring.length > 8 ? flattened : hull(flattened), true), color: piece.color }
      : { id: piece.id, d: path(flattened, true), color: piece.color, width: piece.width }
  }))
  return { viewBox: `${(cx - side / 2).toFixed(3)} ${(cy - side / 2).toFixed(3)} ${side.toFixed(3)} ${side.toFixed(3)}`, shapes }
}

export function dialPart(spec: Spec, items: readonly string[]): string | undefined {
  const scene = spec.scene
  if (!scene) return undefined
  return spec.bindings.flatMap(binding => {
    if (binding.property !== "label" || !items.includes(binding.node)) return []
    const group = scene.parts.find(part => part.id === binding.part)?.group
    const driven = !!group && spec.bindings.some(other => other.property === "rotation" && scene.parts.find(part => part.id === other.part)?.group === group)
    return driven ? [binding.part] : []
  }).at(0)
}
