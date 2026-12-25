import { expect, test } from "bun:test"
import { parseStylesheet } from "../../styles/css-rules"

test("a focused Project screen keeps its pane at every width", async () => {
  const rules = parseStylesheet("access-pages.css", await Bun.file(new URL("./access-pages.css", import.meta.url)).text()).rules
  const shown = rules.filter(rule => rule.header === ".projects--focused .projects-detail" && rule.declarations.display === "grid")
  expect(shown.map(rule => rule.conditions.length)).toContain(0)
})

test("the Swarm board and member pages are focused pages with a title and role on each member", async () => {
  const source = await Bun.file(new URL("./projects.tsx", import.meta.url)).text()
  expect(source).toContain("const focused = () => inspectingDetail() && !data.creating()\n")
  expect(source).toContain('<span class="project-member__role">{props.master ? "Master" : "Member"}</span>')
  expect(source).toContain('<details class="preferences__more project-execution__more">')
})
