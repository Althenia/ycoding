export type Vec3 = readonly [number, number, number]
export type Matrix = readonly number[]

export type Primitive =
  | { readonly kind: "box"; readonly size: Vec3 }
  | { readonly kind: "cylinder"; readonly radius: number; readonly height: number }
  | { readonly kind: "cone"; readonly radius: number; readonly height: number }
  | { readonly kind: "sphere"; readonly radius: number }
  | { readonly kind: "torus"; readonly radius: number; readonly tube: number }
  | { readonly kind: "tube"; readonly points: readonly Vec3[]; readonly radius: number; readonly closed?: boolean }
  | { readonly kind: "extrude"; readonly outline: readonly (readonly [number, number])[]; readonly depth: number }
  | { readonly kind: "mesh"; readonly key: string; readonly positions: Float32Array; readonly min: Vec3; readonly max: Vec3 }

export type Solid = { readonly shape: Primitive; readonly color: string; readonly tone?: string; readonly matrices: readonly Matrix[] }

export type Part = {
  readonly id: string
  readonly label: string
  readonly group?: string
  readonly description: string
  readonly connects: readonly string[]
  readonly meshes: readonly Solid[]
  readonly explode: Vec3
  readonly anchor: Vec3
  readonly missing?: string
  readonly value?: string
  readonly highlighted?: boolean
}

export type RenderScene = { readonly parts: readonly Part[]; readonly illustrative: boolean; readonly unit: string }

export type Transform = { readonly position?: Vec3; readonly rotation?: Vec3; readonly scale?: Vec3 }

export const IDENTITY: Matrix = [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1]

export function compose(transform: Transform): Matrix {
  const [x, y, z] = transform.position ?? [0, 0, 0]
  const [a, b, c] = (transform.rotation ?? [0, 0, 0]).map(degrees => degrees * Math.PI / 180)
  const [sx, sy, sz] = transform.scale ?? [1, 1, 1]
  const ca = Math.cos(a!), sa = Math.sin(a!), cb = Math.cos(b!), sb = Math.sin(b!), cc = Math.cos(c!), sc = Math.sin(c!)
  return [
    cb * cc * sx, (ca * sc + sa * sb * cc) * sx, (sa * sc - ca * sb * cc) * sx, 0,
    -cb * sc * sy, (ca * cc - sa * sb * sc) * sy, (sa * cc + ca * sb * sc) * sy, 0,
    sb * sz, -sa * cb * sz, ca * cb * sz, 0,
    x, y, z, 1,
  ]
}

export function multiply(left: Matrix, right: Matrix): Matrix {
  return Array.from({ length: 16 }, (_, index) => {
    const column = Math.floor(index / 4)
    const row = index % 4
    return [0, 1, 2, 3].reduce((sum, k) => sum + left[k * 4 + row]! * right[column * 4 + k]!, 0)
  })
}

export function apply(matrix: Matrix, [x, y, z]: Vec3): Vec3 {
  return [
    matrix[0]! * x + matrix[4]! * y + matrix[8]! * z + matrix[12]!,
    matrix[1]! * x + matrix[5]! * y + matrix[9]! * z + matrix[13]!,
    matrix[2]! * x + matrix[6]! * y + matrix[10]! * z + matrix[14]!,
  ]
}

function localCorners(shape: Primitive): readonly Vec3[] {
  if (shape.kind === "mesh") return [0, 1].flatMap(u => [0, 1].flatMap(v => [0, 1].map(w => [u ? shape.max[0] : shape.min[0], v ? shape.max[1] : shape.min[1], w ? shape.max[2] : shape.min[2]] as const)))
  if (shape.kind === "extrude") return shape.outline.flatMap(([x, y]) => [[x, y, 0], [x, y, shape.depth]] as const)
  if (shape.kind === "tube") return shape.points.flatMap(([x, y, z]) => [[x - shape.radius, y - shape.radius, z - shape.radius], [x + shape.radius, y + shape.radius, z + shape.radius]] as const)
  const [hx, hy, hz] = shape.kind === "box" ? shape.size.map(value => value / 2)
    : shape.kind === "sphere" ? [shape.radius, shape.radius, shape.radius]
    : shape.kind === "torus" ? [shape.radius + shape.tube, shape.tube, shape.radius + shape.tube]
    : [shape.radius, shape.height / 2, shape.radius]
  return [-1, 1].flatMap(u => [-1, 1].flatMap(v => [-1, 1].map(w => [u * hx!, v * hy!, w * hz!] as const)))
}

