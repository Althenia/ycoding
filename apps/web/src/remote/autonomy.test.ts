import { describe, expect, test } from "bun:test"
import {
  approvalModeWord,
  approvalWord,
  autonomyLabels,
  autonomyModes,
  autonomySummary,
  executionModeWord,
  nextApprovalMode,
  nextExecutionMode,
  readAutonomyMode,
  readExecutionMode,
  strongerAutonomyMode,
  type AutonomyModes,
} from "./autonomy"

const manual: AutonomyModes = { permissions: "manual", guardrails: "manual", answers: "manual" }
const all = (mode: AutonomyModes["permissions"]): AutonomyModes => ({ permissions: mode, guardrails: mode, answers: mode })

test("Manual, Approve for me, and Auto are the only autonomy modes", () => {
  expect(autonomyModes).toEqual(["manual", "approve_for_me", "auto"])
  expect(["manual", "approve_for_me", "auto", "yolo", ""].map(readAutonomyMode)).toEqual(["manual", "approve_for_me", "auto", undefined, undefined])
  expect(strongerAutonomyMode("manual", "approve_for_me")).toBe("approve_for_me")
  expect(strongerAutonomyMode("approve_for_me", "manual")).toBe("approve_for_me")
  expect(strongerAutonomyMode("approve_for_me", "auto")).toBe("auto")
  expect(strongerAutonomyMode("auto", "approve_for_me")).toBe("auto")
  expect(strongerAutonomyMode("manual", "auto")).toBe("auto")
  expect(strongerAutonomyMode("manual", "manual")).toBe("manual")
})

test("execution mode defaults to Sandboxed and toggles cleanly between Sandboxed and Full Access", () => {
  expect(["sandboxed", "full_access", "yolo", ""].map(readExecutionMode)).toEqual(["sandboxed", "full_access", undefined, undefined])
  expect(executionModeWord(undefined)).toBe("Sandboxed")
  expect(executionModeWord("sandboxed")).toBe("Sandboxed")
  expect(executionModeWord("full_access")).toBe("Full Access")
  expect(nextExecutionMode(undefined)).toBe("full_access")
  expect(nextExecutionMode("sandboxed")).toBe("full_access")
  expect(nextExecutionMode("full_access")).toBe("sandboxed")
})

describe("approval cycle", () => {
  test("cycles through Always Ask, Approve for me, and Auto", () => {
    expect(nextApprovalMode(all("manual"))).toBe("approve_for_me")
    expect(nextApprovalMode(all("approve_for_me"))).toBe("auto")
    expect(nextApprovalMode(all("auto"))).toBe("manual")
  })

  test("names each mode as the approval chip shows it", () => {
    expect([approvalWord("manual"), approvalWord("approve_for_me"), approvalWord("auto")]).toEqual(["Always Ask", "Approve for me", "Auto"])
    expect(approvalModeWord(all("approve_for_me"))).toBe("Approve for me")
  })

  test("Mixed and Unknown step to Always Ask", () => {
    expect(nextApprovalMode({ permissions: "auto", guardrails: "approve_for_me", answers: "manual" })).toBe("manual")
    expect(nextApprovalMode({ permissions: "manual", guardrails: "auto", answers: "auto" })).toBe("manual")
    expect(nextApprovalMode(undefined)).toBe("manual")
  })
})

describe("labels", () => {
  test("uniform modes read as one Autonomous label and mixed modes name every category", () => {
    expect(autonomyLabels(manual)).toEqual(["Autonomous Manual"])
    expect(autonomyLabels(all("approve_for_me"))).toEqual(["Autonomous Approve for me"])
    expect(autonomyLabels({ permissions: "auto", guardrails: "auto", answers: "auto" })).toEqual(["Autonomous Auto"])
    expect(autonomyLabels({ permissions: "approve_for_me", guardrails: "manual", answers: "auto" })).toEqual(["Permissions Approve for me", "Guardrails Manual", "Answers Auto"])
  })

  test("the summary carries the trigger text and per-category chips for mixed modes", () => {
    expect(autonomySummary(manual)).toEqual({ label: "Autonomous Manual", chips: [] })
    expect(autonomySummary(all("approve_for_me"))).toEqual({ label: "Autonomous Approve for me", chips: [] })
    expect(autonomySummary({ permissions: "auto", guardrails: "auto", answers: "auto" })).toEqual({ label: "Autonomous Auto", chips: [] })
    expect(autonomySummary({ permissions: "approve_for_me", guardrails: "manual", answers: "auto" })).toEqual({
      label: "Autonomous",
      chips: [
        { key: "permissions", label: "Permissions Approve for me", mode: "approve_for_me" },
        { key: "guardrails", label: "Guardrails Manual", mode: "manual" },
        { key: "answers", label: "Answers Auto", mode: "auto" },
      ],
    })
  })
})
