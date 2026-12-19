import { describe, expect, test } from "bun:test"
import { appearanceDefaults, createWorkspaceDisplay, displayDefaults, pasteCollapseModes, toolCallModes } from "./workspace-display"

function memoryStorage(failWrites = false) {
  const map = new Map<string, string>()
  return {
    getItem: (key: string) => map.get(key) ?? null,
    setItem: (key: string, value: string) => {
      if (failWrites) throw new Error("QuotaExceededError")
      map.set(key, value)
    },
    removeItem: (key: string) => { map.delete(key) },
    snapshot: () => map,
    setFailWrites: (next: boolean) => { failWrites = next },
  }
}

describe("workspace-display appearance defaults and reset", () => {
  test("appearanceDefaults contains only appearance keys and excludes keyboard shortcuts", () => {
    expect(appearanceDefaults).toEqual({
      side: "right",
      startup: true,
      accent: "Mint",
      density: "Comfortable",
      size: "Default",
    })
    expect("keys" in appearanceDefaults).toBe(false)
  })

  test("resetAppearance restores appearance defaults while preserving custom keyboard shortcuts and conversation defaults", () => {
    const storage = memoryStorage()
    const display = createWorkspaceDisplay(storage)
    expect(display.update({
      accent: "Iris",
      density: "Compact",
      size: "Large",
      side: "left",
      startup: false,
      toolCalls: "separate",
      collapsePastes: "25",
    })).toBe(true)
    expect(display.bind("commands", "Mod+Shift+P")).toBeUndefined()

    expect(display.resetAppearance()).toBe(true)
    expect(display.read()).toEqual({
      ...appearanceDefaults,
      toolCalls: "separate",
      collapsePastes: "25",
      keys: {
        ...displayDefaults.keys,
        commands: "Mod+Shift+P",
      },
    })
  })

  test("decodes legacy saved display preferences without toolCalls or collapsePastes using defaults", () => {
    const storage = memoryStorage()
    storage.setItem("ycoding.workspace.display.v3", JSON.stringify({
      side: "left",
      startup: false,
      accent: "Mint",
      density: "Compact",
      size: "Large",
      keys: displayDefaults.keys,
    }))
    const display = createWorkspaceDisplay(storage)
    expect(display.read()).toEqual({
      side: "left",
      startup: false,
      accent: "Mint",
      density: "Compact",
      size: "Large",
      toolCalls: "grouped",
      collapsePastes: "10",
      keys: displayDefaults.keys,
    })
  })

  test("rejects invalid toolCalls or collapsePastes values when decoding", () => {
    const storage = memoryStorage()
    storage.setItem("ycoding.workspace.display.v3", JSON.stringify({
      side: "left",
      startup: false,
      accent: "Mint",
      density: "Comfortable",
      size: "Default",
      toolCalls: "invalid",
      collapsePastes: "10",
      keys: displayDefaults.keys,
    }))
    expect(createWorkspaceDisplay(storage).read()).toEqual(displayDefaults)

    storage.setItem("ycoding.workspace.display.v3", JSON.stringify({
      side: "left",
      startup: false,
      accent: "Mint",
      density: "Comfortable",
      size: "Default",
      toolCalls: "separate",
      collapsePastes: "99",
      keys: displayDefaults.keys,
    }))
    expect(createWorkspaceDisplay(storage).read()).toEqual(displayDefaults)
    expect(toolCallModes).toEqual(["grouped", "separate"])
    expect(pasteCollapseModes).toEqual(["5", "10", "25", "never"])
  })

  test("resetAppearance leaves saved state unchanged when browser storage write fails", () => {
    const storage = memoryStorage()
    const display = createWorkspaceDisplay(storage)
    expect(display.update({ accent: "Rose", density: "Compact", size: "Small", side: "left", startup: false })).toBe(true)
    const before = display.read()
    storage.setFailWrites(true)

    expect(display.resetAppearance()).toBe(false)
    expect(display.read()).toEqual(before)
  })
})
