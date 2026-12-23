import { describe, expect, test } from "bun:test"
import { renderToString } from "solid-js/web"
import { AgentSettingsRows, readAgentSettings, runtimeName } from "./agent-settings"

const agents = [{ id: "god", name: "god" }, { id: "architect", name: "Architect" }]
const none = () => {}
const html = (status?: Parameters<typeof AgentSettingsRows>[0]["status"], failure?: string) =>
  renderToString(() => <AgentSettingsRows status={status} agents={agents} saving={false} failure={failure} onSave={none} />).replace(/<!--[^>]*-->/g, "")

describe("agent settings", () => {
  test("a reporting machine shows its default agent and both switches as stored", () => {
    const body = html({ defaultAgent: "architect", skills: true, memory: false, runtime: "shared" })
    expect(body).toMatch(/<option[^>]*value="architect"[^>]*selected/)
    expect(body).toMatch(/aria-label="Skill activation"[^>]*aria-checked="true"/)
    expect(body).toMatch(/aria-label="Project memory"[^>]*aria-checked="false"/)
    expect(body).not.toContain("not reported")
  })

  test("a machine that refuses the read shows not reported with every control off", () => {
    const body = html()
    expect(body).toContain("Setting not reported")
    expect(body).toContain("Default agent not reported")
    expect(body).toMatch(/aria-label="Default agent"[^>]*disabled/)
    expect(body).toMatch(/aria-label="Skill activation"[^>]*disabled/)
    expect(body).toMatch(/aria-label="Project memory"[^>]*disabled/)
  })

  test("a failed write shows its error beside the stored values", () => {
    const body = html({ defaultAgent: "god", skills: true, memory: true, runtime: "private" }, "Agent settings could not be saved.")
    expect(body).toContain('role="alert"')
    expect(body).toContain("Agent settings could not be saved.")
    expect(body).toMatch(/aria-label="Project memory"[^>]*aria-checked="true"/)
  })

  test("the runtime kind reads as a fixed name and an unknown kind is refused", () => {
    expect([runtimeName("shared"), runtimeName("private"), runtimeName("standalone"), runtimeName(undefined)]).toEqual(["Shared", "Private", "Standalone", "Runtime not reported"])
    expect(() => readAgentSettings({ data: { defaultAgent: "god", skills: true, memory: true, runtime: "own" } })).toThrow("invalid agent settings")
  })
})
