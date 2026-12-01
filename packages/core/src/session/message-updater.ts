import { castDraft, produce, type WritableDraft } from "immer"
import { DateTime, Effect } from "effect"
import { Guardrail } from "@ycoding-ai/schema/guardrail"
import { ToolInvocation } from "@ycoding-ai/schema/tool-invocation"
import { SessionEvent } from "./event"
import { SessionMessage } from "./message"

export type MemoryState = {
  messages: SessionMessage.Info[]
}

export interface Adapter {
  readonly getModel: () => Effect.Effect<SessionMessage.ModelSelected["model"] | undefined, never, never>
  readonly getCurrentAssistant: () => Effect.Effect<SessionMessage.Assistant | undefined, never, never>
  readonly getAssistant: (
    messageID: SessionMessage.ID,
  ) => Effect.Effect<SessionMessage.Assistant | undefined, never, never>
  readonly getUser: (messageID: SessionMessage.ID) => Effect.Effect<SessionMessage.User | undefined, never, never>
  readonly getSkillActivation: (
    messageID: SessionMessage.ID,
  ) => Effect.Effect<SessionMessage.Skill | SessionMessage.Assistant | undefined, never, never>
  readonly getShell: (
    shellID: SessionMessage.Shell["shellID"],
  ) => Effect.Effect<SessionMessage.Shell | undefined, never, never>
  readonly getCompaction: () => Effect.Effect<SessionMessage.Compaction | undefined, never, never>
  readonly updateAssistant: (assistant: SessionMessage.Assistant) => Effect.Effect<void, never, never>
  readonly updateUser: (user: SessionMessage.User) => Effect.Effect<void, never, never>
  readonly updateSkillActivation: (
    message: SessionMessage.Skill | SessionMessage.Assistant,
  ) => Effect.Effect<void, never, never>
  readonly updateShell: (shell: SessionMessage.Shell) => Effect.Effect<void, never, never>
  readonly updateCompaction: (compaction: SessionMessage.Compaction) => Effect.Effect<void, never, never>
  readonly appendMessage: (message: SessionMessage.Info) => Effect.Effect<void, never, never>
}

export function memory(state: MemoryState): Adapter {
  const assistantIndex = (messageID: SessionMessage.ID) =>
    state.messages.findLastIndex((message) => message.id === messageID)
  const shellIndex = (messageID: SessionMessage.ID) =>
    state.messages.findLastIndex((message) => message.id === messageID)
  const compactionIndex = () =>
    state.messages.findLastIndex((message) => message.type === "compaction" && message.status === "running")
  // A newer step supersedes stale incomplete rows; never resume an older assistant projection.
  const latestAssistantIndex = () => state.messages.findLastIndex((message) => message.type === "assistant")

  return {
    getModel() {
      return Effect.sync(
        () =>
          state.messages.findLast(
            (message): message is SessionMessage.ModelSelected | SessionMessage.Assistant =>
              message.type === "model-switched" || message.type === "assistant",
          )?.model,
      )
    },
    getCurrentAssistant() {
      return Effect.sync(() => {
        const index = latestAssistantIndex()
        if (index < 0) return
        const assistant = state.messages[index]
        return assistant?.type === "assistant" && !assistant.time.completed ? assistant : undefined
      })
    },
    getAssistant(messageID) {
      return Effect.sync(() => {
        const index = assistantIndex(messageID)
        if (index < 0) return
        const assistant = state.messages[index]
        return assistant?.type === "assistant" ? assistant : undefined
      })
    },
    getUser(messageID) {
      return Effect.sync(() => {
        const message = state.messages.findLast((item) => item.id === messageID)
        return message?.type === "user" ? message : undefined
      })
    },
    getSkillActivation(messageID) {
      return Effect.sync(() => {
        const message = state.messages.findLast((item) => item.id === messageID)
        return message?.type === "skill" || message?.type === "assistant" ? message : undefined
      })
    },
    getShell(shellID) {
      return Effect.sync(() => {
        return state.messages.find((message): message is SessionMessage.Shell => {
          return message.type === "shell" && message.shellID === shellID
        })
      })
    },
    getCompaction() {
      return Effect.sync(() => {
        const index = compactionIndex()
        const message = state.messages[index]
        return message?.type === "compaction" ? message : undefined
      })
    },
    updateAssistant(assistant) {
      return Effect.sync(() => {
        const index = assistantIndex(assistant.id)
        if (index < 0) return
        const current = state.messages[index]
        if (current?.type !== "assistant") return
        state.messages[index] = assistant
      })
    },
    updateUser(user) {
      return Effect.sync(() => {
        const index = state.messages.findLastIndex((message) => message.id === user.id)
        if (index < 0 || state.messages[index]?.type !== "user") return
        state.messages[index] = user
      })
    },
    updateSkillActivation(message) {
      return Effect.sync(() => {
        const index = state.messages.findLastIndex((item) => item.id === message.id)
        if (index < 0) return
        const current = state.messages[index]
        if (current?.type !== "skill" && current?.type !== "assistant") return
        state.messages[index] = message
      })
    },
    updateShell(shell) {
      return Effect.sync(() => {
        const index = shellIndex(shell.id)
        if (index < 0) return
        const current = state.messages[index]
        if (current?.type !== "shell") return
        state.messages[index] = shell
      })
    },
    updateCompaction(compaction) {
      return Effect.sync(() => {
        const index = state.messages.findLastIndex((message) => message.id === compaction.id)
        if (index >= 0) state.messages[index] = compaction
      })
    },
    appendMessage(message) {
      return Effect.sync(() => {
        state.messages.push(message)
      })
    },
  }
}

