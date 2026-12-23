import { expect, test } from "bun:test"

const source = new URL("../", import.meta.url).pathname
const sheets = await Promise.all(
  [...new Bun.Glob("**/*.css").scanSync(source)].map(async (file) => (await Bun.file(source + file).text()).replace(/\/\*[\s\S]*?\*\//g, "")),
)
const rules = sheets.flatMap((css) =>
  [...css.matchAll(/([^{}]+)\{([^{}]*)\}/g)].flatMap((rule) => rule[1]!.split(",").map((selector) => ({ selector: selector.trim(), body: rule[2]! }))),
)

function padding(classes: readonly string[]) {
  const declared = (match: (selector: string) => boolean) => rules
    .filter((rule) => match(rule.selector))
    .flatMap((rule) => [...rule.body.matchAll(/(?:^|;)\s*padding\s*:\s*([^;}]+)/g)].map((found) => found[1]!.trim()))
  const own = declared((selector) => selector.endsWith(".overlay__body") && !selector.startsWith(":where") &&
    [...selector.matchAll(/\.(?!overlay__body)([\w-]+)/g)].every((name) => name[1] === "app" || classes.includes(name[1]!)))
  return own.length > 0 ? own : declared((selector) => selector === ":where(.overlay__body)")
}

test("a dialog without its own body layout keeps its text off the edges", () => {
  for (const classes of [[], ["overlay--dialog"], ["overlay--sheet"]]) {
    expect(padding(classes)).toEqual(["var(--yc-space-4)"])
  }
})

test("a dialog whose content already pads itself adds no second padding", () => {
  for (const classes of [
    ["overlay--docs-search"], ["overlay--docs-nav"], ["overlay--docs-toc"], ["overlay--primary-nav"], ["overlay--sessions-sheet"],
    ["overlay--workspace-details"], ["reader-sheet"], ["overlay--composer-picker"], ["overlay--agent-model"], ["meeting"],
    ["overlay--subagent-details"], ["board-inspection"], ["overlay--command-palette"], ["project-sheet"], ["overlay--team-overview"],
    ["overlay--usage-filters"], ["overlay--path-picker"], ["evidence-sheet"], ["native-workspace"], ["transcript-lightbox"],
  ]) {
    expect({ classes, padding: padding(classes)[0] }).toEqual({ classes, padding: "0" })
  }
})
