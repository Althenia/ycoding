import { expect, test } from "bun:test"
import { declarationsOf, declarationsWhere, readStylesheet } from "./css-rules"

const fontAssets = ["../../../../assets/brand/fonts/GeistPixel-Square", "../../../../assets/brand/fonts/Geist", "../../../../assets/brand/fonts/Geist-Italic", "../assets/fonts/Newsreader", "../assets/fonts/JetBrainsMono", "../assets/fonts/JetBrainsMono-Italic"] as const

test("the app face and variable normal and italic faces reuse same-origin font bytes with readable swap fallback", async () => {
  const faces = [...(await Bun.file(new URL("tokens.css", import.meta.url)).text()).matchAll(/@font-face\s*\{([^}]+)\}/g)].map((match) => declarationsOf(match[1]!))
  expect(faces.map((face) => ({ family: face["font-family"], style: face["font-style"], weight: face["font-weight"], display: face["font-display"] }))).toEqual([
    { family: '"Geist Pixel Square"', style: "normal", weight: "400", display: "swap" },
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

test("Geist fallback, editorial display and compact code metadata use owned platform stacks", async () => {
  const root = declarationsWhere(await readStylesheet("tokens.css"), (rule) => rule.header === ":root")
  expect(root["--yc-font-sans"]).toBe('"Geist", system-ui, -apple-system, "Segoe UI", Roboto, "Helvetica Neue", sans-serif')
  expect(root["--yc-font-mono"]).toBe('"JetBrains Mono", ui-monospace, "SFMono-Regular", Menlo, monospace')
  expect(root["--yc-font-serif"]).toBe('"Newsreader", "Iowan Old Style", Charter, Georgia, serif')
})

test("Geist Pixel Square covers the public site, app and portals, retaining the editorial hero", async () => {
  const tokens = await readStylesheet("tokens.css")
  const root = declarationsWhere(tokens, rule => rule.header === ":root" && rule.conditions.length === 0)
  expect(root["--yc-font-app"]).toBe('"Geist Pixel Square", var(--yc-font-sans)')
  expect(root["--yc-font-app-heading"]).toBe('"Geist Pixel Square", var(--yc-font-serif)')
  const app = declarationsWhere(tokens, rule => rule.header === "body:has(.app, .sign-in)")
  expect(declarationsWhere(tokens, rule => rule.header === "body")["--yc-font-sans"]).toBe("var(--yc-font-app)")
  expect(app["--yc-font-serif"]).toBe("var(--yc-font-app-heading)")
  const site = await readStylesheet("site.css")
  expect(declarationsWhere(site, rule => rule.header === ".marketing .brand__name").font).toContain("var(--yc-font-app)")
  expect(declarationsWhere(site, rule => rule.header === ".hero__headline")["font-family"]).toBe("var(--yc-font-serif)")
  expect(declarationsWhere(await readStylesheet("base.css"), rule => rule.header === "body")["font-family"]).toBe("var(--yc-font-sans)")
})

test("app input, transcript, landing and heading roles keep code and metadata monospaced", async () => {
  const role = async (file: string, selector: string) => {
    const rule = declarationsWhere(await readStylesheet(`../remote/ui/${file}.css`), item => item.header === selector && item.conditions.length === 0)
    return rule["font-family"] ?? rule.font
  }
  expect(await role("composer", ".composer :is(.composer__input, .composer__input:focus-visible)")).toContain("var(--yc-font-sans)")
  expect(await role("top-bar", ".top-bar__repository")).toBe("var(--yc-font-mono)")
  expect(await role("transcript", ".transcript-md")).toBe("var(--yc-font-sans)")
  expect(await role("transcript", ".transcript-md__heading")).toBe("var(--yc-font-serif)")
  expect(await role("landing", ".landing .new-session-composer__headline")).toContain("var(--yc-font-serif)")
  for (const selector of [".transcript-md :not(pre)>code", ".transcript-md__code code", ".transcript-message__footer"])
    expect(await role("transcript", selector)).toContain("var(--yc-font-mono)")
})

test("Newsreader ships its SIL OFL license beside the self-hosted face", async () => {
  const license = await Bun.file(new URL("../assets/fonts/Newsreader-OFL.txt", import.meta.url)).text()
  expect(license).toContain("The Newsreader Project Authors")
  expect(license).toContain("SIL Open Font License, Version 1.1")
})

test("only sheet titles, display and section headings, and the question legend select the heading role", async () => {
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
    ".question legend",
    ".transcript-md__heading", ".todo-panel__heading",
  ])
  expect(users.filter((selector) => !sheetHeadings.has(selector) && !/(title|headline|\bh[1-4]\b|folio|wordmark|data-spine="prompt")/.test(selector))).toEqual([])
})

test("the public HTML preloads the shared pixel face alongside its editorial, code and fallback fonts", async () => {
  const html = await Bun.file(new URL("../../index.html", import.meta.url)).text()
  const links = [...html.matchAll(/<link\b[^>]*\bas="font"[^>]*>/g)].map((match) => match[0])
  expect(links).toHaveLength(6)
  for (const name of ["GeistPixel-Square", "Geist", "JetBrainsMono", "Newsreader"]) expect(links.some((link) => link.includes('rel="preload"') && link.includes(`/${name}.woff2`))).toBe(true)
  for (const name of ["Geist-Italic", "JetBrainsMono-Italic"]) expect(links.some((link) => link.includes('rel="prefetch"') && link.includes(`/${name}.woff2`))).toBe(true)
  expect(links.every((link) => link.includes('type="font/woff2"') && link.includes("crossorigin") && (link.includes('href="../../assets/brand/fonts/') || link.includes('href="/src/assets/fonts/')))).toBe(true)
})
