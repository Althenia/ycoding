import { describe, expect, test } from "bun:test"
import { remoteOperations, validRemoteInput } from "../src/remote/index.ts"
import { prepareRemoteRequest } from "../src/remote/wire.ts"

describe("integration switches over the relay", () => {
  test("an account device reads both switches and sets either one", () => {
    expect(remoteOperations).toContain("integration.switches.get")
    expect(remoteOperations).toContain("integration.switches.set")
    expect(validRemoteInput("integration.switches.get", undefined)).toBe(true)
    expect(validRemoteInput("integration.switches.set", { plugins: false })).toBe(true)
    expect(validRemoteInput("integration.switches.set", { mcpServers: true, plugins: true })).toBe(true)
    expect(() => prepareRemoteRequest("integration.switches.set", { input: { mcpServers: false } })).not.toThrow()
  })

  test("a set that names no switch or anything else is refused", () => {
    expect(validRemoteInput("integration.switches.set", {})).toBe(false)
    expect(validRemoteInput("integration.switches.set", { plugins: "off" })).toBe(false)
    expect(validRemoteInput("integration.switches.set", { plugins: false, path: "/tmp" })).toBe(false)
    expect(validRemoteInput("integration.switches.get", { plugins: false })).toBe(false)
  })
})
