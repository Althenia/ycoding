import { afterAll, expect, mock, test } from "bun:test"
import { renderToString } from "solid-js/web"
import { AtelierStream } from "@ycoding-ai/remote/atelier"
import * as context from "../../context"

const real = { ...context }
await mock.module("../../context", () => ({
  ...real,
  useRemote: () => ({ state: () => ({ view: undefined, connection: { kind: "connected" }, mutations: [] }), store: {} }),
}))
afterAll(async () => {
  await mock.module("../../context", () => real)
})

const corpus = (name: string) => Bun.file(new URL(`../../../../../schema/tests/fixtures/ui-v2/${name}.md`, import.meta.url)).text()
const bike = AtelierStream.compile(await corpus("bicycle")).blocks[0]!

test("interrupted update shows inline warning recovery with Retry while keeping last valid assembly", async () => {
  const { IntelligentBlock } = await import("./intelligent-block")
  const html = renderToString(() => IntelligentBlock({
    block: { id: bike.id, revision: bike.revision, state: "final", issue: "The update ended before it was complete", spec: bike.spec },
    scope: "acct/dev/ses/msg_45/0/bike",
    origin: { messageID: "msg_45", ordinal: 0 },
  }))
  expect(html).toContain('role="alert"')
  expect(html).toContain("Update failed. Your last view is still here.")
  expect(html).toContain('data-action="retry-update"')
  expect(html).toContain("Seven-speed drivetrain")
  expect(html).not.toContain('{"v":2')
})

test("real rollout slider block renders cumulative remainder bar breakdown without sending invitations", async () => {
  const { IntelligentBlock } = await import("./intelligent-block")
  const rolloutMd = [
    "```ycoding-ui",
    JSON.stringify({
      v: 2,
      op: "create",
      id: "beta-rollout",
      kind: "simulator",
      title: "Beta invitations",
      fallback: "Invite 7–8 people per day to reach 50 in 7 days.",
      inputs: [
        { id: "people", type: "slider", label: "People", min: 10, max: 500, step: 10, default: 50 },
        { id: "days", type: "slider", label: "Days", min: 1, max: 14, step: 1, default: 7 },
      ],
      nodes: [
        { id: "per-day", label: "Per day", round: 1, expr: { op: "div", args: [{ ref: "people" }, { ref: "days" }] } },
      ],
      views: [
        { id: "out", type: "values", items: ["per-day"] },
      ],
    }),
    "```",
  ].join("\n")
  const rollout = AtelierStream.compile(rolloutMd).blocks[0]!
  const html = renderToString(() => IntelligentBlock({
    block: { id: rollout.id, revision: rollout.revision, state: "final", spec: rollout.spec },
    scope: "acct/dev/ses/msg_19/0/beta-rollout",
    origin: { messageID: "msg_19", ordinal: 0 },
  }))
  expect(html).toContain("Invite 7–8 people per day to reach 50 in 7 days.")
  expect(html).toContain("Simulation only")
  expect(html).toContain('data-rollout-day="1"')
  expect(html).toContain('data-rollout-cumulative="50"')
})

