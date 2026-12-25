import { expect, test } from "bun:test"

const read = (path: string) => Bun.file(new URL(path, import.meta.url)).text()
const rule = (css: string, selector: string) => {
  const at = css.indexOf(`${selector} {`)
  return at < 0 ? "" : css.slice(at, css.indexOf("}", at))
}
const page = '.requests[data-suite-surface="request-page"]'

test("a Request page draws its card as a quiet sheet without internal identifiers", async () => {
  const css = await read("../../styles/remote.css")
  const card = rule(css, `${page} .request`)
  expect(card).toContain("border: var(--yc-border-width) solid var(--yc-line-divider)")
  expect(card).toContain("background-image: none")
  expect(card).toContain("box-shadow: none")
  expect(rule(css, `${page} .request__header`)).toContain("color: var(--yc-ink)")
  expect(rule(css, `${page} [data-detail]`)).toContain("display: none")
})

test("a restart recovery card marks its call and message identifiers as detail", async () => {
  const source = await read("./review-box.tsx")
  const line = source.slice(source.indexOf("data-recovery-tool"), source.indexOf("</p>", source.indexOf("data-recovery-tool")))
  expect(line).toContain("<code>{tool.name}</code><span data-detail>")
})
