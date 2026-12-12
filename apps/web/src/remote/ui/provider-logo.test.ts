import { expect, test } from "bun:test"
import { renderToString } from "solid-js/web"
import { ProviderLogo, providerLogo } from "./provider-logo"
import { declarationsWhere, parseStylesheet } from "../../styles/css-rules"

const providers = ["anthropic", "openrouter", "openai"]

test("provider marks cover exactly the built-in account usage adapters", async () => {
  const source = await Bun.file(new URL("../../../../core/src/resources/model/quota/service.rs", import.meta.url)).text()
  const dispatch = source.match(/^ {8}match provider\.0\.as_str\(\) \{([\s\S]*?)^ {12}_ => Err\(Error::InvalidResponse\),/m)
  expect(dispatch).not.toBeNull()
  const ids = [...dispatch![1]!.matchAll(/^ {12}Some\(([^)]+)\) =>/gm)]
    .flatMap((arm) => [...arm[1]!.matchAll(/"([^"]+)"/g)].map((provider) => provider[1]!))
  expect(ids.sort()).toEqual([...providers].sort())
  const component = await Bun.file(new URL("./provider-logo.tsx", import.meta.url)).text()
  expect([...component.matchAll(/\[\s*"([^"]+)"\s*,/g)].map((match) => match[1]).sort()).toEqual([...providers].sort())
  for (const id of providers) expect(providerLogo(id)).toBeDefined()
  for (const id of ["", "antigravity", "google", "OpenAI", "custom", "constructor", "__proto__"]) expect(providerLogo(id)).toBeUndefined()
})

test("retired providers have no account logo even in historical data", () => {
  for (const id of ["agy", "AntiGravity", "muse", "cursor", "github-copilot", "meta", "opencode", "opencode-go", "runpod", "xai", "zai", "zai-coding-plan"]) {
    expect(providerLogo(id)).toBeUndefined()
  }
})

test("unknown providers add no markup or whitespace around their existing label", () => {
  expect(renderToString(() => ProviderLogo({ providerID: "custom" }))).toBe("")
  expect(renderToString(() => ["Custom provider", ProviderLogo({ providerID: "custom" }), " · unreported"]).replace(/<!--[\s\S]*?-->/g, "")).toBe("Custom provider · unreported")
})

test("each known mark is decorative and leaves the provider label to its consumer", () => {
  for (const providerID of providers) {
    const html = renderToString(() => ProviderLogo({ providerID }))
    expect(html).toContain('class="provider-logo"')
    expect(html).toContain('aria-hidden="true"')
    expect(html).not.toMatch(/<(?:a|button)\b|tabindex=|aria-label=/)
    expect(html).not.toContain("https://")
    for (const image of html.matchAll(/<img\b[^>]*>/g)) expect(image[0]).toMatch(/\balt(?:=""|(?=\s|>))/)
  }
})

test("all bundled marks are safe transparent vectors without embedded app tiles", async () => {
  const files = new Set(providers.map((id) => providerLogo(id)!.src))
  for (const file of files) {
    expect(file).toEndWith(".svg")
    const svg = await Bun.file(new URL(file)).text()
    expect(svg).toMatch(/<svg\b[^>]*viewBox=/)
    expect(svg).toMatch(/<path\b/)
    expect(svg).not.toMatch(/<(?:rect|image|foreignObject|script|text)\b|\bon\w+\s*=|(?:href|src)\s*=|data:|https?:\/\/(?!www\.w3\.org)/i)
    expect(svg).not.toMatch(/background\s*:/i)
  }
})

test("supplied Claude and OpenRouter colors remain inside their transparent glyphs", async () => {
  expect(await Bun.file(new URL(providerLogo("anthropic")!.src)).text()).toContain('#D97757')
  expect(await Bun.file(new URL(providerLogo("openrouter")!.src)).text()).toContain('#C8FF00')
  for (const id of ["anthropic", "openrouter"]) expect(providerLogo(id)!.monochrome).not.toBe(true)
})

test("neutral marks use source currentColor masks", async () => {
  const openai = providerLogo("openai")!
  expect(openai.monochrome).toBe(true)
  expect(await Bun.file(new URL(openai.src)).text()).toContain('currentColor')
})

test("logo geometry and theme treatment have no tile, border, shadow, filter or color rewrite", async () => {
  const css = await Bun.file(new URL("./provider-logo.css", import.meta.url)).text()
  const sheet = parseStylesheet("provider-logo.css", css)
  const logo = declarationsWhere(sheet, (rule) => rule.header === ".provider-logo")
  expect(logo["inline-size"]).toBe("var(--yc-space-5)")
  expect(logo["block-size"]).toBe("var(--yc-space-5)")
  expect(logo.background).toBe("transparent")
  expect(logo.border).toBe("0")
  expect(logo["box-shadow"]).toBe("none")
  expect(css).toContain("object-fit: contain")
  expect(css).toContain("mask-size: contain")
  expect(css).toContain('currentColor')
  expect(css).not.toContain(".provider-logo__dark")
  expect(css).not.toContain(".provider-logo__light")
  expect(css).not.toMatch(/filter\s*:|mix-blend-mode\s*:|#[\da-f]{3,8}\b|gradient\(/i)
})

test("asset provenance records product attribution, transformations and the third-party license", async () => {
  const document = await Bun.file(new URL("../../assets/providers/ASSETS.md", import.meta.url)).text()
  for (const id of providers) expect(document).toContain(`\`${id}\``)
  expect(document).toContain("Claude")
  expect(document).toContain("OpenRouter")
  expect(document).toContain("OpenAI")
  expect(document).toContain("currentColor")
  expect(document).toContain("No backgrounds")
  expect(document).toContain("https://")
  for (const removed of ["Cursor", "GitHub Copilot", "Grok", "Meta", "OpenCode", "Z.AI"]) expect(document).not.toContain(removed)
  expect(await Bun.file(new URL("../../assets/providers/LICENSE.lobehub", import.meta.url)).text()).toContain("MIT License")
})
