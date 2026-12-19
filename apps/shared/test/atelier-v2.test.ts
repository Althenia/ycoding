import { expect, test } from "bun:test"
import { readdirSync } from "node:fs"
import { AtelierEval, AtelierSpec, AtelierStream, composition } from "../src/remote/atelier"

type Case = { readonly block: string; readonly set?: readonly (readonly [string, AtelierSpec.Value])[]; readonly [key: string]: unknown }
type Expect = {
  readonly segments: readonly unknown[]
  readonly issues: readonly { readonly code: string; readonly block: string | null }[]
  readonly blocks?: readonly { readonly id: string; readonly revision: number; readonly state: string; readonly kind: string; readonly parts: number; readonly title?: string; readonly reason?: string }[]
  readonly legacy?: readonly string[]
  readonly evaluations?: readonly (Case & { readonly expect: Readonly<Record<string, string>> })[]
  readonly failures?: readonly (Case & { readonly expect: Readonly<Record<string, string>> })[]
  readonly rejected?: readonly { readonly block: string; readonly input: string; readonly value: AtelierSpec.Value }[]
  readonly affected?: readonly { readonly block: string; readonly changed: readonly string[]; readonly expect: readonly string[] }[]
  readonly texts?: readonly (Case & { readonly view: string; readonly expect: string })[]
  readonly checks?: readonly (Case & { readonly expect: Readonly<Record<string, boolean>> })[]
  readonly charts?: readonly (Case & { readonly view: string; readonly points: number; readonly samples: readonly (readonly [number, string, string])[] })[]
  readonly blurs?: readonly (Case & { readonly view: string; readonly level: string | null; readonly alt: string })[]
  readonly differences?: readonly { readonly current: number; readonly baseline: number; readonly absolute: string; readonly relative: string | null }[]
}

const directory = new URL("../../schema/tests/fixtures/ui-v2/", import.meta.url)
const corpus = await Promise.all(
  readdirSync(directory).filter(name => name.endsWith(".md")).sort().map(async name => {
    const stem = name.slice(0, -3)
    const text = await Bun.file(new URL(name, directory)).text()
    const expected: Expect = await Bun.file(new URL(`${stem}.json`, directory)).json()
    return { name: stem, text, expected }
  }),
)

const segments = (compiled: AtelierStream.Compiled): unknown[] => compiled.segments.map(segment =>
  segment.type === "text" ? ["text", segment.text]
    : segment.type === "block" ? ["block", segment.id]
    : segment.type === "legacy" ? ["legacy", segment.index]
    : segment.type === "issue" ? ["issue", segment.index]
    : ["pending"])

const summary = (compiled: AtelierStream.Compiled) => ({
  segments: segments(compiled),
  issues: compiled.issues.map(issue => ({ code: issue.code, block: issue.block ?? null })),
  legacy: compiled.legacy.map(item => item.id),
  blocks: compiled.blocks.map(block => ({ id: block.id, revision: block.revision, state: block.state, title: block.spec.title })),
})

const spec = (compiled: AtelierStream.Compiled, id: string) => {
  const found = compiled.blocks.find(block => block.id === id)
  if (!found) throw new Error(`missing block ${id}`)
  return found.spec
}

const prepared = (compiled: AtelierStream.Compiled, item: Case) => {
  const block = spec(compiled, item.block)
  const state = (item.set ?? []).reduce((current: AtelierEval.State, [id, value]) => {
    const next = AtelierEval.set(block, current, id, value)
    if ("fault" in next) throw new Error(`rejected ${id}`)
    return next.state
  }, AtelierEval.defaults(block))
  return { block, state }
}

test("golden corpus has the shared cases", () => {
  expect(corpus.map(item => item.name)).toEqual(["bicycle", "cooler", "domain", "exact-code", "lens", "new-subject", "queue", "streaming", "text-only", "trust", "wheel-speeds", "workers"])
})

