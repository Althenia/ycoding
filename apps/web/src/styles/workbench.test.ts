import { describe, expect, test } from "bun:test"
import { declarationsWhere, parseStylesheet, readStylesheet } from "./css-rules"

const light = ':root[data-scheme="default"]:has(.app)'
const base = ':root:has(.app)'
const dark = ':root[data-scheme="default"][data-theme="dark"]:has(.app)'

const workbench = await readStylesheet("workbench.css").catch(() => parseStylesheet("workbench.css", ""))
const at = (selector: string, condition?: string) => declarationsWhere(workbench, (rule) =>
  rule.header === selector && (condition === undefined ? rule.conditions.length === 0 : rule.conditions.join(" ") === condition))

describe("Web workbench palette", () => {
  test("dark app canvas, chrome, sheet, raised control, inks, accent and success follow the approved preview", () => {
    const tokens = at(dark)
    expect([tokens["--yc-plane-canvas"], tokens["--yc-plane-chrome"], tokens["--yc-plane-sheet"], tokens["--yc-plane-hover"]]).toEqual(["#0d0e13", "#121319", "#181922", "#22232e"])
    expect([tokens["--yc-ink"], tokens["--yc-ink-secondary"], tokens["--yc-accent-ink"], tokens["--yc-success-ink"]]).toEqual(["#f2f2fa", "#b4b6c7", "#73e3bd", "#73e3bd"])
  })

  test("light app canvas, chrome, sheet, raised control, inks, accent and success follow the approved preview", () => {
    const tokens = at(light)
    expect([tokens["--yc-plane-canvas"], tokens["--yc-plane-chrome"], tokens["--yc-plane-sheet"], tokens["--yc-plane-hover"]]).toEqual(["#f3f3f9", "#fcfbff", "#ffffff", "#ededf8"])
    expect([tokens["--yc-ink"], tokens["--yc-ink-secondary"], tokens["--yc-accent-ink"], tokens["--yc-success-ink"]]).toEqual(["#191927", "#4d5065", "#06614a", "#245c3e"])
  })

  test("the palette is scoped to the app and to the default scheme, so the public site and alternate schemes keep their tokens", () => {
    const shipped = workbench.rules.filter((rule) => "--yc-plane-canvas" in rule.declarations)
    expect(shipped.length).toBe(2)
    for (const rule of shipped) {
      expect(rule.header).toContain(":has(.app)")
      expect(rule.header).toContain('[data-scheme="default"]')
    }
  })
})

