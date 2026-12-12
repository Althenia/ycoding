import { expect, test } from "bun:test"
import { declarationsOf, declarationsWhere, readStylesheet } from "./css-rules"

const fontAssets = ["../../../../assets/brand/fonts/Geist", "../../../../assets/brand/fonts/Geist-Italic", "../assets/fonts/Newsreader", "../assets/fonts/JetBrainsMono", "../assets/fonts/JetBrainsMono-Italic"] as const

test("variable normal and italic faces reuse same-origin font bytes with readable swap fallback", async () => {
  const faces = [...(await Bun.file(new URL("tokens.css", import.meta.url)).text()).matchAll(/@font-face\s*\{([^}]+)\}/g)].map((match) => declarationsOf(match[1]!))
  expect(faces.map((face) => ({ family: face["font-family"], style: face["font-style"], weight: face["font-weight"], display: face["font-display"] }))).toEqual([
    { family: '"Geist"', style: "normal", weight: "100 900", display: "swap" },
    { family: '"Geist"', style: "italic", weight: "100 900", display: "swap" },
    { family: '"Newsreader"', style: "normal", weight: "200 800", display: "swap" },
    { family: '"JetBrains Mono"', style: "normal", weight: "100 800", display: "swap" },
    { family: '"JetBrains Mono"', style: "italic", weight: "100 800", display: "swap" },
  ])
  expect(faces.map((face) => face.src)).toEqual(fontAssets.map((path) => `url("${path}.woff2") format("woff2")`))
  for (const path of fontAssets) {
    expect(new TextDecoder().decode((await Bun.file(new URL(`${path}.woff2`, import.meta.url)).arrayBuffer()).slice(0, 4))).toBe("wOF2")
  }
})

test("prose selects Geist, sheet titles select Newsreader and compact code metadata selects JetBrains Mono with owned platform fallbacks", async () => {
  const root = declarationsWhere(await readStylesheet("tokens.css"), (rule) => rule.header === ":root")
  expect(root["--yc-font-sans"]).toBe('"Geist", system-ui, -apple-system, "Segoe UI", Roboto, "Helvetica Neue", sans-serif')
  expect(root["--yc-font-mono"]).toBe('"JetBrains Mono", ui-monospace, "SFMono-Regular", Menlo, monospace')
  expect(root["--yc-font-serif"]).toBe('"Newsreader", "Iowan Old Style", Charter, Georgia, serif')
})

test("Newsreader ships its SIL OFL license beside the self-hosted face", async () => {
  const license = await Bun.file(new URL("../assets/fonts/Newsreader-OFL.txt", import.meta.url)).text()
  expect(license).toContain("The Newsreader Project Authors")
  expect(license).toContain("SIL Open Font License, Version 1.1")
})

test("only sheet titles, display and section headings, the question legend and the public wordmark select the serif face", async () => {
  const glob = new Bun.Glob("src/**/*.css")
  const root = new URL("../..", import.meta.url).pathname
  const users: string[] = []
  for await (const file of glob.scan({ cwd: root })) {
    if (file.endsWith("tokens.css")) continue
    const sheet = await readStylesheet(`../../${file}`)
    for (const rule of sheet.rules) {
      if (Object.values(rule.declarations).some((value) => value.includes("--yc-font-serif"))) users.push(...rule.header.split(/,(?![^()]*\))/).map((part) => part.trim()))
    }
  }
  expect(users.length).toBeGreaterThan(0)
  const sheetHeadings = new Set([
    ".command-palette__model-head strong", ".model-control__surface > .mini-picker__heading strong",
    ".overlay--model-control .overlay__head strong", ".model-control__switch strong",
    ".project-section-heading .project-tab", ".subagent-bar__agent", ".companion__header > .rl-pane-kicker",
    ".question legend", ".marketing .brand__name",
    ".transcript-md__heading", ".todo-panel__heading",
  ])
  expect(users.filter((selector) => !sheetHeadings.has(selector) && !/(title|headline|\bh[1-4]\b|folio|wordmark|data-spine="prompt")/.test(selector))).toEqual([])
})

test("all five canonical font faces enter the existing HTML resource-discovery contract", async () => {
  const html = await Bun.file(new URL("../../index.html", import.meta.url)).text()
  const links = [...html.matchAll(/<link\b[^>]*\bas="font"[^>]*>/g)].map((match) => match[0])
  expect(links).toHaveLength(5)
  for (const name of ["Geist", "JetBrainsMono", "Newsreader"]) expect(links.some((link) => link.includes('rel="preload"') && link.includes(`/${name}.woff2`))).toBe(true)
  for (const name of ["Geist-Italic", "JetBrainsMono-Italic"]) expect(links.some((link) => link.includes('rel="prefetch"') && link.includes(`/${name}.woff2`))).toBe(true)
  expect(links.every((link) => link.includes('type="font/woff2"') && link.includes("crossorigin") && (link.includes('href="../../assets/brand/fonts/') || link.includes('href="/src/assets/fonts/')))).toBe(true)
})
