import { describe, expect, test } from "bun:test"
import {
  actionableDecisions,
  collapsedDecisionLabel,
  formHeader,
  guardrailCommand,
  guardrailHeader,
  nextCollapsedKey,
  permissionHeader,
  recoveryHeader,
  subagentQuestionHeader,
  uniqueStrings,
  withQueuePosition,
} from "./decision-dock"
import { applySessionEvent, createSessionView, type FormView, type PendingRequestView, type ReviewItemView, type SessionView } from "./projection"
import type { TeamPanelData } from "./ui/team-model"

const form = (fields: FormView["fields"], kind?: "question"): FormView => ({
  id: "frm_1",
  sessionID: "ses_root",
  title: kind === "question" ? "Question" : "Deploy target",
  ...(kind ? { metadata: { kind } } : {}),
  fields,
})

describe("decision headers", () => {
  test("names the kind and what is asked for every decision type", () => {
    expect(guardrailHeader(["force-push"], "shell")).toBe("Guardrail · force-push")
    expect(guardrailHeader(["rule-a", "rule-a", "rule-b"], "shell")).toBe("Guardrail · rule-a, rule-b")
    expect(guardrailHeader([], "shell")).toBe("Guardrail · shell")
    expect(permissionHeader("Shell")).toBe("Permission · Shell")
    expect(formHeader(form([{ key: "q0", type: "string", options: [{ value: "a", label: "A" }] }], "question"))).toBe("Question · choose one")
    expect(formHeader(form([{ key: "q0", type: "multiselect", options: [{ value: "a", label: "A" }] }], "question"))).toBe("Question · choose any")
    expect(formHeader(form([{ key: "q0", type: "string" }], "question"))).toBe("Question · free text")
    expect(formHeader(form([{ key: "a", type: "string" }, { key: "b", type: "boolean" }]), 0)).toBe("Form · field 1 of 2")
    expect(formHeader(form([{ key: "a", type: "string" }, { key: "b", type: "boolean" }]), 1)).toBe("Form · field 2 of 2")
    expect(subagentQuestionHeader()).toBe("Subagent question · free text")
    expect(recoveryHeader()).toBe("Restart recovery")
  })

  test("appends queue position only when multiple decisions are pending", () => {
    expect(withQueuePosition("Guardrail · force-push", 1, 1)).toBe("Guardrail · force-push")
    expect(withQueuePosition("Guardrail · force-push", 1, 3)).toBe("Guardrail · force-push · 1 of 3")
  })
})

