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
  expect(corpus.map(item => item.name)).toEqual(["bicycle", "cooler", "domain", "exact-code", "new-subject", "queue", "streaming", "text-only", "trust"])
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
    for (const item of expected.differences ?? []) {
      const result = AtelierEval.difference(item.current, item.baseline)
      expect(AtelierEval.format(result.absolute, 2)).toBe(item.absolute)
      expect(result.relative === undefined ? null : AtelierEval.format(result.relative, 3)).toBe(item.relative)
    }
  })
}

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
