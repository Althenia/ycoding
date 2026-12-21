export type ComponentStateScreen = 130 | 131 | 132 | 133 | 134 | 135

export type ComponentStateInfo = {
  readonly screen: ComponentStateScreen
  readonly key: "buttons" | "inputs" | "loading" | "overlays" | "composer" | "motion"
  readonly title: string
  readonly summary: string
}

export const COMPONENT_STATE_SCREENS: readonly ComponentStateInfo[] = [
  {
    screen: 130,
    key: "buttons",
    title: "Buttons & feedback",
    summary: "Real button treatments, live working state and feedback from the active Session.",
  },
  {
    screen: 131,
    key: "inputs",
    title: "Inputs & selectors",
    summary: "Real display preferences, view tabs, disabled machine readout and screen validation.",
  },
  {
    screen: 132,
    key: "loading",
    title: "Loading & recovery",
    summary: "Live connection and Session readiness while retaining the last loaded values.",
  },
  {
    screen: 133,
    key: "overlays",
    title: "Overlays & sheets",
    summary: "Real menus, modal dialog, Sessions sheet, notices and focus return.",
  },
  {
    screen: 134,
    key: "composer",
    title: "Composer states",
    summary: "Live composer readiness, steering, delivery failure/retry and direct actions without moving controls.",
  },
  {
    screen: 135,
    key: "motion",
    title: "Motion & typography",
    summary: "Live font tokens, semantic status colors, context meter and reduced-motion status.",
  },
]

export function isComponentStateScreen(value: unknown): value is ComponentStateScreen {
  return typeof value === "number" && Number.isInteger(value) && value >= 130 && value <= 135
}

export function parseComponentStateScreen(detail: unknown): ComponentStateScreen | undefined {
  return isComponentStateScreen(detail) ? detail : undefined
}

export function componentStateByNumber(screen: ComponentStateScreen): ComponentStateInfo {
  return COMPONENT_STATE_SCREENS[screen - 130]!
}

export type RecoverySlot = "loading" | "empty" | "offline" | "stale" | "error" | "ready"

export const RECOVERY_SLOTS: readonly RecoverySlot[] = [
  "loading",
  "empty",
  "offline",
  "stale",
  "error",
  "ready",
]

export type RecoveryInput = {
  readonly transportKind: string
  readonly connectionKind: string
  readonly liveStatus?: "loading" | "live" | "recovering" | "unavailable"
  readonly liveVerified?: boolean
  readonly liveDetail?: string
  readonly sessionStatus?: "idle" | "running" | "interrupted" | "failed"
  readonly messageCount: number
  readonly contextUsed?: number
  readonly contextLimit?: number
}

export type RecoverySnapshot = {
  readonly slot: RecoverySlot
  readonly label: string
  readonly detail: string
  readonly retainedMessages: number
  readonly retainedContext?: string
  readonly canReconnect: boolean
}

function formatContext(used?: number, limit?: number): string | undefined {
  if (used === undefined || limit === undefined || limit <= 0) return undefined
  return `${used.toLocaleString("en-US")} / ${limit.toLocaleString("en-US")}`
}

export function classifyRecoveryState(input: RecoveryInput): RecoverySnapshot {
  const retainedContext = formatContext(input.contextUsed, input.contextLimit)
  const base = {
    retainedMessages: Math.max(0, input.messageCount),
    ...(retainedContext === undefined ? {} : { retainedContext }),
  }
  if (input.transportKind !== "open" || input.connectionKind === "offline") {
    return {
      ...base,
      slot: "offline",
      label: "Offline",
      detail: "Connection to the machine is offline. Last loaded values stay visible.",
      canReconnect: true,
    }
  }
  if (input.connectionKind === "loading" || input.connectionKind === "connecting" || input.liveStatus === "loading") {
    return {
      ...base,
      slot: "loading",
      label: "Loading",
      detail: "Reading the latest Session snapshot from the connected machine.",
      canReconnect: false,
    }
  }
  if (input.liveStatus === "recovering") {
    return {
      ...base,
      slot: "stale",
      label: "Stale",
      detail: input.liveDetail ?? "Live updates are catching up. Last loaded values remain visible.",
      canReconnect: false,
    }
  }
  if (input.liveStatus === "unavailable") {
    if (input.liveVerified === true) {
      return {
        ...base,
        slot: "stale",
        label: "Stale",
        detail: input.liveDetail ?? "Live stream is unavailable. Last verified state remains visible.",
        canReconnect: true,
      }
    }
    return {
      ...base,
      slot: "error",
      label: "Error",
      detail: input.liveDetail ?? "The machine could not serve this Session.",
      canReconnect: true,
    }
  }
  if (input.sessionStatus === "failed") {
    return {
      ...base,
      slot: "error",
      label: "Error",
      detail: "The last Session execution reported a failure.",
      canReconnect: false,
    }
  }
  if (input.messageCount === 0) {
    return {
      ...base,
      slot: "empty",
      label: "Empty",
      detail: "No messages are loaded in this Session yet.",
      canReconnect: false,
    }
  }
  return {
    ...base,
    slot: "ready",
    label: "Ready",
    detail: "Live state is current with the connected machine.",
    canReconnect: false,
  }
}

