import { expect, test } from "bun:test"
import { routeIntelligentScreen, intelligentScreenFallback, isIntelligentNavScreen, claimScreenJump, type JumpElement } from "./screen-nav"

type FakeElement = JumpElement & {
  readonly dataset: Record<string, string | undefined>
  readonly classes: Set<string>
  readonly children: FakeElement[]
  scrolled: number
  focused: number
  clicked: number
}

function makeEl(opts: {
  dataset?: Record<string, string | undefined>
  classes?: string[]
  children?: FakeElement[]
  attrs?: Record<string, string>
}): FakeElement {
  const attrs = opts.attrs ?? {}
  const el: FakeElement = {
    dataset: opts.dataset ?? {},
    classes: new Set(opts.classes ?? []),
    children: opts.children ?? [],
    scrolled: 0,
    focused: 0,
    clicked: 0,
    scrollIntoView: () => { el.scrolled += 1 },
    focus: () => { el.focused += 1 },
    click: () => { el.clicked += 1 },
    getAttribute: (name: string) => attrs[name] ?? null,
    querySelector: (selector: string) => findAll(el, selector)[0] ?? null,
    querySelectorAll: (selector: string) => findAll(el, selector),
  }
  return el
}

function matches(el: FakeElement, selector: string): boolean {
  if (selector === "[data-block]") return el.dataset.block !== undefined
  if (selector === ".scene-view") return el.classes.has("scene-view")
  if (selector === ".scene-view__part") return el.classes.has("scene-view__part")
  if (selector === "[data-rollout-cumulative]") return el.dataset.rolloutCumulative !== undefined
  if (selector === '[data-interrupted-update="true"]') return el.dataset.interruptedUpdate === "true"
  if (selector === '[data-action="retry-update"]') return el.dataset.action === "retry-update"
  if (selector === '[data-action="expand"]') return el.dataset.action === "expand"
  if (selector === 'input[type="range"]') return el.getAttribute("type") === "range"
  if (selector === ".transcript-link--file[data-file-ref]") return el.classes.has("transcript-link--file") && el.getAttribute("data-file-ref") !== null
  return false
}

function findAll(root: FakeElement, selector: string): FakeElement[] {
  const parts = selector.split(",").map(s => s.trim())
  const out: FakeElement[] = []
  const visit = (node: FakeElement) => {
    for (const child of node.children) {
      if (parts.some(part => matches(child, part))) out.push(child)
      visit(child)
    }
  }
  visit(root)
  return out
}

test("isIntelligentNavScreen matches only 18, 19, 20 and 45", () => {
  expect(isIntelligentNavScreen(18)).toBe(true)
  expect(isIntelligentNavScreen(19)).toBe(true)
  expect(isIntelligentNavScreen(20)).toBe(true)
  expect(isIntelligentNavScreen(45)).toBe(true)
  expect(isIntelligentNavScreen(17)).toBe(false)
  expect(isIntelligentNavScreen(21)).toBe(false)
  expect(isIntelligentNavScreen(44)).toBe(false)
  expect(isIntelligentNavScreen(46)).toBe(false)
})

test("screen 18 opens and focuses only the first live non-invalid 3D assembly control", () => {
  const invalidScene = makeEl({
    dataset: { block: "broken", kind: "assembly", state: "invalid" },
    children: [makeEl({ classes: ["scene-view"], children: [makeEl({ classes: ["scene-view__part"] })] })],
  })
  const firstPart = makeEl({ classes: ["scene-view__part"] })
  const firstLive = makeEl({
    dataset: { block: "bike", kind: "assembly", state: "final" },
    children: [makeEl({ classes: ["scene-view"], children: [firstPart] })],
  })
  const secondPart = makeEl({ classes: ["scene-view__part"] })
  const secondLive = makeEl({
    dataset: { block: "lens", kind: "assembly", state: "final" },
    children: [makeEl({ classes: ["scene-view"], children: [secondPart] })],
  })
  const root = makeEl({ children: [invalidScene, firstLive, secondLive] })

  const result = routeIntelligentScreen(18, root)
  expect(result.matched).toBe(true)
  expect(result.blockID).toBe("bike")
  expect(invalidScene.scrolled).toBe(0)
  expect(firstLive.scrolled).toBe(1)
  expect(firstPart.focused).toBe(1)
  expect(secondLive.scrolled).toBe(0)
  expect(secondPart.focused).toBe(0)
})

