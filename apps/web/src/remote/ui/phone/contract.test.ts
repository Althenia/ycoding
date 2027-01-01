import { expect, test } from "bun:test"
import { createHash } from "node:crypto"

test("the approved phone directory keeps all destinations, groups, titles and command bindings in atlas order", async () => {
  expect(await Bun.file(new URL("./contract.ts", import.meta.url)).exists()).toBe(true)
  const catalog = await import("./contract")
  const rows = catalog.destinations.map(item => [item.id, item.title, item.group, item.commands])
  expect(createHash("sha256").update(JSON.stringify(rows)).digest("hex")).toBe("c0c2c23a5eca4e133b990a15c272f64c3b3a6b90d8a45ed09f6022d1ad2841d5")
  expect(new Set(catalog.destinations.map(item => item.id)).size).toBe(157)
  expect(new Set(catalog.destinations.map(item => item.group)).size).toBe(9)
  expect(catalog.destinations.filter(item => item.commands.length)).toHaveLength(84)
  expect(new Set(catalog.destinations.flatMap(item => item.commands)).size).toBe(138)
  for (const id of [...catalog.destinations.map(item => item.id), "explore", "search"] as const) {
    expect(catalog.phoneDestination(`#phone/${id}`)).toBe(id)
  }
  for (const hash of ["", "#phone/", "#phone/Sessions", "#phone/sessions/", "#phone/sessionSkills?run", "#phone/stop#", "#phone/delete/confirm", "#screen/1"]) {
    expect(catalog.phoneDestination(hash)).toBeUndefined()
  }
})
