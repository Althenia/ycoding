import { describe, expect, test } from "bun:test"
import { REMOTE_SCENARIOS, remoteScenario } from "./remote-scenarios"

describe("remote product-state scenarios", () => {
  test("defines product states on the handoff viewport matrix with unique IDs", () => {
    expect(REMOTE_SCENARIOS).toHaveLength(33)
    expect(new Set(REMOTE_SCENARIOS.map((scenario) => scenario.id)).size).toBe(33)
    expect(REMOTE_SCENARIOS.map((scenario) => scenario.name)).toContain("conversation-workspace")
    expect(REMOTE_SCENARIOS.map((scenario) => scenario.name)).toContain("conversation-landing")
    expect(REMOTE_SCENARIOS.map((scenario) => scenario.name)).toContain("session-list")
    expect(REMOTE_SCENARIOS.map((scenario) => scenario.name)).toContain("workspace-directory")
    expect(REMOTE_SCENARIOS.map((scenario) => scenario.name)).toContain("conversation-tool-terminal-output")
    expect(REMOTE_SCENARIOS.map((scenario) => scenario.name)).toContain("permission-guardrail-form-requests")
    expect(REMOTE_SCENARIOS.map((scenario) => scenario.name)).toContain("empty-backend")
    expect(REMOTE_SCENARIOS.map((scenario) => scenario.name)).toContain("usage-quotas")
    expect(REMOTE_SCENARIOS.map((scenario) => scenario.name)).toContain("selected-machine-offline")
    expect(REMOTE_SCENARIOS.map((scenario) => scenario.name)).toContain("signed-out")
    expect(REMOTE_SCENARIOS.map((scenario) => scenario.name)).toContain("devices-enrollment")
    expect(REMOTE_SCENARIOS.map((scenario) => scenario.name)).toContain("autonomy-goal-notification-settings")
    expect(REMOTE_SCENARIOS.map((scenario) => scenario.name)).toContain("coordination-projects")
  })

  test("the Projects scenario opens the full-screen route with several root Sessions to coordinate", () => {
    for (const viewport of [1440, 768, 390]) {
      const projects = remoteScenario(new URLSearchParams(`scenario=coordination-projects-${viewport}`))!
      expect(projects).toMatchObject({ view: "projects", account: "ok", connection: "open" })
      expect(projects.sessions.map((session) => session.id)).toEqual(["ses_lead", "ses_docs", "ses_tests", "ses_spare", "ses_api", "ses_audit", "ses_available"])
      projects.sessions.forEach((session) => expect(session).not.toHaveProperty("parentID"))
      expect(projects.expectedText).toEqual(["Projects", "Release train", "Docs sweep", "Open project"])
    }
  })

  test("selects the conversation workspace and account/connectivity states by product name and viewport", () => {
    expect(remoteScenario(new URLSearchParams("scenario=conversation-workspace-390"))).toMatchObject({
      view: "chat",
      openControl: "device",
      expectedText: expect.arrayContaining(["Session bound to Studio Mac in auth.", "Studio Mac"]),
    })
    expect(remoteScenario(new URLSearchParams("scenario=conversation-landing-390"))).toMatchObject({
      view: "chat",
      noSelection: true,
      expectedText: ["Start with a conversation.", "Default agent"],
    })
    expect(remoteScenario(new URLSearchParams("scenario=empty-backend-1440"))).toMatchObject({ account: "ok", connection: "open", emptyBackend: true, noSelection: true })
    expect(remoteScenario(new URLSearchParams("scenario=selected-machine-offline-768"))).toMatchObject({ account: "ok", connection: "offline", noSelection: true })
    expect(remoteScenario(new URLSearchParams("scenario=signed-out-390"))).toMatchObject({ account: "signedout" })
  })

  test("provides conversation, review, enrollment, and autonomy wire data", () => {
    const conversation = remoteScenario(new URLSearchParams("scenario=conversation-tool-terminal-output-768"))!
    expect(JSON.stringify(conversation.messages)).toContain("Add defensive timeout handling")
    expect(JSON.stringify(conversation.messages)).toContain("write_file_patch")

    const decisions = remoteScenario(new URLSearchParams("scenario=permission-guardrail-form-requests-390"))!
    expect(decisions.permissions).toHaveLength(1)
    expect(decisions.guardrails.map((request) => request.ruleIDs)).toEqual([["destructive-git"]])
    expect(decisions.guardrails.some((request) => "hardReview" in request || "standard" in request)).toBe(false)
    expect(decisions.forms[0]?.fields[0]?.type).toBe("string")

    const devices = remoteScenario(new URLSearchParams("scenario=devices-enrollment-1440"))!
    expect(devices.devices.map((device) => [device.name, device.status, device.online])).toEqual([
      ["Studio Mac", "active", true],
      ["Workstation-Box", "active", false],
      ["Legacy-MacBook", "revoked", false],
    ])
    expect(devices.openControl).toBe("enrollment")

    expect(remoteScenario(new URLSearchParams("scenario=autonomy-goal-notification-settings-1440"))).toMatchObject({ theme: "dark", autonomy: { mode: "normal", permissions: "auto", guardrails: "auto", answers: "manual" } })
    expect(remoteScenario(new URLSearchParams("scenario=autonomy-goal-notification-settings-768"))).toMatchObject({ theme: "light", autonomy: { mode: "normal", permissions: "auto", guardrails: "manual", answers: "manual" } })
    expect(remoteScenario(new URLSearchParams("scenario=autonomy-goal-notification-settings-390"))).toMatchObject({ theme: "dark", autonomy: { mode: "normal", permissions: "auto", guardrails: "auto", answers: "manual" } })
    expect(remoteScenario(new URLSearchParams("scenario=conversation-workspace-1440"))?.autonomy).toEqual({ mode: "normal", permissions: "manual", guardrails: "manual", answers: "manual" })
  })

  test("rejects incomplete, unsupported product names, and widths outside the scenario matrix", () => {
    expect(remoteScenario(new URLSearchParams())).toBeUndefined()
    expect(remoteScenario(new URLSearchParams("scenario=conversation-workspace"))).toBeUndefined()
    expect(remoteScenario(new URLSearchParams("scenario=unknown-state-390"))).toBeUndefined()
    expect(remoteScenario(new URLSearchParams("scenario=conversation-workspace-320"))).toBeUndefined()
  })
})