type LegacyCompactionEvent =
  | typeof SessionEvent.Compaction.AdmittedV1.Type
  | typeof SessionEvent.Compaction.StartedV1.Type
  | typeof SessionEvent.Compaction.Delta.Type
  | typeof SessionEvent.Compaction.EndedV1.Type
  | typeof SessionEvent.Compaction.Replaced.Type
  | typeof SessionEvent.Compaction.FailedV1.Type

type UpdaterEvent =
  | Exclude<
      SessionEvent.Event,
      | typeof SessionEvent.Compaction.Admitted.Type
      | typeof SessionEvent.Compaction.Started.Type
      | typeof SessionEvent.Compaction.Ended.Type
      | typeof SessionEvent.Compaction.Failed.Type
    >
  | LegacyCompactionEvent

const isLegacyCompactionEvent = (event: UpdaterEvent): event is LegacyCompactionEvent =>
  event.type === "session.compaction.delta" ||
  (event.type.startsWith("session.compaction.") && "durable" in event && event.durable.version === 1)

const updateLegacyCompaction = (adapter: Adapter, event: LegacyCompactionEvent) => {
  if (event.type === "session.compaction.admitted" || event.type === "session.compaction.replaced") return Effect.void
  if (event.type === "session.compaction.started")
    return adapter.appendMessage(
      SessionMessage.CompactionRunningV1.make({
        id: event.data.inputID ?? SessionMessage.ID.fromEvent(event.id),
        type: "compaction",
        status: "running",
        metadata: event.metadata,
        reason: event.data.reason,
        summary: "",
        recent: event.data.recent,
        time: { created: event.created },
      }),
    )
  if (event.type === "session.compaction.delta")
    return Effect.gen(function* () {
      const current = yield* adapter.getCompaction()
      if (current?.status !== "running") return
      if (!("summary" in current)) return
      yield* adapter.updateCompaction({ ...current, summary: current.summary + event.data.text })
    })
  if (event.type === "session.compaction.ended")
    return Effect.gen(function* () {
      const current = yield* adapter.getCompaction()
      if (current?.status === "running" && "reason" in current) {
        yield* adapter.updateCompaction(
          SessionMessage.CompactionCompletedV1.make({
            ...current,
            status: "completed",
            reason: event.data.reason,
            summary: event.data.text,
            recent: event.data.recent,
            ...(event.data.messages === undefined ? {} : { messages: event.data.messages }),
            ...(event.data.tokens === undefined ? {} : { tokens: event.data.tokens }),
          }),
        )
        return
      }
      yield* adapter.appendMessage(
        SessionMessage.CompactionCompletedV1.make({
          id: SessionMessage.ID.fromEvent(event.id),
          type: "compaction",
          status: "completed",
          metadata: event.metadata,
          reason: event.data.reason,
          summary: event.data.text,
          recent: event.data.recent,
          ...(event.data.messages === undefined ? {} : { messages: event.data.messages }),
          ...(event.data.tokens === undefined ? {} : { tokens: event.data.tokens }),
          time: { created: event.created },
        }),
      )
    })
  return Effect.gen(function* () {
    const current = yield* adapter.getCompaction()
    const failed = SessionMessage.CompactionFailedV1.make({
      id: current?.id ?? event.data.inputID ?? SessionMessage.ID.fromEvent(event.id),
      type: "compaction",
      status: "failed",
      metadata: current?.metadata ?? event.metadata,
      reason: event.data.reason,
      error: event.data.error,
      time: current?.time ?? { created: event.created },
    })
    if (current?.status === "running") return yield* adapter.updateCompaction(failed)
    yield* adapter.appendMessage(failed)
  })
}

