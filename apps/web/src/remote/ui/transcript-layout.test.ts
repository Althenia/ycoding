import { expect, test } from "bun:test"
import { declarationsWhere, parseStylesheet } from "../../styles/css-rules"

test("selected Session prose fills the same track as tools while user bubbles stay bounded", async () => {
  const sheet = parseStylesheet("transcript.css", await Bun.file(new URL("./transcript.css", import.meta.url)).text())
  const spine = parseStylesheet("spine-node.css", await Bun.file(new URL("./spine-node.css", import.meta.url)).text())
  const rules = [...sheet.rules, ...spine.rules]
  const capped = rules.filter(rule => rule.header.includes("transcript-md") && Object.values(rule.declarations).some(value => value.includes("--yc-measure")))
  expect(capped).toEqual([])
  const replyBlock = /\.transcript-(?:message__text|md|md__code|md__table|tool)\s*(?:,|$)/
  const prose = /\.transcript-md(?=[\s>])[^,]*[\s>](?:p|ul|ol|blockquote|hr|:(?:is|where)\([^)]*\b(?:p|ul|ol|blockquote|hr)\b[^)]*\))\s*(?:,|$)/
  const constrained = rules.filter(rule =>
    (replyBlock.test(rule.header) || prose.test(rule.header)) &&
    Object.entries(rule.declarations).some(([property, value]) => /^(max-)?(width|inline-size)$/.test(property) && !["auto", "none", "100%"].includes(value)))
  expect(constrained.map(rule => [rule.header, rule.declarations])).toEqual([])
  expect(rulesFor(sheet, ".transcript-message__text")["min-inline-size"]).toBe("0")
  expect(rulesFor(sheet, ".transcript-md")).toMatchObject({ "min-inline-size": "0", "overflow-wrap": "anywhere" })
  const user = declarationsWhere(sheet, (rule) => rule.header === ".transcript-message--user" && rule.conditions.length === 0)
  expect(user["max-inline-size"]).toBe("min(560px,88%)")
  expect(user["justify-self"]).toBe("end")
  expect(declarationsWhere(sheet, (rule) => rule.header.includes(".transcript-message--user") && rule.conditions.some((condition) => condition.includes("max-width:767px")))["max-inline-size"]).toBe("90%")
  const receipt = declarationsWhere(sheet, (rule) => rule.header === ".transcript-message__receipt")
  expect(receipt.animation).toBeUndefined()
  expect(receipt.color).toBe("var(--yc-ink-secondary)")
})

const rulesFor = (sheet: ReturnType<typeof parseStylesheet>, header: string) => declarationsWhere(sheet, (rule) => rule.header === header && rule.conditions.length === 0)

test("the key marker on the filled Allow control takes the control's own foreground, not the neutral marker ink", async () => {
  const remote = parseStylesheet("remote.css", await Bun.file(new URL("../../styles/remote.css", import.meta.url)).text())
  const markers = remote.rules.filter((rule) => rule.conditions.length === 0 && /^\.request \[data-decision-key(="y")?\]::before$/.test(rule.header))
  expect(markers.map((rule) => rule.header)).toEqual(['.request [data-decision-key]::before', '.request [data-decision-key="y"]::before'])
  expect(markers.at(-1)?.declarations.color).toBe("inherit")
  expect(rulesFor(remote, '.request [data-decision-key="y"]').color).toBe("var(--yc-on-accent)")
  expect(declarationsWhere(remote, (rule) => rule.header === '.request [data-decision-key="y"]:not(:disabled):hover').color).toBe("var(--yc-on-accent)")
})

test("Atelier transcript keeps plain tool state and a contained code and table recess", async () => {
  const sheet = parseStylesheet("transcript.css", await Bun.file(new URL("./transcript.css", import.meta.url)).text())
  expect(rulesFor(sheet, ".transcript-tool--success .transcript-tool__status").color).toBe("var(--yc-success-ink)")
  expect(rulesFor(sheet, ".transcript-tool--error .transcript-tool__status").color).toBe("var(--yc-danger-ink)")
  for (const selector of [".transcript-md__code pre", ".transcript-md__table-scroll"]) {
    expect(rulesFor(sheet, selector)["overscroll-behavior-x"]).toBe("contain")
  }
})

