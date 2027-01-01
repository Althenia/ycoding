import { expect, test } from "bun:test"
import { declarationsWhere, parseStylesheet } from "../../styles/css-rules"

const composer = await Bun.file(new URL("./composer.css", import.meta.url)).text().then((source) => parseStylesheet("composer.css", source))
const base = (header: string) => declarationsWhere(composer, (rule) => rule.header === header && rule.conditions.length === 0)
const toolbarSource = await Bun.file(new URL("./composer-toolbar.tsx", import.meta.url)).text()
const wide = (header: string) => declarationsWhere(composer, (rule) => rule.header === header && rule.conditions.includes("@media (min-width: 768px)"))

test("the status footer row is one in-flow line whose wrappers flatten into it", () => {
  expect(base(".composer-toolbar")).toMatchObject({ display: "flex", "min-inline-size": "0" })
  expect(base(".composer-toolbar__items")).toMatchObject({ display: "flex", "flex-wrap": "nowrap", overflow: "hidden" })
  expect(base(".composer .composer-toolbar__items :is(.composer__control-set, .composer__summary, .composer__footer-tail, .session-status), .composer .composer-toolbar__items .session-status__modes").display).toBe("contents")
  expect(base(".composer.composer--footer .composer__controls")).toMatchObject({ "border-block-start": "var(--yc-border-width) solid var(--yc-line-divider)", background: "var(--yc-plane-chrome)" })
  expect(toolbarSource).toContain('class="composer-toolbar" role="group" aria-label="Session controls"')
  expect(source).toContain("controls={<ComposerToolbar ")
})

test("explicit motion off stops reasoning sparkles", () => {
  expect(base(':root[data-motion="off"] .model-control__sparkles, :root[data-motion="off"] .model-control__sparkles i').animation).toBe("none")
})

test("reasoning sparkles derive their timing from motion tokens", () => {
  expect(base(".model-control__sparkles").animation).toContain("calc(var(--yc-dur-base) * 12.5)")
  expect(base(".model-control__sparkles i").animation).toContain("calc(var(--yc-dur-base) * 5)")
})

test("keyboard draft geometry does not depend on hover", () => {
  expect(composer.rules.filter(rule => rule.header.includes("data-keyboard-open") && rule.header.includes("composer__input")).every(rule => !rule.header.includes(":hover"))).toBe(true)
})

test("the speed trend uses the wide layout breakpoint", () => {
  expect(declarationsWhere(composer, rule => rule.header === ".composer__speed-trend" && rule.conditions.includes("@media (min-width:1280px)")).display).toBe("inline")
})

test("composer actions and attachment controls share the control radius", () => {
  for (const selector of [".composer__mobile-trigger", ".composer__attachment", ".composer__attachment button", ".composer__upload button", ".composer__context-trigger", ".mini-picker__trigger,.model-control__trigger", ".mini-picker__option"]) {
    expect(base(selector)["border-radius"]).toBe("var(--yc-radius-control)")
  }
})

test("the expanded dock sits above the card at its end edge so the status footer stays last, and the collapsed handle floats in flow", () => {
  expect(base(".composer")).toMatchObject({ display: "flex", "flex-direction": "column" })
  expect(base(".composer__dock")).toMatchObject({ position: "static", order: "1", "align-self": "end" })
  expect(base(".composer:not(.composer--collapsed) .composer__dock")).toMatchObject({ order: "-1", margin: "0" })
  expect(base(".composer__dock").position).not.toBe("absolute")
  expect(base(".composer--collapsed .composer__dock")).toMatchObject({
    position: "relative",
    order: "0",
    "align-self": "stretch",
    "min-block-size": "var(--yc-hit-min)",
    border: "1px solid var(--yc-line-field)",
    "border-radius": "var(--yc-radius-composer)",
    background: "var(--yc-plane-sheet)",
    "box-shadow": "var(--yc-elevation-float)",
  })
  expect(base(".composer__dock-toggle")).toMatchObject({ "min-inline-size": "var(--yc-hit-min)", "min-block-size": "var(--yc-hit-min)" })
})

