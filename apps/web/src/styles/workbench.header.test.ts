import { describe, expect, test } from "bun:test"

describe("Session top row between 900 and 1099 px with the panel switches", () => {
  test("moves the view tabs to a second row so the Session name keeps its room", async () => {
    const sheet = await Bun.file(new URL("./workbench.css", import.meta.url)).text()
    const block = sheet.split("@media (min-width: 900px) and (max-width: 1099px)").at(1) ?? ""
    expect(block).toContain(".app .top-bar:has(.reader-switch) > .top-bar__middle {\n    grid-area: 2 / 1 / 3 / -1;")
  })
})
