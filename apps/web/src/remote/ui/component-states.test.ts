import { describe, expect, test } from "bun:test"
import {
  COMPONENT_STATE_SCREENS,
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
    expect(describeComposerLiveState({
      canSend: false,
      disabled: true,
      running: false,
      pendingCount: 0,
    })).toMatchObject({ mode: "disabled", label: "Sending disabled" })

    expect(describeComposerLiveState({
      canSend: true,
      disabled: false,
      running: true,
      pendingCount: 2,
    })).toMatchObject({ mode: "steering", label: "Steering active work", pendingCount: 2 })

    expect(describeComposerLiveState({
      canSend: true,
      disabled: false,
      running: false,
      pendingCount: 0,
    })).toMatchObject({ mode: "ready", label: "Ready to send", pendingCount: 0 })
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

    expect(STATUS_COLOR_TOKENS.map((item) => item.token)).toEqual([
      "--yc-accent-graphic",
      "--yc-info-graphic",
      "--yc-success-graphic",
      "--yc-warning-graphic",
      "--yc-danger-graphic",
      "--yc-note-graphic",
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
})
