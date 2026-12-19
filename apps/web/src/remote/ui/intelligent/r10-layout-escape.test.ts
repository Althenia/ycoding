import { expect, test } from "bun:test"
import { readFileSync } from "node:fs"

const css = readFileSync(new URL("./intelligent.css", import.meta.url), "utf8")

test("expanded stage caps height at 46rem and inspector adapts strictly around 810px container width", () => {
  expect(css).toMatch(/\.intelligent-block\s*\{[^}]*container-type:\s*inline-size/)
  expect(css).toContain("clamp(22rem, 72dvh, 46rem)")
  expect(css).toContain("@container (width > 810px)")
  expect(css).toContain("@container (max-width: 810px)")
  expect(css).toContain(".intelligent-block[data-expanded][data-layout] .intelligent-block__body { grid-template-columns: minmax(0, 1fr); }")
})
