export type IntelligentNavScreen = 18 | 19 | 20 | 45

export type JumpElement = {
  readonly dataset: Readonly<Record<string, string | undefined>>
  scrollIntoView?: (options?: ScrollIntoViewOptions) => void
  focus?: (options?: FocusOptions) => void
  click?: () => void
  getAttribute: (name: string) => string | null
  querySelector: (selector: string) => JumpElement | null
  querySelectorAll: (selector: string) => ArrayLike<JumpElement>
}

export type FallbackInfo = {
  readonly prerequisite: string
  readonly fallback: string
  readonly target: "sessions" | "files" | "none"
}

export type ScreenJumpResult = {
  readonly screen: IntelligentNavScreen
  readonly matched: boolean
  readonly blockID?: string
  readonly fileRef?: string
  readonly element?: JumpElement
  readonly control?: JumpElement
  readonly prerequisite: string
  readonly fallback: string
  readonly target: "sessions" | "files" | "none"
}

export type RetryBlockDetail = {
  readonly blockID?: string
  readonly scope?: string
  readonly origin?: { readonly messageID: string; readonly ordinal: number }
  readonly claim: () => void
  readonly onSettled: (ok: boolean, message: string) => void
}

const FALLBACKS: Readonly<Record<IntelligentNavScreen, FallbackInfo>> = {
  18: {
    prerequisite: "An open Session containing a valid 3D assembly (ycoding-ui scene) answer.",
    fallback: "Open a Session with a 3D assembly answer or browse Sessions.",
    target: "sessions",
  },
  19: {
    prerequisite: "An open Session containing a rollout slider simulation (people 10–500 step 10, days 1–14).",
    fallback: "Open a Session with a rollout answer or browse Sessions.",
    target: "sessions",
  },
  20: {
    prerequisite: "An open Session with a genuine managed artifact or task folder reference.",
    fallback: "Open Workspace files (screen 96) or select an artifact link in the transcript.",
    target: "files",
  },
  45: {
    prerequisite: "A live interrupted or failed ycoding-ui block update in the active Session.",
    fallback: "Recovery appears only after a real update failure; no synthetic failure is shown.",
    target: "none",
  },
}

const claimedEvents = new WeakSet<Event>()
const TASK_ARTIFACT_PATH = /(?:^~|\/)\.ycoding\/data\/tasks\/[^/]+\/[^/]+/
const PREVIEWABLE_EXTENSION = /\.(?:md|markdown|txt|csv|tsv|json|xml|html?|pdf|png|jpe?g|gif|webp|svg|mp3|wav|m4a|ogg|mp4|webm|mov|stl|obj|glb|gltf|zip|log)$/i

export function isIntelligentNavScreen(value: unknown): value is IntelligentNavScreen {
  return value === 18 || value === 19 || value === 20 || value === 45
}

export function intelligentScreenFallback(screen: IntelligentNavScreen): FallbackInfo {
  return FALLBACKS[screen]
}

export function claimScreenJump(event: Event): boolean {
  if (claimedEvents.has(event)) return false
  claimedEvents.add(event)
  return true
}

export function isEligibleArtifactRef(raw: string): boolean {
  const trimmed = raw.trim()
  if (!trimmed) return false
  if (/:\d+(?::\d+)?$/.test(trimmed)) return false
  const normalized = trimmed.replaceAll("\\", "/").replace(/\/+$/, "")
  if (TASK_ARTIFACT_PATH.test(normalized)) return true
  if (trimmed.endsWith("/") || trimmed.endsWith("\\")) return true
  return PREVIEWABLE_EXTENSION.test(normalized)
}

export function sanitizeIssuePath(raw: string | undefined): string | undefined {
  if (!raw) return undefined
  const trimmed = raw.trim()
  if (!trimmed || trimmed.includes("{") || trimmed.includes("}") || trimmed.length > 80) return undefined
  return /^[A-Za-z0-9_$.\[\]-]+$/.test(trimmed) ? trimmed : undefined
}

function list(node: JumpElement, selector: string): JumpElement[] {
  return Array.from(node.querySelectorAll(selector))
}

export function findFirstInteractiveTarget(
  screen: IntelligentNavScreen,
  root: JumpElement,
): { readonly element: JumpElement; readonly control?: JumpElement; readonly blockID?: string; readonly fileRef?: string } | undefined {
  if (screen === 20) {
    const link = list(root, ".transcript-link--file[data-file-ref]").find(el => {
      const ref = el.getAttribute("data-file-ref")
      return ref !== null && isEligibleArtifactRef(ref)
    })
    if (!link) return undefined
    return { element: link, control: link, fileRef: link.getAttribute("data-file-ref") ?? undefined }
  }
  const blocks = list(root, "[data-block]")
  if (screen === 18) {
    const block = blocks.find(el => el.dataset.state !== "invalid" && el.querySelector(".scene-view") !== null)
    if (!block) return undefined
    const control = block.querySelector(".scene-view__part") ?? block.querySelector('[data-action="expand"]') ?? undefined
    return { element: block, control, blockID: block.dataset.block }
  }
  if (screen === 19) {
    const block = blocks.find(el => el.dataset.state !== "invalid" && el.querySelector("[data-rollout-cumulative]") !== null)
    if (!block) return undefined
    const control = block.querySelector('input[type="range"]') ?? block.querySelector('[data-action="expand"]') ?? undefined
    return { element: block, control, blockID: block.dataset.block }
  }
  const block = blocks.find(el => el.dataset.state === "invalid" || el.querySelector('[data-interrupted-update="true"]') !== null)
  if (!block) return undefined
  const control = block.querySelector('[data-action="retry-update"]') ?? block.querySelector('[data-interrupted-update="true"]') ?? undefined
  return { element: block, control, blockID: block.dataset.block }
}

export function routeIntelligentScreen(
  screen: IntelligentNavScreen,
  root: JumpElement | undefined,
  options?: { readonly activateArtifact?: boolean },
): ScreenJumpResult {
  const info = FALLBACKS[screen]
  const found = root ? findFirstInteractiveTarget(screen, root) : undefined
  if (!found) {
    return { screen, matched: false, ...info }
  }
  found.element.scrollIntoView?.({ block: "nearest" })
  found.control?.focus?.({ preventScroll: true })
  if (screen === 20 && options?.activateArtifact) found.element.click?.()
  return {
    screen,
    matched: true,
    blockID: found.blockID,
    fileRef: found.fileRef,
    element: found.element,
    control: found.control,
    ...info,
  }
}

export function dispatchRetryBlock(
  detail: Pick<RetryBlockDetail, "blockID" | "scope" | "origin">,
  onSettled: (ok: boolean, message: string) => void,
): boolean {
  if (typeof window === "undefined" || typeof window.dispatchEvent !== "function") {
    onSettled(false, "Retry requires an active browser window and open Session.")
    return false
  }
  let claimed = false
  const payload: RetryBlockDetail = {
    ...detail,
    claim: () => { claimed = true },
    onSettled,
  }
  window.dispatchEvent(new CustomEvent("ycoding:retry-block", { detail: payload }))
  if (!claimed) {
    onSettled(false, "Retry requires a connected Session reload handler. Your last view is kept.")
  }
  return claimed
}
