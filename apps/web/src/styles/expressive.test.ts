import { describe, expect, test } from "bun:test"
import { Glob } from "bun"
import { declarationsWhere, readStylesheet, type Rule } from "./css-rules"

const still = (rule: Rule) => rule.conditions.includes("@media (prefers-reduced-motion: reduce)") || rule.header.includes(':root[data-animations="off"]')
const at = (rules: readonly Rule[], selector: string, motion: "moving" | "still") =>
  declarationsWhere({ name: "", rules }, (rule) => rule.header.split(",").some((part) => part.trim().endsWith(selector)) && (motion === "still" ? still(rule) : rule.conditions.length === 0 && !still(rule)))

describe("Expressive state (W176)", () => {
  test("success pops, failure shakes and new attention nudges once, then hold a static glow without motion", async () => {
    const sheet = await readStylesheet("expressive.css")
    const cases = [
      ['[data-feedback="success"]', "yc-celebrate", "--yc-dur-celebrate", "--yc-elevation-glow-success"],
      ['[data-feedback="failure"]', "yc-shake", "--yc-dur-nudge", "--yc-elevation-glow-danger"],
      ["[data-attention]", "yc-nudge", "--yc-dur-nudge", "--yc-elevation-glow-attention"],
    ] as const
    for (const [selector, keyframes, duration, glow] of cases) {
      const moving = at(sheet.rules, selector, "moving")
      expect(moving.animation).toContain(keyframes)
      expect(moving.animation).toContain(`var(${duration})`)
      expect(moving.animation).not.toContain("infinite")
      const calm = at(sheet.rules, selector, "still")
      expect(calm.animation).toBe("none")
      expect(calm["box-shadow"]).toBe(`var(${glow})`)
    }
  })

  test("staggered lists rise their first eight items and then stop delaying", async () => {
    const sheet = await readStylesheet("expressive.css")
    const delays = Array.from({ length: 9 }, (_, index) => at(sheet.rules, `[data-stagger] > :nth-child(${index + 1})`, "moving")["--yc-stagger-index"])
    expect(delays.slice(0, 8)).toEqual(["0", "1", "2", "3", "4", "5", "6", "7"])
    expect(delays[8]).toBeUndefined()
    expect(at(sheet.rules, "[data-stagger] > *", "moving")["animation-delay"]).toBe("calc(var(--yc-stagger-index, 8) * var(--yc-dur-stagger))")
    expect(at(sheet.rules, "[data-stagger] > *", "still").animation).toBe("none")
  })

  test("buttons lift on hover, carry the shared press, and never move when disabled", async () => {
    const button = await readStylesheet("../ui/button.css")
    expect(declarationsWhere(button, (rule) => rule.header === ".button:hover:not([disabled])" && rule.conditions.join() === "@media (hover: hover)").translate).toBe("0 calc(-1px * var(--yc-motion-travel))")
    expect(at(button.rules, ".button:active:not(:disabled)", "moving").scale).toBe("calc(1 - 0.03 * var(--yc-motion-travel))")
    expect(at(button.rules, ".button[disabled]", "moving")).toMatchObject({ scale: "none", translate: "none", "box-shadow": "none" })
  })

  test("loading placeholders shimmer on the shimmer duration and stop without motion", async () => {
    const loading = await readStylesheet("../remote/ui/loading.css")
    expect(at(loading.rules, ".loading-placeholder__bar", "moving").animation).toBe("yc-loading-sweep var(--yc-dur-shimmer) linear infinite")
    expect(at(loading.rules, ".loading-placeholder__bar", "still").animation).toBe("none")
  })

  test("interface copy never falls back to bare system-speak", async () => {
    const banned = [/>\s*Loading\s*</, /"Loading(…|\.\.\.)?"/, /\bNo data\b/, /\bAn error occurred\b/, /\bSomething went wrong\b/]
    const offenders: string[] = []
    for await (const file of new Glob("**/*.tsx").scan({ cwd: new URL("..", import.meta.url).pathname })) {
      if (file.includes(".test.")) continue
      const source = await Bun.file(new URL(`../${file}`, import.meta.url)).text()
      for (const pattern of banned) if (pattern.test(file.endsWith("component-states.tsx") ? source.replaceAll('"Loading"', "") : source)) offenders.push(`${file}: ${pattern}`)
    }
    expect(offenders).toEqual([])
  })
})
