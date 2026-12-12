import { expect, test } from "bun:test"
import { renderToString } from "solid-js/web"
import { ExampleBoard } from "../ui/example-board"
import { SITE } from "../content/site"
import { declarationsWhere, readStylesheet } from "./css-rules"

test("the public example uses paper and only draws its connections once with motion enabled", async () => {
  const site = await readStylesheet("site.css")
  expect(declarationsWhere(site, rule => rule.header === ".signal-board__sheet")).toMatchObject({
    background: "var(--yc-plane-sheet)",
    "box-shadow": "var(--yc-elevation-sheet)",
  })
  const traces = site.rules.filter(rule => rule.header.includes(".signal-board") && rule.declarations.animation)
  expect(traces.length).toBeGreaterThan(0)
  for (const trace of traces) {
    expect(trace.conditions).toContain("@media (prefers-reduced-motion: no-preference)")
    expect(trace.header).toContain(':root[data-motion="on"]')
    expect(trace.declarations.animation).not.toContain("infinite")
  }
})

test("documentation marks the current topic with a rail and releases separate metadata from notes", async () => {
  const docs = await readStylesheet("docs.css")
  expect(declarationsWhere(docs, rule => rule.header === ".docs-nav__link--active")["box-shadow"]).toContain("var(--yc-accent-graphic)")
  expect(declarationsWhere(docs, rule => rule.header === ".releases--timeline .release" && rule.conditions.includes("@media (min-width: 1024px)"))["grid-template-columns"]).toBe("minmax(0, 1fr) minmax(0, 3fr)")
})

test("the landing separates the real installer from an explicitly illustrative, non-interactive session", () => {
  const html = renderToString(ExampleBoard)
  const board = html.match(/<figure[^>]+aria-label="Example session"[^>]*>(.*?)<\/figure>/s)?.[1]
  expect(board).toContain(SITE.example.prompt)
  expect(board).toContain(SITE.example.file)
  expect(board).toContain(SITE.example.gate)
  expect(board).not.toContain("<button")
  expect(board).not.toContain(SITE.installing.command)
})

test("the phone wordmark leaves space for documentation search, workspace and menu at 360px", async () => {
  const site = await readStylesheet("site.css")
  const compact = declarationsWhere(site, rule => rule.header === ".marketing .brand__name" && rule.conditions.includes("@media (max-width: 479px)"))
  expect(compact["font-size"]).toBe("var(--yc-size-md)")
})

test("the Signal index pairs its rail with paper topic links and installation groups real steps", async () => {
  const docs = await readStylesheet("docs.css")
  const at = (header: string, width: number) => declarationsWhere(docs, rule => rule.header === header && rule.conditions.includes(`@media (min-width: ${width}px)`))
  expect(at(".docs--index .docs-shell", 1024)["grid-template-columns"]).toContain("var(--yc-docs-nav-w)")
  expect(at(".docs--index .card-grid", 640)["grid-template-columns"]).toBe("repeat(2,minmax(0,1fr))")
  expect(declarationsWhere(docs, rule => rule.header === ".docs--index .card-grid > .card").background).toBe("var(--yc-plane-sheet)")
  expect(at(".docs-install .steps", 768)["grid-template-columns"]).toBe("repeat(3,minmax(0,1fr))")
})

test("search matches and the active release filter retain their paired contrast roles", async () => {
  const docs = await readStylesheet("docs.css")
  expect(declarationsWhere(docs, rule => rule.header === ".search__result mark")).toMatchObject({ background: "var(--yc-accent-tonal)", color: "var(--yc-accent-ink)" })
  expect(declarationsWhere(docs, rule => rule.header === ".release__inline-filters .filters__option--active")).toMatchObject({ background: "var(--yc-accent-solid)", color: "var(--yc-on-accent)" })
})
