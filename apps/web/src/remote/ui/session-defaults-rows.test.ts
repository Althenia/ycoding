import { expect, test } from "bun:test"
import { parseStylesheet } from "../../styles/css-rules"

const rules = async () => parseStylesheet("session-defaults.css", await Bun.file(new URL("./session-defaults.css", import.meta.url)).text()).rules
const declared = async (selector: string) => Object.assign({}, ...(await rules()).filter(rule => rule.conditions.length === 0 && rule.header.split(",").some(part => part.trim() === selector)).map(rule => rule.declarations)) as Record<string, string>

test("in Settings the Autonomy and Sandbox rows are settings rows: flush, divided and as tall as their neighbours", async () => {
  const row = await declared(".preferences .session-defaults__row")
  expect(row["padding"]).toBe("16px 0")
  expect(row["min-block-size"]).toBe("70px")
  expect(row["border-block-start"]).toBe("1px solid var(--pref-rule)")
  expect((await declared(".preferences .session-defaults__row strong")).font).toBe("510 16px/1.35 var(--yc-font-sans)")
  expect((await declared(".preferences .session-defaults__row small")).color).toBe("var(--pref-soft)")
  expect((await declared(".preferences .session-defaults .companion__note")).color).toBe("var(--pref-soft)")
  expect((await declared(".session-defaults__row"))["padding-inline"]).toBe("var(--yc-space-2)")
})

test("the Autonomy and Sandbox rows keep their description on screen once the defaults are read", async () => {
  const source = await Bun.file(new URL("./session-defaults.tsx", import.meta.url)).text()
  expect(source).toContain("<small>Continue working between steps.</small>")
  expect(source).toContain("<small>Isolate commands from the host.</small>")
})
