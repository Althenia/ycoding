import { expect, test } from "bun:test"
import { declarationsWhere, readStylesheet } from "../../styles/css-rules"

test("Atelier palette underlines matched letters and keeps shortcut text bare", async () => {
  const sheet = await readStylesheet("../remote/ui/command-palette.css")
  const base = (header: string) => declarationsWhere(sheet, (rule) => rule.header === header && rule.conditions.length === 0)
  expect(base(".command-palette__match")).toMatchObject({ "text-decoration": "underline", background: "transparent" })
  expect(base(".command-palette__keys").font).toContain("var(--yc-font-mono)")
  expect(base(".command-palette__keys").border).toBeUndefined()
})

test("catalog screen #69 renders full-page across all viewports with visible header actions", async () => {
  const sheet = await readStylesheet("../remote/ui/command-palette.css")
  const base = (header: string) => declarationsWhere(sheet, (rule) => rule.header === header && rule.conditions.length === 0)
  expect(base(".overlay--command-palette.overlay--command-palette-catalog .overlay__head")).toMatchObject({
    display: "none",
  })
  expect(base(".overlay--command-palette.overlay--command-palette-catalog .overlay__surface")).toMatchObject({
    position: "fixed",
    inset: "0",
    "inline-size": "100%",
    "block-size": "100dvh",
    "max-block-size": "100dvh",
    border: "0",
    "border-radius": "0",
  })
  expect(base(".overlay--command-palette.overlay--command-palette-catalog .command-palette__search")).toMatchObject({
    "padding-inline-end": "var(--yc-space-4)",
  })
  expect(base(".command-palette__catalog-head")).toMatchObject({
    display: "flex",
    "justify-content": "space-between",
    "min-block-size": "var(--yc-hit-min)",
  })
  expect(base(".command-palette__catalog-back")["min-block-size"]).toBe("var(--yc-hit-min)")
  expect(base(".command-palette__catalog-close")["min-block-size"]).toBe("var(--yc-hit-min)")
  expect(base(".command-palette__clear")["min-block-size"]).toBe("var(--yc-hit-min)")
  expect(base(".command-palette__count").font).toContain("var(--yc-font-mono)")
})
