import { afterAll, expect, mock, test } from "bun:test"
import { renderToString } from "solid-js/web"
import { AtelierEval, AtelierStream } from "@ycoding-ai/remote/atelier"
import { renderScene } from "./scene-adapter"
import { partRows } from "./geometry"
import * as context from "../../context"

const real = { ...context }
await mock.module("../../context", () => ({ ...real, useRemote: () => ({ state: () => ({ view: undefined }), store: {} }) }))
afterAll(async () => { await mock.module("../../context", () => real) })

const corpus = (name: string) => Bun.file(new URL(`../../../../../schema/tests/fixtures/ui-v2/${name}.md`, import.meta.url)).text()
const bike = AtelierStream.compile(await corpus("bicycle")).blocks[0]!
const lens = AtelierStream.compile(await corpus("lens")).blocks[0]!

test("a rendered interactive answer offers inline Expand and Ask about this without sending anything", async () => {
  const module = await import("./intelligent-block")
  const html = renderToString(() => module.IntelligentBlock({ block: { id: bike.id, revision: bike.revision, state: "final", spec: bike.spec }, scope: "acct/dev/ses/msg_a/0/bike", origin: { messageID: "msg_a", ordinal: 0 } }))
  expect(html).toContain('data-action="expand"')
  expect(html).toContain('aria-expanded="false"')
  expect(html).toContain("Expand Seven-speed drivetrain")
  expect(html).toContain('data-ask="scenario"')
})

test("the 3D fallback data lists every visible part with its bound state, following the selected gear", async () => {
  const rows = async (gear: number) => {
    const module = await import("./intelligent-block")
    const next = AtelierEval.set(bike.spec, AtelierEval.defaults(bike.spec), "gear", gear)
    if ("fault" in next) throw new Error("gear rejected")
    const scene = renderScene(bike.spec.scene!, module.bound(bike.spec, AtelierEval.evaluate(bike.spec, next.state), next.state))
    return partRows(scene, { selected: undefined, hidden: [], isolated: false, explode: 0 })
  }
  const fourth = await rows(4)
  expect(fourth.filter(row => row.id.startsWith("chain-")).map(row => row.id)).toEqual(["chain-4"])
  expect(fourth.find(row => row.id === "sprocket-4")).toEqual({ id: "sprocket-4", label: "Sprocket 4 (21 teeth)", group: "Drivetrain", state: "Highlighted", value: "" })
  expect(fourth.find(row => row.id === "sprocket-7")?.state).toBe("")
  const seventh = await rows(7)
  expect(seventh.filter(row => row.id.startsWith("chain-")).map(row => row.id)).toEqual(["chain-7"])
  expect(seventh.find(row => row.id === "sprocket-7")?.state).toBe("Highlighted")
  expect(fourth).toHaveLength(19)
})

test("a rendered lens answer shows the illustrated blur sample with its text alternative and a Portrait preset that means ƒ/1.8 without rays", async () => {
  const module = await import("./intelligent-block")
  const html = renderToString(() => module.IntelligentBlock({ block: { id: lens.id, revision: lens.revision, state: "final", spec: lens.spec }, scope: "acct/dev/ses/msg_a/0/lens", origin: { messageID: "msg_a", ordinal: 0 } }))
  expect(html).toContain('data-view="background"')
  expect(html).toContain("Background blur · illustration: 62% of maximum blur strength. Illustration, not a photograph.")
  expect(html).toContain(">Portrait</button>")
  const portrait = lens.spec.scenarios.find(scenario => scenario.label === "Portrait")
  expect(Object.fromEntries(portrait!.values)).toMatchObject({ stop: 0, rays: false })
  expect(lens.spec.scenarios.map(scenario => scenario.label)).toEqual(["Portrait", "Everyday", "Landscape"])
  expect(Object.fromEntries(lens.spec.scenarios.find(scenario => scenario.label === "Landscape")!.values)).toMatchObject({ stop: 13, rays: false })
  const next = AtelierEval.set(lens.spec, AtelierEval.defaults(lens.spec), lens.spec.inputs.find(input => input.control.type === "scenario")!.id, 0)
  if ("fault" in next) throw new Error("preset rejected")
  expect(AtelierEval.blur(lens.spec, AtelierEval.evaluate(lens.spec, next.state), "background")?.level).toBeCloseTo(1, 3)
})