test("a user prompt is a neutral 14px bubble that stays right aligned and keeps its attachments", async () => {
  const sheet = parseStylesheet("transcript.css", await Bun.file(new URL("./transcript.css", import.meta.url)).text())
  const bubble = rulesFor(sheet, ".transcript-message__bubble")
  expect(bubble.border).toBe("var(--yc-border-width) solid var(--yc-line-divider)")
  expect(bubble["border-inline-end"]).toBeUndefined()
  expect(bubble["border-radius"]).toBe("calc(var(--yc-radius-card) + var(--yc-radius-control))")
  expect(bubble.background).toBe("var(--yc-plane-recess)")
  expect(bubble.color).toBe("var(--yc-ink)")
  expect(bubble.padding).toBe("var(--yc-space-3) var(--yc-space-4)")
  expect(rulesFor(sheet, ".transcript-file")).toMatchObject({ "border-radius": "var(--yc-radius-control)", font: "var(--yc-size-2xs)/var(--yc-leading-2xs) var(--yc-font-mono)" })
  const conversation = await Bun.file(new URL("./conversation.tsx", import.meta.url)).text()
  expect(conversation).not.toContain("attachments={<For each={fileKeys()}>")
  expect(conversation).not.toMatch(/\stitle=/)
  expect(rulesFor(sheet, ".transcript-message--user")["justify-self"]).toBe("end")
  expect(rulesFor(sheet, ".transcript-message__receipt").background).toBe("var(--yc-plane-canvas)")
})

test("turn heads use a mono type step with a fixed sunken mark badge and a medium agent name, no ordinal, and annotations stay inline in the one column", async () => {
  const sheet = parseStylesheet("transcript.css", await Bun.file(new URL("./transcript.css", import.meta.url)).text())
  expect(rulesFor(sheet, ".transcript-message__head").font).toBe("var(--yc-size-2xs)/var(--yc-leading-2xs) var(--yc-font-mono)")
  expect(rulesFor(sheet, ".transcript-message__mark")).toMatchObject({ "inline-size": "20px", "block-size": "20px", "border-radius": "4px", background: "var(--yc-plane-hover)" })
  expect(rulesFor(sheet, ".transcript-message__speaker")).toMatchObject({ color: "var(--yc-ink)", font: "var(--yc-weight-medium) var(--yc-size-sm)/var(--yc-leading-2xs) var(--yc-font-sans)" })
  expect(rulesFor(sheet, ".transcript-message__head ~ .transcript-message__agent")).toMatchObject({ position: "absolute", "clip-path": "inset(50%)" })
  expect(sheet.rules.some((rule) => /__ordinal|__role/.test(rule.header))).toBe(false)
  const nav = parseStylesheet("transcript-nav.css", await Bun.file(new URL("./transcript-nav.css", import.meta.url)).text())
  expect(nav.rules.some((rule) => rule.header.includes("data-entry"))).toBe(false)
  for (const rule of [...sheet.rules, ...nav.rules]) {
    expect(rule.header).not.toMatch(/margin-column|side-column|__margin|el-margin/)
    expect(Object.keys(rule.declarations)).not.toContain("grid-template-columns:minmax(0,66ch)")
  }
})