test("the composer card is one raised two-row sheet without a leading bar whose border carries focus", () => {
  const row = base(".composer .composer__row, .composer .composer__row:has(.composer__input:focus)")
  expect(row).toMatchObject({ padding: "0", border: "0", background: "transparent", "box-shadow": "none" })
  expect(base(".composer .composer__body")).toMatchObject({ border: "var(--yc-border-width) solid var(--yc-line-field)", "border-radius": "var(--yc-radius-composer)", "box-shadow": "var(--yc-elevation-raised)" })
  expect(composer.rules.some((rule) => rule.header.includes(".composer__body::before"))).toBe(false)
  expect(base(".composer .composer__body").background).toBe("var(--yc-plane-sheet)")
  expect(base(".composer .mini-composer__input-wrap")).toMatchObject({ "grid-template-columns": "minmax(0, 1fr)", padding: "var(--yc-space-3) var(--yc-space-4)" })
  expect(base(".composer__actions")).toMatchObject({ "grid-column": "1", order: "1" })
  expect(base(".composer .composer__row:has(.composer__input:focus-visible) .composer__body")["border-color"]).toBe("var(--yc-accent-line)")
  expect(composer.rules.some((rule) => rule.header.includes('[data-theme="dark"] .composer .composer__row'))).toBe(false)
  expect(base(".mini-composer__input-wrap")).toMatchObject({ border: "0", "border-radius": "0", background: "transparent", padding: "0" })
  expect(composer.rules.some((rule) => rule.header.includes(".mini-composer__input-wrap:focus-within"))).toBe(false)
  expect(base(".composer__input, .composer__input:focus-visible")).toMatchObject({ border: "0", background: "transparent", "box-shadow": "none" })
  expect(wide(".composer .composer__controls")["padding-block-start"]).toBe("0")
})

test("the attachment disclosure stays available to assistive technology without showing inside the card, and composer controls carry no native tooltips", () => {
  expect(source).toContain('class="composer__attachment-disclosure visually-hidden"')
  expect(composer.rules.some((rule) => rule.header.includes("composer__attachment-disclosure"))).toBe(false)
  expect(source).toContain('aria-description="Attaches files chosen in this browser')
  expect(source).toContain('<Icon name="paperclip" size={16} />')
  expect(source).not.toMatch(/\stitle=/)
})

test("Signal preserves attach and delivery actions before the footer pickers, with distinct primary and interrupt controls", () => {
  expect(base(".composer .composer__actions > button")).toMatchObject({ padding: "0", border: "0", "border-radius": "0", background: "transparent", font: "var(--yc-weight-regular) var(--yc-size-2xs)/var(--yc-leading-2xs) var(--yc-font-mono)" })
  expect(base(".composer .composer__actions > .mini-composer__interrupt")).toMatchObject({ background: "var(--yc-danger-solid)", color: "var(--yc-on-danger)" })
  expect(base('.composer .composer__actions > button[aria-pressed="true"]').color).toBe("var(--yc-accent-ink)")
  expect(base(".composer .composer__actions > .mini-composer__send")).toMatchObject({ background: "var(--yc-accent-solid)", color: "var(--yc-on-accent)" })
  expect(source).toContain('interrupt: "Interrupt the running step"')
  expect(source).toContain('<ComposerSubmit kind={interruptAction() ? "interrupt"')
  const controls = source.slice(source.indexOf('class="composer__attach"'))
  const order = ['screen={34}', '{modelPicker()}', 'aria-label="Open sessions"', 'screen={37}', 'screen={36}', '<ComposerSubmit', 'label="Agent"', 'class="composer__context"'].map((marker) => controls.indexOf(marker))
  expect(order.every((index) => index >= 0)).toBe(true)
  expect([...order].sort((left, right) => left - right)).toEqual(order)
  expect(source).not.toContain('class="composer__effort"')
})

