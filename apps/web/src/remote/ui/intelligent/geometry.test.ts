import { expect, test } from "bun:test"
import { entries, framing, spreadRows, type Bounds, type Camera, type Part, type Vec3 } from "./geometry"

const TAN = Math.tan(20 * Math.PI / 180)

const corners = (bounds: Bounds): Vec3[] => [0, 1].flatMap(x => [0, 1].flatMap(y => [0, 1].map(z => [x ? bounds.max[0] : bounds.min[0], y ? bounds.max[1] : bounds.min[1], z ? bounds.max[2] : bounds.min[2]] as const)))

const project = (camera: Camera, point: Vec3, width: number, height: number) => {
  const flat = Math.cos(camera.pitch)
  const toward = [Math.sin(camera.yaw) * flat, Math.sin(camera.pitch), Math.cos(camera.yaw) * flat] as const
  const right = [Math.cos(camera.yaw), 0, -Math.sin(camera.yaw)] as const
  const up = [-Math.sin(camera.pitch) * Math.sin(camera.yaw), Math.cos(camera.pitch), -Math.sin(camera.pitch) * Math.cos(camera.yaw)] as const
  const offset = [point[0] - camera.target[0], point[1] - camera.target[1], point[2] - camera.target[2]] as const
  const dot = (a: readonly number[]) => a[0]! * offset[0] + a[1]! * offset[1] + a[2]! * offset[2]
  const depth = camera.distance - dot(toward)
  return { x: width / 2 + dot(right) / (depth * TAN) * height / 2, y: height / 2 - dot(up) / (depth * TAN) * height / 2 }
}

const extent = (bounds: Bounds, camera: Camera, width: number, height: number) => {
  const points = corners(bounds).map(point => project(camera, point, width, height))
  return { left: Math.min(...points.map(p => p.x)), right: Math.max(...points.map(p => p.x)), top: Math.min(...points.map(p => p.y)), bottom: Math.max(...points.map(p => p.y)) }
}

const long: Bounds = { min: [-20, -12, -70], max: [20, 12, 55] }

test("a long assembly fills the viewport along its limiting axis from any yaw and pitch without leaving it", () => {
  for (const yaw of [0, 0.5, 1.2, 2.4, -1]) {
    for (const pitch of [0, 0.35, -0.5]) {
      const camera = framing(long, yaw, pitch, { width: 640, height: 380 })
      const box = extent(long, camera, 640, 380)
      expect(box.left).toBeGreaterThanOrEqual(0)
      expect(box.right).toBeLessThanOrEqual(640)
      expect(box.top).toBeGreaterThanOrEqual(0)
      expect(box.bottom).toBeLessThanOrEqual(380)
      expect(Math.max((box.right - box.left) / 640, (box.bottom - box.top) / 380)).toBeGreaterThan(0.8)
    }
  }
})

test("reserved side margins keep the assembly inside the space between them and centre it there", () => {
  const camera = framing(long, 0.5, 0.35, { width: 640, height: 380, left: 120, right: 180 })
  const box = extent(long, camera, 640, 380)
  expect(box.left).toBeGreaterThanOrEqual(120 - 1)
  expect(box.right).toBeLessThanOrEqual(640 - 180 + 1)
  expect((box.left + box.right) / 2).toBeCloseTo(120 + (640 - 300) / 2, 0)
})

test("a reserved bottom margin keeps the assembly above it", () => {
  const camera = framing(long, 0.5, 0.35, { width: 640, height: 380, bottom: 40 })
  const box = extent(long, camera, 640, 380)
  expect(box.bottom).toBeLessThanOrEqual(380 - 40 + 1)
  expect(box.top).toBeGreaterThanOrEqual(-1)
})

test("a tall viewport frames by width and a wide one by height", () => {
  const tall = extent(long, framing(long, 0.5, 0.35, { width: 300, height: 600 }), 300, 600)
  const wide = extent(long, framing(long, 0.5, 0.35, { width: 900, height: 300 }), 900, 300)
  expect(tall.right - tall.left).toBeGreaterThan(300 * 0.8)
  expect(wide.bottom - wide.top).toBeGreaterThan(300 * 0.8)
  expect(tall.left).toBeGreaterThanOrEqual(0)
  expect(wide.right).toBeLessThanOrEqual(900)
})

test("framing the parts one by one fits tighter than framing their joint box", () => {
  const parts: Bounds[] = [{ min: [-60, -5, -60], max: [-50, 5, -50] }, { min: [50, -5, 50], max: [60, 5, 60] }]
  const joint: Bounds = { min: [-60, -5, -60], max: [60, 5, 60] }
  const view = { width: 640, height: 380 }
  expect(framing(parts, 0.785, 0.1, view).distance).toBeLessThan(framing(joint, 0.785, 0.1, view).distance)
  const box = parts.map(part => extent(part, framing(parts, 0.785, 0.1, view), 640, 380))
  expect(Math.min(...box.map(entry => entry.left))).toBeGreaterThanOrEqual(0)
  expect(Math.max(...box.map(entry => entry.right))).toBeLessThanOrEqual(640)
})

test("without bounds the default camera is kept", () => {
  expect(framing(undefined, 1, 0.2)).toEqual({ yaw: 1, pitch: 0.2, distance: 6, target: [0, 0, 0] })
})

test("label rows keep their wanted heights when they fit and keep the minimum gap inside the range when they crowd", () => {
  expect(spreadRows([40, 120, 200], 10, 300, 24)).toEqual([40, 120, 200])
  const crowded = spreadRows([100, 101, 102, 103], 10, 300, 24)
  expect(crowded.slice(1).every((row, index) => row - crowded[index]! >= 24)).toBe(true)
  const low = spreadRows([280, 290, 299, 300], 10, 300, 24)
  expect(low.at(-1)).toBeLessThanOrEqual(300)
  expect(low.slice(1).every((row, index) => row - low[index]! >= 24)).toBe(true)
  expect(low[0]).toBeGreaterThanOrEqual(10)
})

const part = (id: string, group: string | undefined, description: string): Part => ({ id, label: `Part ${id}`, group, description, connects: [], meshes: [], explode: [0, 0, 0], anchor: [0, 0, 0] })

test("a group explains itself with the descriptions its parts carry and never lists the labels of parts that say nothing", () => {
  const [group] = entries({ illustrative: true, unit: "mm", parts: [part("ring", "iris", "The ring sets the opening."), part("blade-1", "iris", ""), part("blade-2", "iris", ""), part("blade-3", "iris", "")] })
  expect(group!.description).toBe("The ring sets the opening.")
  const [pair] = entries({ illustrative: true, unit: "mm", parts: [part("a", "pair", "Holds the lens."), part("b", "pair", "Locks the mount."), part("c", "pair", "Holds the lens.")] })
  expect(pair!.description).toBe("Part a: Holds the lens. Part b: Locks the mount.")
})