test("tool and reasoning rows sit flat on the canvas until opened, notices stay borderless tonal planes, and request cards separate sections with whitespace rather than divider rules", async () => {
  const sheet = parseStylesheet("transcript.css", await Bun.file(new URL("./transcript.css", import.meta.url)).text())
  expect(rulesFor(sheet, ".transcript-reasoning, .transcript-tool")).toMatchObject({ border: "0", background: "transparent", "padding-inline": "0" })
  expect(rulesFor(sheet, '.transcript-reasoning[data-open], .transcript-tool:has(> .transcript-tool__header [aria-expanded="true"])')).toMatchObject({ background: "var(--yc-plane-recess)", "padding-inline": "var(--yc-space-3)" })
  for (const header of [".transcript-notice", ".transcript-message__observation", ".transcript-message__system"]) {
    const plane = rulesFor(sheet, header)
    expect(plane.border).toBe("0")
    expect(plane.background).toBe("var(--yc-plane-recess)")
    expect(plane["border-radius"]).toBe("var(--yc-radius-card)")
  }
  for (const name of ["transcript.css", "transcript-nav.css", "file-change-card.css", "todo-panel.css", "subagent-bar.css"]) {
    const parsed = parseStylesheet(name, await Bun.file(new URL(`./${name}`, import.meta.url)).text())
    const ruled = parsed.rules.filter((rule) => Object.entries(rule.declarations).some(([property, value]) => /^border-block-(start|end)$/.test(property) && value !== "0" && value !== "none"))
    expect(ruled.map((rule) => rule.header)).toEqual(name === "file-change-card.css" ? [".companion .file-change-card__file"] : [])
  }
  const card = parseStylesheet("file-change-card.css", await Bun.file(new URL("./file-change-card.css", import.meta.url)).text())
  expect(rulesFor(card, ".file-change-card")).toMatchObject({ border: "0", background: "var(--yc-plane-recess)", "border-radius": "var(--yc-radius-card)" })
  expect(rulesFor(card, ".file-change-card.file-change-card--transcript")).toMatchObject({ border: "0", "border-radius": "0", background: "transparent", font: "var(--yc-size-2xs)/var(--yc-leading-2xs) var(--yc-font-mono)" })
  expect(rulesFor(card, ".file-change-card.file-change-card--transcript > .file-change-card__summary")).toMatchObject({ padding: "var(--yc-space-1) 0" })
  const opened = rulesFor(card, ".file-change-card.file-change-card--transcript[data-open]")
  expect(opened).toMatchObject({ background: "var(--yc-plane-recess)", "border-radius": "var(--yc-radius-card)" })
  expect(opened.border).toBeUndefined()
  const nav = parseStylesheet("transcript-nav.css", await Bun.file(new URL("./transcript-nav.css", import.meta.url)).text())
  expect(rulesFor(nav, ".transcript-navigation__rail")).toMatchObject({ position: "absolute", "inline-size": "var(--conversation-inset, var(--yc-gutter))", "inset-inline-start": "100%" })
  expect(rulesFor(nav, ".transcript-navigation__rail:focus-within")).toMatchObject({ "inset-inline-end": "calc(-1 * var(--conversation-inset, var(--yc-gutter)))", "inline-size": "var(--focus-map, 16rem)", background: "var(--yc-plane-sheet)" })
  const board = parseStylesheet("board.css", await Bun.file(new URL("./board.css", import.meta.url)).text())
  expect(board.rules.some((rule) => rule.header.includes(".transcript-navigation") && Object.keys(rule.declarations).some((property) => property.startsWith("margin-inline")))).toBe(false)
  expect(rulesFor(nav, ".transcript-navigation__tick")).toMatchObject({ "inline-size": "100%", "min-block-size": "var(--yc-control-h-dense)" })
  expect(rulesFor(nav, ".transcript-navigation__tick-mark")).toMatchObject({ background: "currentColor", "block-size": "2px" })
  expect(rulesFor(nav, ".transcript-navigation__tick-title")).toMatchObject({ "text-overflow": "ellipsis", "white-space": "nowrap" })
  expect(rulesFor(nav, ".transcript-navigation__tick--visible").color).toBe("var(--yc-accent-ink)")
})

test("the todo panel and subagent bar are borderless sheets", async () => {
  const todo = parseStylesheet("todo-panel.css", await Bun.file(new URL("./todo-panel.css", import.meta.url)).text())
  expect(rulesFor(todo, ".todo-panel__inner")).toMatchObject({ border: "0", background: "var(--yc-plane-sheet)", "border-radius": "var(--yc-radius-card)" })
  const bar = parseStylesheet("subagent-bar.css", await Bun.file(new URL("./subagent-bar.css", import.meta.url)).text())
  expect(rulesFor(bar, ".subagent-bar")).toMatchObject({ border: "0", background: "var(--yc-plane-sheet)", "border-radius": "var(--yc-radius-card)" })
})

