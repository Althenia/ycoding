import { describe, expect, test } from "bun:test"
import { declarationsWhere, parseStylesheet, readStylesheet } from "../../styles/css-rules"

const source = await Bun.file(new URL("./processing-glow.css", import.meta.url)).text()
const glow = parseStylesheet("processing-glow.css", source)
const composer = await Bun.file(new URL("./composer.tsx", import.meta.url)).text()
const rule = (header: string, condition?: string) => declarationsWhere(glow, (entry) => entry.header === header && (condition === undefined ? entry.conditions.length === 0 : entry.conditions.includes(condition)))
const hues = ["pink", "orange", "yellow", "mint", "sky", "violet"] as const
const hex = { pink: "#ff5fa2", orange: "#ff9f43", yellow: "#ffd66b", mint: "#5ef0b5", sky: "#6fb7ff", violet: "#a98bff" } as const

describe("processing glow tokens (root DESIGN.md glow set, R24)", () => {
  test("the six hues are root tokens shared by both themes and mirror the root and web design documents", async () => {
    const tokens = await readStylesheet("tokens.css")
    const root = declarationsWhere(tokens, (entry) => entry.header === ":root" && entry.conditions.length === 0)
    const dark = declarationsWhere(tokens, (entry) => entry.header === '[data-theme="dark"]' && entry.conditions.length === 0)
    const rootDesign = await Bun.file(new URL("../../../../../DESIGN.md", import.meta.url)).text()
    const webDesign = await Bun.file(new URL("../../../DESIGN.md", import.meta.url)).text()
    for (const hue of hues) {
      expect(root[`--yc-glow-${hue}`]).toBe(hex[hue])
      expect(dark[`--yc-glow-${hue}`]).toBeUndefined()
      expect(rootDesign).toContain(`glow-${hue}: "${hex[hue].toUpperCase()}"`)
      expect(webDesign).toContain(`glow-${hue}: "${hex[hue]}"`)
    }
  })
})

describe("processing glow motion", () => {
  test("only the external radius breathes; all six anchors stay fixed", () => {
    const card = rule(".composer-glow")
    const paint = rule(".composer-glow::before, .composer-glow::after")
    expect(card.animation).toBe("yc-glow-breathe var(--yc-dur-halo) ease-in-out infinite alternate")
    expect(card["--yc-glow-end-spread"]).toBe("10px")
    expect(card.filter).toBe("blur(var(--yc-glow-radius))")
    expect(card["clip-path"]).toBeUndefined()
    expect(paint.background).toBe("linear-gradient(90deg, var(--start), var(--middle), var(--end))")
    expect(paint["box-shadow"]?.match(/var\(--yc-glow-end-spread\)/g)).toHaveLength(2)
    expect(paint).toMatchObject({ "inset-inline": "0", "block-size": "50%" })
    expect(rule(".composer-glow::before")).toMatchObject({ top: "0", "--start": "var(--yc-glow-pink)", "--middle": "var(--yc-glow-orange)", "--end": "var(--yc-glow-yellow)" })
    expect(rule(".composer-glow::after")).toMatchObject({ bottom: "0", "--start": "var(--yc-glow-violet)", "--middle": "var(--yc-glow-sky)", "--end": "var(--yc-glow-mint)" })
    expect(card["pointer-events"]).toBe("none")
    expect(card.inset).toBe("0")
    expect(card.background).toBeUndefined()
    expect(card["background-color"]).toBeUndefined()
    expect(source).not.toMatch(/conic-gradient|glow-angle|__ring/)
  })

  test("keyframes change only registered custom properties and opacity, never layout or paint properties", () => {
    const frames = glow.rules.filter((entry) => entry.conditions.some((condition) => condition.startsWith("@keyframes")))
    expect(frames.length).toBe(3)
    for (const frame of frames) expect(Object.keys(frame.declarations).every((property) => ["--yc-glow-radius", "--yc-shimmer-shift"].includes(property))).toBe(true)
    expect(source).toMatch(/@property --yc-shimmer-shift \{\s*syntax: "<percentage>";\s*initial-value: 0%;\s*inherits: false;\s*\}/)
    expect(rule(".working-shimmer").background).toContain("var(--yc-shimmer-shift) center / 200% auto")
  })

  test("the halo is weaker in daylight than in the dark theme", () => {
    const light = Number(rule(".composer-glow")["--yc-glow-halo"])
    const dark = Number(rule('[data-theme="dark"] .composer-glow')["--yc-glow-halo"])
    expect(light).toBeLessThan(dark)
  })

  test("reduced motion and Animations off hold a static halo, and forced colors hide the glow", () => {
    for (const declarations of [rule(".composer-glow", "@media (prefers-reduced-motion: reduce)"), rule(':root[data-animations="off"] .composer-glow')]) {
      expect(declarations).toMatchObject({ animation: "none" })
    }
    expect(rule(".working-shimmer", "@media (prefers-reduced-motion: reduce)").animation).toBe("none")
    expect(rule(':root[data-animations="off"] .working-shimmer').animation).toBe("none")
    expect(rule(".composer-glow", "@media (forced-colors: active)").display).toBe("none")
  })

  test("running ungated sessions alone mount the processing halo", () => {
    expect(composer).toContain("props.glow === true && !collapsed() && processingGlowActive(activeView())")
    expect(composer).toContain('<Show when={glowWanted()}><span class="composer-glow" aria-hidden="true" /></Show>')
  })
})
