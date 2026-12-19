import { describe, expect, test } from "bun:test"
import {
  agentsSkillsDefaults,
  agentsSkillsScopeKey,
  createAgentsSkillsPrefs,
} from "./agents-skills-prefs"

function memoryStorage(failWrites = false) {
  const map = new Map<string, string>()
  return {
    getItem: (key: string) => map.get(key) ?? null,
    setItem: (key: string, value: string) => {
      if (failWrites) throw new Error("QuotaExceededError")
      map.set(key, value)
    },
    removeItem: (key: string) => { map.delete(key) },
    setFailWrites: (next: boolean) => { failWrites = next },
  }
}

describe("agents-skills-prefs account- and workspace-scoped default agent", () => {
  test("keys preferences by owner, device, and workspace without colliding across accounts or special characters", () => {
    expect(agentsSkillsScopeKey("dev_1", "ws_a", "usr_1")).toBe("owner:usr_1/device:dev_1/workspace:ws_a")
    expect(agentsSkillsScopeKey("dev_1", "ws_a", "usr_2")).toBe("owner:usr_2/device:dev_1/workspace:ws_a")
    expect(agentsSkillsScopeKey("dev_1", "ws_b", "usr_1")).toBe("owner:usr_1/device:dev_1/workspace:ws_b")
    expect(agentsSkillsScopeKey("dev_1", "ws_a")).toBe("device:dev_1/workspace:ws_a")
    expect(agentsSkillsScopeKey(undefined, "ws_a")).toBe("workspace:ws_a")
    expect(agentsSkillsScopeKey(undefined, undefined, "usr_1")).toBe("owner:usr_1")
    expect(agentsSkillsScopeKey(undefined, undefined, undefined)).toBe("default")
    expect(agentsSkillsScopeKey("dev/1", "ws:a", "usr/1")).not.toBe(agentsSkillsScopeKey("dev", "1/ws:a", "usr/1"))
  })

  test("persists defaultAgent independently per account, device, and workspace", () => {
    const storage = memoryStorage()
    const prefs = createAgentsSkillsPrefs(storage)
    const userA = agentsSkillsScopeKey("dev_1", "ws_a", "usr_1")
    const userB = agentsSkillsScopeKey("dev_1", "ws_a", "usr_2")
    const otherWs = agentsSkillsScopeKey("dev_1", "ws_b", "usr_1")

    expect(prefs.read(userA)).toEqual(agentsSkillsDefaults)
    expect(prefs.update(userA, { defaultAgent: "builder" })).toBe(true)

    const reloaded = createAgentsSkillsPrefs(storage)
    expect(reloaded.read(userA)).toEqual({ defaultAgent: "builder" })
    expect(reloaded.read(userB)).toEqual(agentsSkillsDefaults)
    expect(reloaded.read(otherWs)).toEqual(agentsSkillsDefaults)

    expect(reloaded.update(userA, { defaultAgent: undefined })).toBe(true)
    expect(reloaded.read(userA)).toEqual({})
  })

  test("preserves valid defaultAgent from legacy entries while dropping removed fake toggles and rejecting invalid entries", () => {
    const storage = memoryStorage()
    storage.setItem("ycoding.workspace.agents.v3", JSON.stringify({
      "owner:usr_1/device:dev_1/workspace:ws_a": { defaultAgent: 123, skillActivation: "bogus", projectMemory: "yes" },
      "device:dev_1/workspace:ws_b": { defaultAgent: "reviewer", skillActivation: "automatic", projectMemory: false },
    }))
    const prefs = createAgentsSkillsPrefs(storage)
    expect(prefs.read("owner:usr_1/device:dev_1/workspace:ws_a")).toEqual(agentsSkillsDefaults)
    expect(prefs.read("device:dev_1/workspace:ws_b")).toEqual({ defaultAgent: "reviewer" })

    storage.setFailWrites(true)
    expect(prefs.update("device:dev_1/workspace:ws_b", { defaultAgent: "coder" })).toBe(false)
    expect(prefs.read("device:dev_1/workspace:ws_b")).toEqual({ defaultAgent: "reviewer" })
  })
})
