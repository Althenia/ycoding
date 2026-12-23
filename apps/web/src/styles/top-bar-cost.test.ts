import { expect, test } from "bun:test"
import { parseStylesheet } from "./css-rules"

test("the header cost gives way before the right cluster reaches the centred views", async () => {
  const rules = parseStylesheet("workbench.css", await Bun.file(new URL("./workbench.css", import.meta.url)).text()).rules
  const hidden = rules.filter(rule => rule.header === ".app .top-bar:has(.atelier-tabs) .top-bar__cost" && rule.declarations.display === "none")
  expect(hidden.flatMap(rule => rule.conditions)).toContain("@media (min-width: 1280px) and (max-width: 1499px)")
})
