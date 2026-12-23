import { describe, expect, test } from "bun:test"
import { remoteOperations, validRemoteInput } from "../src/remote/index.ts"
import { prepareRemoteRequest } from "../src/remote/wire.ts"

describe("agent settings over the relay", () => {
  test("an account device reads the settings and sets any of the three", () => {
    expect(remoteOperations).toContain("agent.settings.get")
    expect(remoteOperations).toContain("agent.settings.set")
    expect(validRemoteInput("agent.settings.get", undefined)).toBe(true)
    expect(validRemoteInput("agent.settings.set", { defaultAgent: "review" })).toBe(true)
    expect(validRemoteInput("agent.settings.set", { memory: true, skills: false })).toBe(true)
    expect(() => prepareRemoteRequest("agent.settings.set", { input: { skills: false } })).not.toThrow()
  })

  test("a set that names nothing, the runtime kind or any other key is refused", () => {
    expect(validRemoteInput("agent.settings.set", {})).toBe(false)
    expect(validRemoteInput("agent.settings.set", { defaultAgent: " " })).toBe(false)
    expect(validRemoteInput("agent.settings.set", { skills: "off" })).toBe(false)
    expect(validRemoteInput("agent.settings.set", { runtime: "private" })).toBe(false)
    expect(validRemoteInput("agent.settings.set", { memory: false, permissions: [] })).toBe(false)
    expect(validRemoteInput("agent.settings.get", { memory: false })).toBe(false)
  })
})