test("at fine-pointer desktop widths the expanded dock takes no row: the hide control keeps its 44px target in the composer's top-end gutter, is inert and transparent at rest, shows on hover and focus, and an empty prediction slot collapses", () => {
  const desk = (header: string) => declarationsWhere(composer, (rule) => rule.header === header && rule.conditions.includes("@media (min-width: 1024px) and (pointer: fine)"))
  const hoverDesk = (header: string) => declarationsWhere(composer, (rule) => rule.header === header && rule.conditions.includes("@media (min-width: 1024px) and (pointer: fine) and (hover: hover)"))
  const toggle = ".composer:not(.composer--collapsed) .composer__dock-toggle, .app--conversation.app--selected .workspace__main > .composer-resident:not(.route-panel--idle) .composer:not(.composer--collapsed) .composer__dock-toggle"
  const focused = ".composer:not(.composer--collapsed):focus-within .composer__dock-toggle, .app--conversation.app--selected .workspace__main > .composer-resident:not(.route-panel--idle) .composer:not(.composer--collapsed):focus-within .composer__dock-toggle"
  const hovered = ".composer:not(.composer--collapsed):hover .composer__dock-toggle, .app--conversation.app--selected .workspace__main > .composer-resident:not(.route-panel--idle) .composer:not(.composer--collapsed):hover .composer__dock-toggle"
  expect(desk(toggle)).toMatchObject({ position: "absolute", "inset-block-start": "0", "inset-inline-end": "calc(var(--conversation-inset, var(--yc-gutter)) - var(--yc-hit-min))", "z-index": "3", "inline-size": "var(--yc-hit-min)", "block-size": "var(--yc-hit-min)", opacity: "0", "pointer-events": "none", margin: "0", padding: "0" })
  expect(desk(focused)).toMatchObject({ opacity: "1", "pointer-events": "auto" })
  expect(hoverDesk(hovered)).toMatchObject({ opacity: "1", "pointer-events": "auto" })
  expect(desk(".composer:not(.composer--collapsed) .composer__dock-toggle > span").display).toBe("none")
  expect(base(".composer__prediction-slot:not(:has(.composer__use-prediction))").display).toBe("none")
})

test("content-level light-mode pickers keep their strong outline while attach stays borderless", () => {
  const light = declarationsWhere(composer, (rule) => rule.header.includes(':root[data-theme="light"] .mini-picker__trigger'))
  expect(light["border-color"]).toBe("var(--yc-line-field)")
  expect(composer.rules.some((rule) => rule.header.includes(':root[data-theme="light"] .composer__attach'))).toBe(false)
})

test("footer pickers and status triggers read as plain text with no chip", () => {
  const items = declarationsWhere(composer, (rule) => rule.header.startsWith(".composer .composer-toolbar__items :is(.mini-picker__trigger, .model-control__trigger") && rule.conditions.length === 0 && "background" in rule.declarations)
  expect(items).toMatchObject({ border: "0", background: "transparent" })
})

test("below 768px the floating card keeps an 8px inset from the scroller edges and the safe area", () => {
  expect(phoneRule(".composer")["padding"]).toBe("0 var(--yc-space-2) max(var(--yc-space-2), env(safe-area-inset-bottom))")
  expect(base(".composer__controls").padding).toBe("var(--yc-space-1) 0 0")
})

test("in a selected conversation the composer floats over the transcript, which scrolls beneath it to a measured reserve", () => {
  const floating = ".app--conversation.app--selected .workspace__main > .composer-resident:not(.route-panel--idle)"
  expect(base(floating)).toMatchObject({ "z-index": "2", "pointer-events": "none" })
  expect(base(".composer-resident .composer > *")["pointer-events"]).toBe("auto")
  expect(base(`${floating} .composer`).background).toBeUndefined()
  expect(base(`${floating} .composer:not(.composer--collapsed) .composer__dock-toggle`)).toMatchObject({ "border-radius": "var(--yc-radius-control)", background: "var(--yc-plane-recess)" })
  expect(source).toContain("--yc-composer-reserve")
  expect(base(".composer.composer--metadata-in-transcript")["padding-block"]).toBe("var(--yc-space-1) max(var(--yc-space-4), env(safe-area-inset-bottom))")
})

const landscape = "@media (max-height: 599px) and (pointer: coarse) and (orientation: landscape)"
const landscapeRule = (header: string) => declarationsWhere(composer, (rule) => rule.header === header && rule.conditions.includes(landscape))

