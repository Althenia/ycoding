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
  test("a conic sweep through all six hues rotates by an animated custom angle on the composer card, with a blurred halo behind it", () => {
    expect(source).toMatch(/@property --yc-glow-angle \{\s*syntax: "<angle>";\s*initial-value: 0deg;\s*inherits: true;\s*\}/)
    const card = rule(".composer-glow")
    expect(card.animation).toBe("yc-glow-sweep 4.5s linear infinite")
    for (const hue of hues) expect(card["--yc-glow-sweep"]).toContain(`var(--yc-glow-${hue})`)
    expect(card["--yc-glow-sweep"]).toStartWith("conic-gradient(from var(--yc-glow-angle)")
    expect(card["pointer-events"]).toBe("none")
    expect(rule(".composer-glow__ring").padding).toBe("1.5px")
    expect(rule(".composer-glow__halo")).toMatchObject({ "z-index": "-1", filter: "blur(16px)", opacity: "var(--yc-glow-halo)" })
  })

  test("keyframes change only registered custom properties and opacity, never layout or paint properties", () => {
    const frames = glow.rules.filter((entry) => entry.conditions.some((condition) => condition.startsWith("@keyframes")))
    expect(frames.length).toBe(3)
    for (const frame of frames) expect(Object.keys(frame.declarations).every((property) => ["--yc-glow-angle", "--yc-shimmer-shift", "opacity"].includes(property))).toBe(true)
    expect(source).toMatch(/@property --yc-shimmer-shift \{\s*syntax: "<percentage>";\s*initial-value: 0%;\s*inherits: false;\s*\}/)
    expect(rule(".working-shimmer").background).toContain("var(--yc-shimmer-shift) center / 200% auto")
  })

  test("the halo is weaker in daylight than in the dark theme", () => {
    const light = Number(rule(".composer-glow")["--yc-glow-halo"])
    const dark = Number(rule('[data-theme="dark"] .composer-glow')["--yc-glow-halo"])
    expect(light).toBeLessThan(dark)
  })

  test("reduced motion and Animations off hold a static gradient at a fixed angle, and forced colors hide the glow", () => {
    for (const declarations of [rule(".composer-glow, .composer-glow > *", "@media (prefers-reduced-motion: reduce)"), rule(':root[data-animations="off"] :is(.composer-glow, .composer-glow > *)')]) {
      expect(declarations).toMatchObject({ "--yc-glow-angle": "45deg", animation: "none", transition: "none" })
    }
    expect(rule(".working-shimmer", "@media (prefers-reduced-motion: reduce)").animation).toBe("none")
    expect(rule(':root[data-animations="off"] .working-shimmer').animation).toBe("none")
    expect(rule(".composer-glow", "@media (forced-colors: active)").display).toBe("none")
  })

  test("the composer mounts the glow only while its Session runs with no pending request, eases it out, and drops it at once when motion is off", () => {
    expect(composer).toContain("const glowWanted = () => props.glow === true && !collapsed() && processingGlowActive(activeView())")
    expect(composer).toContain('if (document.documentElement.dataset.motion !== "on" || document.documentElement.dataset.animations === "off") { setGlow(undefined); return }')
    expect(composer).toContain('setGlow("leaving")')
    expect(composer).toContain('<span class="composer-glow" data-phase={phase()} aria-hidden="true">')
    expect(rule('.composer-glow[data-phase="leaving"] > *').opacity).toBe("0")
  })
})
