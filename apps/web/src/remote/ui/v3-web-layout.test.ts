import { expect, test } from "bun:test"

const css = async (name: string) => (await Bun.file(new URL(name, import.meta.url)).text()).replace(/\/\*[\s\S]*?\*\//g, "")

test("banners laid out as a column start their text at the left edge", async () => {
  expect(await css("./management-console.css")).toMatch(/\.mg-band\.focus-scenery\s*\{[^}]*align-items:\s*flex-start/)
  expect(await css("./interaction-control.css")).toMatch(/\.mac-setup__band\.focus-scenery\s*\{[^}]*align-items:\s*flex-start/)
})

test("the skill and plugin lists scroll with the page, not inside a short box", async () => {
  const sheet = await css("./management-console.css")
  expect(sheet).not.toMatch(/\.mg-list--roomy\s*\{[^}]*max-block-size/)
})

test("More tools items start at the left edge on a phone, above the toolbar's centred buttons", async () => {
  expect(await css("./composer.css")).toMatch(/\.composer \.composer-shortcuts\[role="menu"\] > button\s*\{[^}]*justify-content:\s*flex-start/)
})

test("a long usage status takes its own line on a phone instead of covering the heading", async () => {
  expect(await Bun.file(new URL("./usage.tsx", import.meta.url)).text()).toContain('"usage-head__freshness--message": !freshness().startsWith("Updated ")')
  expect(await css("./usage.css")).toMatch(/\.usage-head__freshness--message\s*\{[^}]*position:\s*static[^}]*white-space:\s*normal/)
})

test("session actions describe what happens, without internal operation names", async () => {
  const source = await Bun.file(new URL("./session-actions.tsx", import.meta.url)).text()
  expect(source).not.toMatch(/Uses session\./)
})

test("a focused project member keeps its icon, name and buttons on one row", async () => {
  const sheet = await css("./access-pages.css")
  expect(sheet).toMatch(/\.project-member:has\(> \.project-member__icon\)\s*\{[^}]*grid-template-columns:\s*auto minmax\(0, 1fr\) auto/)
  expect(sheet).toMatch(/\.project-member > \.project-member__icon\s*\{[^}]*grid-column:\s*1;[^}]*grid-row:\s*1/)
})

test("the round-trip card draws the measured samples under its reading", async () => {
  const source = await Bun.file(new URL("./management-pages.tsx", import.meta.url)).text()
  const card = source.slice(source.indexOf('<section class="mg-detail" aria-label="Round trip">'))
  expect(card.slice(0, card.indexOf("</section>"))).toContain('<svg class="mg-chart"')
})

test("a long workspace path or name cannot widen the Workspaces page past the screen", async () => {
  const sheet = await css("./workspaces.css")
  expect(sheet).toMatch(/\.workspaces-page\s*\{[^}]*grid-template-columns:\s*minmax\(0,\s*1fr\)/)
  expect(sheet).toMatch(/\.workspaces-notice\s*\{[^}]*overflow-wrap:\s*anywhere/)
})

test("a long workspace name cannot widen the Session library past the screen", async () => {
  const sheet = await css("../../styles/remote.css")
  expect(sheet).toMatch(/\.sessions-page__layout\s*\{[^}]*grid-template-columns:\s*minmax\(0,\s*1fr\)/)
  expect(sheet).toMatch(/\.sessions-page__content\s*\{[^}]*grid-template-columns:\s*minmax\(0,\s*1fr\)/)
  expect(await css("./session-actions.css")).toMatch(/\.sessions-page__cross-workspace\s*\{[^}]*grid-template-columns:\s*minmax\(0,\s*1fr\)/)
})