export type ComposerSlot = "ready" | "steering" | "disabled" | "failed" | "unknown"

export const COMPOSER_SLOTS: readonly ComposerSlot[] = [
  "ready",
  "steering",
  "disabled",
  "failed",
  "unknown",
]

export type ComposerHeldMutation = {
  readonly id: string
  readonly label: string
  readonly state: "failed" | "unknown"
  readonly phase?: "preparing" | "admitting" | "evidence"
  readonly detail?: string
}

export type ComposerLiveInput = {
  readonly canSend: boolean
  readonly disabled: boolean
  readonly running: boolean
  readonly pendingCount: number
  readonly connected?: boolean
  readonly heldSend?: ComposerHeldMutation
}

export type ComposerLiveState = {
  readonly mode: ComposerSlot
  readonly label: string
  readonly pendingCount: number
  readonly detail?: string
  readonly heldId?: string
  readonly retryLabel?: string
  readonly dismissLabel?: string
  readonly canRetry: boolean
}

export function describeComposerLiveState(input: ComposerLiveInput): ComposerLiveState {
  const pendingCount = Math.max(0, input.pendingCount)
  const held = input.heldSend
  if (held) {
    const isUnknown = held.state === "unknown" && held.phase !== "preparing"
    const isModelSwitch = held.phase === "preparing"
    const retryLabel = held.phase === "evidence"
      ? "Recheck and retry prompt"
      : isModelSwitch
        ? "Retry model switch and send"
        : `Retry ${held.label.toLowerCase()}`
    const dismissLabel = held.phase === "evidence"
      ? "Dismiss prompt"
      : `Discard unsent ${held.label}`
    const summary = isUnknown
      ? "Outcome unknown. Check the Session before retrying."
      : `${held.label} not sent.`
    return {
      mode: held.state,
      label: isUnknown ? "Outcome unknown" : "Delivery failed",
      pendingCount,
      detail: held.detail ? `${summary} ${held.detail}` : summary,
      heldId: held.id,
      retryLabel,
      dismissLabel,
      canRetry: input.canSend && !input.disabled && input.connected !== false,
    }
  }
  if (!input.canSend || input.disabled) {
    return { mode: "disabled", label: "Sending disabled", pendingCount, canRetry: false }
  }
  if (input.running) {
    return { mode: "steering", label: "Steering active work", pendingCount, canRetry: false }
  }
  return { mode: "ready", label: "Ready to send", pendingCount, canRetry: false }
}

export type MotionStateInput = {
  readonly prefersReducedMotion: boolean
  readonly datasetMotion?: string
  readonly contextUsed?: number
  readonly contextLimit?: number
}

export type MotionStateSnapshot = {
  readonly reduced: boolean
  readonly motionLabel: string
  readonly progressPercent?: number
  readonly progressLabel: string
}

export function describeMotionState(input: MotionStateInput): MotionStateSnapshot {
  const ratio = input.contextUsed !== undefined && input.contextLimit !== undefined && input.contextLimit > 0
    ? Math.min(100, Math.max(0, Math.round((input.contextUsed / input.contextLimit) * 100)))
    : undefined
  const motionLabel = input.prefersReducedMotion
    ? "Reduced motion active"
    : input.datasetMotion === "off"
      ? "Reduced motion requested by app setting"
      : "Motion enabled"
  return {
    reduced: input.prefersReducedMotion,
    motionLabel,
    ...(ratio === undefined ? {} : { progressPercent: ratio }),
    progressLabel: ratio === undefined ? "No context data" : `${ratio}%`,
  }
}

export const STATUS_COLOR_TOKENS: readonly { readonly label: string; readonly token: string }[] = [
  { label: "mint", token: "--yc-accent-graphic" },
  { label: "cyan", token: "--yc-info-graphic" },
  { label: "lilac", token: "--yc-note-graphic" },
  { label: "rose", token: "--yc-danger-graphic" },
]

export function resolveComponentStateTransition(
  current: ComponentStateScreen | undefined,
  nextScreen: number,
): {
  readonly active: ComponentStateScreen | undefined
  readonly closeOverlay: boolean
  readonly expandComposer: boolean
} {
  const active = isComponentStateScreen(nextScreen) ? nextScreen : undefined
  return {
    active,
    closeOverlay: current !== undefined && active !== current,
    expandComposer: active === 134,
  }
}
