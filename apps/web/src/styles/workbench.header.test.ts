import { describe, expect, test } from "bun:test"
import { declarationsWhere, readStylesheet } from "./css-rules"

describe("Session top row with the panel switches", () => {
  test("between 900 and 1099 px the tabs span a second row so the Session name keeps its room", async () => {
    const sheet = await readStylesheet("workbench.css")
    const at = (selector: string) => declarationsWhere(sheet, rule => rule.header === selector && rule.conditions.join(" ") === "@media (min-width: 900px)")
    expect(at(".app .top-bar:has(.reader-switch):has(.atelier-tabs)")).toMatchObject({
      "block-size": "auto", "grid-template-areas": '"start end" "views views"',
    })
    expect(at(".app .top-bar:has(.reader-switch) > .top-bar__middle")["grid-area"]).toBe("views")
    expect(at(".app .top-bar:has(.reader-switch) > .top-bar__end")["flex-wrap"]).toBe("wrap")
    expect(at(".app .top-bar:has(.reader-switch) .atelier-tabs")["inline-size"]).toBe("339px")
  })
})