for (const { name, text, expected } of corpus) {
  test(`${name}: compiles to the same ordered segments, blocks and issues as Rust`, () => {
    const compiled = AtelierStream.compile(text)
    expect(segments(compiled)).toEqual([...expected.segments])
    expect(compiled.issues.map((issue): { code: string; block: string | null } => ({ code: issue.code, block: issue.block ?? null }))).toEqual([...expected.issues])
    expect(compiled.legacy.map(item => item.id)).toEqual([...(expected.legacy ?? [])])
    expect(compiled.blocks.map((block): { id: string; revision: number; state: string; kind: string; parts: number } => ({
      id: block.id,
      revision: block.revision,
      state: block.state.type,
      kind: block.spec.kind,
      parts: block.spec.scene?.parts.length ?? 0,
    }))).toEqual((expected.blocks ?? []).map(block => ({ id: block.id, revision: block.revision, state: block.state, kind: block.kind, parts: block.parts })))
    for (const block of expected.blocks ?? []) {
      const found = compiled.blocks.find(item => item.id === block.id)
      if (block.title) expect(found?.spec.title).toBe(block.title)
      if (block.reason) expect(found?.state).toEqual({ type: "invalid", reason: block.reason })
    }
  })

  test(`${name}: fragmented delivery at any boundary matches the complete answer`, () => {
    const whole = summary(AtelierStream.compile(text))
    const bytes = new TextEncoder().encode(text)
    for (const chunk of [1, 2, 3, 5, 7, 64, 1000]) {
      const compiler = new AtelierStream.Compiler()
      for (let at = 0; at < bytes.length; at += chunk) compiler.pushBytes(bytes.subarray(at, at + chunk))
      expect(summary(compiler.finish())).toEqual(whole)
    }
    const step = Math.max(1, Math.floor(text.length / 300))
    for (let split = 0; split <= text.length; split += step) {
      const compiler = new AtelierStream.Compiler()
      compiler.push(text.slice(0, split))
      compiler.push(text.slice(split))
      expect(summary(compiler.finish())).toEqual(whole)
    }
  })

  test(`${name}: evaluates the expression graph to the same values as Rust`, () => {
    const compiled = AtelierStream.compile(text)
    for (const item of expected.evaluations ?? []) {
      const { block, state } = prepared(compiled, item)
      const evaluation = AtelierEval.evaluate(block, state)
      for (const [id, wanted] of Object.entries(item.expect)) expect([id, AtelierEval.display(block, state, evaluation, id)]).toEqual([id, wanted])
      const fresh = AtelierEval.update(block, state, new Map(), block.inputs.map(input => input.id))
      expect(fresh.evaluation).toEqual(evaluation)
    }
    for (const item of expected.failures ?? []) {
      const { block, state } = prepared(compiled, item)
      const evaluation = AtelierEval.evaluate(block, state)
      for (const [id, wanted] of Object.entries(item.expect)) {
        const outcome = evaluation.get(id)
        expect([id, outcome && ("failure" in outcome ? outcome.failure : "value")]).toEqual([id, wanted])
      }
    }
    for (const item of expected.rejected ?? []) {
      const block = spec(compiled, item.block)
      expect("fault" in AtelierEval.set(block, AtelierEval.defaults(block), item.input, item.value)).toBe(true)
    }
    for (const item of expected.affected ?? []) expect([...AtelierEval.affected(spec(compiled, item.block), item.changed)].sort((a, b) => a.localeCompare(b))).toEqual([...item.expect])
    for (const item of expected.texts ?? []) {
      const { block, state } = prepared(compiled, item)
      const body = block.views.find(view => view.id === item.view)?.body
      if (body?.type !== "text") throw new Error("text view")
      expect(AtelierEval.text(block, body.template, state, AtelierEval.evaluate(block, state))).toBe(item.expect)
    }
    for (const item of expected.checks ?? []) {
      const { block, state } = prepared(compiled, item)
      for (const result of AtelierEval.checks(block, state, AtelierEval.evaluate(block, state))) expect([result.id, result.passed]).toEqual([result.id, item.expect[result.id]!])
    }
    for (const item of expected.charts ?? []) {
      const { block, state } = prepared(compiled, item)
      const chart = AtelierEval.chart(block, item.view, state)
      const body = block.views.find(view => view.id === item.view)?.body
      if (!chart || body?.type !== "chart") throw new Error("chart view")
      const axis = block.inputs.find(input => input.id === body.x)?.control
      const round = block.nodes.find(node => node.id === body.series[0]!.node)?.round ?? 2
      if (axis?.type !== "slider") throw new Error("chart axis")
      expect(chart.x.length).toBe(item.points)
      for (const [index, x, y] of item.samples) {
        expect(AtelierEval.format(chart.x[index]!, AtelierEval.stepDecimals(axis.step))).toBe(x)
        expect(AtelierEval.format(chart.series[0]![index]!, round)).toBe(y)
      }
    }
    for (const item of expected.blurs ?? []) {
      const { block, state } = prepared(compiled, item)
      const result = AtelierEval.blur(block, AtelierEval.evaluate(block, state), item.view)!
      expect(result.level === undefined ? null : AtelierEval.format(result.level, 3)).toBe(item.level)
      expect(result.alt).toBe(item.alt)
    }
    for (const item of expected.differences ?? []) {
      const result = AtelierEval.difference(item.current, item.baseline)
      expect(AtelierEval.format(result.absolute, 2)).toBe(item.absolute)
      expect(result.relative === undefined ? null : AtelierEval.format(result.relative, 3)).toBe(item.relative)
    }
  })
}

