import { describe, expect, test } from "bun:test"
import { readFileSync } from "node:fs"
import { join } from "node:path"
import {
  COMPONENT_STATE_SCREENS,
  COMPOSER_SLOTS,
  RECOVERY_SLOTS,
  STATUS_COLOR_TOKENS,
  classifyRecoveryState,
  componentStateByNumber,
  describeComposerLiveState,
  describeMotionState,
  isComponentStateScreen,
  parseComponentStateScreen,
  resolveComponentStateTransition,
} from "./component-states-model"
import {
  COMPONENT_TEXT_SIZES,
  canUndoDensityFeedback,
  createDensityPreferenceActions,
  textSizeFromRangeIndex,
} from "./component-states"

describe("component-states model (screens 130-135)", () => {
  test("lists all six literal component-state screens 130-135 in exact order", () => {
    expect(COMPONENT_STATE_SCREENS.map((item) => [item.screen, item.title])).toEqual([
      [130, "Buttons & feedback"],
      [131, "Inputs & selectors"],
      [132, "Loading & recovery"],
      [133, "Overlays & sheets"],
      [134, "Composer states"],
      [135, "Motion & typography"],
    ])
    for (const screen of [130, 131, 132, 133, 134, 135] as const) {
      expect(isComponentStateScreen(screen)).toBe(true)
      expect(parseComponentStateScreen(screen)).toBe(screen)
      expect(componentStateByNumber(screen)?.screen).toBe(screen)
    }
    for (const invalid of [0, -1, 1, 129, 136, 130.5, Number.NaN, "130", null, undefined, { screen: 130 }]) {
      expect(isComponentStateScreen(invalid)).toBe(false)
      expect(parseComponentStateScreen(invalid)).toBeUndefined()
    }
  })

  test("classifies real loading, empty, offline, stale, error and ready states while retaining last known values", () => {
    expect(RECOVERY_SLOTS).toEqual(["loading", "empty", "offline", "stale", "error", "ready"])

    expect(classifyRecoveryState({
      transportKind: "closed",
      connectionKind: "offline",
      sessionStatus: "idle",
      messageCount: 12,
      contextUsed: 4200,
      contextLimit: 128000,
    })).toEqual({
      slot: "offline",
      label: "Offline",
      detail: "Connection to the machine is offline. Last loaded values stay visible.",
      retainedMessages: 12,
      retainedContext: "4,200 / 128,000",
      canReconnect: true,
    })

    expect(classifyRecoveryState({
      transportKind: "open",
      connectionKind: "connecting",
      sessionStatus: undefined,
      messageCount: 0,
    }).slot).toBe("loading")

    expect(classifyRecoveryState({
      transportKind: "open",
      connectionKind: "connected",
      liveStatus: "recovering",
      liveVerified: true,
      liveDetail: "Resyncing after gap",
      sessionStatus: "idle",
      messageCount: 5,
    })).toMatchObject({
      slot: "stale",
      label: "Stale",
      detail: "Resyncing after gap",
      retainedMessages: 5,
      canReconnect: false,
    })

    expect(classifyRecoveryState({
      transportKind: "open",
      connectionKind: "connected",
      liveStatus: "unavailable",
      liveVerified: false,
      liveDetail: "Session refused",
      sessionStatus: undefined,
      messageCount: 0,
    })).toMatchObject({
      slot: "error",
      label: "Error",
      detail: "Session refused",
    })

    expect(classifyRecoveryState({
      transportKind: "open",
      connectionKind: "connected",
      liveStatus: "live",
      liveVerified: true,
      sessionStatus: "failed",
      messageCount: 3,
    })).toMatchObject({
      slot: "error",
      label: "Error",
      retainedMessages: 3,
    })

    expect(classifyRecoveryState({
      transportKind: "open",
      connectionKind: "connected",
      liveStatus: "live",
      liveVerified: true,
      sessionStatus: "idle",
      messageCount: 0,
    }).slot).toBe("empty")

    expect(classifyRecoveryState({
      transportKind: "open",
      connectionKind: "connected",
      liveStatus: "live",
      liveVerified: true,
      sessionStatus: "idle",
      messageCount: 8,
      contextUsed: 12000,
      contextLimit: 200000,
    })).toMatchObject({
      slot: "ready",
      label: "Ready",
      retainedMessages: 8,
      retainedContext: "12,000 / 200,000",
    })
  })

  test("describes real composer states without fabricating drafts or errors", () => {
    expect(COMPOSER_SLOTS).toEqual(["ready", "steering", "disabled", "failed", "unknown"])

    expect(describeComposerLiveState({
      canSend: false,
      disabled: true,
      running: false,
      pendingCount: 0,
    })).toMatchObject({ mode: "disabled", label: "Sending disabled", canRetry: false })

    expect(describeComposerLiveState({
      canSend: true,
      disabled: false,
      running: true,
      pendingCount: 2,
    })).toMatchObject({ mode: "steering", label: "Steering active work", pendingCount: 2, canRetry: false })

    expect(describeComposerLiveState({
      canSend: true,
      disabled: false,
      running: false,
      pendingCount: 0,
    })).toMatchObject({ mode: "ready", label: "Ready to send", pendingCount: 0, canRetry: false })

    expect(describeComposerLiveState({
      canSend: true,
      disabled: false,
      running: false,
      pendingCount: 1,
      connected: true,
      heldSend: {
        id: "mut-1",
        label: "Prompt",
        state: "failed",
        phase: "admitting",
        detail: "Connection refused",
      },
    })).toEqual({
      mode: "failed",
      label: "Delivery failed",
      pendingCount: 1,
      detail: "Prompt not sent. Connection refused",
      heldId: "mut-1",
      retryLabel: "Retry prompt",
      dismissLabel: "Discard unsent Prompt",
      canRetry: true,
    })

    expect(describeComposerLiveState({
      canSend: true,
      disabled: false,
      running: true,
      pendingCount: 0,
      connected: true,
      heldSend: {
        id: "mut-2",
        label: "Prompt",
        state: "unknown",
        phase: "admitting",
        detail: "Timed out",
      },
    })).toEqual({
      mode: "unknown",
      label: "Outcome unknown",
      pendingCount: 0,
      detail: "Outcome unknown. Check the Session before retrying. Timed out",
      heldId: "mut-2",
      retryLabel: "Retry prompt",
      dismissLabel: "Discard unsent Prompt",
      canRetry: true,
    })

    expect(describeComposerLiveState({
      canSend: true,
      disabled: false,
      running: false,
      pendingCount: 0,
      connected: true,
      heldSend: {
        id: "mut-3",
        label: "Prompt",
        state: "unknown",
        phase: "preparing",
      },
    })).toMatchObject({
      mode: "unknown",
      label: "Delivery failed",
      detail: "Prompt not sent.",
      retryLabel: "Retry model switch and send",
      dismissLabel: "Discard unsent Prompt",
      canRetry: true,
    })

    expect(describeComposerLiveState({
      canSend: true,
      disabled: false,
      running: false,
      pendingCount: 0,
      connected: true,
      heldSend: {
        id: "mut-4",
        label: "Prompt",
        state: "failed",
        phase: "evidence",
      },
    })).toMatchObject({
      mode: "failed",
      retryLabel: "Recheck and retry prompt",
      dismissLabel: "Dismiss prompt",
      canRetry: true,
    })

    expect(describeComposerLiveState({
      canSend: true,
      disabled: false,
      running: false,
      pendingCount: 0,
      connected: false,
      heldSend: {
        id: "mut-5",
        label: "Command",
        state: "failed",
        phase: "admitting",
      },
    })).toMatchObject({
      mode: "failed",
      retryLabel: "Retry command",
      dismissLabel: "Discard unsent Command",
      canRetry: false,
    })
  })

  test("reports real motion preferences and unreported context ratio without inventing percentages", () => {
    expect(describeMotionState({
      prefersReducedMotion: true,
      datasetMotion: "on",
      contextUsed: 31,
      contextLimit: 100,
    })).toEqual({
      reduced: true,
      motionLabel: "Reduced motion active",
      progressPercent: 31,
      progressLabel: "31%",
    })

    expect(describeMotionState({
      prefersReducedMotion: false,
      datasetMotion: "off",
      contextUsed: undefined,
      contextLimit: undefined,
    })).toEqual({
      reduced: false,
      motionLabel: "Reduced motion requested by app setting",
      progressPercent: undefined,
      progressLabel: "No context data",
    })

    expect(describeMotionState({
      prefersReducedMotion: false,
      datasetMotion: undefined,
      contextUsed: 50,
      contextLimit: 0,
    })).toEqual({
      reduced: false,
      motionLabel: "Motion enabled",
      progressPercent: undefined,
      progressLabel: "No context data",
    })

    expect(STATUS_COLOR_TOKENS.map((item) => ({ label: item.label, token: item.token }))).toEqual([
      { label: "mint", token: "--yc-accent-graphic" },
      { label: "cyan", token: "--yc-info-graphic" },
      { label: "lilac", token: "--yc-note-graphic" },
      { label: "rose", token: "--yc-danger-graphic" },
    ])
  })

  test("clears component state and transient overlay when navigating to another screen", () => {
    expect(resolveComponentStateTransition(133, 134)).toEqual({
      active: 134,
      closeOverlay: true,
      expandComposer: true,
    })
    expect(resolveComponentStateTransition(133, 133)).toEqual({
      active: 133,
      closeOverlay: false,
      expandComposer: false,
    })
    expect(resolveComponentStateTransition(130, 49)).toEqual({
      active: undefined,
      closeOverlay: true,
      expandComposer: false,
    })
  })

  test("#130 toggles a real workspace preference with success feedback and Undo only for the current successful change", () => {
    const state: { density: "Comfortable" | "Compact" } = { density: "Comfortable" }
    let shouldPersist = true
    const writes: ("Comfortable" | "Compact")[] = []
    const actions = createDensityPreferenceActions({
      read: () => state.density,
      update: (next) => {
        if (!shouldPersist) return false
        writes.push(next)
        state.density = next
        return true
      },
    })

    const saved = actions.toggle()
    expect(saved).toEqual({ kind: "saved", previous: "Comfortable", applied: "Compact" })
    expect(state.density).toBe("Compact")
    expect(canUndoDensityFeedback(saved, state.density)).toBe(true)

    const undone = actions.undo(saved)
    expect(undone).toEqual({ kind: "undone", previous: "Compact", applied: "Comfortable" })
    expect(state.density).toBe("Comfortable")
    expect(canUndoDensityFeedback(undone, state.density)).toBe(false)
    expect(writes).toEqual(["Compact", "Comfortable"])

    shouldPersist = false
    const failed = actions.toggle()
    expect(failed.kind).toBe("failed")
    expect(canUndoDensityFeedback(failed, state.density)).toBe(false)
    expect(state.density).toBe("Comfortable")
  })

  test("#130 refuses Undo after an external preference change so it never clobbers", () => {
    let density: "Comfortable" | "Compact" = "Comfortable"
    const writes: ("Comfortable" | "Compact")[] = []
    const actions = createDensityPreferenceActions({
      read: () => density,
      update: (next) => {
        writes.push(next)
        density = next
        return true
      },
    })

    const saved = actions.toggle()
    expect(saved).toEqual({ kind: "saved", previous: "Comfortable", applied: "Compact" })
    expect(canUndoDensityFeedback(saved, "Compact")).toBe(true)

    density = "Comfortable"
    expect(canUndoDensityFeedback(saved, density)).toBe(false)
    const staleUndo = actions.undo(saved)
    expect(staleUndo).toBeUndefined()
    expect(density).toBe("Comfortable")
    expect(writes).toEqual(["Compact"])
  })

  test("#131 maps text-size range indices strictly and keeps live #132/#134 readouts free of staged faults, delivery receipts and progress changes", () => {
    expect(COMPONENT_TEXT_SIZES).toEqual(["Small", "Default", "Large"])
    expect(textSizeFromRangeIndex(0)).toBe("Small")
    expect(textSizeFromRangeIndex(1)).toBe("Default")
    expect(textSizeFromRangeIndex(2)).toBe("Large")
    expect(textSizeFromRangeIndex(-1)).toBeUndefined()
    expect(textSizeFromRangeIndex(3)).toBeUndefined()
    expect(textSizeFromRangeIndex(1.5)).toBeUndefined()
    expect(textSizeFromRangeIndex(Number.NaN)).toBeUndefined()

    const source = readFileSync(join(import.meta.dir, "component-states.tsx"), "utf8")
    const css = readFileSync(join(import.meta.dir, "component-states.css"), "utf8")
    expect(source).toContain('type="range"')
    expect(source).toContain('aria-label="Text size"')
    expect(source).toContain('class="component-state__compact-picker"')
    expect(source).toContain('data-action="toggle-density-pref"')
    expect(source).toContain('data-tone="success"')
    expect(css).toContain(".component-state__feedback[data-tone=\"success\"]")
    expect(css).toContain(".component-state__feedback[data-tone=\"warning\"]")
    expect(css).toContain(".component-state__slot[data-slot=\"failed\"][aria-current=\"true\"]")
    expect(css).toContain(".component-state__slot[data-slot=\"unknown\"][aria-current=\"true\"]")
    expect(css).toContain(".component-state__range")
    expect(css).toContain(".component-state__compact-picker")
    expect(source).toContain('aria-label="Live composer state"')
    expect(source).toContain('data-action="retry-held-send"')
    expect(source).toContain('data-action="dismiss-held-send"')
    for (const label of ["Example recovery state", "Example composer state", "Sample states.", "Example progress", "Work started.", "Nothing was deleted.", "One file attached: notes.md"]) {
      expect(source).not.toContain(label)
    }
    expect(source).toContain('aria-label="Live context usage"')
    expect(source).toContain('data-action="undo-density-pref"')
  })

  test("v3 full-page suite shell renders searchable left rail, removes helper prose and number prefixes, and defines cyan/rose tokens", () => {
    const source = readFileSync(join(import.meta.dir, "component-states.tsx"), "utf8")
    const css = readFileSync(join(import.meta.dir, "component-states.css"), "utf8")
    const shell = readFileSync(join(import.meta.dir, "shell.tsx"), "utf8")

    expect(source).toContain('class="component-state__rail"')
    expect(source).toContain('aria-label="Filter component pages"')
    expect(source).toContain('<h1 class="component-state__title">{info().title}</h1>')
    expect(source).not.toContain('class="component-state__summary"')
    expect(source).not.toContain('{props.screen} · {info().title}')
    expect(source).toContain('data-tone={item.label}')
    expect(css).toContain('.component-state__swatch[data-tone="cyan"]')
    expect(css).toContain('.component-state__swatch[data-tone="rose"]')
    expect(css).toContain('#7bdaed')
    expect(css).toContain('#ff9089')
    expect(shell).toContain('(componentState() === undefined || componentState() === 134)')
  })

  test("v3 geometry uses 924px inner column, 29px card padding, 39px action heights, vertical #131 stack, #134 inline spacing, and #135 multi-bar audio wave", () => {
    const source = readFileSync(join(import.meta.dir, "component-states.tsx"), "utf8")
    const css = readFileSync(join(import.meta.dir, "component-states.css"), "utf8")

    expect(css).toContain("max-inline-size: 924px")
    expect(css).toContain("padding: 29px")
    expect(css).toContain("min-block-size: 39px")
    expect(css).toContain("grid-template-columns: minmax(0, 1fr)")
    expect(css).toContain(".component-state__seg")
    expect(css).toContain(".component-state__switch-row")
    expect(css).toContain("data-component-state=\"134\"")
    expect(source).toContain("component-state__seg")
    expect(source).toContain("component-state__switch-row")
    expect(source).toContain("COMPONENT_WAVE_BARS")
    expect(source).not.toContain('class="button button--primary button--small" onClick={props.onOpenScreenIndex}')
    expect(source).not.toContain("Live audio motion")
    expect(source).toContain('aria-label="Motion illustration (no live audio)"')
    expect(source).toContain('data-source="illustration"')
    expect(source).toContain('data-audio="none"')
    expect(css).toContain("@media (prefers-reduced-motion: reduce)")
    expect(css).toContain("animation: none")
  })

  test("#135 swatches stay in one 4-column row on tablet and desktop above 760px and stack to 1 column on phone", () => {
    const css = readFileSync(join(import.meta.dir, "component-states.css"), "utf8")
    const swatches = css.match(/\.component-state__swatches\s*\{([^}]*)\}/)?.[1] ?? ""
    const phone = css.match(/@media\s*\(max-width:\s*760px\)\s*\{([\s\S]*)\}\s*$/)?.[1] ?? ""

    expect(swatches).toContain("grid-template-columns: repeat(4, minmax(0, 1fr))")
    expect(phone).toContain(".component-state__swatches")
    expect(phone).toContain("grid-template-columns: minmax(0, 1fr)")
  })
})

test("the launch preference uses the shared switch without a pretend auto-save setting", async () => {
  const source = await Bun.file(new URL("./component-states.tsx", import.meta.url)).text()
  expect(source).not.toContain('{autoSave() ? "On" : "Off"}')
  expect(source).not.toContain("Auto-save drafts")
  expect(source).toContain('<SwitchControl label="Side panel at launch"')
})

test("component pages rail matches the Find a page rail: page icons, placeholder and no in-content All pages bar title", async () => {
  const source = await Bun.file(new URL("./component-states.tsx", import.meta.url)).text()
  expect(source).toContain('placeholder="Find a page"')
  expect(source).toContain("<Icon name={suiteEntryIcon(item.number, \"layers\")} size={16} />")
})
