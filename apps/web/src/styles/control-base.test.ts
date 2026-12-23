import { expect, test } from "bun:test"

const read = (path: string) => Bun.file(new URL(path, import.meta.url)).text()
const rule = async (selector: string) => {
  const css = await read("./base.css")
  const at = css.indexOf(`${selector} {`)
  return at < 0 ? "" : css.slice(at, css.indexOf("}", at))
}

test("a button or field without its own style never shows the browser default", async () => {
  const button = await rule(":where(button)")
  const field = await rule(':where(input:not([type="checkbox"], [type="radio"], [type="range"], [type="file"], [type="color"]), select, textarea)')
  for (const declarations of [button, field]) {
    expect(declarations).toContain("border: var(--yc-border-width) solid var(--yc-line-divider)")
    expect(declarations).toContain("background: var(--yc-plane-")
    expect(declarations).toContain("color: inherit")
  }
})

test("the panel actions use the owned button component", async () => {
  for (const [path, labels] of [
    ["../remote/ui/focus-changes.tsx", [">Refresh<", ">Open full changes page<", 'data-action="copy-diff"', 'data-action="open-review"']],
    ["../remote/ui/focus-review.tsx", ['data-action="view-diff"']],
  ] as const) {
    const source = await read(path)
    for (const label of labels) {
      const found = source.split("<button").slice(1).filter((part) => part.slice(0, part.indexOf("</button>")).concat("<").includes(label))
      expect(found.length).toBeGreaterThan(0)
      for (const part of found) expect(part.slice(0, part.indexOf("</button>"))).toContain('class="button ')
    }
  }
})