test("screen 19 opens and focuses the first live rollout slider", () => {
  const firstSlider = makeEl({ attrs: { type: "range" } })
  const firstRollout = makeEl({
    dataset: { block: "beta-rollout", kind: "simulator", state: "final" },
    children: [makeEl({ dataset: { rolloutCumulative: "50" } }), firstSlider],
  })
  const secondSlider = makeEl({ attrs: { type: "range" } })
  const secondRollout = makeEl({
    dataset: { block: "ga-rollout", kind: "simulator", state: "final" },
    children: [makeEl({ dataset: { rolloutCumulative: "120" } }), secondSlider],
  })
  const root = makeEl({ children: [firstRollout, secondRollout] })

  const result = routeIntelligentScreen(19, root)
  expect(result.matched).toBe(true)
  expect(result.blockID).toBe("beta-rollout")
  expect(firstRollout.scrolled).toBe(1)
  expect(firstSlider.focused).toBe(1)
  expect(secondRollout.scrolled).toBe(0)
  expect(secondSlider.focused).toBe(0)
})

test("screen 20 skips source line links and opens the first managed artifact link", () => {
  const sourceLink = makeEl({ classes: ["transcript-link--file"], attrs: { "data-file-ref": "src/main.rs:12" } })
  const artifactLink = makeEl({ classes: ["transcript-link--file"], attrs: { "data-file-ref": "~/.ycoding/data/tasks/ses_a/report.md" } })
  const secondArtifact = makeEl({ classes: ["transcript-link--file"], attrs: { "data-file-ref": "~/.ycoding/data/tasks/ses_a/demo.mp4" } })
  const root = makeEl({ children: [sourceLink, artifactLink, secondArtifact] })

  const result = routeIntelligentScreen(20, root, { activateArtifact: true })
  expect(result.matched).toBe(true)
  expect(result.fileRef).toBe("~/.ycoding/data/tasks/ses_a/report.md")
  expect(sourceLink.clicked).toBe(0)
  expect(artifactLink.scrolled).toBe(1)
  expect(artifactLink.focused).toBe(1)
  expect(artifactLink.clicked).toBe(1)
  expect(secondArtifact.clicked).toBe(0)
})

test("screen 45 opens and focuses Retry on the first real failed/interrupted block", () => {
  const healthy = makeEl({ dataset: { block: "cooler", state: "final" } })
  const retryButton = makeEl({ dataset: { action: "retry-update" } })
  const broken = makeEl({
    dataset: { block: "bike", state: "final" },
    children: [makeEl({ dataset: { interruptedUpdate: "true" }, children: [retryButton] })],
  })
  const root = makeEl({ children: [healthy, broken] })

  const result = routeIntelligentScreen(45, root)
  expect(result.matched).toBe(true)
  expect(result.blockID).toBe("bike")
  expect(healthy.scrolled).toBe(0)
  expect(broken.scrolled).toBe(1)
  expect(retryButton.focused).toBe(1)
})

test("screen 45 finds the retry after a truncated fence with no block ID", () => {
  const retry = makeEl({ dataset: { action: "retry-update" } })
  const warning = makeEl({ dataset: { interruptedUpdate: "true" }, children: [retry] })
  const healthy = makeEl({ dataset: { block: "camera", state: "open" } })
  const result = routeIntelligentScreen(45, makeEl({ children: [healthy, warning] }))
  expect(result.matched).toBe(true)
  expect(result.blockID).toBeUndefined()
  expect(healthy.scrolled).toBe(0)
  expect(warning.scrolled).toBe(1)
  expect(retry.focused).toBe(1)
  expect(retry.clicked).toBe(0)
})

test("missing live targets return honest prerequisites and fallback actions without faking state", () => {
  const empty = makeEl({})
  for (const screen of [18, 19, 20, 45] as const) {
    const result = routeIntelligentScreen(screen, empty)
    expect(result.matched).toBe(false)
    expect(result.prerequisite).toBe(intelligentScreenFallback(screen).prerequisite)
    expect(result.fallback).toBe(intelligentScreenFallback(screen).fallback)
    expect(result.prerequisite.length).toBeGreaterThan(10)
    expect(result.fallback.length).toBeGreaterThan(10)
  }
})

test("claimScreenJump allows only the first matching handler per Event instance", () => {
  const event = new Event("ycoding-screen")
  expect(claimScreenJump(event)).toBe(true)
  expect(claimScreenJump(event)).toBe(false)
  const next = new Event("ycoding-screen")
  expect(claimScreenJump(next)).toBe(true)
})
