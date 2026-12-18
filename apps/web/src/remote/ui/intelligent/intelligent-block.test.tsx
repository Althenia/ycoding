import { expect, test } from "bun:test"
import { renderToString } from "solid-js/web"
import { AtelierEval, AtelierStream } from "@ycoding-ai/remote/atelier"
import { renderScene } from "./scene-adapter"
import { partRows } from "./geometry"

const corpus = (name: string) => Bun.file(new URL(`../../../../../schema/tests/fixtures/ui-v2/${name}.md`, import.meta.url)).text()
const bike = AtelierStream.compile(await corpus("bicycle")).blocks[0]!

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