describe("Web workbench geometry and motion", () => {
  test("the app header is 65 px above 700 px and 54 px up to 700 px of width regardless of height", () => {
    expect(at(base)["--yc-header-h"]).toBe("65px")
    expect(at(base, "@media (max-height: 830px)")["--yc-header-h"]).toBeUndefined()
    expect(at(base, "@media (max-width: 700px)")["--yc-header-h"]).toBe("54px")
  })

  test("the header height depends only on the 700 px width breakpoint with no height override", () => {
    const headers = workbench.rules.filter((rule) => rule.header === base && "--yc-header-h" in rule.declarations)
    expect(headers.map((rule) => [rule.conditions.join(" "), rule.declarations["--yc-header-h"]])).toEqual([
      ["", "65px"],
      ["@media (max-width: 700px)", "54px"],
    ])
    expect(headers.some((rule) => rule.conditions.some((condition) => /max-height|\(min-width:\s*701px\)|\(max-width:\s*701px\)|\(max-width:\s*590px\)/.test(condition)))).toBe(false)
  })

  test("the status strip is 32 px only for a fine pointer from 768 px, so touch and phone hit targets keep their 44 px minimum", () => {
    const strip = workbench.rules.filter((rule) => rule.declarations["min-block-size"] === "var(--yc-status-h)" && rule.header !== undefined)
    expect(strip.length).toBe(2)
    for (const rule of strip) expect(rule.conditions).toEqual(["@media (pointer: fine) and (min-width: 768px)"])
    expect(strip.some((rule) => rule.header.includes(".composer-toolbar__items") && rule.header.includes(".model-control__trigger") && rule.header.includes(".composer-toolbar__more"))).toBe(true)
  })

  test("the reading column is 1000 px and 1080 px from 1600 px, and the composer is 20 px with a 37 px send slot", () => {
    expect(at(base)["--yc-reading-max"]).toBe("1000px")
    expect(at(base, "@media (min-width: 1600px)")["--yc-reading-max"]).toBe("1080px")
    expect(at(base)["--yc-radius-composer"]).toBe("22px")
    expect(at(base)["--yc-send-size"]).toBe("37px")
  })

  test("the reference curve and the tab, entry, viewer, settle and assembly durations are tokens", () => {
    const tokens = at(base)
    expect(tokens["--yc-ease-workbench"]).toBe("cubic-bezier(0.2, 0.82, 0.26, 1)")
    const shared = at(`${base}, .phone .meeting-page-host`)
    expect([tokens["--yc-dur-tab"], tokens["--yc-dur-enter"], shared["--yc-dur-viewer"], tokens["--yc-dur-settle-model"], tokens["--yc-dur-assemble"]]).toEqual(["380ms", "330ms", "390ms", "450ms", "740ms"])
    expect(tokens["--yc-motion-ease"]).toBe("var(--yc-ease-workbench)")
  })

  test("the status strip is 32 px and the composer edge orbits in four seconds only while working", () => {
    expect(at(base)["--yc-status-h"]).toBe("32px")
    expect(at(base)["--yc-dur-orbit"]).toBe("4000ms")
  })

  test("an app-level animation switch freezes the same motion tokens as the system preference", () => {
    const off = at(':root[data-animations="off"]:has(.app)')
    expect([off["--yc-motion-travel"], off["--yc-motion-spatial-dur"], off["--yc-motion-effect-dur"]]).toEqual(["0", "0ms", "0ms"])
  })

  test("buttons lift one pixel on hover and settle to 0.96 on press, scaled by the motion travel", () => {
    const hover = declarationsWhere(workbench, (rule) => rule.header.includes(":hover") && rule.header.includes(".app") && "translate" in rule.declarations)
    const press = declarationsWhere(workbench, (rule) => rule.header.endsWith(":active") && rule.header.includes(".app") && "scale" in rule.declarations)
    expect(hover.translate).toContain("-1px")
    expect(hover.translate).toContain("--yc-motion-travel")
    expect(press.scale).toBe("calc(1 - 0.04 * var(--yc-motion-travel))")
  })
})

describe("Web workbench continuity", () => {
  test("the tab indicator glides in 380 ms and resizes in 280 ms", () => {
    const glide = declarationsWhere(workbench, (rule) => rule.header === ".app .atelier-tabs__indicator--ready").transition
    expect(glide).toContain("translate calc(var(--yc-dur-tab) * var(--yc-motion-travel))")
    expect(glide).toContain("inline-size calc(var(--yc-dur-tab-width) * var(--yc-motion-travel))")
    expect(at(base)["--yc-dur-tab-width"]).toBe("280ms")
  })

  test("the Focus track and reader width take the reading width, and the composer edge keeps the composer radius", () => {
    const track = declarationsWhere(workbench, (rule) => rule.header.startsWith(".app--conversation.app--selected"))
    expect(track["--remote-column"]).toBe("var(--yc-reading-max)")
    const reader = declarationsWhere(workbench, (rule) => rule.header.startsWith(".workspace__main:has(.conversation-pane"))
    expect(reader["--reader-width"]).toBe("var(--yc-reading-max)")
    expect(declarationsWhere(workbench, (rule) => rule.header === ".app .composer-glow")["border-radius"]).toBe("var(--yc-radius-composer)")
    expect(declarationsWhere(workbench, (rule) => rule.header === ".app .composer .composer__body")["border-radius"]).toBe("var(--yc-radius-composer)")
  })

  test("the canvas draws the 22 px dot field with the green wash", () => {
    const desk = declarationsWhere(workbench, (rule) => rule.header === ".app")
    expect(desk["background-size"]).toBe("100% 100%, 22px 22px")
    expect(desk["background-image"]).toContain("ellipse 65% 80% at 52% 35%")
  })
})

