import { expect, test } from "bun:test"
import { renderToString } from "solid-js/web"
import { declarationsWhere, parseStylesheet } from "../../styles/css-rules"
import { ComposerSubmit } from "./composer"

const noop = () => undefined
const buttonText = (html: string) => html.replace(/<svg[\s\S]*?<\/svg>/g, "").replace(/<[^>]+>/g, "").replace(/<!--[\s\S]*?-->/g, "").trim()

test.each([
  ["send", "Send prompt", "mini-composer__send", "M12 19V5"],
  ["new", "New chat", "mini-composer__send", "M12 19V5"],
  ["interrupt", "Interrupt the running step", "mini-composer__interrupt", "M7 7h10v10H7z"],
] as const)("the %s action is one icon with its accessible name and tooltip and no visible text", (kind, label, className, path) => {
  const html = renderToString(() => <ComposerSubmit kind={kind} disabled={false} onClick={noop} />)
  expect(html).toContain(`class="${className}"`)
  expect(html).toContain(`aria-label="${label}"`)
  expect(html).toContain(`data-tooltip="${label}"`)
  expect(html).toContain(`d="${path}"`)
  expect(buttonText(html)).toBe("")
})

test("composer send and stop are square hit targets of at least 32px that grow to 44px on coarse pointers", async () => {
  const sheet = await Bun.file(new URL("./composer.css", import.meta.url)).text().then((source) => parseStylesheet("composer.css", source))
  const action = declarationsWhere(sheet, (rule) => rule.header === ".composer .composer__actions > button:where(.mini-composer__interrupt, .mini-composer__send)" && rule.conditions.length === 0)
  expect(action).toMatchObject({ "inline-size": "var(--yc-space-8)", "block-size": "var(--yc-space-8)", padding: "0" })
  const coarse = declarationsWhere(sheet, (rule) => rule.header.includes(".mini-composer__send") && rule.conditions.some((condition) => condition.includes("pointer:coarse")))
  expect(coarse).toMatchObject({ "inline-size": "44px", "block-size": "44px" })
})