test("the lens scene has five groups, a pivoting iris linked to its opening and rays gated by it", () => {
  const block = AtelierStream.compile(corpus.find(item => item.name === "lens")!.text).blocks[0]!.spec
  const parts = block.scene!.parts
  expect([...new Set(parts.flatMap(part => part.group ? [part.group] : []))].sort((a, b) => a.localeCompare(b))).toEqual(["focus-ring", "front-glass", "iris", "lens-mount", "rear-group"])
  expect(block.inputs.find(input => input.id === "stop")?.control).toMatchObject({ type: "slider", min: 0, max: 19, step: 1, default: 4 })
  const linked = (property: string) => block.bindings.filter(binding => binding.property === property)
  expect(linked("rotation").map(binding => [binding.part, binding.node])).toEqual(Array.from({ length: 9 }, (_, index) => [`blade-${index + 1}`, "blade-angle"]))
  expect(linked("label")).toEqual([{ part: "iris", property: "label", node: "opening" }])
  expect(linked("visible")).toHaveLength(11)
  const open = (stop: number) => {
    const state = AtelierEval.set(block, AtelierEval.defaults(block), "stop", stop)
    if ("fault" in state) throw new Error("rejected stop")
    const evaluation = AtelierEval.evaluate(block, state.state)
    return ["opening", "blade-angle"].map(id => { const value = evaluation.get(id); return value && "value" in value ? value.value : NaN })
  }
  const angles = Array.from({ length: 20 }, (_, stop) => open(stop)).map(([width, angle]) => ({ width: width!, apothem: 18 * Math.sin((angle! * Math.PI) / 180) }))
  for (const { width, apothem } of angles) expect(apothem).toBeCloseTo(width / 2, 9)
})