describe("Web workbench animation switch", () => {
  test("data-animations off removes every animation and transition in the app", () => {
    const off = declarationsWhere(workbench, (rule) => rule.header.startsWith(':root[data-animations="off"]:has(.app) :is('))
    expect(off["animation-name"]).toContain("none")
    expect(off["animation-duration"]).toContain("0s")
    expect(off["transition-duration"]).toContain("0s")
  })
})

describe("Web workbench jump chip", () => {
  test("the return-to-latest controls are pill chips in the accent ink that arrive once, scaled by the motion travel", () => {
    const chip = declarationsWhere(workbench, (rule) => rule.header === ".app .transcript-navigation__controls--visible button")
    expect(chip["border-radius"]).toBe("var(--yc-radius-pill)")
    expect(chip.color).toBe("var(--yc-accent-ink)")
    expect(chip.animation).toContain("var(--yc-motion-travel)")
  })
})

describe("Web workbench typography and brand", () => {
  test("the app keeps the bundled Geist Pixel Square and the canonical green mark, with no second face or mark override", async () => {
    const source = await Bun.file(new URL("workbench.css", import.meta.url)).text()
    expect(source).not.toMatch(/@font-face|Inter|--yc-font-app|top-bar__mark/)
    expect(declarationsWhere(workbench, (rule) => rule.header === ".app .top-bar__wordmark")).toMatchObject({ color: "var(--yc-accent-ink)", "font-family": '"Geist Pixel Square", var(--yc-font-sans)' })
  })
})

const channel = (hex: string, at: number) => {
  const scaled = Number.parseInt(hex.slice(1 + at * 2, 3 + at * 2), 16) / 255
  return scaled <= 0.04045 ? scaled / 12.92 : ((scaled + 0.055) / 1.055) ** 2.4
}
const luminance = (hex: string) => 0.2126 * channel(hex, 0) + 0.7152 * channel(hex, 1) + 0.0722 * channel(hex, 2)
const ratio = (left: string, right: string) => {
  const [high, low] = [luminance(left), luminance(right)].sort((a, b) => b - a)
  return (high! + 0.05) / (low! + 0.05)
}

describe("Web workbench contrast", async () => {
  const tokens = await readStylesheet("tokens.css")
  const lightTokens = { ...declarationsWhere(tokens, (rule) => rule.header === ":root" && rule.conditions.length === 0), ...at(light) }
  const darkTokens = { ...lightTokens, ...declarationsWhere(tokens, (rule) => rule.header === '[data-theme="dark"]' && rule.conditions.length === 0), ...at(dark) }
  const planes = ["chrome", "canvas", "sheet", "recess", "hover", "selected"].map((plane) => `--yc-plane-${plane}`)
  const tones = ["accent", "success", "note", "tool", "info", "warning", "danger"]
  for (const [name, palette] of [["light", lightTokens], ["dark", darkTokens]] as const) {
    test(`${name}: every tone's ink reads at 4.5:1 on every plane and on its own tonal fills`, () => {
      const failing = tones.flatMap((tone) => [...planes, `--yc-${tone}-tonal`, `--yc-${tone}-tonal-hover`].flatMap((ground) => {
        const value = ratio(palette[`--yc-${tone}-ink`]!, palette[ground]!)
        return value >= 4.5 ? [] : [`${tone}-ink on ${ground}: ${value.toFixed(3)}`]
      }))
      expect(failing).toEqual([])
    })

    test(`${name}: the foreground on each solid accent and success fill reads at 4.5:1`, () => {
      const failing = ["accent", "success"].flatMap((tone) => ["", "-hover"].flatMap((state) => {
        const value = ratio(palette[`--yc-on-${tone}`]!, palette[`--yc-${tone}-solid${state}`]!)
        return value >= 4.5 ? [] : [`on-${tone} on solid${state}: ${value.toFixed(3)}`]
      }))
      expect(failing).toEqual([])
    })
  }
})
