import { describe, expect, test } from "bun:test"
import { readCapturedChangesPage } from "../src/remote/projection"
import { REMOTE_SCENARIOS, remoteScenario } from "./remote-scenarios"

describe("remote product-state scenarios", () => {
  test("Atelier parity keeps the two sort attempts and the single linked patch in the same order on Web and Desktop", () => {
    for (const width of [1440, 390]) {
      const fixture = remoteScenario(new URLSearchParams(`scenario=connected-evidence-${width}`))!
      expect(fixture.messages.map(row => row.id)).toEqual(["msg_baseline", "msg_control", "msg_reverse", "msg_candidate"])
      const calls = fixture.messages.flatMap(row => Array.isArray(row.content) ? row.content.filter(part => part.name === "shell") : [])
      expect(calls.map(call => [call.id, call.state.input.command, call.state.structured.exit])).toEqual([["call_before", "bun test selection.test.ts", 0], ["call_after", "bun test selection.test.ts", 1]])
      expect(readCapturedChangesPage({ data: fixture.capturedChanges })?.data).toEqual([expect.objectContaining({ placementMessageID: "msg_candidate", path: "src/selection.ts", additions: 1, deletions: 1 })])
    }
  })

  test("both Reading Room fixtures are idle with inspectable captured edits and completed check outcomes", () => {
    for (const viewport of [1440, 390]) {
      const room = remoteScenario(new URLSearchParams({ scenario: `reading-room-${viewport}` }))!
      expect(room.tasks).toEqual([])
      expect(room.sessions.some(session => session.running)).toBe(false)
      expect(room.messages).toContainEqual(expect.objectContaining({ id: "msg_sorted", content: expect.arrayContaining([expect.objectContaining({
        name: "shell", state: expect.objectContaining({ status: "completed", structured: { exit: 0 } }),
      })]) }))
      expect(room.capturedChanges?.map(file => file.placementMessageID)).toEqual(["msg_sorted"])
    }
  })

  test("defines product states on the handoff viewport matrix with unique IDs", () => {
    expect(REMOTE_SCENARIOS).toHaveLength(43)
    expect(REMOTE_SCENARIOS.filter((scenario) => scenario.name === "reading-room").map((scenario) => scenario.viewport)).toEqual([1440, 390])
    expect(new Set(REMOTE_SCENARIOS.map((scenario) => scenario.id)).size).toBe(REMOTE_SCENARIOS.length)
    expect(REMOTE_SCENARIOS.filter((scenario) => scenario.name === "atelier-showcase").map((scenario) => scenario.viewport)).toEqual([1440, 390])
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

  test("the Atelier Board scenarios hold a realistic multi-unit Session in daylight", () => {
    for (const id of ["atelier-board-1440", "atelier-board-390", "atelier-board-long-1440"]) {
      const board = remoteScenario(new URLSearchParams(`scenario=${id}`))!
      expect(board).toMatchObject({ view: "chat", theme: "light" })
      const prompts = board.messages.filter((message) => message["type"] === "user")
      expect(prompts.length).toBeGreaterThanOrEqual(3)
      const tools = board.messages.flatMap((message) => Array.isArray(message["content"]) ? message["content"] : []).filter((part) => part.type === "tool")
      expect(tools.filter((part) => part.name === "subagent").map((part) => part.state.structured.sessionID)).toEqual(board.tasks!.map((task) => task.sessionID))
      expect(board.tasks).toHaveLength(2)
      expect(readCapturedChangesPage({ data: board.capturedChanges })?.data.map((change) => change.path)).toEqual(["apps/client/src/reconnect.rs", "apps/client/tests/reconnect.rs"])
      expect(board.messages.some((message) => message["type"] === "shell")).toBe(true)
      expect(board.permissions).toHaveLength(1)
    }
    const long = remoteScenario(new URLSearchParams("scenario=atelier-board-long-1440"))!
    expect(long.messages.filter((message) => message["type"] === "user").length).toBeGreaterThan(12)
  })

  test("the Projects scenario opens the full-screen route with several root Sessions to coordinate", () => {
    for (const viewport of [1440, 768, 390]) {
      const projects = remoteScenario(new URLSearchParams(`scenario=coordination-projects-${viewport}`))!
      expect(projects).toMatchObject({ view: "projects", account: "ok", connection: "open" })
      expect(projects.sessions.map((session) => session.id)).toEqual(["ses_lead", "ses_docs", "ses_tests", "ses_spare", "ses_api", "ses_audit", "ses_available"])
      projects.sessions.forEach((session) => expect(session).not.toHaveProperty("parentID"))
      expect(projects.expectedText).toEqual(viewport === 390
        ? ["Projects", "Release train", "Docs sweep", "Release lead", "Spare research session", "2 running · 1 waiting · 1 failed", "New project"]
        : ["Projects", "Release train", "Docs sweep", "Project Home", "Release lead", "Spare research session", "TEAM & PROCESSES"])
    }
  })

  test("selects the conversation workspace and account/connectivity states by product name and viewport", () => {
    const workspace = remoteScenario(new URLSearchParams("scenario=conversation-workspace-390"))
    expect(workspace).toMatchObject({ view: "chat", openControl: "device" })
    expect(workspace?.expectedText).toEqual(["Session bound to Studio Mac in auth.", "Verify non-blocking lock on expiration.", "Studio Mac"])
    expect(remoteScenario(new URLSearchParams("scenario=conversation-landing-390"))).toMatchObject({
      view: "chat",
      noSelection: true,
      expectedText: ["Choose a workspace", "Studio Mac", "Start a new chat", "Recent chats"],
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