describe("immediate family decision dock", () => {
  test("collects live permissions, child-raised guardrails, forms, child questions, review items and recovery oldest first", () => {
    const requests: readonly PendingRequestView[] = [
      { kind: "permission", id: "per_2", action: "shell", resources: ["python test.py"], save: ["python *"], askedAt: 300 },
      { kind: "guardrail", id: "grq_child", sessionID: "ses_child", rootSessionID: "ses_root", action: "shell", resources: ["git push --force"], ruleIDs: ["force-push"], reason: "Force push", created: 100, askedAt: 400 },
      { kind: "form", id: "frm_1", form: form([{ key: "q0", type: "string" }], "question"), askedAt: 250 },
    ]
    const reviewItems: readonly ReviewItemView[] = [
      { itemID: "rvw_rec", sessionID: "ses_child_rec", rootSessionID: "ses_root", sessionTitle: "Child", created: 150, reason: "restart", kind: "recovery", tools: [{ messageID: "msg_1", callID: "call_1", name: "shell" }] },
      { itemID: "rvw_other", sessionID: "ses_other", rootSessionID: "ses_other", sessionTitle: "Other", created: 50, reason: "defer_entry", kind: "permission", action: "read", resources: ["a"] },
    ]
    const view: SessionView = { ...createSessionView("ses_root"), requests, review: { status: "ready", items: reviewItems } }
    const team: TeamPanelData = {
      status: "ready",
      rootID: "ses_root",
      tasks: [
        { sessionID: "ses_child", parentID: "ses_root", agent: "worker", description: "Check config", state: "waiting", revision: 1, updatedAt: 200, question: { id: "qst_1", text: "Which environment?" } },
        { sessionID: "ses_child_def", parentID: "ses_root", agent: "worker", description: "Deferred", state: "waiting", revision: 1, updatedAt: 90, question: { id: "qst_2", text: "Deferred", deferred: true } },
      ],
      shells: [],
      sideChats: [],
      pageLoading: false,
      shellStatus: "ready",
      sideChatStatus: "ready",
      sideChatLoading: false,
    }
    const queue = actionableDecisions({ view, team, activeSessionID: "ses_root" })
    expect(queue.map((entry) => entry.key)).toEqual([
      "live:grq_child",
      "review:rvw_rec",
      "live:frm_1",
      "live:per_2",
      "child:ses_child:qst_1",
    ])
    expect(collapsedDecisionLabel(queue[0]!)).toEqual({ kind: "Guardrail", full: "Guardrail pending · Enter to review" })
    expect(collapsedDecisionLabel(queue[1]!)).toEqual({ kind: "Restart recovery", full: "Restart recovery pending · Enter to review" })
    expect(collapsedDecisionLabel(queue[2]!)).toEqual({ kind: "Question", full: "Question pending · Enter to review" })
    expect(collapsedDecisionLabel(queue[3]!)).toEqual({ kind: "Permission", full: "Permission pending · Enter to review" })
    expect(collapsedDecisionLabel(queue[4]!)).toEqual({ kind: "Subagent question", full: "Subagent question pending · Enter to review" })

    const unblocked = actionableDecisions({ view: { ...view, requests: [] }, team, activeSessionID: "ses_root" })
    expect(unblocked.map((entry) => entry.key)).toEqual([
      "review:rvw_rec",
      "child:ses_child:qst_1",
    ])
  })

  test("Defer keeps ordinary reviews out of automatic presentation across mixed queues and policy changes", () => {
    const base = { sessionID: "ses_child", rootSessionID: "ses_root", sessionTitle: "Child", created: 1, reason: "defer_entry" } as const
    const items: readonly ReviewItemView[] = [
      { ...base, itemID: "rvw_ask", kind: "permission", action: "read", resources: ["file"] },
      { ...base, itemID: "rvw_rec", created: 2, reason: "restart", kind: "recovery", tools: [{ messageID: "msg_1", callID: "call_1", name: "shell" }] },
    ]
    const view: SessionView = { ...createSessionView("ses_root"), requests: [{ kind: "form", id: "frm_1", askedAt: 3, form: form([{ key: "answer", type: "string" }]) }], review: { status: "ready", items } }
    const modes = { permissions: "manual", guardrails: "manual", answers: "manual", mode: "normal" } as const
    const effective = { ...modes, inherited: {}, guardrailsEnabled: true, execution: "sandboxed", deferred: true } as const
    const queue = (autonomy?: SessionView["autonomy"], activeSessionID = view.id) => actionableDecisions({ view: { ...view, autonomy }, activeSessionID })
    const allowed = ["review:rvw_rec", "live:frm_1"]
    for (const state of [{ ...modes, effective }, { ...modes, defer: {} }, modes, undefined]) {
      expect(queue(state).map(entry => entry.key)).toEqual(allowed)
      expect(nextCollapsedKey("review:rvw_ask", queue(state))).toBeUndefined()
    }
    expect(queue({ ...modes, effective: { ...effective, deferred: false } }).map(entry => entry.key)).toEqual(["review:rvw_ask", ...allowed])
    expect(queue(modes, "ses_other")).toEqual([])
    expect(view.review?.items.map(item => item.itemID)).toEqual(["rvw_ask", "rvw_rec"])
  })

  test("an effective policy change cannot dock a review against a stale off reply", () => {
    const modes = { permissions: "manual", guardrails: "manual", answers: "manual", mode: "normal" } as const
    const view: SessionView = { ...createSessionView("ses_root"), autonomy: { ...modes, revision: 1, effective: { ...modes, inherited: {}, guardrailsEnabled: true, execution: "sandboxed", deferred: false } },
      review: { status: "ready", items: [{ itemID: "rvw_1", sessionID: "ses_root", rootSessionID: "ses_root", sessionTitle: "Root", created: 1, reason: "disabled", kind: "permission", action: "read", resources: [] }] } }
    const changed = applySessionEvent(view, { type: "session.autonomy.updated", data: { sessionID: view.id, revision: 2, state: modes, effectiveChanged: true } }, 2)
    expect(actionableDecisions({ view: changed, activeSessionID: view.id })).toEqual([])
  })

  test("settling a collapsed decision immediately expands the next oldest decision", () => {
    const first: PendingRequestView = { kind: "permission", id: "per_1", action: "shell", resources: ["ls"], askedAt: 100 }
    const second: PendingRequestView = { kind: "permission", id: "per_2", action: "edit", resources: ["a.ts"], askedAt: 200 }
    const both = actionableDecisions({ view: { ...createSessionView("ses_a"), requests: [first, second] }, activeSessionID: "ses_a" })
    expect(nextCollapsedKey("live:per_1", both)).toBe("live:per_1")
    const afterSettle = actionableDecisions({ view: { ...createSessionView("ses_a"), requests: [second] }, activeSessionID: "ses_a" })
    expect(nextCollapsedKey("live:per_1", afterSettle)).toBeUndefined()
    expect(nextCollapsedKey("live:per_1", [])).toBeUndefined()
  })

  test("extracts guardrail command for shell operations and deduplicates entries in first-seen order", () => {
    expect(guardrailCommand({ action: "shell", resources: ["git reset --hard", "git reset --hard"], metadata: {} })).toBe("git reset --hard")
    expect(guardrailCommand({ action: "shell", resources: ["fallback"], metadata: { command: "rm -rf /tmp/x" } })).toBe("rm -rf /tmp/x")
    expect(guardrailCommand({ action: "write", resources: ["/etc/hosts"] })).toBeUndefined()
    expect(uniqueStrings(["a", "b", "a", "c"])).toEqual(["a", "b", "c"])
  })

  test("never docks a deferred or restart-recovery child question as a free-text subagent question", () => {
    const recoveryText = "The service restarted while these tool calls were running: shell. Their effects are unknown and they were not retried. Await a Continue or Stop decision through the review box."
    const reviewItems: readonly ReviewItemView[] = [
      { itemID: "rvw_rec_match", sessionID: "ses_match", rootSessionID: "ses_root", sessionTitle: "Match", created: 10, reason: "restart", kind: "recovery", tools: [{ messageID: "msg_1", callID: "call_1", name: "shell" }] },
    ]
    const view: SessionView = { ...createSessionView("ses_root"), review: { status: "ready", items: reviewItems } }
    const team: TeamPanelData = {
      status: "ready",
      rootID: "ses_root",
      tasks: [
        { sessionID: "ses_deferred", parentID: "ses_root", agent: "worker", description: "Deferred", state: "waiting", revision: 1, updatedAt: 1, question: { id: "qst_def", text: "Need answer?", deferred: true } },
        { sessionID: "ses_match", parentID: "ses_root", agent: "worker", description: "Matched", state: "waiting", revision: 1, updatedAt: 2, question: { id: "qst_match", text: "Still waiting" } },
        { sessionID: "ses_text", parentID: "ses_root", agent: "worker", description: "Text", state: "waiting", revision: 1, updatedAt: 3, question: { id: "qst_text", text: recoveryText } },
        { sessionID: "ses_stopped", parentID: "ses_root", agent: "worker", description: "Stopped", state: "waiting", revision: 1, updatedAt: 4, stoppedRecovery: { itemID: "rvw_rec_other" }, question: { id: "qst_stop", text: "Wait" } },
        { sessionID: "ses_real", parentID: "ses_root", agent: "worker", description: "Real", state: "waiting", revision: 1, updatedAt: 5, question: { id: "qst_real", text: "Which target?" } },
      ],
      shells: [],
      sideChats: [],
      pageLoading: false,
      shellStatus: "ready",
      sideChatStatus: "ready",
      sideChatLoading: false,
    }
    const queue = actionableDecisions({ view, team, activeSessionID: "ses_root" })
    expect(queue.map((entry) => entry.key)).toEqual(["child:ses_real:qst_real", "review:rvw_rec_match"])
  })
})