test("rollout card matches v3 chart geometry above sliders without duplicate readout or bar tracks", async () => {
  const { IntelligentBlock } = await import("./intelligent-block")
  const rolloutMd = [
    "```ycoding-ui",
    JSON.stringify({
      v: 2,
      op: "create",
      id: "beta-rollout",
      kind: "simulator",
      title: "Beta invitations",
      fallback: "Invite 7–8 people per day to reach 50 in 7 days.",
      inputs: [
        { id: "people", type: "slider", label: "People", min: 10, max: 500, step: 10, default: 50 },
        { id: "days", type: "slider", label: "Days", min: 1, max: 14, step: 1, default: 7 },
      ],
      nodes: [
        { id: "per-day", label: "Per day", round: 1, expr: { op: "div", args: [{ ref: "people" }, { ref: "days" }] } },
      ],
      views: [
        { id: "out", type: "values", items: ["per-day"] },
      ],
    }),
    "```",
  ].join("\n")
  const rollout = AtelierStream.compile(rolloutMd).blocks[0]!
  const html = renderToString(() => IntelligentBlock({
    block: { id: rollout.id, revision: rollout.revision, state: "final", spec: rollout.spec },
    scope: "acct/dev/ses/msg_19/0/beta-rollout",
    origin: { messageID: "msg_19", ordinal: 0 },
  }))
  expect(html).toContain('data-rollout="true"')
  expect(html).not.toContain("rollout-panel__track")
  expect(html).not.toContain("scenario__outputs")
  expect(html).toContain('<strong class="rollout-panel__rate">7–8 people per day</strong>')
  expect(html).toContain("Total invited")
  expect(html).toContain("Simulation only")
  expect(html.indexOf('class="rollout-panel"')).toBeGreaterThan(-1)
  expect(html.indexOf('class="rollout-panel"')).toBeLessThan(html.indexOf('class="scenario__inputs"'))
  expect(html).toContain('style="height:14.08%"')
  expect(html).toContain('style="height:88%"')
  expect(html.match(/>Reset<\/button>/g)).toHaveLength(1)
  const head = html.slice(0, html.indexOf("</header>"))
  expect(head).toContain(">Reset</button>")

  const bikeHtml = renderToString(() => IntelligentBlock({
    block: { id: bike.id, revision: bike.revision, state: "final", spec: bike.spec },
    scope: "acct/dev/ses/msg_19/0/bike",
    origin: { messageID: "msg_19", ordinal: 0 },
  }))
  expect(bikeHtml).not.toContain('data-rollout="true"')
  expect(bikeHtml).toContain("scenario__outputs")

  const css = await Bun.file(new URL("./intelligent.css", import.meta.url)).text()
  expect(css).not.toContain(".rollout-panel__track")
  expect(css).toContain(".intelligent-block[data-rollout] .intelligent-block__panel > .rollout-panel { order: -6; }")
  expect(css).toContain(".intelligent-block[data-rollout] .intelligent-block__panel .scenario__inputs > .scenario__input[data-primary-input] { order: -5; }")
  expect(css).toContain(".intelligent-block[data-rollout] .intelligent-block__panel .scenario__inputs > .scenario__input:not([data-primary-input]) { order: -4; }")
  expect(css).toContain("block-size: 138px;")
  expect(css).toContain("border-radius: 4px 4px 1px 1px;")
  expect(css).toContain("transition: height 230ms var(--yc-ease-reference")
  expect(css).toContain("@media (prefers-reduced-motion: reduce) { .rollout-panel__fill { transition: none; } }")
  expect(css).toContain(':root[data-animations="off"] .rollout-panel__fill { transition: none; }')
  expect(css).not.toMatch(/#[0-9a-fA-F]{3,8}\b/)
})

test("failed v2 patch keeps last valid block, surfaces exact issue message and path without raw JSON, and emits Retry", async () => {
  const { Interleaved } = await import("./interleaved")
  const rawPatch = JSON.stringify({ v: 2, op: "patch", id: "bike", base: 99, title: "Broken update" })
  const baseBike = (await corpus("bicycle")).replace(/^\{"v":2,"op":"finalize","id":"bike","base":1\}\n?/m, "")
  const md = [
    baseBike,
    "```ycoding-ui",
    rawPatch,
    "```",
  ].join("\n")
  const compiled = AtelierStream.compile(md)
  expect(compiled.blocks[0]?.issue).toBeDefined()
  const html = renderToString(() => Interleaved({
    compiled,
    origin: { messageID: "msg_45_patch", ordinal: 0 },
    text: props => props.text,
  }))
  expect(html).toContain('data-interrupted-update="true"')
  expect(html).toContain('data-action="retry-update"')
  expect(html).toContain("Stale UI block revision")
  expect(html).toContain("bike")
  expect(html).not.toContain('{"v":2')
})

test("expanded retained comparison renders semantic SnapshotTable with units, ratios, and Return to live", async () => {
  const { RetainedComparison } = await import("./retained-comparison")
  const lensMd = await corpus("lens")
  const lens = AtelierStream.compile(lensMd).blocks[0]!
  const html = renderToString(() => RetainedComparison({
    spec: lens.spec,
    entry: {
      id: "scn_1",
      label: "Scenario 1",
      revision: lens.revision,
      values: { stop: 0, rays: true },
      inputs: [{ id: "stop", label: "Aperture", text: "f/1.8" }],
      result: { id: "light", label: "Light intake", value: "100.0 %", amount: 100 },
    },
    liveValues: { stop: 13, rays: false },
    liveRevision: lens.revision,
    expanded: true,
    onToggleExpand: () => undefined,
    onReturnLive: () => undefined,
    onClose: () => undefined,
  }))
  expect(html).toContain("data-snapshot-table")
  expect(html).toContain('data-expanded="true"')
  expect(html).toContain('data-action="expand-comparison"')
  expect(html).toContain('data-action="return-live"')
  expect(html).toContain("Scenario 1")
  expect(html).toContain("Live")
  expect(html).toContain("19.8×")
  expect(html).toContain("same")
})

test("retained comparison marks opposite booleans as differs and sanitizes raw JSON issue paths", async () => {
  const { RetainedComparison } = await import("./retained-comparison")
  const { sanitizeIssuePath } = await import("./screen-nav")
  const flagMd = [
    "```ycoding-ui",
    JSON.stringify({
      v: 2,
      op: "create",
      id: "toggle-check",
      kind: "simulator",
      title: "Toggle check",
      fallback: "Check toggle.",
      inputs: [{ id: "enabled", type: "toggle", label: "Enabled", default: false }],
      nodes: [],
      views: [{ id: "out", type: "values", items: ["enabled"] }],
    }),
    "```",
  ].join("\n")
  const block = AtelierStream.compile(flagMd).blocks[0]!
  const html = renderToString(() => RetainedComparison({
    spec: block.spec,
    entry: { id: "scn_b", label: "Saved", revision: 1, values: { enabled: true }, inputs: [] },
    liveValues: { enabled: false },
    liveRevision: 1,
    expanded: false,
    onToggleExpand: () => undefined,
    onReturnLive: () => undefined,
    onClose: () => undefined,
  }))
  expect(html).toContain("differs")
  expect(sanitizeIssuePath("bike")).toBe("bike")
  expect(sanitizeIssuePath('{"v":2,"op":"patch"}')).toBeUndefined()
})

test("assembly without inputs or readouts uses v3 compact layout with header save/reset/expand, per-part visibility, and previews saved scene state", async () => {
  const { IntelligentBlock } = await import("./intelligent-block")
  const { previewScene } = await import("./history")
  const { blockState } = await import("./block-state")
  const { SceneView } = await import("./scene-view")
  const { renderScene } = await import("./scene-adapter")
  const sceneOnlySpec = {
    ...bike.spec,
    inputs: [],
    views: bike.spec.views.filter(view => view.body.type === "scene"),
  }
  const html = renderToString(() => IntelligentBlock({
    block: { id: bike.id, revision: bike.revision, state: "final", spec: sceneOnlySpec },
    scope: "acct/dev/ses/msg_scene/0/scene-only",
    origin: { messageID: "msg_scene", ordinal: 0 },
  }))
  expect(html).toContain('data-assembly-view="true"')
  expect(html).not.toContain("intelligent-block__provenance")
  expect(html).not.toContain("intelligent-block__panel")
  expect(html).toContain('data-action="save"')
  expect(html).toContain('aria-label="Save this view"')
  expect(html).toContain('aria-label="Reset camera"')
  expect(html).toContain('aria-label="Expand viewer"')
  expect(html).toContain("scene-view__layout")
  expect(html).toContain("scene-view__inspector")
  expect(html).toContain("scene-view__camera-tools")
  expect(html).toContain('aria-label="Explode assembly"')
  expect(html).toContain('data-action="toggle-visibility"')
  expect(html).toContain('aria-label="Hide Frame"')
  expect(html.indexOf("scene-view__layout")).toBeLessThan(html.indexOf("scene-view__detail"))

  const scope = "acct/dev/ses/msg_scene/0/preview-check"
  const live = blockState(scope)
  const preview = previewScene({ ...live, selected: "crank", camera: { target: [1, 2, 3], yaw: 0.1, pitch: 0.2, distance: 5 } }, {
    id: "scn_preview",
    label: "Preview",
    revision: 1,
    values: {},
    selected: null,
    hidden: ["chain-4"],
    isolated: true,
    explode: 0.3,
    camera: null,
    inputs: [],
  })
  expect(preview).toEqual({ selected: undefined, hidden: ["chain-4"], isolated: true, explode: 0.3, camera: undefined })
  expect(blockState(scope).hidden).toEqual([])

  const rendered = renderToString(() => SceneView({
    scene: renderScene(bike.spec.scene!, new Map()),
    title: "Preview assembly",
    scope,
    preview,
    compact: true,
  }))
  expect(rendered).toContain('value="30"')
  expect(rendered).toContain("30%")
  expect(rendered).toContain('aria-valuetext="30% separated"')
  expect(rendered).toContain("Show all")
  expect(blockState(scope).explode).toBe(1)
  expect(blockState(scope).hidden).toEqual([])
})

test("unfinalized open block only shows Still arriving while actively streaming", async () => {
  const { IntelligentBlock } = await import("./intelligent-block")
  const { Interleaved } = await import("./interleaved")
  const { Markdown } = await import("../markdown")
  const unfinalized = (await corpus("bicycle")).replace(/^\{"v":2,"op":"finalize","id":"bike","base":1\}\n?/m, "")
  const compiled = AtelierStream.compile(unfinalized)
  expect(compiled.blocks[0]?.state.type).toBe("open")

  const completedHtml = renderToString(() => IntelligentBlock({
    block: { id: bike.id, revision: bike.revision, state: "open", spec: bike.spec },
    scope: "acct/dev/ses/msg_done/0/bike",
    origin: { messageID: "msg_done", ordinal: 0 },
  }))
  expect(completedHtml).not.toContain("Still arriving")
  expect(completedHtml).not.toContain('data-arriving="true"')

  const explicitDoneHtml = renderToString(() => IntelligentBlock({
    block: { id: bike.id, revision: bike.revision, state: "open", spec: bike.spec },
    scope: "acct/dev/ses/msg_done2/0/bike",
    origin: { messageID: "msg_done2", ordinal: 0 },
    streaming: false,
  }))
  expect(explicitDoneHtml).not.toContain("Still arriving")

  const streamingHtml = renderToString(() => IntelligentBlock({
    block: { id: bike.id, revision: bike.revision, state: "open", spec: bike.spec },
    scope: "acct/dev/ses/msg_live/0/bike",
    origin: { messageID: "msg_live", ordinal: 0 },
    streaming: true,
  }))
  expect(streamingHtml).toContain("Still arriving")
  expect(streamingHtml).toContain('data-arriving="true"')

  const finalWhileStreamingHtml = renderToString(() => IntelligentBlock({
    block: { id: bike.id, revision: bike.revision, state: "final", spec: bike.spec },
    scope: "acct/dev/ses/msg_final/0/bike",
    origin: { messageID: "msg_final", ordinal: 0 },
    streaming: true,
  }))
  expect(finalWhileStreamingHtml).not.toContain("Still arriving")

  const interleavedDone = renderToString(() => Interleaved({
    compiled,
    origin: { messageID: "msg_int_done", ordinal: 0 },
    text: props => props.text,
  }))
  expect(interleavedDone).not.toContain("Still arriving")

  const interleavedLive = renderToString(() => Interleaved({
    compiled,
    origin: { messageID: "msg_int_live", ordinal: 0 },
    streaming: true,
    text: props => props.text,
  }))
  expect(interleavedLive).toContain("Still arriving")

  const markdownDone = renderToString(() => Markdown({
    text: unfinalized,
    assistant: { messageID: "msg_md_done", ordinal: 0 },
    streaming: false,
  }))
  expect(markdownDone).not.toContain("Still arriving")

  const markdownLive = renderToString(() => Markdown({
    text: unfinalized,
    assistant: { messageID: "msg_md_live", ordinal: 0 },
    streaming: true,
  }))
  expect(markdownLive).toContain("Still arriving")
})

test("the rollout card is headed by its title alone; the assistant label stays in its text version", async () => {
  const source = await Bun.file(new URL("./intelligent-block.tsx", import.meta.url)).text()
  expect(source).toContain('<Show when={!rollout()}><span class="intelligent-block__provenance">')
  expect(source).toContain('<summary>{assemblyMode() ? "More" : "Generated by the assistant · illustrative, not a measurement · text version"}</summary>')
})