test("at every stop the iris blades stay inside their housing, leave exactly the opening and leave no light past it up to the housing", () => {
  const block = AtelierStream.compile(corpus.find(item => item.name === "lens")!.text).blocks[0]!.spec
  const parts = block.scene!.parts
  const housing = parts.find(part => part.id === "iris-housing")!.shape
  if (housing.type !== "torus") throw new Error("the iris housing is a ring")
  const reach = housing.radius + housing.tube
  const rings = parts.flatMap(part => part.group === "iris" && part.shape.type === "torus" && part.scale[0] === part.scale[2] ? [{ inner: (part.shape.radius - part.shape.tube) * part.scale[0], outer: (part.shape.radius + part.shape.tube) * part.scale[0] }] : [])
  const blades = parts.filter(part => part.id.startsWith("blade-"))
  const turns = new Map(block.bindings.filter(binding => binding.property === "rotation").map(binding => [binding.part, binding.node]))
  expect(blades).toHaveLength(9)
  const value = (evaluation: AtelierEval.Evaluation, id: string) => {
    const outcome = evaluation.get(id)
    if (!outcome || !("value" in outcome) || typeof outcome.value !== "number") throw new Error(`${id} is not a number`)
    return outcome.value
  }
  const inside = (polygon: readonly (readonly [number, number])[], x: number, y: number) =>
    polygon.reduce((hit, [ax, ay], index) => {
      const [bx, by] = polygon[(index + 1) % polygon.length]!
      return ay > y !== by > y && x < ax + ((y - ay) * (bx - ax)) / (by - ay) ? !hit : hit
    }, false)
  for (let stop = 0; stop < 20; stop++) {
    const changed = AtelierEval.set(block, AtelierEval.defaults(block), "stop", stop)
    if ("fault" in changed) throw new Error("rejected stop")
    const evaluation = AtelierEval.evaluate(block, changed.state)
    const apothem = value(evaluation, "opening") / 2
    const placed = blades.map(blade => {
      expect([blade.id, blade.rotation[0], blade.rotation[1], blade.axis, blade.pivot]).toEqual([blade.id, 0, 0, [0, 0, 1], [0, 0, 0]])
      expect(blade.shape.type).toBe("extrude")
      const angle = ((blade.rotation[2] + value(evaluation, turns.get(blade.id)!)) * Math.PI) / 180
      const [cos, sin] = [Math.cos(angle), Math.sin(angle)]
      const outline = blade.shape.type === "extrude" ? blade.shape.outline : []
      return { inward: [-sin, cos] as const, polygon: outline.map(([x, y]) => [blade.position[0] + cos * x - sin * y, blade.position[1] + sin * x + cos * y] as const) }
    })
    const covered = (radius: number, angle: number) => rings.some(ring => radius >= ring.inner && radius <= ring.outer) || placed.some(blade => inside(blade.polygon, radius * Math.cos(angle), radius * Math.sin(angle)))
    for (const blade of placed) for (const [x, y] of blade.polygon) expect([stop, Math.hypot(x, y) <= reach]).toEqual([stop, true])
    const corner = apothem / Math.cos(Math.PI / 9)
    for (const [index, blade] of placed.entries()) {
      const next = placed[(index + 1) % placed.length]!
      const facing = Math.atan2(blade.inward[1], blade.inward[0])
      const between = Math.atan2(blade.inward[1] + next.inward[1], blade.inward[0] + next.inward[0])
      expect([stop, index, "inside the edge", covered(apothem * 0.97, facing)]).toEqual([stop, index, "inside the edge", false])
      expect([stop, index, "past the edge", covered(apothem * 1.03, facing)]).toEqual([stop, index, "past the edge", true])
      expect([stop, index, "inside the corner", covered(corner * 0.97, between)]).toEqual([stop, index, "inside the corner", false])
      expect([stop, index, "past the corner", covered(corner * 1.03, between)]).toEqual([stop, index, "past the corner", true])
    }
    for (let step = 0; step < 360; step++) {
      const angle = (step * Math.PI) / 180
      for (const radius of [0.25 * apothem, 0.6 * apothem, 0.9 * apothem]) expect([stop, step, radius, covered(radius, angle)]).toEqual([stop, step, radius, false])
      for (let radius = corner * 1.03; radius <= reach - 0.05; radius += 0.25) expect([stop, step, radius, covered(radius, angle)]).toEqual([stop, step, radius, true])
    }
  }
})

test("the lens model view looks along its axis at the reference foreshortening and roll with the front left and lower", () => {
  const view = AtelierStream.compile(corpus.find(item => item.name === "lens")!.text).blocks[0]!.spec.views.find(item => item.id === "model")!.body
  if (view.type !== "scene") throw new Error("the model view is a scene")
  const [yaw, pitch] = [view.yaw * Math.PI / 180, view.pitch * Math.PI / 180]
  const front = { across: -Math.sin(yaw), up: -Math.sin(pitch) * Math.cos(yaw) }
  const roll = Math.atan(Math.abs(front.up) / Math.abs(front.across))
  expect(front.across).toBeLessThan(0)
  expect(front.up).toBeLessThan(0)
  expect(Math.cos(yaw) * Math.cos(pitch)).toBeCloseTo(0.59, 2)
  expect(Math.abs(roll - 0.24)).toBeLessThan(0.005)
})