export function update(adapter: Adapter, event: UpdaterEvent) {
  type DraftAssistant = WritableDraft<SessionMessage.Assistant>
  type DraftTool = WritableDraft<SessionMessage.AssistantTool>
  type DraftText = WritableDraft<SessionMessage.AssistantText>
  type DraftReasoning = WritableDraft<SessionMessage.AssistantReasoning>

  const latestTool = (assistant: DraftAssistant | undefined, callID?: string) =>
    assistant?.content.findLast(
      (item): item is DraftTool => item.type === "tool" && (callID === undefined || item.id === callID),
    )

  const latestText = (assistant: DraftAssistant | undefined) =>
    assistant?.content.findLast((item): item is DraftText => item.type === "text")

  const latestReasoning = (assistant: DraftAssistant | undefined) =>
    assistant?.content.findLast((item): item is DraftReasoning => item.type === "reasoning" && !item.time?.completed)

  const updateOwnedAssistant = (messageID: SessionMessage.ID, recipe: (draft: DraftAssistant) => void) =>
    Effect.gen(function* () {
      const assistant = yield* adapter.getAssistant(messageID)
      if (assistant) yield* adapter.updateAssistant(produce(assistant, recipe))
    })

  const clearCurrentRetry = Effect.gen(function* () {
    const assistant = yield* adapter.getCurrentAssistant()
    if (assistant?.retry) {
      yield* adapter.updateAssistant(
        produce(assistant, (draft) => {
          draft.retry = undefined
        }),
      )
    }
  })

  return Effect.gen(function* () {
    if (isLegacyCompactionEvent(event)) return yield* updateLegacyCompaction(adapter, event)
    yield* SessionEvent.match(event, {
      "session.created": () => Effect.void,
      "session.profile.bound": () => Effect.void,
      "session.dots.access.changed": () => Effect.void,
      "session.dots.binding.bound": () => Effect.void,
      "session.dots.binding.unbound": () => Effect.void,
      "session.dots.device-delegation.created": () => Effect.void,
      "session.dots.device-delegation.revoked": () => Effect.void,
      "session.dots.exchange.created": () => Effect.void,
      "session.dots.instruction.rejected": () => Effect.void,
      "session.dots.decision.settled": () => Effect.void,
      "session.dots.report.recorded": () => Effect.void,
      "session.guardrail.approved": () => Effect.void,
      "session.guardrail.decided": () => Effect.void,
      "session.decision.audited": () => Effect.void,
      "session.permission.assessed": () => Effect.void,
      "session.cue.detected": () => Effect.void,
      "session.recall.recorded": () => Effect.void,
      "session.lifecycle.recorded": () => Effect.void,
      "session.harness.evaluated": () => Effect.void,
      "session.harness.proposed": () => Effect.void,
      "session.harness.probed": () => Effect.void,
      "session.harness.composed": () => Effect.void,
      "session.harness.adopted": () => Effect.void,
      "session.harness.rolled-back": () => Effect.void,
      "session.harness.reflected": () => Effect.void,
      "session.review.deferred": () => Effect.void,
      "session.review.decided": () => Effect.void,
      "session.review.withdrawn": (event) => adapter.appendMessage(SessionMessage.System.make({
        id: SessionMessage.ID.fromEvent(event.id), type: "system",
        text: `Review item ${event.data.itemID} withdrawn: ${event.data.reason === "reverted" ? "its originating message was reverted" : "the request was superseded or its owning task closed"}. Any unused approval from this item is invalid.`,
        time: { created: event.created },
      })),
      "session.review.consumed": () => Effect.void,
      "session.guardrail.escalated": (event) => adapter.appendMessage(SessionMessage.System.make({
        id: SessionMessage.ID.fromEvent(event.id), type: "system", text: Guardrail.escalationText(event.data), time: { created: event.created },
      })),
      "session.work.completed": () => Effect.void,
      "session.usage.updated": () => Effect.void,
      "session.diagnostics.updated": () => Effect.void,
      "session.prediction.updated": () => Effect.void,
      "session.usage.recorded": () => Effect.void,
      "session.provider.request.recorded": () => Effect.void,
      "session.harness.before": () => Effect.void,
      "session.harness.after": () => Effect.void,
      "session.agent.selected": (event) => {
        return adapter.appendMessage(
          SessionMessage.AgentSelected.make({
            id: SessionMessage.ID.fromEvent(event.id),
            type: "agent-switched",
            metadata: event.metadata,
            agent: event.data.agent,
            time: { created: event.created },
          }),
        )
      },
      "session.model.selected": (event) => {
        return Effect.gen(function* () {
          const previous = yield* adapter.getModel()
          yield* adapter.appendMessage(
            SessionMessage.ModelSelected.make({
              id: SessionMessage.ID.fromEvent(event.id),
              type: "model-switched",
              metadata: event.metadata,
              model: event.data.model,
              previous,
              time: { created: event.created },
            }),
          )
        })
      },
      "session.daybreak.set": () => Effect.void,
      "session.moved": () => Effect.void,
      "session.renamed": () => Effect.void,
      "session.deleted": () => Effect.void,
      "session.archived": () => Effect.void,
      "session.unarchived": () => Effect.void,
      "session.pinned": () => Effect.void,
      "session.unpinned": () => Effect.void,
      "session.forked": () => Effect.void,
      "session.input.promoted": () => Effect.void,
      "session.input.admitted": () => Effect.void,
      "session.input.withdrawn": () => Effect.void,
      "session.input.steered": () => Effect.void,
      "session.input.deleted": () => Effect.void,
      "session.input.consumed": (event) =>
        Effect.forEach(
          event.data.inputIDs,
          (inputID) =>
            Effect.gen(function* () {
              const user = yield* adapter.getUser(inputID)
              if (!user || user.time.consumed) return
              yield* adapter.updateUser({ ...user, time: { ...user.time, consumed: event.created } })
            }),
          { discard: true },
        ),
      "session.execution.started": () => Effect.void,
      "session.execution.succeeded": () => clearCurrentRetry,
      "session.execution.failed": () => clearCurrentRetry,
      "session.execution.interrupted": () => clearCurrentRetry,
      "session.instructions.updated": () => Effect.void,
      "session.context.observed": (event) => {
        const metadata = { contextSource: event.data.source, ...(event.data.dots === undefined ? {} : { dotsCoordination: event.data.dots }) }
        if (event.data.source === "team-view")
          return adapter.appendMessage(
            SessionMessage.Synthetic.make({
              id: SessionMessage.ID.fromEvent(event.id),
              type: "synthetic",
              text: event.data.text,
              description: "TeamView update",
              metadata,
              time: { created: event.created },
            }),
          )
        return adapter.appendMessage(
          SessionMessage.System.make({
            id: SessionMessage.ID.fromEvent(event.id),
            type: "system",
            text: event.data.text,
            metadata,
            time: { created: event.created },
          }),
        )
      },
      "session.task.updated": () => Effect.void,
      "session.synthetic": (event) => {
        return adapter.appendMessage(
          SessionMessage.Synthetic.make({
            text: event.data.text,
            description: event.data.description,
            metadata: event.data.metadata,
            id: SessionMessage.ID.fromEvent(event.id),
            type: "synthetic",
            time: { created: event.created },
          }),
        )
      },
      "session.skill.activated": (event) => {
        return adapter.appendMessage(
          SessionMessage.Skill.make({
            id: SessionMessage.ID.fromEvent(event.id),
            type: "skill",
            skill: event.data.id,
            name: event.data.name,
            text: event.data.text,
            directory: event.data.directory,
            conflicts: event.data.conflicts ?? { skills: [], instructions: [] },
            metadata: event.metadata,
            time: { created: event.created },
          }),
        )
      },
      "session.skill.deactivated": (event) => {
        return Effect.gen(function* () {
          const activation = yield* adapter.getSkillActivation(event.data.activationMessageID)
          if (!activation) return
          yield* adapter.updateSkillActivation({
            ...activation,
            skillDeactivations: [
              ...(activation.skillDeactivations ?? []),
              SessionMessage.SkillDeactivation.make({ skill: event.data.id, reason: event.data.reason }),
            ],
          })
        })
      },
      "session.shell.started": (event) => {
        return adapter.appendMessage(
          SessionMessage.Shell.make({
            id: SessionMessage.ID.fromEvent(event.id),
            type: "shell",
            metadata: event.metadata,
            shellID: event.data.shell.id,
            command: event.data.shell.command,
            status: event.data.shell.status,
            time: { created: event.created },
          }),
        )
      },
      "session.shell.ended": (event) => {
        return Effect.gen(function* () {
          const currentShell = yield* adapter.getShell(event.data.shell.id)
          if (currentShell) {
            yield* adapter.updateShell(
              produce(currentShell, (draft) => {
                draft.status = event.data.shell.status
                draft.exit = event.data.shell.exit
                draft.output = event.data.output
                draft.time.completed = event.created
              }),
            )
          }
        })
      },
      "session.step.started": (event) => {
        return Effect.gen(function* () {
          const existing = yield* adapter.getAssistant(event.data.assistantMessageID)
          if (existing) {
            yield* adapter.updateAssistant(
              produce(existing, (draft) => {
                draft.agent = event.data.agent
                draft.model = castDraft(event.data.model)
                draft.retry = undefined
                draft.error = undefined
                draft.finish = undefined
                draft.time.completed = undefined
                if (event.data.snapshot) draft.snapshot = { ...draft.snapshot, start: event.data.snapshot }
              }),
            )
            return
          }
          const currentAssistant = yield* adapter.getCurrentAssistant()
          if (currentAssistant) {
            yield* adapter.updateAssistant(
              produce(currentAssistant, (draft) => {
                draft.retry = undefined
                draft.time.completed = event.created
              }),
            )
          }
          yield* adapter.appendMessage(
            SessionMessage.Assistant.make({
              id: event.data.assistantMessageID,
              type: "assistant",
              agent: event.data.agent,
              model: event.data.model,
              metadata: event.metadata,
              time: { created: event.created },
              content: [],
              snapshot: event.data.snapshot ? { start: event.data.snapshot } : undefined,
            }),
          )
        })
      },
      "session.step.ended": (event) => {
        return updateOwnedAssistant(event.data.assistantMessageID, (draft) => {
          draft.time.completed = event.created
          draft.finish = event.data.finish
          draft.cost = event.data.cost
          draft.tokens = event.data.tokens
          draft.diagnostics =
            event.data.contextLimit === undefined &&
            event.data.contextBreakdown === undefined &&
            event.data.providerCache === undefined
              ? undefined
              : {
                  ...(event.data.contextLimit === undefined ? {} : { contextLimit: event.data.contextLimit }),
                  ...(event.data.contextBreakdown === undefined
                    ? {}
                    : { contextBreakdown: castDraft(event.data.contextBreakdown) }),
                  ...(event.data.providerCache === undefined
                    ? {}
                    : { providerCache: castDraft(event.data.providerCache) }),
                }
          if (event.data.snapshot || event.data.files)
            draft.snapshot = {
              ...draft.snapshot,
              end: event.data.snapshot,
              files: event.data.files ? Array.from(event.data.files) : undefined,
            }
        })
      },
      "session.step.failed": (event) => {
        return updateOwnedAssistant(event.data.assistantMessageID, (draft) => {
          draft.time.completed = event.created
          draft.finish = "error"
          draft.error = castDraft(event.data.error)
          draft.retry = undefined
          if (event.data.cost !== undefined && event.data.tokens !== undefined) {
            draft.cost = event.data.cost
            draft.tokens = castDraft(event.data.tokens)
          }
          draft.diagnostics =
            event.data.contextLimit === undefined &&
            event.data.contextBreakdown === undefined &&
            event.data.providerCache === undefined
              ? undefined
              : {
                  ...(event.data.contextLimit === undefined ? {} : { contextLimit: event.data.contextLimit }),
                  ...(event.data.contextBreakdown === undefined
                    ? {}
                    : { contextBreakdown: castDraft(event.data.contextBreakdown) }),
                  ...(event.data.providerCache === undefined
                    ? {}
                    : { providerCache: castDraft(event.data.providerCache) }),
                }
          if (event.data.snapshot || event.data.files)
            draft.snapshot = {
              ...draft.snapshot,
              end: event.data.snapshot,
              files: event.data.files ? Array.from(event.data.files) : undefined,
            }
        })
      },
      "session.text.started": (event) => {
        return updateOwnedAssistant(event.data.assistantMessageID, (draft) => {
          draft.content.push(
            castDraft(SessionMessage.AssistantText.make({ type: "text", text: "", phase: event.data.phase, time: { created: event.created } })),
          )
        })
      },
      "session.text.delta": (event) => {
        return updateOwnedAssistant(event.data.assistantMessageID, (draft) => {
          const match = latestText(draft)
          if (match) match.text += event.data.delta
        })
      },
      "session.text.ended": (event) => {
        return updateOwnedAssistant(event.data.assistantMessageID, (draft) => {
          const match = latestText(draft)
          if (match) {
            match.text = event.data.text
            match.phase = event.data.phase
            match.breaks = event.data.breaks?.map((boundary) => ({ ...boundary }))
            if (match.time) match.time.completed = event.created
          }
        })
      },
      "session.tool.input.started": (event) => {
        return updateOwnedAssistant(event.data.assistantMessageID, (draft) => {
          draft.content.push(
            castDraft(
              SessionMessage.AssistantTool.make({
                type: "tool",
                id: event.data.callID,
                name: event.data.name,
                time: { created: event.created },
                state: SessionMessage.ToolStateStreaming.make({ status: "streaming", input: "" }),
              }),
            ),
          )
        })
      },
      "session.tool.input.delta": () => Effect.void,
      "session.tool.input.ended": (event) => {
        return updateOwnedAssistant(event.data.assistantMessageID, (draft) => {
          const match = latestTool(draft, event.data.callID)
          if (match && match.state.status === "streaming") match.state.input = event.data.text
        })
      },
      "session.tool.called": (event) => {
        return updateOwnedAssistant(event.data.assistantMessageID, (draft) => {
          const match = latestTool(draft, event.data.callID)
          if (match) {
            match.executed = event.data.executed
            match.providerState = event.data.state
            match.time.ran = event.created
            match.state = castDraft(
              SessionMessage.ToolStateRunning.make({
                status: "running",
                input: event.data.input,
                structured: {},
                content: [],
              }),
            )
          }
        })
      },
      "session.tool.progress": (event) => {
        return updateOwnedAssistant(event.data.assistantMessageID, (draft) => {
          const match = latestTool(draft, event.data.callID)
          if (match && match.state.status === "running") {
            match.state.structured = match.name === "execute"
              ? ToolInvocation.mergeStructured(match.state.structured, event.data.structured)
              : event.data.structured
            match.state.content = [...event.data.content]
          }
        })
      },
      "session.tool.invocation-settled": (event) => {
        return updateOwnedAssistant(event.data.assistantMessageID, (draft) => {
          const match = latestTool(draft, event.data.callID)
          if (match?.name === "execute" && match.state.status === "running") {
            match.state.structured = ToolInvocation.settle(match.state.structured, event.data.invocation)
          }
        })
      },
      "session.tool.success": (event) => {
        return updateOwnedAssistant(event.data.assistantMessageID, (draft) => {
          const match = latestTool(draft, event.data.callID)
          if (match && match.state.status === "running") {
            match.executed = event.data.executed || match.executed === true
            match.providerResultState = event.data.resultState
            match.time.completed = event.created
            match.state = castDraft(
              SessionMessage.ToolStateCompleted.make({
                status: "completed",
                input: match.state.input,
                structured: match.name === "execute"
                  ? ToolInvocation.mergeStructured(match.state.structured, event.data.structured)
                  : event.data.structured,
                content: [...event.data.content],
                result: event.data.result,
              }),
            )
          }
        })
      },
      "session.tool.failed": (event) => {
        return updateOwnedAssistant(event.data.assistantMessageID, (draft) => {
          const match = latestTool(draft, event.data.callID)
          if (match && (match.state.status === "streaming" || match.state.status === "running")) {
            match.executed = event.data.executed || match.executed === true
            match.providerResultState = event.data.resultState
            match.time.completed = event.created
            match.state = castDraft(
              SessionMessage.ToolStateError.make({
                status: "error",
                error: event.data.error,
                input: typeof match.state.input === "string" ? {} : match.state.input,
                structured: match.state.status === "running" ? match.state.structured : {},
                content: match.state.status === "running" ? match.state.content : [],
                result: event.data.result,
              }),
            )
          }
        })
      },
      "session.file-change.recorded": () => Effect.void,
      "session.reasoning.started": (event) => {
        return updateOwnedAssistant(event.data.assistantMessageID, (draft) => {
          draft.content.push(
            castDraft(
              SessionMessage.AssistantReasoning.make({
                type: "reasoning",
                text: "",
                state: event.data.state,
                time: { created: event.created },
              }),
            ),
          )
        })
      },
      "session.reasoning.delta": (event) => {
        return updateOwnedAssistant(event.data.assistantMessageID, (draft) => {
          const match = latestReasoning(draft)
          if (match) match.text += event.data.delta
        })
      },
      "session.reasoning.ended": (event) => {
        return updateOwnedAssistant(event.data.assistantMessageID, (draft) => {
          const match = latestReasoning(draft)
          if (match) {
            match.text = event.data.text
            match.time = { created: match.time?.created ?? event.created, completed: event.created }
            if (event.data.state !== undefined) match.state = event.data.state
          }
        })
      },
      "session.step.rerouted": (event) => {
        return updateOwnedAssistant(event.data.assistantMessageID, (draft) => {
          draft.reroutes = [
            ...(draft.reroutes ?? []),
            castDraft({ from: { ...draft.model }, model: event.data.model, error: event.data.error }),
          ]
          draft.model = castDraft(event.data.model)
          draft.content = []
          draft.retry = undefined
        })
      },
      "session.retry.scheduled": (event) => {
        return updateOwnedAssistant(event.data.assistantMessageID, (draft) => {
          draft.content = draft.content.filter((part) =>
            part.type === "tool" && part.time.ran !== undefined &&
            (part.state.status === "completed" || part.state.status === "error"),
          )
          draft.retry = {
            attempt: event.data.attempt,
            at: DateTime.makeUnsafe(event.data.at),
            error: castDraft(event.data.error),
          }
        })
      },
      "session.guardrail.dismissed": () => Effect.void,
      "session.compaction.admitted": () => Effect.void,
      "session.compaction.started": () => Effect.void,
      "session.compaction.delta": () => Effect.void,
      "session.compaction.ended": () => Effect.void,
      "session.compaction.failed": () => Effect.void,
      "session.revert.staged": () => Effect.void,
      "session.revert.cleared": () => Effect.void,
      "session.revert.committed": () => Effect.void,
    })
  })
}

export * as SessionMessageUpdater from "./message-updater"
