import { expect, test } from "bun:test"
import { SITE } from "../content/site"

test("the public brand shows the canonical YCoding Y mark beside the YCoding name", async () => {
  const source = await Bun.file(new URL("./site.tsx", import.meta.url)).text()
  const brand = source.slice(source.indexOf("export function BrandMark"), source.indexOf("export function ThemeToggle"))
  expect(brand).toContain('<span class="brand__mark">\n        <img src="/brand/ycoding-mark.svg" alt="" width="28" height="28" />')
  expect(brand).toContain("{SITE.productName}")
  expect(SITE.productName).toBe("YCoding")
  const mark = await Bun.file(new URL("../../public/brand/ycoding-mark.svg", import.meta.url)).text()
  expect(mark).toBe(await Bun.file(new URL("../../../../assets/brand/ycoding-mark.svg", import.meta.url)).text())
})