test("a completed scene is usable while the next block is still arriving", () => {
  const text = corpus.find(item => item.name === "streaming")!.text
  const compiler = new AtelierStream.Compiler()
  const bytes = new TextEncoder().encode(text)
  const seen = { blocks: [] as string[], usable: false }
  for (const byte of bytes) {
    compiler.pushBytes(new Uint8Array([byte]))
    const snapshot = compiler.snapshot()
    const blocks = snapshot.segments.flatMap(segment => segment.type === "block" ? [segment.id] : [])
    expect(blocks.slice(0, seen.blocks.length)).toEqual(seen.blocks)
    seen.blocks = blocks
    if (blocks.join() === "gearbox" && snapshot.segments.at(-1)?.type === "pending") seen.usable = true
    expect(snapshot.issues).toEqual([])
  }
  expect(seen.usable).toBe(true)
  expect(seen.blocks).toEqual(["gearbox", "ratio"])
})

test("legacy records keep their v1 meaning beside v2 blocks", () => {
  const legacy = '{"v":1,"id":"cost","kind":"artifact","title":"Estimate","text":"Unit cost × quantity","operation":"multiply","columns":["Item","Cost"],"rows":[["Unit","12"]]}'
  const text = "Before\n```ycoding-ui\n" + legacy + "\n```\nAfter"
  const compiled = AtelierStream.compile(text)
  expect(compiled.legacy).toEqual([...composition(text).components])
  expect(segments(compiled)).toEqual([["text", "Before\n"], ["legacy", 0], ["text", "After"]])
})

test("the model instruction examples are valid v2 blocks", async () => {
  const instructions = await Bun.file(new URL("../../core/src/session/runner/composition.md", import.meta.url)).text()
  const compiled = AtelierStream.compile(instructions)
  expect(compiled.issues).toEqual([])
  expect(compiled.blocks.map(block => block.id)).toEqual(["bike-speed", "gear-pair"])
  const block = compiled.blocks[0]!.spec
  const state = AtelierEval.defaults(block)
  expect(AtelierEval.display(block, state, AtelierEval.evaluate(block, state), "kmh")).toBe("20.16 km/h")
})

test("text keeps an unclosed placeholder once", () => {
  const block = AtelierStream.compile(corpus.find(item => item.name === "queue")!.text).blocks[0]!.spec
  const state = AtelierEval.defaults(block)
  expect(AtelierEval.text(block, "Capacity {capacity}, then {open", state, AtelierEval.evaluate(block, state))).toBe("Capacity 80 items/s, then {open")
})

test("a closing fence at the very end of a reply is consumed but truncation still warns", () => {
  const record = '{"v":2,"op":"create","id":"calc","kind":"tool","title":"Calc","fallback":"Doubles x.","inputs":[{"id":"x","type":"slider","label":"X","min":0,"max":10,"step":1,"default":2}],"nodes":[{"id":"y","label":"Y","expr":{"op":"mul","args":[{"ref":"x"},2]}}]}'
  const closed = "Result:\n```ycoding-ui\n" + record + "\n```"
  for (const text of [closed, closed.replaceAll("\n", "\r\n")]) {
    const whole = summary(AtelierStream.compile(text))
    expect(whole.issues).toEqual([])
    expect(whole).toEqual(summary(AtelierStream.compile(text + "\n")))
    const compiler = new AtelierStream.Compiler()
    for (const byte of new TextEncoder().encode(text)) compiler.pushBytes(new Uint8Array([byte]))
    expect(summary(compiler.finish())).toEqual(whole)
  }
  for (const truncated of ["Result:\n```ycoding-ui\n" + record, "Result:\n```ycoding-ui\n" + record + "\n", "Result:\n```ycoding-ui\n" + record + "\n``"]) {
    expect(AtelierStream.compile(truncated).issues.map(issue => issue.code)).toEqual(["partial"])
  }
})