export type Bounds = { readonly min: Vec3; readonly max: Vec3 }

export function partBounds(part: Part, offset: Vec3 = [0, 0, 0]): Bounds | undefined {
  const points = part.meshes.flatMap(mesh => mesh.matrices.flatMap(matrix => localCorners(mesh.shape).map(corner => apply(matrix, corner))))
  if (!points.length) return undefined
  const axis = (index: 0 | 1 | 2, pick: (...values: number[]) => number) => pick(...points.map(point => point[index])) + offset[index]
  return { min: [axis(0, Math.min), axis(1, Math.min), axis(2, Math.min)], max: [axis(0, Math.max), axis(1, Math.max), axis(2, Math.max)] }
}

export function union(bounds: readonly (Bounds | undefined)[]): Bounds | undefined {
  const known = bounds.filter((entry): entry is Bounds => !!entry)
  if (!known.length) return undefined
  const axis = (index: 0 | 1 | 2, side: "min" | "max") => (side === "min" ? Math.min : Math.max)(...known.map(entry => entry[side][index]))
  return { min: [axis(0, "min"), axis(1, "min"), axis(2, "min")], max: [axis(0, "max"), axis(1, "max"), axis(2, "max")] }
}

export type Camera = { readonly yaw: number; readonly pitch: number; readonly distance: number; readonly target: Vec3 }
export type Visibility = { readonly selected?: string; readonly hidden: readonly string[]; readonly isolated: boolean; readonly explode: number }

export function center(bounds: Bounds): Vec3 {
  return [(bounds.min[0] + bounds.max[0]) / 2, (bounds.min[1] + bounds.max[1]) / 2, (bounds.min[2] + bounds.max[2]) / 2]
}

export function radius(bounds: Bounds): number {
  return Math.max(0.001, Math.hypot(bounds.max[0] - bounds.min[0], bounds.max[1] - bounds.min[1], bounds.max[2] - bounds.min[2]) / 2)
}

export type Viewport = { readonly width: number; readonly height: number; readonly left?: number; readonly right?: number; readonly top?: number; readonly bottom?: number }

const HALF_FOV = Math.tan(Math.PI / 9)
const FIT = 0.98

export function framing(shapes: Bounds | readonly Bounds[] | undefined, yaw = -0.6, pitch = 0.42, viewport: Viewport = { width: 1, height: 1 }): Camera {
  const boxes = shapes === undefined ? [] : "min" in shapes ? [shapes] : shapes
  const bounds = union(boxes)
  if (!bounds) return { yaw, pitch, distance: 6, target: [0, 0, 0] }
  const left = viewport.left ?? 0
  const right = viewport.right ?? 0
  const top = viewport.top ?? 0
  const bottom = viewport.bottom ?? 0
  const available = Math.max(1, viewport.width - left - right)
  const vertical = HALF_FOV * Math.max(1, viewport.height - top - bottom) / Math.max(1, viewport.height) * FIT
  const horizontal = HALF_FOV * available / Math.max(1, viewport.height) * FIT
  const flat = Math.cos(pitch)
  const toward: Vec3 = [Math.sin(yaw) * flat, Math.sin(pitch), Math.cos(yaw) * flat]
  const across: Vec3 = [Math.cos(yaw), 0, -Math.sin(yaw)]
  const up: Vec3 = [-Math.sin(pitch) * Math.sin(yaw), Math.cos(pitch), -Math.sin(pitch) * Math.cos(yaw)]
  const middle = center(bounds)
  const dot = (a: Vec3, b: Vec3) => a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
  const offsets = boxes.flatMap(box => [0, 1].flatMap(x => [0, 1].flatMap(y => [0, 1].map((z): Vec3 => [(x ? box.max[0] : box.min[0]) - middle[0], (y ? box.max[1] : box.min[1]) - middle[1], (z ? box.max[2] : box.min[2]) - middle[2]]))))
  const pixel = HALF_FOV / (Math.max(1, viewport.height) / 2)
  const wanted = (left - right) / 2 * pixel
  const lifted = (bottom - top) / 2 * pixel
  const seen = (aim: Vec3, distance: number) => offsets.map(offset => {
    const relative: Vec3 = [offset[0] - aim[0], offset[1] - aim[1], offset[2] - aim[2]]
    const depth = distance - dot(relative, toward)
    return { x: dot(relative, across) / depth, y: dot(relative, up) / depth, depth }
  })
  const fits = (aim: Vec3, distance: number) => seen(aim, distance).every(point => point.depth > 0 && Math.abs(point.x - wanted) <= horizontal && Math.abs(point.y - lifted) <= vertical)
  const nearest = (aim: Vec3) => {
    const behind = Math.max(...offsets.map(offset => dot([offset[0] - aim[0], offset[1] - aim[1], offset[2] - aim[2]], toward)))
    let low = Math.max(0.001, behind), high = Math.max(low * 2, 1)
    while (!fits(aim, high)) high *= 2
    for (let step = 0; step < 40; step++) {
      const mid = (low + high) / 2
      if (fits(aim, mid)) high = mid
      else low = mid
    }
    return high
  }
  let aim: Vec3 = [0, 0, 0]
  let distance = nearest(aim)
  let best = { distance, aim }
  for (let pass = 0; pass < 16; pass++) {
    const points = seen(aim, distance)
    const xs = points.map(point => point.x), ys = points.map(point => point.y)
    const middleX = (Math.max(...xs) + Math.min(...xs)) / 2 - wanted, middleY = (Math.max(...ys) + Math.min(...ys)) / 2 - lifted
    aim = [aim[0] + (across[0] * middleX + up[0] * middleY) * distance * 0.5, aim[1] + (across[1] * middleX + up[1] * middleY) * distance * 0.5, aim[2] + (across[2] * middleX + up[2] * middleY) * distance * 0.5]
    distance = nearest(aim)
    if (distance < best.distance) best = { distance, aim }
  }
  return { yaw, pitch, distance: best.distance, target: [middle[0] + best.aim[0], middle[1] + best.aim[1], middle[2] + best.aim[2]] }
}

