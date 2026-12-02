import { describe, expect, test } from "bun:test"
import {
  approvalWord,
  autonomyLabels,
  autonomySummary,
  autonomyTone,
  nextApprovalMode,
  requiresYoloConfirmation,
  type AutonomyModes,
} from "./autonomy"

const manual: AutonomyModes = { permissions: "manual", guardrails: "manual", answers: "manual" }
const all = (mode: AutonomyModes["permissions"]): AutonomyModes => ({ permissions: mode, guardrails: mode, answers: mode })

test("only entering YOLO requires risk acceptance", () => {
  expect(requiresYoloConfirmation(manual, { permissions: "yolo" })).toBe(true)
  expect(requiresYoloConfirmation(manual, { permissions: "yolo", guardrails: "yolo", answers: "yolo" })).toBe(true)
  expect(requiresYoloConfirmation({ ...manual, permissions: "yolo" }, { permissions: "yolo" })).toBe(false)
  expect(requiresYoloConfirmation(manual, { guardrails: "auto" })).toBe(false)
})

describe("approval cycle", () => {
  test("steps Always Ask, Auto, YOLO and wraps back to Always Ask", () => {
    expect(nextApprovalMode(all("manual"))).toBe("auto")
    expect(nextApprovalMode(all("auto"))).toBe("yolo")
    expect(nextApprovalMode(all("yolo"))).toBe("manual")
  })

  test("names each mode as the approval chip shows it", () => {
    expect([approvalWord("manual"), approvalWord("auto"), approvalWord("yolo")]).toEqual(["Always Ask", "Auto", "YOLO"])
  })

  test("Mixed and Unknown step to Always Ask", () => {
    expect(nextApprovalMode({ permissions: "auto", guardrails: "yolo", answers: "manual" })).toBe("manual")
    expect(nextApprovalMode({ permissions: "yolo", guardrails: "yolo", answers: "auto" })).toBe("manual")
    expect(nextApprovalMode(undefined)).toBe("manual")
  })
})

describe("labels", () => {
  test("uniform modes read as one Autonomous label and mixed modes name every category", () => {
    expect(autonomyLabels(manual)).toEqual(["Autonomous Manual"])
    expect(autonomyLabels({ permissions: "yolo", guardrails: "yolo", answers: "yolo" })).toEqual(["Autonomous YOLO"])
    expect(autonomyLabels({ permissions: "auto", guardrails: "auto", answers: "auto" })).toEqual(["Autonomous Auto"])
    expect(autonomyLabels({ permissions: "auto", guardrails: "yolo", answers: "manual" })).toEqual(["Permissions Auto", "Guardrails YOLO", "Answers Manual"])
  })

  test("the summary carries the trigger text and per-category chips for mixed modes", () => {
    expect(autonomySummary(manual)).toEqual({ label: "Autonomous Manual", chips: [] })
    expect(autonomySummary({ permissions: "auto", guardrails: "auto", answers: "auto" })).toEqual({ label: "Autonomous Auto", chips: [] })
    expect(autonomySummary({ permissions: "yolo", guardrails: "yolo", answers: "yolo" }).label).toBe("Autonomous YOLO")
    expect(autonomySummary({ permissions: "auto", guardrails: "yolo", answers: "manual" })).toEqual({
      label: "Autonomous",
      chips: [
        { key: "permissions", label: "Permissions Auto", mode: "auto" },
        { key: "guardrails", label: "Guardrails YOLO", mode: "yolo" },
        { key: "answers", label: "Answers Manual", mode: "manual" },
      ],
    })
  })

  test("YOLO anywhere draws attention and everything else stays neutral", () => {
    expect(autonomyTone(manual)).toBe("neutral")
    expect(autonomyTone({ permissions: "auto", guardrails: "auto", answers: "auto" })).toBe("neutral")
    expect(autonomyTone({ permissions: "auto", guardrails: "yolo", answers: "manual" })).toBe("attention")
  })
})