test("an update from nothing computes constant nodes and everything downstream of them", () => {
  const record = '{"v":2,"op":"create","id":"calc","kind":"tool","title":"Calc","fallback":"Scales x.","inputs":[{"id":"x","type":"slider","label":"X","min":0,"max":10,"step":1,"default":2}],"nodes":[{"id":"k","label":"K","round":0,"expr":5},{"id":"z","label":"Z","round":0,"expr":{"op":"add","args":[{"ref":"k"},1]}},{"id":"y","label":"Y","round":0,"expr":{"op":"mul","args":[{"ref":"k"},{"ref":"x"}]}}]}'
  const block = AtelierStream.compile("```ycoding-ui\n" + record + "\n```\n").blocks[0]!.spec
  const state = AtelierEval.defaults(block)
  const whole = AtelierEval.evaluate(block, state)
  for (const changed of [[], ["x"]]) expect(AtelierEval.update(block, state, new Map(), changed).evaluation).toEqual(whole)
  const kept = AtelierEval.update(block, state, whole, ["x"])
  expect(kept.evaluation).toEqual(whole)
  expect(kept.recomputed).toEqual(["y"])
})

const blurRecord = (node: string, extra = "") =>
  '{"v":2,"op":"create","id":"calc","kind":"tool","title":"Calc","fallback":"Blur.","inputs":[{"id":"x","type":"slider","label":"X","min":0,"max":10,"step":1,"default":2}],"nodes":[{"id":"v","label":"V","round":2,"expr":{"op":"div","args":[{"op":"sub","args":[{"ref":"x"},5]},4]}},{"id":"flag","label":"Flag","expr":{"op":"gt","args":[{"ref":"x"},5]}},{"id":"bad","label":"Bad","round":2,"expr":{"op":"div","args":[1,{"op":"sub","args":[{"ref":"x"},{"ref":"x"}]}]}}],"views":[{"id":"b","type":"blur","node":"' + node + '"' + extra + "}]}"
const blurBlock = (node: string, extra = "") => AtelierStream.compile("```ycoding-ui\n" + blurRecord(node, extra) + "\n```\n")

test("a blur view clamps its node to the unit range and describes itself", () => {
  const compiled = blurBlock("v")
  expect(compiled.issues).toEqual([])
  const block = compiled.blocks[0]!.spec
  const at = (x: number) => {
    const next = AtelierEval.set(block, AtelierEval.defaults(block), "x", x)
    if ("fault" in next) throw new Error("rejected x")
    return AtelierEval.blur(block, AtelierEval.evaluate(block, next.state), "b")!
  }
  expect([2, 5, 7, 10].map(x => at(x).level)).toEqual([0, 0, 0.5, 1])
  expect(at(10).alt).toBe("Background blur · illustration: 100% of maximum blur strength. Illustration, not a photograph.")
  const labelled = blurBlock("v", ',"label":"Bokeh sample"').blocks[0]!.spec
  expect(AtelierEval.blur(labelled, AtelierEval.evaluate(labelled, AtelierEval.defaults(labelled)), "b")!.alt).toBe("Bokeh sample: 0% of maximum blur strength. Illustration, not a photograph.")
})

test("a blur view reports an unavailable node without a level", () => {
  const compiled = blurBlock("bad")
  expect(compiled.issues).toEqual([])
  const block = compiled.blocks[0]!.spec
  expect(AtelierEval.blur(block, AtelierEval.evaluate(block, AtelierEval.defaults(block)), "b")).toEqual({ level: undefined, alt: "Background blur · illustration: unavailable." })
})

test("a blur view must name a numeric node", () => {
  for (const [node, code] of [["missing", "reference"], ["x", "reference"], ["flag", "type"]] as const) {
    expect([node, blurBlock(node).issues.map(issue => issue.code)]).toEqual([node, [code]])
  }
})