export function spreadRows(wanted: readonly number[], min: number, max: number, gap: number): readonly number[] {
  const rows = wanted.reduce<number[]>((placed, row) => [...placed, Math.max(row, min, (placed.at(-1) ?? -Infinity) + gap)], [])
  return rows.reduceRight<number[]>((placed, row, index) => [Math.min(row, placed[0] === undefined ? max : placed[0] - gap, max - gap * (rows.length - 1 - index)), ...placed], [])
}

export const member = (part: Part, id: string | undefined) => !!id && (part.id === id || part.group === id)

export function shown(part: Part, visibility: Visibility): boolean {
  if (visibility.isolated && visibility.selected) return member(part, visibility.selected)
  return !visibility.hidden.some(id => member(part, id))
}

export type Entry = { readonly id: string; readonly label: string; readonly description: string; readonly connects: readonly string[]; readonly members: readonly Part[] }

const described = (members: readonly Part[]) => {
  const unique = members.filter((part, index) => part.description && members.findIndex(other => other.description === part.description) === index)
  return unique.length === 1 ? unique[0]!.description : unique.map(part => `${part.label}: ${part.description}`).join(" ")
}

export function entries(scene: RenderScene): readonly Entry[] {
  const seen = new Map<string, Part[]>()
  for (const part of scene.parts) seen.set(part.group ?? part.id, [...seen.get(part.group ?? part.id) ?? [], part])
  const owner = (id: string) => scene.parts.find(part => part.id === id)?.group ?? id
  return [...seen].map(([id, members]) => ({
    id,
    label: members.length === 1 && members[0]!.id === id ? members[0]!.label : title(id),
    description: described(members),
    connects: [...new Set(members.flatMap(part => part.connects.map(owner)))].filter(other => other !== id),
    members,
  }))
}

export type PartRow = { readonly id: string; readonly label: string; readonly group: string; readonly state: string; readonly value: string }

const title = (id: string) => id.slice(0, 1).toUpperCase() + id.slice(1).replace(/[-_.]/g, " ")

export function partRows(scene: RenderScene, visibility: Visibility): readonly PartRow[] {
  return scene.parts.filter(part => shown(part, visibility)).map(part => ({
    id: part.id, label: part.label, group: part.group ? title(part.group) : "", state: part.highlighted ? "Highlighted" : "", value: part.value ?? "",
  }))
}

export function sceneBoxes(scene: RenderScene, visibility: Visibility, only?: string): readonly Bounds[] {
  return scene.parts.filter(part => only ? member(part, only) : shown(part, visibility)).flatMap(part => partBounds(part, scaled(part.explode, visibility.explode)) ?? [])
}

export const scaled = (vector: Vec3, factor: number): Vec3 => [vector[0] * factor, vector[1] * factor, vector[2] * factor]