test("a coarse landscape phone puts the capsule and the dock toggle on one row and drops the extra dock chrome", () => {
  expect(landscapeRule(".composer:not(.composer--collapsed)")).toMatchObject({ display: "grid", "grid-template-columns": "minmax(0,1fr) auto" })
  expect(landscapeRule(".composer:not(.composer--collapsed) .composer__row")).toMatchObject({ "flex-direction": "row", "grid-column": "1" })
  expect(landscapeRule(".composer:not(.composer--collapsed) .composer__dock")).toMatchObject({ "grid-column": "2", order: "0" })
  expect(landscapeRule(".composer:not(.composer--collapsed) .composer__prediction-slot, .composer:not(.composer--collapsed) .composer__speed").display).toBe("none")
  expect(landscapeRule(".composer:not(.composer--collapsed) .composer__dock-toggle > span").display).toBe("none")
  expect(composer.rules.some((rule) => rule.header === ".composer:not(.composer--collapsed) .composer__input")).toBe(false)
})

test("an open keyboard lifts the composer by the shell inset and drops the safe-area pad", () => {
  const lifted = declarationsWhere(composer, (rule) => rule.header === ":is(:root, .app)[data-keyboard-open] .composer")
  expect(lifted["margin-block-end"]).toBe("var(--yc-keyboard-inset, 0px)")
  expect(lifted["padding-block-end"]).toBe("var(--yc-space-1)")
  expect(lifted["padding-block-end"]).not.toContain("safe-area-inset-bottom")
})

test("an open keyboard keeps the jump pill clear of the dock toggle through its arrival travel", () => {
  const controls = phoneRule(":is(:root, .app)[data-keyboard-open] .conversation-jump-slot .transcript-navigation__controls")
  expect(controls["inset-block-end"]).toBe("var(--yc-space-1)")
})

const phone = "@media (max-width: 767px)"
const phoneRule = (header: string) => declarationsWhere(composer, (rule) => rule.header === header && rule.conditions.includes(phone))
const source = await Bun.file(new URL("./composer.tsx", import.meta.url)).text()

test("the phone editor opens agent and model choices through Run details instead of a second toolbar", async () => {
  const phone = await Bun.file(new URL("./phone/core.css", import.meta.url)).text().then(text => parseStylesheet("phone/core.css", text))
  const run = declarationsWhere(phone, rule => rule.header === ".phone-compose__run" && rule.conditions.length === 0)
  expect(run).toMatchObject({ display: "flex", "min-block-size": "46px", "inline-size": "100%" })
  expect(source).toContain("if (props.phone) return <>{pathPicker()}<PhoneEditor options={props.phone}")
  expect(source.indexOf("<PhoneEditor ")).toBeLessThan(source.indexOf("<SharedComposerSurface "))
  const editor = await Bun.file(new URL("./phone/editor.tsx", import.meta.url)).text()
  expect(editor).toContain('aria-label="Run details"')
  expect(editor).toContain('nav.showSheet("run", target())')
  expect(editor).not.toContain("<ComposerToolbar")
  expect(source).not.toContain("mobileMount")
  expect(composer.rules.some((rule) => rule.header.includes("composer__mobile-identity"))).toBe(false)
})

test("the desktop companion does not change composer layout rules", () => {
  expect(base(".composer .composer__controls")["flex-wrap"]).toBeUndefined()
  expect(composer.rules.some((rule) => rule.header.includes(".app--team-open"))).toBe(false)
  expect(source).toContain("<ComposerStatus onCycleApproval={cycle()} />")
})

test("phone Run details names the active agent and model and opens both pickers for the same target", async () => {
  const panel = await Bun.file(new URL("./phone/conversation.tsx", import.meta.url)).text()
  expect(panel).toContain('title="Agents" icon="user" detail={agent() ?? "Default agent"} popup onClick={() => props.showSheet("agents", target())}')
  expect(panel).toContain('title="Models" icon="cpu" detail={modelText()} popup onClick={() => props.showSheet("models", target())}')
  expect(composer.rules.some((rule) => rule.conditions.some((condition) => condition.includes("479px")) && rule.header.includes(".mini-composer__mount"))).toBe(false)
})

test("tablet widths narrow the identity pickers so the action buttons stay on the first control line", () => {
  const band = "@media (min-width: 768px) and (max-width: 1279px)"
  const pick = (header: string) => declarationsWhere(composer, (rule) => rule.header === header && rule.conditions.includes(band))
  expect(pick(".mini-composer__mount .composer__controls .mini-picker__trigger")["max-inline-size"]).toBe("7rem")
  expect(pick(".mini-composer__mount .composer__controls .model-control__trigger")["max-inline-size"]).toBe("10rem")
})