type Vector = readonly [number, number, number]
const turned = (vector: Vector, degrees: Vector): Vector => {
  const [a, b, c] = degrees.map(value => value * Math.PI / 180) as [number, number, number]
  const [ca, sa, cb, sb, cc, sc] = [Math.cos(a), Math.sin(a), Math.cos(b), Math.sin(b), Math.cos(c), Math.sin(c)] as const
  const rows: readonly Vector[] = [[cb * cc, ca * sc + sa * sb * cc, sa * sc - ca * sb * cc], [-cb * sc, ca * cc - sa * sb * sc, sa * cc + ca * sb * sc], [sb, -sa * cb, ca * cb]]
  return [0, 1, 2].map(column => vector[0] * rows[0]![column]! + vector[1] * rows[1]![column]! + vector[2] * rows[2]![column]!) as unknown as Vector
}
const inWorld = (parts: readonly AtelierSpec.Part[], part: AtelierSpec.Part, vector: Vector): Vector => {
  const own = turned(vector, part.rotation)
  const parent = parts.find(item => item.id === part.parent)
  return parent ? inWorld(parts, parent, own) : own
}
const sceneOf = (name: string) => AtelierStream.compile(corpus.find(item => item.name === name)!.text).blocks[0]!.spec.scene!.parts
const alongZ = (vector: Vector) => Math.abs(Math.abs(vector[2]) - 1) < 1e-9

test("the lens rings and blades share the optical axis and parented offsets stay on it", () => {
  const parts = sceneOf("lens")
  const round = parts.filter(part => part.shape.type === "cylinder" || part.shape.type === "torus")
  expect(round.length).toBeGreaterThan(10)
  for (const part of round) expect([part.id, alongZ(inWorld(parts, part, [0, 1, 0]))]).toEqual([part.id, true])
  for (const part of parts.filter(item => item.shape.type === "extrude")) expect([part.id, alongZ(inWorld(parts, part, [0, 0, 1]))]).toEqual([part.id, true])
  for (const part of parts.filter(item => item.parent)) {
    const offset = inWorld(parts, parts.find(item => item.id === part.parent)!, part.position)
    expect([part.id, Math.hypot(offset[0], offset[1]) < 1e-9]).toEqual([part.id, true])
  }
})

test("the bicycle wheels, crankset and sprockets face sideways and the sprockets stack and explode along the axle", () => {
  const parts = sceneOf("bicycle")
  for (const id of ["front-wheel", "rear-wheel", "crankset", "cassette", ...Array.from({ length: 7 }, (_, index) => `sprocket-${index + 1}`)]) {
    const part = parts.find(item => item.id === id)!
    expect([id, alongZ(inWorld(parts, part, [0, 1, 0]))]).toEqual([id, true])
  }
  const sprockets = Array.from({ length: 7 }, (_, index) => parts.find(item => item.id === `sprocket-${index + 1}`)!)
  const stacked = sprockets.map(part => inWorld(parts, parts.find(item => item.id === part.parent)!, part.position))
  stacked.forEach(offset => expect(Math.hypot(offset[0], offset[1])).toBeLessThan(1e-9))
  stacked.slice(1).forEach((offset, index) => expect(offset[2]).toBeGreaterThan(stacked[index]![2]))
  sprockets.forEach(part => expect(Math.hypot(part.explode[0], part.explode[1])).toBe(0))
})

test("the lens presets pick a stop and rays through the scenario input while distance and manual stops stay free", () => {
  const block = AtelierStream.compile(corpus.find(item => item.name === "lens")!.text).blocks[0]!.spec
  expect(block.inputs.map(item => item.id)).toEqual(["preset", "stop", "distance", "rays"])
  expect(block.scenarios.map(item => [item.id, item.label])).toEqual([["portrait", "Portrait"], ["everyday", "Everyday"], ["landscape", "Landscape"]])
  const view = (state: AtelierEval.State, id: string) => AtelierEval.display(block, state, AtelierEval.evaluate(block, state), id)
  const choose = (state: AtelierEval.State, id: string, value: AtelierSpec.Value) => {
    const next = AtelierEval.set(block, state, id, value)
    if ("fault" in next) throw new Error(`rejected ${id}`)
    return next.state
  }
  const start = AtelierEval.defaults(block)
  expect([view(start, "preset"), view(start, "stop"), view(start, "aperture"), view(start, "distance"), view(start, "rays")]).toEqual(["Everyday", "4", "2.8", "2,000 mm", "off"])
  const portrait = choose(choose(start, "distance", 1000), "preset", 0)
  expect([view(portrait, "preset"), view(portrait, "aperture"), view(portrait, "rays"), view(portrait, "distance")]).toEqual(["Portrait", "1.8", "off", "1,000 mm"])
  const landscape = choose(choose(portrait, "rays", true), "preset", 2)
  expect([view(landscape, "preset"), view(landscape, "aperture"), view(landscape, "opening"), view(landscape, "rays"), view(landscape, "distance")]).toEqual(["Landscape", "8.0", "6.3 mm", "off", "1,000 mm"])
  const manual = choose(landscape, "stop", 0)
  expect([view(manual, "preset"), view(manual, "aperture")]).toEqual(["Landscape", "1.8"])
  expect(AtelierEval.set(block, start, "preset", true)).toEqual({ fault: { code: "type", path: "preset" } })
})

