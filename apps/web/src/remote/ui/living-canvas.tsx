import { For, createSignal, onCleanup, onMount, type JSX } from "solid-js"
import "./landing.css"
import { livingCanvasLive } from "./landing-model"

type Sheet = { readonly id: string; readonly kind: "prompt" | "agent" | "subagent" | "diff" | "terminal" | "gate"; readonly x: number; readonly y: number; readonly width: number; readonly height: number }
type Wire = { readonly id: string; readonly d: string; readonly tone: "structure" | "pending" }

const SHEETS: readonly Sheet[] = [
  { id: "prompt", kind: "prompt", x: 16, y: 178, width: 112, height: 84 },
  { id: "agent", kind: "agent", x: 164, y: 184, width: 112, height: 64 },
  { id: "sub-a", kind: "subagent", x: 312, y: 96, width: 104, height: 54 },
  { id: "sub-b", kind: "subagent", x: 312, y: 290, width: 104, height: 54 },
  { id: "diff", kind: "diff", x: 454, y: 58, width: 120, height: 96 },
  { id: "terminal", kind: "terminal", x: 454, y: 286, width: 120, height: 56 },
  { id: "gate", kind: "gate", x: 620, y: 150, width: 124, height: 104 },
]

const WIRES: readonly Wire[] = [
  { id: "prompt-agent", d: "M 128 220 C 146 220, 146 216, 164 216", tone: "structure" },
  { id: "agent-sub-a", d: "M 276 210 C 296 210, 292 123, 312 123", tone: "structure" },
  { id: "agent-sub-b", d: "M 276 222 C 296 222, 292 317, 312 317", tone: "structure" },
  { id: "sub-a-diff", d: "M 416 123 C 436 123, 434 106, 454 106", tone: "structure" },
  { id: "sub-b-terminal", d: "M 416 317 C 436 317, 434 314, 454 314", tone: "structure" },
  { id: "diff-gate", d: "M 574 106 C 600 106, 596 176, 620 176", tone: "pending" },
]

const bars: Record<Sheet["kind"], readonly (readonly [number, number, string?])[]> = {
  prompt: [[0.72, 7, "title"], [0.9, 5], [0.6, 5]],
  agent: [[0.58, 6, "title"], [0.8, 4]],
  subagent: [[0.66, 5, "title"], [0.48, 4]],
  diff: [[0.5, 5, "title"], [0.86, 6, "removed"], [0.86, 6, "added"], [0.86, 6, "added"], [0.7, 6, "added"]],
  terminal: [[0.42, 5, "title"], [0.62, 6, "mono"]],
  gate: [[0.54, 6, "title"], [0.84, 4], [0.7, 4], [0.32, 10, "action"]],
}

const INSET = 12
const rows = (kind: Sheet["kind"]) => bars[kind].map(([share, height, role], index, all) => ({ share, height, role, offset: 14 + all.slice(0, index).reduce((sum, [, previous]) => sum + previous + 7, 0) }))

function SheetSkeleton(props: { readonly sheet: Sheet }): JSX.Element {
  return <g class="living-canvas__sheet" data-kind={props.sheet.kind} data-sheet={props.sheet.id}>
    <rect class="living-canvas__paper" x={props.sheet.x} y={props.sheet.y} width={props.sheet.width} height={props.sheet.height} rx="8" />
    <For each={rows(props.sheet.kind)}>{(row) => <rect class="living-canvas__bar" data-role={row.role} x={props.sheet.x + INSET} y={props.sheet.y + row.offset} width={(props.sheet.width - INSET * 2) * row.share} height={row.height} rx={row.height / 2} />}</For>
    {props.sheet.kind === "terminal" ? <path class="living-canvas__tick" d={`M ${props.sheet.x + props.sheet.width - 30} ${props.sheet.y + 38} l 4 4 l 8 -9`} /> : null}
  </g>
}

/**
 * The landing's signature moment: an illustrative miniature of the Canvas that shows how a turn
 * unfolds while the camera travels into the work. Skeleton sheets only, never invented content.
 * Every motion is a CSS animation on one shared cycle so it can be sought; it plays only while
 * the landing is visible with animations on, and otherwise holds a composed still.
 */
export function LivingCanvas(): JSX.Element {
  const [visible, setVisible] = createSignal(true)
  const [animations, setAnimations] = createSignal(true)
  const [reduced, setReduced] = createSignal(false)
  onMount(() => {
    const motion = matchMedia("(prefers-reduced-motion: reduce)")
    const sync = () => {
      setVisible(document.visibilityState === "visible")
      setAnimations(document.documentElement.dataset.animations !== "off")
      setReduced(motion.matches)
    }
    sync()
    const observer = new MutationObserver(sync)
    observer.observe(document.documentElement, { attributes: true, attributeFilter: ["data-animations"] })
    document.addEventListener("visibilitychange", sync)
    motion.addEventListener("change", sync)
    onCleanup(() => {
      observer.disconnect()
      document.removeEventListener("visibilitychange", sync)
      motion.removeEventListener("change", sync)
    })
  })
  const live = () => livingCanvasLive({ visible: visible(), active: true, animations: animations(), reducedMotion: reduced() })
  return <div class="living-canvas" aria-hidden="true" data-live={live() ? "" : undefined}>
    <div class="living-canvas__desk" />
    <div class="living-canvas__camera">
      <svg class="living-canvas__scene" viewBox="0 0 760 440" preserveAspectRatio="xMidYMid meet">
        <For each={WIRES}>{(wire) => <g class="living-canvas__wire" data-tone={wire.tone} data-wire={wire.id}>
          <path class="living-canvas__wire-glow" d={wire.d} pathLength="1" />
          <path class="living-canvas__wire-line" d={wire.d} pathLength="1" />
          {wire.tone === "pending" ? <path class="living-canvas__wire-flow" d={wire.d} /> : null}
        </g>}</For>
        <For each={SHEETS}>{(sheet) => <SheetSkeleton sheet={sheet} />}</For>
      </svg>
    </div>
  </div>
}
