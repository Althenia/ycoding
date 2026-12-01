import { describe, expect, test } from "bun:test"
import { DateTime, Schema } from "effect"
import {
  AbsolutePath,
  Agent,
  Config,
  Coordination,
  FileSystem,
  Form,
  Integration,
  Location,
  Permission,
  Project,
  Question,
  Reference,
  Session,
  SessionCompaction,
  Workspace,
} from "../src/index.js"
import { EventManifest } from "../src/event-manifest.js"
import { McpEvent } from "../src/mcp-event.js"
import { Plugin } from "../src/plugin.js"
import { SessionEvent } from "../src/session-event.js"
import { SessionID } from "../src/session-id.js"
import { SessionMessage } from "../src/session-message.js"
import { WorkspaceEvent } from "../src/workspace-event.js"

describe("public event manifest", () => {
  test("publishes coordination invalidation without persisting it as a durable fact", () => {
    expect(EventManifest.Latest.get("coordination.updated")).toBe(Coordination.Event.Updated)
    expect(EventManifest.Server.get("coordination.updated")).toBe(Coordination.Event.Updated)
    expect(EventManifest.Durable.has("coordination.updated.1")).toBe(false)
  })
  test("matches documented guardrail durable-event visibility", async () => {
    const specification = await Bun.file(new URL("../../../specs/session-guardrails.md", import.meta.url)).text()
    const claims = Array.from(specification.matchAll(/\b(public|private) durable `(session\.guardrail\.[a-z]+)`/g))
    expect(claims.length).toBeGreaterThan(0)
    for (const claim of claims) {
      expect(Array.from(EventManifest.Durable.values()).some((definition) => definition.type === claim[2])).toBe(true)
      expect(Array.from(EventManifest.Server.values()).some((definition) => definition.type === claim[2])).toBe(claim[1] === "public")
    }
  })
  test("publishes minimal durable standard-match dismissal provenance", () => {
    const data = { sessionID: SessionID.make("ses_root"), reviewSessionID: SessionID.make("ses_child"), ruleID: "standard.review.force-push", confidence: 0.9 }
    expect(Schema.decodeUnknownSync(SessionEvent.GuardrailDismissed.data)(data)).toEqual(data)
    expect(EventManifest.Durable.get("session.guardrail.dismissed.1")).toBe(SessionEvent.GuardrailDismissed)
    expect(EventManifest.Server.has("session.guardrail.dismissed")).toBe(true)
    expect(SessionEvent.GuardrailDismissed.data.fields).not.toHaveProperty("answer")
    for (const invalid of [{ confidence: 0.8999 }, { confidence: Infinity }, { ruleID: "custom-review" }])
      expect(() => Schema.decodeUnknownSync(SessionEvent.GuardrailDismissed.data)({ ...data, ...invalid })).toThrow()
  })
  test("keeps profile bindings private while accepting them in durable replay", () => {
    const definition = EventManifest.Durable.get("session.profile.bound.1")
    expect(definition).toBeDefined()
    if (!definition) throw new Error("Missing private profile binding definition")
    const binding = {
      providerID: "openai",
      integrationID: "openai",
      profile: "Work",
      credentialID: "cred_private",
      accountGeneration: 0,
    }
    expect(Schema.decodeUnknownSync(definition.data)({ sessionID: "ses_profile", binding })).toEqual({
      sessionID: "ses_profile",
      binding,
    })
    expect(Schema.decodeUnknownSync(definition.data)({ sessionID: "ses_profile" })).toEqual({
      sessionID: "ses_profile",
    })
    expect(() =>
      Schema.decodeUnknownSync(definition.data)({
        sessionID: "ses_profile",
        binding: { ...binding, accountGeneration: -1 },
      }),
    ).toThrow()
    expect(EventManifest.Latest.has("session.profile.bound")).toBe(false)
    expect(EventManifest.Server.has("session.profile.bound")).toBe(false)
    const event = Schema.decodeUnknownSync(SessionEvent.ProfileBound)({
      id: "evt_profile",
      created: 1,
      type: "session.profile.bound",
      durable: { aggregateID: "ses_profile", seq: 1, version: 1 },
      data: { sessionID: "ses_profile", binding },
    })
    expect(Schema.is(SessionEvent.All)(event)).toBe(true)
    expect(Schema.is(SessionEvent.PublicDurable)(event)).toBe(false)
  })

  test("keeps directory-scoped guardrail approvals private while accepting them in durable replay", () => {
    const definition = EventManifest.Durable.get("session.guardrail.approved.1")
    expect(definition).toBe(SessionEvent.GuardrailApproved)
    expect(definition?.durable).toEqual({ aggregate: "sessionID", version: 1 })
    const data = { sessionID: SessionID.make("ses_root"), directories: ["/home/user/x"] }
    expect(Schema.decodeUnknownSync(SessionEvent.GuardrailApproved.data)(data)).toEqual(data)
    expect(EventManifest.Latest.has("session.guardrail.approved")).toBe(false)
    expect(EventManifest.Server.has("session.guardrail.approved")).toBe(false)
    const event = Schema.decodeUnknownSync(SessionEvent.GuardrailApproved)({
      id: "evt_guardrail",
      created: 1,
      type: "session.guardrail.approved",
      durable: { aggregateID: "ses_root", seq: 1, version: 1 },
      data,
    })
    expect(Schema.is(SessionEvent.All)(event)).toBe(true)
    expect(Schema.is(SessionEvent.PublicDurable)(event)).toBe(false)
  })

  test("publishes one canonical minimal durable work completion contract", () => {
    const definition = EventManifest.Latest.get("session.work.completed")
    expect(definition).toBeDefined()
    expect(definition?.durable).toEqual({ aggregate: "sessionID", version: 1 })
    expect(EventManifest.Server.get("session.work.completed")).toBe(definition)
    if (!definition || definition.durability !== "durable")
      throw new Error("Missing durable work completion definition")
    expect(EventManifest.Durable.get("session.work.completed.1")).toBe(definition)
    expect(definition).toBe(SessionEvent.Work.Completed)
    expect(
      Schema.decodeUnknownSync(definition.data)({
        sessionID: "ses_complete",
        inputID: "msg_work",
        assistantMessageID: "msg_final",
        transcript: "not public",
      }),
    ).toEqual({ sessionID: "ses_complete", inputID: "msg_work", assistantMessageID: "msg_final" })
  })
  test("owns the complete current public event surface", () => {
    expect(EventManifest.ServerDefinitions).toContain(Agent.Event.Updated)
    expect(EventManifest.Definitions).toContain(Agent.Event.Updated)
    expect(EventManifest.Definitions.filter((definition) => definition.type === "agent.updated")).toEqual([
      Agent.Event.Updated,
    ])
    expect(Array.from(EventManifest.Latest.keys())).toEqual(
      Array.from(new Set(EventManifest.Definitions.map((definition) => definition.type))),
    )
    expect(EventManifest.Latest.get("agent.updated")).toBe(Agent.Event.Updated)
    expect(EventManifest.Latest.get("plugin.updated")).toBe(Plugin.Event.Updated)
    expect(EventManifest.Server.get("mcp.status.changed")).toBe(McpEvent.StatusChanged)
    expect(EventManifest.Server.get("mcp.resources.changed")).toBe(McpEvent.ResourcesChanged)
    expect(EventManifest.Server.get("session.deleted")).toBe(SessionEvent.Deleted)
    expect(EventManifest.Server.has("todo.updated")).toBe(true)
    expect(EventManifest.Server.has("mcp.tools.changed")).toBe(false)
    expect(Agent.Event.Updated.durable).toBeUndefined()
    expect(EventManifest.Durable.has("agent.updated")).toBe(false)
  })

  test("uses canonical definitions for current public events", () => {
    expect(Session.Event).toBe(SessionEvent)
    expect(Session.Event.Definitions).toBe(SessionEvent.Definitions)
    expect(Workspace.Event).toBe(WorkspaceEvent)
    expect(Workspace.Event.Definitions).toBe(WorkspaceEvent.Definitions)
    expect(EventManifest.Latest.get("session.created")).toBe(SessionEvent.Created)
    expect(EventManifest.Latest.get("session.input.consumed")).toBe(SessionEvent.InputConsumed)
    expect(EventManifest.Latest.get("session.step.ended")).toBe(SessionEvent.Step.Ended)
    expect(EventManifest.Latest.get("agent.updated")).toBe(Agent.Event.Updated)
    expect(EventManifest.Latest.get("project.updated")).toBe(Project.Event.Updated)
    expect(Agent.Event.Definitions).toEqual([Agent.Event.Updated])
    expect(Project.Event.Definitions).toEqual([Project.Event.Updated])
    expect(Config.Event.Definitions).toEqual([Config.Event.Updated])
    expect(FileSystem.Event.Definitions).toEqual([FileSystem.Event.Changed])
    expect(Integration.Event.Definitions).toEqual([Integration.Event.Updated, Integration.Event.ConnectionUpdated])
    expect(Permission.Event.Definitions).toEqual([Permission.Event.Asked, Permission.Event.Replied, Permission.Event.Deferred, Permission.Event.Cancelled])
    expect(EventManifest.Latest.get("permission.asked")).toBe(Permission.Event.Asked)
    expect(EventManifest.Latest.get("permission.replied")).toBe(Permission.Event.Replied)
    expect(EventManifest.Latest.get("question.asked")).toBe(Question.Event.Asked)
    expect(EventManifest.Latest.get("question.replied")).toBe(Question.Event.Replied)
    expect(EventManifest.Latest.get("question.rejected")).toBe(Question.Event.Rejected)
    expect(EventManifest.Latest.get("question.timed_out")).toBe(Question.Event.TimedOut)
    expect(Form.Event.Definitions).toEqual([
      Form.Event.Created,
      Form.Event.Replied,
      Form.Event.Cancelled,
      Form.Event.TimedOut,
      Form.Event.Deferred,
      Form.Event.Assessed,
    ])
    expect(EventManifest.Latest.get("form.assessed")).toBe(Form.Event.Assessed)
    expect(Reference.Event.Definitions).toEqual([Reference.Event.Updated])
    expect(Plugin.Event.Definitions).toEqual([Plugin.Event.Added, Plugin.Event.Updated])
    expect(McpEvent.Definitions).toEqual([McpEvent.ToolsChanged, McpEvent.ResourcesChanged, McpEvent.StatusChanged])
    expect(EventManifest.Latest.has("mcp.browser.open.failed")).toBe(false)
    expect(EventManifest.Latest.has("ide.installed")).toBe(false)
    expect(EventManifest.Durable.get("session.step.ended.1")).toBe(SessionEvent.Step.Ended)
    expect(EventManifest.Durable.has("session.step.ended.2")).toBe(false)
  })

  test("defines public compaction jobs without provider-private state", () => {
    const admission = Schema.decodeUnknownSync(SessionCompaction.Admission)({
      id: "cmp_01",
      sessionID: "ses_01",
      trigger: "manual",
      admissionMode: "background",
      status: "pending",
      requestedThrough: { messageID: "msg_01", seq: 7 },
      timeCreated: 1,
    })

    expect(String(admission.id)).toBe("cmp_01")
    expect(admission).not.toHaveProperty("admissionMode")
    const historicalMessage = Schema.decodeUnknownSync(SessionMessage.CompactionPending)({
      id: "msg_compaction_historical",
      type: "compaction",
      jobID: "cmp_01",
      trigger: "manual",
      admissionMode: "background",
      status: "pending",
      time: { created: 1 },
    })
    expect(historicalMessage).not.toHaveProperty("admissionMode")
    expect(() => Schema.decodeUnknownSync(SessionCompaction.ID)("compaction_01")).toThrow()
    expect(SessionEvent.Compaction.Started.durable?.version).toBe(2)
    expect(EventManifest.Latest.get("session.compaction.started")).toBe(SessionEvent.Compaction.Started)
    expect(EventManifest.Durable.has("session.compaction.started.1")).toBeTrue()
    expect(EventManifest.Durable.has("session.compaction.started.2")).toBeTrue()
    expect(
      Schema.decodeUnknownSync(SessionEvent.Compaction.StartedV1.data)({
        sessionID: "ses_01",
        reason: "manual",
        recent: "legacy context",
      }),
    ).toMatchObject({ reason: "manual", recent: "legacy context" })
    expect(
      Schema.decodeUnknownSync(SessionEvent.Compaction.Ended.data)({
        sessionID: "ses_01",
        jobID: "cmp_01",
        revision: 2,
        boundary: { messageID: "msg_01", seq: 7 },
        metrics: { excludedMessages: 1, excludedParts: 2, inputTokens: 3, retainedTokens: 4 },
        providerState: { secret: "must-not-be-public" },
      }),
    ).not.toHaveProperty("providerState")
  })

  test("excludes removed v1 event types", () => {
    for (const type of [
      "session.updated",
      "message.updated",
      "message.removed",
      "message.part.updated",
      "message.part.removed",
      "session.error",
      "file.edited",
    ]) {
      expect(EventManifest.Latest.has(type)).toBe(false)
      expect(EventManifest.Server.has(type)).toBe(false)
    }
  })

  test("derives durable definitions from current explicit durability", () => {
    expect(Array.from(EventManifest.Durable.keys()).toSorted()).toEqual(
      [
        "coordination.group.created.2",
        "coordination.group.changed.1",
        "coordination.group.deleted.1",
        "coordination.member.owner.changed.1",
        "coordination.subagent.request.blocked.1",
        "session.created.2",
        "session.deleted.2",
        "session.archived.2",
        "session.unarchived.2",
        "session.pinned.1",
        "session.unpinned.1",
        "session.agent.selected.1",
        "session.model.selected.1",
        "session.profile.bound.1",
        "session.guardrail.approved.1",
        "session.guardrail.decided.1",
        "session.daybreak.set.1",
        "session.decision.audited.1",
        "session.dots.access.changed.1",
        "session.dots.binding.bound.1",
        "session.dots.binding.unbound.1",
        "session.dots.decision.settled.1",
        "session.dots.device-delegation.created.1",
        "session.dots.device-delegation.revoked.1",
        "session.dots.exchange.created.1",
        "session.dots.instruction.rejected.1",
        "session.dots.report.recorded.1",
        "session.permission.assessed.1",
        "session.moved.1",
        "session.renamed.1",
        "session.usage.recorded.1",
        "session.provider.request.recorded.1",
        "session.harness.before.1",
        "session.harness.after.1",
        "session.forked.2",
        "session.input.promoted.1",
        "session.input.admitted.1",
        "session.input.withdrawn.1",
        "session.input.steered.1",
        "session.input.consumed.1",
        "session.input.deleted.1",
        "session.execution.started.1",
        "session.execution.succeeded.1",
        "session.execution.failed.1",
        "session.execution.interrupted.1",
        "session.work.completed.1",
        "session.guardrail.dismissed.1",
        "session.guardrail.escalated.1",
        "session.review.deferred.1",
        "session.review.decided.1",
        "session.review.withdrawn.1",
        "session.review.consumed.1",
        "session.file-change.recorded.1",
        "session.instructions.updated.2",
        "session.context.observed.1",
        "session.synthetic.1",
        "session.task.updated.1",
        "session.skill.activated.1",
        "session.skill.deactivated.1",
        "session.cue.detected.1",
        "session.recall.recorded.1",
        "session.lifecycle.recorded.1",
        "session.harness.evaluated.1",
        "session.harness.proposed.1",
        "session.harness.probed.1",
        "session.harness.composed.1",
        "session.harness.adopted.1",
        "session.harness.rolled-back.1",
        "session.harness.reflected.1",
        "session.shell.started.1",
        "session.shell.ended.1",
        "session.step.started.1",
        "session.step.ended.1",
        "session.step.failed.1",
        "session.step.rerouted.1",
        "session.text.started.1",
        "session.text.ended.1",
        "session.tool.input.started.1",
        "session.tool.input.ended.1",
        "session.tool.called.1",
        "session.tool.invocation-settled.1",
        "session.tool.success.1",
        "session.tool.failed.1",
        "session.reasoning.started.1",
        "session.reasoning.ended.1",
        "session.retry.scheduled.1",
        "session.compaction.admitted.1",
        "session.compaction.admitted.2",
        "session.compaction.started.1",
        "session.compaction.started.2",
        "session.compaction.ended.1",
        "session.compaction.ended.2",
        "session.compaction.replaced.1",
        "session.compaction.failed.1",
        "session.compaction.failed.2",
        "session.revert.staged.1",
        "session.revert.cleared.1",
        "session.revert.committed.1",
      ].toSorted(),
    )
    expect(SessionEvent.PublicDurableDefinitions).toEqual(
      SessionEvent.Definitions.filter((definition) => definition.durability === "durable"),
    )
    expect(SessionEvent.PublicDurableDefinitions).not.toContain(SessionEvent.UsageRecorded)
    expect(SessionEvent.PublicDurableDefinitions).not.toContain(SessionEvent.ProviderRequestRecorded)
    expect(SessionEvent.DurableDefinitions).toEqual([
      ...SessionEvent.PublicDurableDefinitions,
      ...SessionEvent.Compaction.LegacyDurableDefinitions,
      SessionEvent.UsageRecorded,
      SessionEvent.ProviderRequestRecorded,
      SessionEvent.HarnessBefore,
      SessionEvent.HarnessAfter,
      SessionEvent.ProfileBound,
      SessionEvent.GuardrailApproved,
    ])
    expect(SessionEvent.UsageRecorded.durability).toBe("durable")
    expect(SessionEvent.ProviderRequestRecorded.durability).toBe("durable")
    expect(EventManifest.Durable.get("session.usage.recorded.1")).toBe(SessionEvent.UsageRecorded)
    expect(EventManifest.Durable.get("session.provider.request.recorded.1")).toBe(SessionEvent.ProviderRequestRecorded)
    for (const definition of [SessionEvent.HarnessBefore, SessionEvent.HarnessAfter]) {
      expect(EventManifest.Durable.get(`${definition.type}.1`)).toBe(definition)
      expect(EventManifest.Latest.has(definition.type)).toBe(false)
    }
    expect(EventManifest.Durable.get("session.task.updated.1")).toBe(SessionEvent.Task.Updated)
    expect(SessionEvent.Definitions).not.toContain(SessionEvent.UsageRecorded)
    expect(SessionEvent.Definitions).not.toContain(SessionEvent.ProviderRequestRecorded)
    expect(EventManifest.Definitions).not.toContain(SessionEvent.UsageRecorded)
    expect(EventManifest.Definitions).not.toContain(SessionEvent.ProviderRequestRecorded)
    expect(EventManifest.ServerDefinitions).not.toContain(SessionEvent.UsageRecorded)
    expect(EventManifest.ServerDefinitions).not.toContain(SessionEvent.ProviderRequestRecorded)
    expect(EventManifest.Latest.has("session.usage.recorded")).toBe(false)
    expect(EventManifest.Latest.has("session.provider.request.recorded")).toBe(false)
    expect(SessionEvent.UsageUpdated.durability).toBe("ephemeral")
    expect(SessionEvent.DiagnosticsUpdated.durability).toBe("ephemeral")
    expect(SessionEvent.Compaction.Delta.durability).toBe("ephemeral")
    expect(EventManifest.Durable.has("session.compaction.delta.1")).toBe(false)
    expect(SessionEvent.Tool.Progress.durability).toBe("ephemeral")
    expect(EventManifest.Durable.has("session.tool.progress.1")).toBe(false)
    expect(EventManifest.ServerDefinitions).toContain(SessionEvent.Tool.Progress)
    expect(EventManifest.ServerDefinitions).toContain(SessionEvent.UsageUpdated)
    expect(EventManifest.ServerDefinitions).toContain(SessionEvent.DiagnosticsUpdated)
    expect(EventManifest.Definitions.every((definition) => definition.durability !== undefined)).toBe(true)
  })

  test("uses the current Session creation event as durable version 2", () => {
    const data = SessionEvent.Created.data.make({
      sessionID: Session.ID.make("ses_current"),
      projectID: Project.ID.make("project"),
      scope: "bound",
      location: Location.Ref.make({ directory: AbsolutePath.make("/project") }),
      title: "Current session",
      created: 1,
    })

    expect(SessionEvent.Created.durable?.version).toBe(2)
    expect(EventManifest.Durable.get("session.created.2")).toBe(SessionEvent.Created)
    expect(data).not.toHaveProperty("slug")
    expect(data).not.toHaveProperty("version")
    expect(data).not.toHaveProperty("metadata")
  })

  test("keeps the current Session skill event as durable version 1", () => {
    expect(EventManifest.Durable.get("session.skill.activated.1")).toBe(SessionEvent.Skill.Activated)
    expect(EventManifest.Latest.get("session.skill.activated")).toBe(SessionEvent.Skill.Activated)
  })

  test("keeps Daybreak selection changes as a public durable event", () => {
    expect(SessionEvent.DaybreakSet.durable).toEqual({ aggregate: "sessionID", version: 1 })
    expect(EventManifest.Latest.get("session.daybreak.set")).toBe(SessionEvent.DaybreakSet)
    expect(EventManifest.Durable.get("session.daybreak.set.1")).toBe(SessionEvent.DaybreakSet)
    expect(SessionEvent.Definitions).toContain(SessionEvent.DaybreakSet)
    expect(SessionEvent.PublicDurableDefinitions).toContain(SessionEvent.DaybreakSet)
  })

  test("keeps simplified session fragment and tool payloads on durable version 1", () => {
    const sessionID = SessionID.make("ses_test")
    const assistantMessageID = SessionMessage.ID.make("msg_test")
    const text = SessionEvent.Text.Started.data.make({ sessionID, assistantMessageID, ordinal: 0 })
    const reasoning = SessionEvent.Reasoning.Ended.data.make({
      sessionID,
      assistantMessageID,
      ordinal: 0,
      text: "thought",
      state: { signature: "sig" },
    })
    const tool = SessionEvent.Tool.Called.data.make({
      sessionID,
      assistantMessageID,
      callID: "call_test",
      input: {},
      executed: true,
      state: { itemId: "item_test" },
    })

    expect(text).not.toHaveProperty("textID")
    expect(reasoning).not.toHaveProperty("reasoningID")
    expect(reasoning).not.toHaveProperty("providerMetadata")
    expect(tool).not.toHaveProperty("tool")
    expect(tool).not.toHaveProperty("provider")
    expect(SessionEvent.Text.Started.durable?.version).toBe(1)
    expect(SessionEvent.Tool.Called.durable?.version).toBe(1)
  })

  test("keeps current session deletion minimal", () => {
    const sessionID = SessionID.make("ses_test")

    expect(SessionEvent.Deleted.data.make({ sessionID })).toEqual({ sessionID })
    expect(SessionEvent.Deleted.durable?.version).toBe(2)
  })

  test("defines minimal durable input withdrawal, steer, and delete events", () => {
    const sessionID = SessionID.make("ses_pending_controls")
    const inputID = SessionMessage.ID.make("msg_pending_controls")

    for (const [definition, type] of [
      [SessionEvent.InputWithdrawn, "session.input.withdrawn"],
      [SessionEvent.InputSteered, "session.input.steered"],
      [SessionEvent.InputDeleted, "session.input.deleted"],
    ] as const) {
      expect(definition.type).toBe(type)
      expect(definition.durable?.aggregate).toBe("sessionID")
      expect(Schema.decodeUnknownSync(definition.data)({ sessionID, inputID })).toEqual({ sessionID, inputID })
      expect(Schema.decodeUnknownOption(definition.data)({ sessionID })._tag).toBe("None")
      expect(EventManifest.Latest.get(type)).toBe(definition)
      expect(EventManifest.Durable.has(`${type}.1`)).toBe(true)
      expect(SessionEvent.PublicDurableDefinitions).toContain(definition)
    }
  })

  test("decodes exact consumed input IDs and keeps historical user messages compatible", () => {
    const sessionID = SessionID.make("ses_receipt")
    const inputIDs = [SessionMessage.ID.make("msg_first"), SessionMessage.ID.make("msg_second")] as const

    expect(
      Schema.decodeUnknownSync(SessionEvent.InputConsumed.data)({
        sessionID,
        inputIDs,
      }),
    ).toEqual({ sessionID, inputIDs })

    const historical = Schema.decodeUnknownSync(SessionMessage.User)({
      id: "msg_historical",
      type: "user",
      text: "Historical prompt",
      time: { created: 1 },
    })
    const consumed = Schema.decodeUnknownSync(SessionMessage.User)({
      id: "msg_consumed",
      type: "user",
      text: "Consumed prompt",
      time: { created: 1, consumed: 2 },
    })

    expect(historical.time.consumed).toBeUndefined()
    expect(DateTime.toEpochMillis(consumed.time.consumed!)).toBe(2)
  })
})