const selectedBlock = (selected: string) =>
  AtelierStream.compile(
    "```ycoding-ui\n" +
      JSON.stringify({ v: 2, op: "create", id: "pick", kind: "assembly", title: "Pick", fallback: "Two parts.", scene: { units: "mm", parts: [{ id: "a", label: "A", shape: { type: "box", size: [1, 1, 1] } }, { id: "b", label: "B", shape: { type: "box", size: [1, 1, 1] } }] }, views: [{ id: "model", type: "scene", ...(selected === "" ? {} : { selected: JSON.parse(selected) }) }] }) +
      "\n```\n",
  )

test("a view selection names a scene part and absence leaves the view unchanged", () => {
  const named = selectedBlock('"b"')
  expect(named.issues).toEqual([])
  expect((named.blocks[0]!.spec.views[0]!.body as { selected?: string }).selected).toBe("b")
  const absent = selectedBlock("")
  expect(absent.issues).toEqual([])
  expect("selected" in absent.blocks[0]!.spec.views[0]!.body).toBe(false)
})

test("a view selection that names no scene part or a bad id fails closed", () => {
  for (const [selected, code] of [['"missing"', "reference"], ['"Bad Id"', "malformed"], ["7", "malformed"]] as const) {
    const compiled = selectedBlock(selected)
    expect([selected, compiled.issues.map(issue => issue.code), compiled.blocks.length]).toEqual([selected, [code], 0])
  }
})

test("a selection on a view that is not a scene is rejected", () => {
  const compiled = AtelierStream.compile(
    "```ycoding-ui\n" +
      JSON.stringify({ v: 2, op: "create", id: "pick", kind: "assembly", title: "Pick", fallback: "Two parts.", scene: { units: "mm", parts: [{ id: "a", label: "A", shape: { type: "box", size: [1, 1, 1] } }] }, views: [{ id: "note", type: "text", template: "Hi", selected: "a" }] }) +
      "\n```\n",
  )
  expect([compiled.issues.map(issue => issue.code), compiled.blocks.length]).toEqual([["malformed"], 0])
})

const lensProse = 'A 50 mm ƒ/1.8 lens has an iris, a focus ring and a rear group. Open the exploded view and change the aperture stop to watch the depth of field.'
const tideRecord = '{"v":2,"op":"create","id":"tide","kind":"tool","title":"Tide","fallback":"A tide of 2 m.","inputs":[{"id":"h","type":"slider","label":"Height","min":0,"max":4,"step":1,"default":2}],"nodes":[{"id":"m","label":"Metres","unit":"m","round":0,"expr":{"ref":"h"}}],"views":[{"id":"r","type":"values","items":["m"]}]}'

test("lens keywords in plain prose compose no block and nothing interactive", () => {
  const compiled = AtelierStream.compile(lensProse)
  expect(compiled.blocks).toEqual([])
  expect(compiled.issues).toEqual([])
  expect(compiled.segments).toEqual([{ type: "text", text: lensProse }])
})

test("unrelated typed data under lens prose composes only the supplied block", () => {
  const compiled = AtelierStream.compile(lensProse + "\n```ycoding-ui\n" + tideRecord + "\n```\n")
  expect(compiled.issues).toEqual([])
  expect(compiled.blocks.map(block => block.id)).toEqual(["tide"])
  const spec = compiled.blocks[0]!.spec
  expect(spec.scene).toBeUndefined()
  expect(spec.views.map(view => view.body.type)).toEqual(["values"])
  expect(spec.inputs.map(input => input.id)).toEqual(["h"])
})
