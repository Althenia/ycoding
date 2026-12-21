import { expect, test } from "bun:test"
import { managementMatches, managementPages, settingsDestination, settingsMatches, settingsPages } from "./settings-navigation"

test("settings index resolves all fifteen settings categories and all eleven distinct management pages", () => {
  const settingsIDs = Array.from({ length: 15 }, (_, index) => index + 49)
  const managementIDs = Array.from({ length: 11 }, (_, index) => index + 101)
  expect(settingsPages.map((page) => page.id)).toEqual(settingsIDs)
  expect(managementPages.map((page) => page.id)).toEqual(managementIDs)
  expect(settingsIDs.map(settingsDestination)).toEqual(settingsIDs)
  expect(managementIDs.map(settingsDestination)).toEqual(managementIDs)
  expect(settingsDestination(103)).toBe(103)
  expect(settingsDestination(110)).toBe(110)
  expect([64, 65, 66, 67, 68].map(settingsDestination)).toEqual([59, 63, 63, 63, 59])
  expect([48, 69, 100, 112, Number.NaN].map(settingsDestination)).toEqual([undefined, undefined, undefined, undefined, undefined])
})

test("management pages match Acceptance.csv titles with unique slugs", () => {
  expect(managementPages.map((page) => page.title)).toEqual([
    "System overview",
    "Provider registry",
    "Provider accounts",
    "MCP servers",
    "Skills",
    "Plugins",
    "Dots",
    "Browser targets",
    "Machine manager",
    "Runtime diagnostics",
    "Updates",
  ])
  expect(new Set(managementPages.map((page) => page.slug)).size).toBe(11)
  expect(new Set([...settingsPages, ...managementPages].map((page) => page.slug)).size).toBe(26)
})

test("search finds settings and management pages without matching unrelated values", () => {
  expect(settingsMatches("  AcCent ").map((page) => page.title)).toEqual(["Appearance"])
  expect(settingsMatches("quota").map((page) => page.id)).toEqual([54])
  expect(settingsMatches("devices").map((page) => page.id)).toContain(63)
  expect(settingsMatches("unmatched-phrase")).toEqual([])
  expect(managementMatches("mcp").map((page) => page.id)).toEqual([104])
  expect(managementMatches("rollback").map((page) => page.id)).toEqual([111])
  expect(managementMatches("browser").map((page) => page.id)).toEqual([108])
  expect(managementMatches("unmatched-phrase")).toEqual([])
})

test("search covers v3 setting labels across #49-63", () => {
  expect(settingsMatches("session goal").map((page) => page.id)).toContain(50)
  expect(settingsMatches("long pastes").map((page) => page.id)).toContain(50)
  expect(settingsMatches("collapse").map((page) => page.id)).toContain(50)
  expect(settingsMatches("attention").map((page) => page.id)).toContain(51)
  expect(settingsMatches("emergency stop").map((page) => page.id)).toContain(52)
  expect(settingsMatches("recap").map((page) => page.id)).toContain(57)
})

test("voice review, pairing and connection recovery open their owning settings instead of Appearance", () => {
  expect([28, 29, 30, 46, 56, 67, 68].map(settingsDestination)).toEqual([56, 56, 56, 56, 56, 63, 59])
})