test("every pending request is one gate-styled decision card with keyed plain-text choices, and a recorded one stays a flat recess", async () => {
  const sheet = parseStylesheet("transcript.css", await Bun.file(new URL("./transcript.css", import.meta.url)).text())
  const remote = parseStylesheet("remote.css", await Bun.file(new URL("../../styles/remote.css", import.meta.url)).text())
  expect(rulesFor(remote, ".request")).toMatchObject({ border: "2px solid var(--yc-warning-graphic)", background: "var(--yc-plane-sheet)", "box-shadow": "var(--yc-elevation-raised), var(--yc-elevation-gate-glow)", "border-radius": "var(--yc-radius-card)" })
  expect(rulesFor(remote, ".request__header")).toMatchObject({ color: "var(--yc-warning-ink)", "font-family": "var(--yc-font-mono)" })
  expect(rulesFor(remote, ".request__header")["text-transform"]).toBeUndefined()
  expect(rulesFor(remote, ".request__header").background).toBeUndefined()
  expect(rulesFor(remote, ".request [data-decision-key]::before")).toMatchObject({ content: '"[" attr(data-decision-key) "]"' })
  expect(rulesFor(remote, ".request [data-decision-key]")).toMatchObject({ border: "0", background: "transparent" })
  expect(rulesFor(remote, '.request [data-decision-key="y"]')).toMatchObject({ background: "var(--yc-accent-solid)", color: "var(--yc-on-accent)" })
  expect(rulesFor(remote, '.request [data-decision-key="n"]')).toMatchObject({ color: "var(--yc-danger-ink)", "box-shadow": "inset 0 0 0 var(--yc-border-width) var(--yc-line-field)" })
  expect(sheet.rules.filter((rule) => /request--(permission|guardrail|form|question|review)/.test(rule.header))).toEqual([])
  const recorded = rulesFor(sheet, ".conversation-pane .transcript .request")
  expect(recorded).toMatchObject({ border: "0", "box-shadow": "none", background: "var(--yc-plane-recess)", "border-radius": "var(--yc-radius-card)" })
  expect(sheet.rules.filter((rule) => rule.header.includes("request--hard"))).toEqual([])
  expect(remote.rules.filter((rule) => rule.header.includes("request--hard"))).toEqual([])
})

test("the transcript adds no cursor, container query or screen-reader utility and its head, mark and bubble add no motion", async () => {
  for (const name of ["transcript.css", "transcript-nav.css", "todo-panel.css", "file-change-card.css"]) {
    const source = await Bun.file(new URL(`./${name}`, import.meta.url)).text()
    expect(source).not.toMatch(/@container|cursor:|\.sr-only/)
  }
  const sheet = parseStylesheet("transcript.css", await Bun.file(new URL("./transcript.css", import.meta.url)).text())
  for (const selector of [".transcript-message__head", ".transcript-message__mark", ".transcript-message__bubble"]) {
    expect(sheet.rules.filter((rule) => rule.header === selector && Object.keys(rule.declarations).some((property) => property.startsWith("transition") || property.startsWith("animation")))).toEqual([])
  }
})

test("Markdown and notice icons use semantic accents while the agent name remains neutral", async () => {
  const sheet = parseStylesheet("transcript.css", await Bun.file(new URL("./transcript.css", import.meta.url)).text())
  expect(rulesFor(sheet, ".transcript-md a").color).toBe("var(--yc-info-ink)")
  expect(rulesFor(sheet, ".transcript-md :not(pre)>code")).toMatchObject({ background: "var(--yc-plane-hover)", color: "var(--yc-tool-ink)" })
  expect(rulesFor(sheet, ".transcript-message__agent").color).toBe("var(--yc-ink)")
  expect(rulesFor(sheet, ".transcript-notice__mark").color).toBe("var(--yc-note-ink)")
  expect(rulesFor(sheet, ".transcript-md :is(th,td)").border).toBe("0")
})

test("host file link feedback and the inline file preview sit on the sheet plane inside the declared tokens", async () => {
  const sheet = parseStylesheet("transcript.css", await Bun.file(new URL("./transcript.css", import.meta.url)).text())
  expect(rulesFor(sheet, ".transcript-link--file").color).toBe("var(--yc-info-ink)")
  expect(rulesFor(sheet, ".transcript-link-toast").background).toBe("var(--yc-plane-sheet)")
  expect(rulesFor(sheet, ".transcript-file-preview")).toMatchObject({ background: "var(--yc-plane-sheet)", border: "1px solid var(--yc-line-subtle)", "border-radius": "var(--yc-radius-card)" })
  expect(rulesFor(sheet, ".transcript-file-preview pre")["max-block-size"]).toBe("32rem")
  expect(rulesFor(sheet, ".transcript-file-preview img")["object-fit"]).toBe("contain")
  expect(sheet.rules.filter((rule) => Object.values(rule.declarations).some((value) => value.includes("--yc-plane-raised")))).toEqual([])
})
