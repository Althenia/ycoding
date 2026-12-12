import { expect, test } from "bun:test"
import { declarationsWhere, readStylesheet } from "../../styles/css-rules"

test("Atelier lightbox title wraps beside Close without changing image containment", async () => {
  const sheet = await readStylesheet("../remote/ui/image.css")
  const base = (header: string) => declarationsWhere(sheet, (rule) => rule.header === header && rule.conditions.length === 0)
  expect(base(".transcript-lightbox .overlay__title").font).toContain("var(--yc-font-serif)")
  expect(base(".transcript-lightbox .overlay__title")["overflow-wrap"]).toBe("anywhere")
  expect(base(".transcript-lightbox .overlay__body img")["object-fit"]).toBe("contain")
})