test("long drafts wrap and grow up to four lines, then scroll without replacing the input", () => {
  const field = base(".composer__input, .composer__input:focus-visible")
  expect(field).toMatchObject({ "block-size": "auto", "min-block-size": "26px", "max-block-size": "104px", "field-sizing": "content", resize: "none", "white-space": "pre-wrap", "overflow-y": "auto" })
  expect(source).toContain('wrap="soft"')
  expect(composer.rules.filter(rule => rule.header.includes("data-keyboard-open") && rule.header.includes(".composer__input") && "max-block-size" in rule.declarations).every(rule => rule.declarations["max-block-size"] === "104px")).toBe(true)
})

test("attachment thumbnails are fixed 40px cover images and an empty prediction slot never reserves a row", () => {
  expect(base(".composer__attachment img")).toMatchObject({ "inline-size": "40px", "block-size": "40px", "object-fit": "cover" })
  expect(base(".composer__attachment--image")["border-radius"]).toBe("var(--yc-radius-card)")
  expect(source).toContain('alt={`${item.name} preview`}')
  expect(source).toContain("attachmentIsImage(item)")
})

test("the model picker opens at a comfortable size with a green search focus ring", () => {
  expect(base(".mini-picker__surface.model-control__surface")["max-block-size"]).toBe("min(640px, calc(100dvh - var(--yc-space-4)))")
  expect(base(".model-control__surface > .mini-picker__list")).toMatchObject({ flex: "0 1 min(480px, 60vh)", "min-block-size": "0" })
  expect(base(".mini-picker__search:focus-visible")).toMatchObject({ outline: "2px solid var(--yc-focus)", "border-color": "var(--yc-focus)" })
  const control = Bun.file(new URL("./model-control.tsx", import.meta.url)).text()
  return control.then((text) => { expect(text).toContain("Math.min(380, window.innerWidth - 16)") })
})

test("large attachment batches scroll within the tray, leaving the draft and its suggestions in reach", () => {
  expect(base(".composer__attachments")).toMatchObject({ "overflow-y": "auto", "overscroll-behavior": "contain", "max-block-size": "max(var(--yc-hit-min), 20dvh)" })
  expect(base(".mini-composer__suggestions")).toMatchObject({ position: "absolute", "z-index": "var(--yc-z-overlay)", "inset-inline": "calc(-1 * var(--yc-border-width))" })
})

const screenIndex = await Bun.file(new URL("./screen-index.css", import.meta.url)).text()
const composerText = await Bun.file(new URL("./composer.css", import.meta.url)).text()

test("an open phone keyboard drops the workspace navigation row so the draft card keeps its room", () => {
  expect(screenIndex).toContain("@media (max-width: 767px) {\n  :is(:root, .app)[data-keyboard-open] #opsNav { display: none; }\n}")
})

test("the fine-pointer Session card leaves a full-size gutter for the hide control beside it", () => {
  const track = "min(91%, 850px, 100% - 2 * var(--yc-hit-min))"
  expect(composerText).toContain(`.composer-resident .composer :is(.composer__body, .composer__attachments) { inline-size:${track}; }`)
  expect(composerText).toContain(`inset-inline-end:calc((100% - ${track}) / 2 - var(--yc-hit-min))`)
})

test("the model control in the action row stays a full-size target on touch and phone widths", () => {
  expect(composerText).toContain("@media (pointer: coarse), (max-width: 767px) { .composer .composer__actions .model-control__trigger { min-inline-size:var(--yc-hit-min); min-block-size:var(--yc-hit-min); } }")
})

test("a narrow keyboard-open footer with a catalog error keeps Retry and drops the least important buttons first", () => {
  const retry = ":is(:root, .app)[data-keyboard-open] .composer .composer-toolbar__items:has(> .composer__catalog-retry)"
  expect(composerText).toContain(`@media (max-width: 479px) {\n  ${retry} { gap:var(--yc-space-2); }\n  ${retry} [data-key="commands"] { display:none; }\n}`)
  expect(composerText).toContain(`@media (max-width: 359px) { ${retry} [data-key="team"] { display:none; } }`)
})
