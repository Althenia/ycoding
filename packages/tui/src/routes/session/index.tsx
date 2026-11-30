import {
  batch,
  createContext,
  createEffect,
  createMemo,
  createSignal,
  For,
  Match,
  on,
  onCleanup,
  onMount,
  Show,
  Switch,
  useContext,
} from "solid-js"
import path from "node:path"
import { EOL, tmpdir } from "node:os"
import { mkdir, unlink, writeFile } from "node:fs/promises"
import { useRoute, useRouteData } from "../../context/route"
import { useCoordinationOptional } from "../../context/coordination"
import { useProjectClock } from "./project-members"
import { escapeTerminalText } from "../../util/terminal-text"
import { dotsPeerAttribution } from "@ycoding-ai/client/dots-peer"
import { isInternalTranscriptEnvelope } from "@ycoding-ai/client/transcript-visibility"
import { Dots } from "@ycoding-ai/schema/dots"
import { projectNoticeLabel, projectNotification } from "../../util/coordination"
import { createStore } from "solid-js/store"
import {
  sessionMemoryLines,
  useData,
  type DataSessionCompactionLifecycle,
  type DataSessionMemoryEstimate,
} from "../../context/data"
import { SplitBorder } from "../../ui/border"
import { DialogSelect } from "../../ui/dialog-select"
import { useTuiPaths, useTuiTerminalEnvironment } from "../../context/runtime"
import { DOT_TRAIL_FRAMES, Spinner, SPINNER_FRAMES } from "../../component/spinner"
import { ThemeContext, useTheme } from "../../context/theme"
import { BoxRenderable, InputRenderable, ScrollBoxRenderable, addDefaultParsers, TextAttributes, RGBA } from "@opentui/core"
import { Prompt, type PromptRef } from "../../component/prompt"
import type {
  ModelInfo,
  SessionMessageInfo,
  SessionMessageAssistant,
  SessionMessageAssistantReasoning,
  SessionMessageAssistantText,
  SessionMessageAssistantTool,
  SessionMessageUser,
  SessionInfo,
  SessionAutonomyView,
  SessionOrchestrationTask,
  SessionReviewDecision,
  SessionReviewItem,
} from "@ycoding-ai/client"
import { capturedChangeSendID, capturedChildSessionIDs, capturedPartPatches, capturedPatch, groupCapturedPatches, summarizeCapturedChanges } from "@ycoding-ai/client/file-change-summary"
import { useLocal } from "../../context/local"
import { Locale } from "../../util/locale"
import { contextCompositionBar } from "../../util/provider-usage"
import { FilePath } from "../../ui/file-path"
import {
  canonicalToolName,
  finiteNumber,
  primitiveInputSummary,
  toolDisplayMetadata,
  webSearchProviderLabel,
} from "../../util/tool-display"
import { useRenderer, useTerminalDimensions, type JSX } from "@opentui/solid"
import { useClient } from "../../context/client"
import { useEditorContext } from "../../context/editor"
import { openEditor } from "../../editor"
import { useDialog } from "../../ui/dialog"
import { DialogSessionRename } from "../../component/dialog-session-rename"
import { DialogSessionGoal } from "../../component/dialog-session-goal"
import { DialogSessionSkills } from "../../component/dialog-session-skills"
import { SessionRecallRow } from "./recall-row"
import { SessionLifecycleRow } from "./lifecycle-row"
import { DialogSessionTerminals } from "../../component/dialog-session-terminals"
import { SessionIsolatedBrowserCommand } from "../../component/dialog-session-browser"
import { DialogMessage } from "./dialog-message"
import { DialogFork } from "./dialog-fork"
import { DialogTimeline } from "./dialog-timeline"
import { Sidebar } from "./sidebar"
import { Composer } from "./composer"
import { Footer } from "./footer"
import {
  hydrateSubagentPage,
  navigateSubagentSibling,
  subagentEconomics,
  subagentSiblingEconomics,
  SubagentFooter,
} from "./subagent-footer"
import { SWARM_BOARD_COMMAND, SwarmBoard, useSwarmAvailable } from "./swarm-board"
import { SubagentSiblingSwitcher } from "./subagent-sibling-switcher"
import { SubagentEconomicsSurface } from "./subagent-economics"
import { SubagentAnswerComposer, SubagentBlockedSurface, SubagentQuestionNotice } from "./subagent-blocked"
import { createCapturedChildHydration } from "./captured-child-hydration"
import { BtwContext, BtwFooter } from "./btw"
import { SubagentTodos } from "./subagent-todos"
import { filetype } from "../../util/filetype"
import parsers from "../../parsers-config"
import { errorMessage } from "../../util/error"
import { isRecord } from "../../util/record"
import { useToast } from "../../ui/toast"
import stripAnsi from "strip-ansi"
import { usePromptRef } from "../../context/prompt"
import { projectedPromptInput } from "../../prompt/codec"
import { useEpilogue } from "../../context/epilogue"
import { normalizePath } from "../../util/path"
import { PermissionPrompt } from "./permission"
import { GuardrailPrompt, activeGuardrail, guardrailClosedNotice } from "./guardrail"
import { FormAssessment, FormPrompt } from "./form"
import { ReviewBox, ReviewItemEditor } from "./review-box"
import { DialogExportOptions } from "../../ui/dialog-export-options"
import { DialogExportResult } from "../../ui/dialog-export-result"
import { sessionEpilogue } from "../../util/presentation"
import { useConfig } from "../../config"
import { useClipboard } from "../../context/clipboard"
import { nextThinkingMode, reasoningSummary, type ThinkingMode } from "../../context/thinking"
import { getScrollAcceleration } from "../../util/scroll"
import { collapseToolOutput, toolOutputBudget, toolOutputDisplay } from "../../util/collapse-tool-output"
import { usePluginRuntime } from "../../plugin/runtime"
import { PluginSlot } from "../../plugin/context"
import { Keymap, type KeymapCommand } from "../../context/keymap"
import { usePathFormatter } from "../../context/path-format"
import { useLocation } from "../../context/location"
import {
  compactionMessageTranscriptVisible,
  compactionTranscriptVisible,
  createSessionRows,
  messageBoundaryIDs,
  resolveMessageJump,
  resolvePart,
  sessionRowMessageID,
  textSlice,
  type PartRef,
  type SessionRow,
} from "./rows"
import { switchLabel } from "../../util/model"
import { findMessageBoundary, messageNavigationSlack } from "./message-navigation"
import { noticeSummary } from "./notice-summary"
import { dotsNoticeSummary } from "./dots-notice"
import { SessionInteractionControl } from "./interaction-control"
import { stringWidth } from "../../util/string-width"
import {
  autonomyAutomated,
  autonomyModeLabel,
  createSessionAutonomyRefreshGuard,
  currentSessionAutonomy,
  goalToggleAction,
  type SessionAutonomyResponse,
} from "../../util/session-autonomy"
import { useKeepAwake } from "../../keep-awake"
import { daybreakPlan, daybreakSuccessLabel, daybreakTitle, modelDaybreak } from "../../util/session-daybreak"
import { promptSkillsFromMetadata, segmentPromptSkills } from "../../prompt/skill"
import { activeSkillIDs, sessionSkillContent } from "../../util/session-skills"
import { isCompactionCheckpoint } from "../../util/session"
import { Header, headerModelRef, pendingVariantSelection, sessionRetryHeaderState, type SessionHeaderOperationalState, type SessionHeaderState } from "./header"
import { railPlacement, railWidth } from "./rail"
import { InlineDiff, parseInlineDiff, type InlineDiffFile, type InlineDiffGroup } from "./inline-diff"
import { diffViewForWidth } from "../../util/diff-view"
import { parseInlineCommandResult, type InlineCommandResult } from "./inline-command"
import {
  SessionActivityRow,
  SessionActivitySpacer,
  SessionToolActivityRow,
  ToolLifecycleStatus,
  toolLifecyclePresentation,
  type ToolLifecycleInput,
} from "./activity-row"

addDefaultParsers(parsers.parsers)

// Exclude temporary bottom space when measuring the real transcript height.
const NAVIGATION_SLACK_ID = "session-navigation-slack"

const context = createContext<{
  width: number
  sessionID: string
  thinkingMode: () => ThinkingMode
  showThinking: () => boolean
  groupExploration: () => boolean
  diffWrapMode: () => "word" | "none"
  models: () => ModelInfo[]
  config: ReturnType<typeof useConfig>["data"]
}>()

function use() {
  const ctx = useContext(context)
  if (!ctx) throw new Error("useContext must be used within a Session component")
  return ctx
}

export type SessionViewportState = {
  scrollTop: number
  follow: boolean
  navigationMessage?: string
  navigationSlack: number
}

export type SessionViewportStore = Map<string, SessionViewportState>

export function Session(props: { viewports?: SessionViewportStore } = {}) {
  const setEpilogue = useEpilogue()
  const clipboard = useClipboard()
  const writeExport = async (file: string, content: string) => {
    await mkdir(path.dirname(file), { recursive: true })
    await writeFile(file, content)
  }
  const pluginRuntime = usePluginRuntime()
  const route = useRouteData("session")
  const mountedSessionID = route.sessionID
  const { navigate } = useRoute()
  const data = useData()
  const local = useLocal()
  const paths = useTuiPaths()
  const configState = useConfig()
  const config = configState.data
  const { theme } = useTheme()
  const promptRef = usePromptRef()
  const openApprovalSettings = () => promptRef.current?.openApprovalSettings?.()
  const coordination = useCoordinationOptional()
  const projectOwner = createMemo(() => coordination?.contextOf(route.sessionID))
  const swarmAvailable = useSwarmAvailable(() => route.sessionID)
  const projectNow = useProjectClock()
  const openProjectSession = (sessionID: string) => navigate({ type: "session", sessionID })
  const openProjectSettings = () => {
    const owner = projectOwner()
    if (owner) navigate({ type: "projects", sessionID: route.sessionID, projectID: owner.project.id })
  }
  const openProjectIdentity = () => {
    const owner = projectOwner()
    if (!owner) return
    if (owner.role !== "master") return openProjectSession(owner.project.master.sessionID)
    navigate({ type: "projects", sessionID: route.sessionID })
  }
  const navigateProjectMember = (direction: "up" | "left" | "right") => {
    const owner = projectOwner()
    if (!owner) return
    if (direction === "up") return openProjectSession(owner.project.master.sessionID)
    const members = owner.project.members
    const position = members.findIndex((member) => member.sessionID === route.sessionID)
    const member = members[(position + (direction === "left" ? -1 : 1) + members.length) % members.length]
    if (member) openProjectSession(member.sessionID)
  }
  const session = createMemo(() => data.session.get(route.sessionID))
  const messages = () => data.session.message.list(route.sessionID)
  const [currentSkillIDs, setCurrentSkillIDs] = createSignal<ReadonlySet<string>>()
  const activeSkills = createMemo(() => currentSkillIDs() ?? activeSkillIDs(messages()))
  const dispatchedChildKey = createMemo(() => (session()?.parentID ? "" : capturedChildSessionIDs(messages()).join(",")))
  const capturedChildren = createCapturedChildHydration({
    sessionID: () => route.sessionID,
    parentID: () => session()?.parentID,
    dispatched: dispatchedChildKey,
  })
  const capturedUnits = createMemo(() =>
    summarizeCapturedChanges(
      messages(),
      new Map(capturedChildren.ids().map((sessionID) => [sessionID, data.session.message.list(sessionID)])),
      (assistantMessageID, callID) => capturedChangeSendID(route.sessionID, assistantMessageID, callID),
    ),
  )
  const location = createMemo(() => session()?.location)
  const currentLocation = useLocation()

  createEffect(() => currentLocation.set(location()))

  createEffect(() => {
    const title = Locale.truncate(session()?.title ?? "", 50)
    setEpilogue(sessionEpilogue({ title, sessionID: session()?.id }))
  })
  onCleanup(() => setEpilogue())
  // Sessions whose pending permission and form state this view surfaces. A root view covers the
  // whole family; a subagent view must still surface prompts for its own subtree, otherwise the
  // subagent blocks invisibly until the Session is interrupted.
  const descendantSessionIDs = createMemo(() => {
    const members = data.session.family(route.sessionID).filter((id) => id !== route.sessionID)
    if (!session()?.parentID) return members
    const visited = new Set([route.sessionID])
    const collect = (parentID: string): string[] =>
      members
        .filter((id) => data.session.get(id)?.parentID === parentID && !visited.has(id))
        .flatMap((id) => {
          visited.add(id)
          return [id, ...collect(id)]
        })
    return collect(route.sessionID)
  })
  const permissions = createMemo(() =>
    [route.sessionID, ...descendantSessionIDs()].flatMap(
      (sessionID) => data.session.permission.list(sessionID) ?? [],
    ),
  )
  const guardrails = createMemo(() => data.session.guardrail.list(route.sessionID))
  const [guardrailReview, setGuardrailReview] = createSignal<string>()
  const reviewingGuardrail = createMemo(() => guardrails().find((request) => request.id === guardrailReview()))
  const activeGuardrailRequest = createMemo(() => activeGuardrail(guardrails(), guardrailReview()))
  createEffect(() => {
    if (guardrailReview() && !reviewingGuardrail()) setGuardrailReview(undefined)
  })
  const forms = createMemo(() => {
    const global = data.session.form.list("global", location()) ?? []
    return [route.sessionID, ...descendantSessionIDs()]
      .flatMap((sessionID) => (data.session.form.list(sessionID) ?? []).filter((form) => {
        const tool = form.metadata?.tool
        if (form.metadata?.kind !== "question" || !isRecord(tool) || typeof tool.messageID !== "string" || typeof tool.callID !== "string") return true
        const message = data.session.message.list(sessionID).find((item) => item.id === tool.messageID)
        if (message?.type !== "assistant") return true
        const part = message.content.find((item) => item.type === "tool" && item.id === tool.callID)
        return part?.type !== "tool" || part.state.status !== "error"
      }))
      .concat(global)
  })
  const reviewItems = createMemo(() => data.session.review.list(route.sessionID))
  const [reviewFocused, setReviewFocused] = createSignal(false)
  const [reviewActiveID, setReviewActiveID] = createSignal<string>()
  const [reviewPendingID, setReviewPendingID] = createSignal<string>()
  const [reviewFailed, setReviewFailed] = createStore<Record<string, string>>({})
  const reviewActive = createMemo(() => reviewItems().find((item) => item.itemID === reviewActiveID()))
  createEffect(() => {
    if (reviewActiveID() && !reviewActive()) setReviewActiveID(undefined)
  })
  async function decideReview(item: SessionReviewItem, decision: SessionReviewDecision) {
    if (reviewPendingID() !== undefined || reviewFailed[item.itemID] !== undefined)
      throw new Error(reviewFailed[item.itemID] ?? "Decision already in flight")
    setReviewPendingID(item.itemID)
    try {
      await client.api.review.decide({ sessionID: item.sessionID, itemID: item.itemID, decision })
    } catch (error) {
      setReviewFailed(item.itemID, errorMessage(error))
      throw error
    } finally {
      setReviewPendingID(undefined)
    }
    if (reviewActiveID() === item.itemID) setReviewActiveID(undefined)
    data.session.review.invalidate(route.sessionID)
    void data.session.review.sync(route.sessionID).catch(() => undefined)
  }
  const dismissReview = (item: SessionReviewItem) => {
    if (item.kind !== "question" && item.kind !== "subagent_question") return
    void decideReview(item, { kind: item.kind, dismissed: true }).catch(() => undefined)
  }
  const [composer, setComposer] = createStore({
    open: false,
    tab: undefined as string | undefined,
    request: 0,
  })
  const [composerTab, setComposerTab] = createSignal("")
  const projectsTabActive = () => composer.open && composerTab() === "projects"
  const openProjectsTab = () => {
    if (!disabled()) setComposer({ open: true, tab: "projects", request: composer.request + 1 })
  }
  createEffect(on(projectsTabActive, (active, previous) => {
    if (active) promptRef.current?.blur()
    else if (previous) promptRef.current?.focus()
  }, { defer: true }))
  const disabled = createMemo(() => permissions().length > 0 || forms().length > 0 || guardrails().length > 0)

  createEffect(() => {
    if (disabled() && composer.open) setComposer("open", false)
  })

  const blockedReason = createMemo(() => {
    if (guardrails().length > 0) return "Composer paused: guardrail review"
    if (permissions().length > 0) return "Composer paused: permission review"
    if (forms().length > 0) return "Composer paused: form input"
    return undefined
  })
  const queuedPending = createMemo(() => data.session.pending.list(route.sessionID))
  const runningShells = createMemo(() => {
    const target = location()
    if (!target) return 0
    return data.shell.list(target).filter((shell) => shell.status === "running").length
  })
  const queuedNotice = createMemo(() => {
    const count = queuedPending().length
    if (count === 0) return undefined
    if (data.session.status(route.sessionID) !== "idle" && runningShells() === 0) return undefined
    return runningShells() > 0
      ? `Queued: ${count} prompt${count === 1 ? "" : "s"} waiting on running shell`
      : `Queued: ${count} prompt${count === 1 ? "" : "s"} waiting`
  })

  const pending = createMemo(() => {
    const completed = messages().findLast((x) => x.type === "assistant" && x.time.completed)?.id
    return messages().findLast((x) => x.type === "assistant" && !x.time.completed && (!completed || x.id > completed))
      ?.id
  })
  const dimensions = useTerminalDimensions()
  const sidebar = createMemo(() => config.session?.sidebar ?? "auto")
  const [sidebarOpen, setSidebarOpen] = createSignal(false)
  const thinkingMode = createMemo<ThinkingMode>(() => config.session?.thinking ?? "show")
  const showThinking = createMemo(() => true)
  const showScrollbar = createMemo(() => config.session?.scrollbar ?? false)
  const diffWrapMode = createMemo(() => config.diffs?.wrap ?? "word")
  const groupExploration = createMemo(() => config.session?.grouping !== "none")

  const wide = createMemo(() => railPlacement(dimensions().width) === "docked")
  const sidebarVisible = createMemo(() => {
    if (session()?.parentID) return false
    if (sidebarOpen()) return true
    if (sidebar() === "auto" && wide()) return true
    return false
  })
  const contentWidth = createMemo(() => dimensions().width - (sidebarVisible() ? railWidth(dimensions().width) : 0) - 4)
  const models = createMemo(() => data.location.model.list(location()) ?? [])
  const daybreakPrograms = createMemo(() => {
    const selected = local.model.pendingTarget(route.sessionID) ?? local.model.current()
    if (!selected) return []
    const model = models().find((item) => item.providerID === selected.providerID && item.id === selected.modelID)
    return modelDaybreak({ model, selection: selected })
  })

  const scrollAcceleration = createMemo(() => getScrollAcceleration(config))
  const toast = useToast()
  const client = useClient()
  const [storeUnavailable, setStoreUnavailable] = createSignal(false)
  let skillReadRevision = 0
  createEffect(on([() => client.connection.status(), () => {
    const history = data.session.message.history(route.sessionID)
    return history && (history.status === "ready" || history.status === "paging")
      ? `${history.sourceEpoch}:${history.watermark}` : undefined
  }], ([status, history]) => {
    const revision = ++skillReadRevision
    if (status !== "connected" || !history) return
    const sessionID = route.sessionID
    void client.api.session.skills({ sessionID }).then((skills) => {
      if (revision === skillReadRevision && route.sessionID === sessionID && client.connection.status() === "connected")
        setCurrentSkillIDs(new Set(skills.filter((skill) => skill.state === "active").map((skill) => skill.id)))
    }).catch(() => undefined)
  }))
  onCleanup(data.on("guardrail.cancelled", (event) => {
    if (event.data.rootSessionID !== data.session.root(route.sessionID)) return
    const message = guardrailClosedNotice(event.data.reason)
    if (message) toast.show({ message, variant: "warning", duration: 5000 })
  }))
  onCleanup(data.on("session.skill.activated", (event) => {
    if (event.data.sessionID !== route.sessionID) return
    skillReadRevision++
    setCurrentSkillIDs(new Set([...activeSkills(), event.data.id]))
  }))
  onCleanup(data.on("session.skill.deactivated", (event) => {
    if (event.data.sessionID !== route.sessionID) return
    skillReadRevision++
    setCurrentSkillIDs(new Set([...activeSkills()].filter((id) => id !== event.data.id)))
  }))
  onCleanup(data.on("session.agent.selected", (event) => {
    if (event.data.sessionID !== route.sessionID) return
    skillReadRevision++
    setCurrentSkillIDs(new Set<string>())
  }))
  onCleanup(data.on("session.compaction.ended", (event) => {
    if (event.data.sessionID !== route.sessionID) return
    skillReadRevision++
    setCurrentSkillIDs(new Set<string>())
  }))
  const sessionScope = createMemo(() =>
    JSON.stringify([route.sessionID, location()?.directory, location()?.workspaceID]),
  )
  createEffect(on([sessionScope, () => client.connection.status()], ([, status]) => {
    if (status === "connected") void data.session.message.sync(route.sessionID).catch(() => undefined)
  }))
  const sessionReady = createMemo(() => {
    const current = session()
    const history = data.session.message.history(route.sessionID)
    return !!current && !!data.location.info(current.location) && client.connection.status() === "connected" &&
      !!history?.sourceEpoch && history.status !== "loading" && history.failedRead !== "latest"
  })
  const contextReady = createMemo(() => {
    const current = session()
    return !!current && !!data.location.info(current.location)
  })
  const connectionNotice = createMemo(() => {
    const status = client.connection.status()
    if (storeUnavailable()) return "Session store unavailable"
    if (status === "reconnecting") return "Reconnecting…"
    if (status === "connecting") return "Connecting…"
    const history = data.session.message.history(route.sessionID)
    if (history?.status === "error" && history.failedRead !== "older") return "History unavailable"
    return history?.sourceEpoch ? undefined : "Loading session…"
  })
  const [branch, setBranch] = createSignal<string>()
  createEffect(
    on(
      [() => JSON.stringify([location()?.directory, location()?.workspaceID]), () => client.connection.status()],
      ([scope, status], previous) => {
        const target = location()
        if (scope !== previous?.[0]) setBranch()
        if (!target || status !== "connected") return
        let active = true
        onCleanup(() => {
          active = false
        })
        void client.api.vcs
          .branch({ location: target })
          .then((response) => {
            if (!active) return
            setBranch(response.data.current)
          })
          .catch(() => undefined)
      },
    ),
  )
  const [autonomyResponse, setAutonomyResponse] = createSignal<SessionAutonomyResponse>()
  const autonomyRefresh = createSessionAutonomyRefreshGuard()
  const autonomy = createMemo(() => currentSessionAutonomy(route.sessionID, autonomyResponse()))
  const acceptAutonomy = (sessionID: string, state: SessionAutonomyView) => {
    if (route.sessionID !== sessionID || client.connection.status() !== "connected") return false
    setAutonomyResponse({ sessionID, state })
    return true
  }
  const updateAutonomy = (input: { goal: string | null; maxNoProgress?: number }) => {
    const sessionID = route.sessionID
    autonomyRefresh.invalidate()
    void client.api.session.autonomy
      .set({ sessionID, payload: input })
      .then((state) => {
        if (!acceptAutonomy(sessionID, state)) return
        toast.show({
          message: `${autonomyModeLabel(state)} mode activated`,
          variant: "success",
          duration: 3000,
        })
        dialog.clear()
      })
      .catch((error) =>
        toast.show({
          message: `Failed to change session mode: ${errorMessage(error)}`,
          variant: "error",
          duration: 5000,
        }),
      )
  }
  const refreshAutonomy = (sessionID: string) => {
    const request = autonomyRefresh.refresh()
    void client.api.session.autonomy
      .get({ sessionID })
      .then((state) => {
        if (!autonomyRefresh.accepts(request)) return
        acceptAutonomy(sessionID, state)
      })
      .catch(() => undefined)
  }
  createEffect(
    on([sessionScope, () => client.connection.status()], ([scope, status], previous) => {
      autonomyRefresh.invalidate()
      if (scope !== previous?.[0]) setAutonomyResponse(undefined)
      if (status !== "connected") return
      refreshAutonomy(route.sessionID)
    }),
  )
  // Goal iteration, no-progress count, and status advance on the server when a turn settles, and no
  // event carries them. The server scores the turn just before it publishes the execution terminal,
  // so that terminal is the earliest point where a re-read sees the current iteration and the final
  // status; keying this off the assistant message instead reads the run one iteration stale and
  // leaves a finished goal reporting goal mode forever.
  const settledAutonomy = (event: { data: { sessionID: string } }) => {
    if (event.data.sessionID !== route.sessionID) return
    if (client.connection.status() !== "connected") return
    refreshAutonomy(route.sessionID)
  }
  const autonomySubscriptions = [
    data.on("session.execution.succeeded", settledAutonomy),
    data.on("session.execution.failed", settledAutonomy),
    data.on("session.execution.interrupted", settledAutonomy),
    data.on("session.context.observed", (event) => {
      if (event.data.source === "session-state") settledAutonomy(event)
    }),
  ]
  onCleanup(() => autonomySubscriptions.forEach((unsubscribe) => unsubscribe()))
  createEffect(
    on(
      () => autonomy()?.effective?.deferred,
      (deferred, previous) => {
        if (previous !== true || deferred !== false || reviewItems().length === 0) return
        const count = reviewItems().length
        toast.show({
          message: `${count} item${count === 1 ? "" : "s"} waiting for your review`,
          variant: "info",
          duration: 5000,
        })
      },
    ),
  )
  const operationalHeaderState = createMemo<SessionHeaderOperationalState>(() => {
    const lastAssistant = messages().findLast((item): item is SessionMessageAssistant => item.type === "assistant")
    const retry = sessionRetryHeaderState(lastAssistant)
    if (retry) return retry
    const parentID = session()?.parentID
    const child = parentID
      ? data.session.subagent.page(parentID)?.data.find((task) => task.sessionID === route.sessionID)
      : undefined
    if (child?.state === "waiting" && child.question)
      return {
        type: "awaiting-input",
        count: 1,
        startedAt: child.question.time,
      } as const
    const activity = data.session.activity(route.sessionID)
    if (activity === "waiting") return { type: "awaiting-input", count: data.session.subagent.summary(route.sessionID)?.waiting || 1 } as const
    // Durable execution status is the only truth about a running Session. Deriving readiness from
    // messages alone reported "ready" while a drain worked between steps, with no open assistant
    // message, so the header invited a prompt the Session could not take yet.
    const running = data.session.status(route.sessionID) === "running"
    const message = messages().findLast((item) => item.type === "assistant" && !item.time.completed)
    // An open assistant row is a live step only while the Session is actually running. A step
    // interrupted during retry backoff keeps its row open until the next prompt, and reading that
    // row as activity pinned the header at "cooking" for an idle Session.
    if (running && message?.type === "assistant") {
      const tool = message.content.find(
        (part) => part.type === "tool" && (part.state.status === "streaming" || part.state.status === "running"),
      )
      if (tool?.type === "tool") return { type: "tool-running", startedAt: tool.time.created } as const
      if (message.content.some((part) => part.type === "reasoning"))
        return { type: "thinking", startedAt: message.time.created } as const
      return { type: "working", startedAt: message.time.created } as const
    }
    if (running) return { type: "working" } as const
    if (activity === "running") return { type: "family-running" } as const
    if (activity === "supervising" || child?.state === "supervising") return { type: "supervising" } as const
    if (parentID && session()?.agent === "btw" && queuedPending().length > 0)
      return { type: "pending" } as const
    const latest = messages().findLast((item) => item.type === "assistant")
    if (latest?.type === "assistant" && latest.error?.type.startsWith("provider."))
      return { type: "provider-error", message: safeProviderErrorMessage(latest.error) } as const
    const waiting = data.session.subagent.summary(route.sessionID)?.waiting ?? 0
    if (waiting) return { type: "waiting", count: waiting } as const
    return { type: "ready" } as const
  })
  const keepAwake = useKeepAwake()
  const headerState = createMemo<SessionHeaderState>(() => {
    const state = operationalHeaderState()
    const current = autonomy()
    return {
      type: "autonomy",
      elevated: autonomyAutomated(current) === true,
      deferred: current?.effective?.deferred ?? false,
      machineAwake: keepAwake.status() === undefined ? undefined : keepAwake.status()?.state === "on",
      review: reviewItems().length,
      state,
    }
  })
  const headerMessage = createMemo(() => {
    const message = messages().findLast((item) => item.type === "assistant")
    return message?.type === "assistant" ? message : undefined
  })
  const liveTail = createMemo(() => {
    if (data.session.status(route.sessionID) !== "running" || disabled()) return
    const assistant = headerMessage()
    const part = assistant?.content.findLast((item) => item.type === "text")
    return assistant?.time.completed === undefined && part?.type === "text" && part.time?.completed === undefined ? "Typing" : undefined
  })
  const currentHeaderModel = createMemo(() => headerModelRef(session()?.model, headerMessage()?.model))
  const headerModel = createMemo(() => {
    const model = currentHeaderModel()
    if (!model) return
    const info = models().find((item) => item.providerID === model.providerID && item.id === model.id)
    const name = info?.name ?? Locale.titlecase(model.id.replaceAll("-", " "))
    return `${model.providerID}/${name}`
  })
  const headerVariant = createMemo(() => currentHeaderModel()?.variant)
  const headerDaybreak = createMemo(() => {
    const program = session()?.daybreak
    if (!program) return
    const model = currentHeaderModel()
    const info = models().find((item) => item.providerID === model?.providerID && item.id === model?.id)
    return { program, active: model?.providerID === "openai" && modelDaybreak({ model: info, selection: model }).includes(program) }
  })
  const pendingHeaderModel = createMemo(() => {
    // While a switch is in flight, show the desired target as pending progress. The durable Session
    // model is still the active one until the switch settles.
    const pending = local.model.pendingTarget(route.sessionID)
    const selected = pending ?? local.model.current()
    if (!selected) return undefined
    const info = models().find((item) => item.providerID === selected.providerID && item.id === selected.modelID)
    const name = info?.name ?? Locale.titlecase(selected.modelID.replaceAll("-", " "))
    return `${selected.providerID}/${name}`
  })
  const pendingHeaderVariant = createMemo(() =>
    pendingVariantSelection(local.model.pendingTarget(route.sessionID), local.model.variant.current()),
  )
  const headerAgent = createMemo(() => {
    const agent = session()?.agent ?? headerMessage()?.agent
    return agent ? Locale.titlecase(agent) : undefined
  })
  const pendingHeaderAgent = createMemo(() => {
    const agent = local.agent.current()
    return agent?.name ?? (agent ? Locale.titlecase(agent.id) : undefined)
  })
  const headerProfile = createMemo(() => currentHeaderModel()?.profile)
  const pendingHeaderProfile = createMemo(() => {
    const pending = local.model.pendingTarget(route.sessionID)
    if (!pending || pending.profile === currentHeaderModel()?.profile) return undefined
    return `→ ${pending.profile ?? "Provider default"}`
  })
  const parentID = createMemo(() => session()?.parentID)
  const btw = createMemo(() => Boolean(session()?.parentID && session()?.agent === "btw"))
  const subagent = createMemo(() => Boolean(parentID() && !btw()))
  const parent = createMemo(() => (parentID() ? data.session.get(parentID()!) : undefined))
  const siblings = createMemo(() => {
    const parent = parentID()
    if (!parent || !subagent()) return []
    return data.session.subagent.page(parent)?.data ?? []
  })
  const currentTask = createMemo(() => siblings().find((task) => task.sessionID === route.sessionID))
  createEffect(
    on([() => session()?.id, parentID, () => client.connection.status()], ([sessionID, parent, status]) => {
      if (!sessionID || !parent || !subagent() || status !== "connected") return
      void hydrateSubagentPage({
        pagination: data.session.subagent,
        parentID: parent,
        currentSessionID: sessionID,
      }).catch(() => undefined)
    }),
  )
  const navigateSibling = (direction: -1 | 1) => {
    const parent = parentID()
    if (!parent) return
    void navigateSubagentSibling({
      pagination: data.session.subagent,
      parentID: parent,
      currentSessionID: route.sessionID,
      direction,
    })
      .then((sibling) => {
        if (sibling) navigate({ type: "session", sessionID: sibling })
      })
      .catch(toast.error)
  }
  const assistantIdentity = createMemo(() => {
    if (!session()?.parentID) return { label: "YCODING", subagent: false }
    if (btw()) return { label: "BTW SIDE CHAT", subagent: false }
    return {
      label: `${(currentTask()?.agent ?? session()?.title ?? "Subagent").toUpperCase()} SUBAGENT`,
      subagent: true,
    }
  })
  const economics = createMemo(() =>
    subagentEconomics(session(), data.session.diagnostics.get(route.sessionID), parent()?.title),
  )
  const blockedQuestion = createMemo(() =>
    currentTask()?.state === "waiting" ? currentTask()?.question?.text : undefined,
  )
  const waitingChild = createMemo(() =>
    data.session.subagent.page(route.sessionID)?.data.find((task) => task.state === "waiting" && task.question),
  )
  const [answeringChild, setAnsweringChild] = createSignal<SessionOrchestrationTask>()
  const childAnswer = createMemo(() => {
    const selected = answeringChild()
    if (!selected) return undefined
    return data.session.subagent.page(route.sessionID)?.data.find((task) => task.sessionID === selected.sessionID)
      ?? { ...selected, state: "running" as const, question: undefined }
  })
  const answerChild = (task: SessionOrchestrationTask) => {
    if (disabled() || task.state !== "waiting" || !task.question) return
    setComposer("open", false)
    setAnsweringChild(task)
  }
  createEffect(
    on([() => route.sessionID, () => client.connection.status()], ([sessionID, status]) => {
      if (status !== "connected") return
      void data.session.subagent.sync(sessionID).catch(toast.error)
    }),
  )
  const blockedBody = createMemo(() => {
    const message = messages().findLast((item) => item.type === "assistant")
    if (message?.type !== "assistant") return undefined
    return message.content.find((part) => part.type === "text")?.text
  })
  const blockedActivity = createMemo(() => currentTask()?.description)
  const editor = useEditorContext()
  const rows = createSessionRows(() => route.sessionID)
  const capturedAnchors = createMemo(() => {
    const anchors = new Map<
      SessionRow,
      { files: InlineDiffFile[]; hydration: ReturnType<typeof capturedChildren.status>; children: string[] }
    >()
    const units = new Map(capturedUnits().map((unit) => [unit.placementMessageID, unit]))
    const groups = messages().reduce<SessionMessageInfo[][]>((groups, message) => {
      if (message.type === "user" || groups.length === 0) {
        groups.push([message])
        return groups
      }
      groups.at(-1)!.push(message)
      return groups
    }, [])
    groups.forEach((group, index) => {
      const assistants = group.filter((message) => message.type === "assistant")
      const placement = assistants.at(-1)?.id
      if (!placement || !data.session.message.get(route.sessionID, placement)) return
      const children = capturedChildSessionIDs(group)
      const childHydration = capturedChildren.status(children)
      const hydration = index === 0 && group[0]?.type !== "user" && data.session.message.history(route.sessionID)?.before
        ? { loading: childHydration?.loading ?? false, failed: childHydration?.failed ?? 0, error: childHydration?.error }
        : childHydration
      const unit = units.get(placement)
      if (!unit && !hydration) return
      const anchor = rows.findLast(
        (row) =>
          (row.type === "part" || row.type === "group" || row.type === "assistant-footer") &&
          assistants.some((assistant) => assistant.id === sessionRowMessageID(row)),
      )
      if (anchor) anchors.set(anchor, { files: unit?.files.flatMap((file) => file.files) ?? [], hydration, children })
    })
    return anchors
  })
  const boundaries = createMemo(() => messageBoundaryIDs(rows, messages()))
  const MAX_MOUNTED_ROWS = 400
  const [windowTail, setWindowTail] = createSignal<SessionRow>()
  const setWindowEnd = (end: number) => setWindowTail(end >= rows.length ? undefined : rows[end - 1])
  const mountedEnd = createMemo(() => {
    const tail = windowTail()
    const position = tail ? rows.indexOf(tail) : -1
    return position < 0 ? rows.length : position + 1
  })
  const mountedStart = createMemo(() => Math.max(0, mountedEnd() - MAX_MOUNTED_ROWS))
  const mountedRows = createMemo(() => rows.slice(mountedStart(), mountedEnd()))
  const mountedBoundaries = createMemo(() => {
    const all = boundaries()
    return all.slice(mountedStart(), mountedEnd())
  })
  const hiddenCount = createMemo(() => rows.length - mountedRows().length)
  const history = createMemo(() => data.session.message.history(route.sessionID))
  const [loadedOlderHistory, setLoadedOlderHistory] = createSignal(false)
  createEffect(() => { if (history()?.before) setLoadedOlderHistory(true) })
  const [following, setFollowing] = createSignal(props.viewports?.get(mountedSessionID)?.follow !== false)
  const [paging, setPaging] = createSignal(false)
  const attachmentLifetime = new AbortController()
  onCleanup(() => attachmentLifetime.abort())
  let disposed = false
  let positioned = false
  onCleanup(() => { disposed = true })
  const [navigationMessage, setNavigationMessage] = createSignal<string>()
  const [navigationSlack, setNavigationSlack] = createSignal(0)
  const [restoringViewport, setRestoringViewport] = createSignal(props.viewports?.get(mountedSessionID)?.follow === false)
  const [findOpen, setFindOpen] = createSignal(false)
  const [findQuery, setFindQuery] = createSignal("")
  const [findMatchKey, setFindMatchKey] = createSignal("")
  let findInput: InputRenderable | undefined

  const clearMessageNavigation = () => {
    setNavigationSlack(0)
    setNavigationMessage(undefined)
  }

  createEffect(
    on(
      () => [dimensions().width, dimensions().height] as const,
      (_, previous) => {
        if (previous) clearMessageNavigation()
      },
    ),
  )

  createEffect(
    on([descendantSessionIDs, () => client.connection.status()], ([sessionIDs, status]) => {
      if (status !== "connected") return
      void Promise.all(
        sessionIDs.flatMap((sessionID) => [data.session.permission.sync(sessionID), data.session.form.sync(sessionID)]),
      )
    }),
  )

  let sessionSyncRevision = 0
  createEffect(() => {
    const revision = ++sessionSyncRevision
    if (client.connection.status() !== "connected") return
    const sessionID = route.sessionID
    void data.session.todo.sync(sessionID).catch(() => undefined)
    void data.session.usage.sync(sessionID).catch(() => undefined)
    void (async () => {
      await Promise.all([
        data.session.message.sync(sessionID).then(() => {
          if (!disposed && revision === sessionSyncRevision && route.sessionID === sessionID) setStoreUnavailable(false)
        }),
        data.session.permission.sync(sessionID),
        data.session.guardrail.sync(sessionID),
        data.session.review.sync(sessionID),
        data.session.form.sync(sessionID),
      ])
      if (disposed || revision !== sessionSyncRevision || route.sessionID !== sessionID) return
      const info = data.session.get(sessionID)
      if (!info) {
        toast.show({
          message: `Session not found: ${sessionID}`,
          variant: "error",
          duration: 5000,
        })
        navigate({ type: "home" })
        return
      }
      editor.reconnect(info.location.directory)
      if (!positioned) restoreViewport(sessionID)
    })().catch((error) => {
      if (disposed || revision !== sessionSyncRevision || route.sessionID !== sessionID) return
      if (isRecord(error) && error.message === "Session store unavailable" &&
        (error._tag === "ServiceUnavailableError" || error._tag === "UnknownError" ||
          (error._tag === "InvalidRequestError" && error.kind === "unavailable"))) {
        setStoreUnavailable(true)
        return
      }
      toast.show({
        message: errorMessage(error),
        variant: "error",
        duration: 5000,
      })
    })
  })

  let seeded = false
  let scroll: ScrollBoxRenderable
  const restoreViewport = (sessionID: string) => {
    const saved = props.viewports?.get(sessionID)
    requestAnimationFrame(() => {
      requestAnimationFrame(() => {
        if (route.sessionID !== sessionID || !scroll || scroll.isDestroyed || !rows.length) return
        if (saved && !saved.follow) {
          setNavigationSlack(saved.navigationSlack)
          setNavigationMessage(saved.navigationMessage)
          scroll.scrollTo(saved.scrollTop)
          setRestoringViewport(false)
          positioned = true
          return
        }
        clearMessageNavigation()
        scroll.scrollTo(scroll.scrollHeight)
        positioned = true
      })
    })
  }
  onCleanup(() => {
    if (!props.viewports || !scroll || scroll.isDestroyed) return
    props.viewports.set(mountedSessionID, {
      scrollTop: scroll.scrollTop,
      follow: !navigationMessage() && following(),
      navigationMessage: navigationMessage(),
      navigationSlack: navigationSlack(),
    })
  })
  let prompt: PromptRef | undefined
  const bind = (r: PromptRef | undefined) => {
    prompt = r
    promptRef.set(r)
    if (seeded || !route.prompt || !r) return
    seeded = true
    r.set(route.prompt)
  }
  const dialog = useDialog()
  const renderer = useRenderer()
  const settledTranscript = () => new Promise<void>((resolve) => requestAnimationFrame(() => requestAnimationFrame(() => resolve())))
  const revealMessage = (messageID: string) => {
    const position = rows.findIndex((row) => sessionRowMessageID(row) === messageID)
    if (position < 0) return false
    if (position < mountedStart() || position >= mountedEnd()) setWindowEnd(position + MAX_MOUNTED_ROWS)
    return true
  }
  const pageHistory = async (direction: "older" | "newer" = "older") => {
    if (paging() || !scroll || scroll.isDestroyed || client.connection.status() !== "connected") return
    const sessionID = route.sessionID
    const anchor = scroll.getChildren().find((child) => child.id && data.session.message.get(sessionID, child.id) && child.y + child.height > scroll.viewport.y)
    const y = anchor?.y
    setPaging(true)
    setFollowing(false)
    scroll.stickyScroll = false
    try {
      if (direction === "older" && mountedStart() === 0) await data.session.message.loadOlder(sessionID)
      if (disposed || route.sessionID !== sessionID) return
      const position = anchor?.id ? rows.findIndex((row) => sessionRowMessageID(row) === anchor.id) : 0
      const start = direction === "older" ? Math.max(0, position - 100) : Math.min(Math.max(0, rows.length - MAX_MOUNTED_ROWS), mountedStart() + 100)
      setWindowEnd(start + MAX_MOUNTED_ROWS)
      await settledTranscript()
      if (disposed || route.sessionID !== sessionID || scroll.isDestroyed) return
      const current = anchor?.id ? scroll.getRenderable(anchor.id) : undefined
      if (current && y !== undefined) scroll.scrollTo(scroll.scrollTop + current.y - y)
    } catch (error) {
      if (!disposed && route.sessionID === sessionID) toast.error(error)
    } finally {
      if (!disposed && route.sessionID === sessionID) setPaging(false)
    }
  }
  let observedScrollTop: number | undefined
  const watchHistory = async () => {
    if (!positioned || disposed || !scroll || scroll.isDestroyed || paging()) return
    const position = scroll.scrollTop
    const changed = observedScrollTop !== undefined && observedScrollTop !== position
    observedScrollTop = position
    const atBottom = position >= Math.max(0, scroll.scrollHeight - scroll.viewport.height) - 1
    if (changed) setFollowing(mountedEnd() === rows.length && atBottom)
    if (!changed || history()?.status === "loading" || history()?.status === "error") return
    if (position <= 8 && !atBottom && (mountedStart() > 0 || history()?.before)) void pageHistory()
    if (position >= Math.max(0, scroll.scrollHeight - scroll.viewport.height) - 8 && mountedEnd() < rows.length) void pageHistory("newer")
  }
  renderer.setFrameCallback(watchHistory)
  onCleanup(() => renderer.removeFrameCallback(watchHistory))
  const retryHistory = () => {
    if (history()?.failedRead === "older") return void pageHistory()
    const sessionID = route.sessionID
    const revision = sessionSyncRevision
    data.session.message.invalidate(sessionID)
    void data.session.message.sync(sessionID).then(() => {
      if (!disposed && revision === sessionSyncRevision && route.sessionID === sessionID && history()?.status === "ready") setStoreUnavailable(false)
    }).catch(toast.error)
  }
  const historyLabel = createMemo(() => {
    if (history()?.status === "paging") return "Loading older history…"
    if (history()?.status === "error") return history()?.failedRead === "older" ? "Retry older history" : "Retry history"
    if (mountedStart() > 0) return "Earlier loaded history available"
    if (history()?.before) return "Load older history"
    if (history()?.checkpoint) return ""
    return history()?.status === "ready" && loadedOlderHistory() ? "Beginning of history" : ""
  })
  const unavailable = (feature: string) => {
    toast.show({ message: `${feature} is not implemented for sessions yet`, variant: "error", duration: 5000 })
    dialog.clear()
  }

  const alignMessage = (messageID: string, top: number) => {
    scroll.stickyScroll = false
    setNavigationMessage(messageID)
    setNavigationSlack(
      messageNavigationSlack({
        top,
        viewportHeight: scroll.viewport.height,
        scrollHeight: scroll.scrollHeight,
        currentSlack: scroll.getRenderable(NAVIGATION_SLACK_ID)?.height ?? 0,
      }),
    )
    requestAnimationFrame(() => {
      requestAnimationFrame(() => {
        if (scroll.isDestroyed || navigationMessage() !== messageID) return
        scroll.scrollTo(top)
      })
    })
  }

  const scrollToMessage = (direction: "next" | "prev", dialog: ReturnType<typeof useDialog>, userOnly = false) => {
    const target = findMessageBoundary({
      direction,
      children: scroll.getChildren(),
      messages: messages(),
      scrollTop: scroll.scrollTop,
      viewportY: scroll.viewport.y,
      currentID: navigationMessage(),
      userOnly,
    })

    if (!target) {
      if (direction === "prev" && (mountedStart() > 0 || history()?.before)) void pageHistory().then(() => scrollToMessage(direction, dialog, userOnly))
      dialog.clear()
      return
    }

    alignMessage(target.id, target.top)
    dialog.clear()
  }

  const jumpToResidentMessage = (messageID: string) => {
    const child = scroll.getRenderable(messageID)
    if (!child) return false
    const y = scroll.scrollTop + child.y - scroll.viewport.y
    const message = data.session.message.get(route.sessionID, messageID)
    alignMessage(messageID, Math.max(0, y - (message?.type === "assistant" ? 1 : 0)))
    return true
  }

  const jumpToMessage = (messageID: string) => {
    void resolveMessageJump({
      resident: () => Boolean(scroll.getRenderable(messageID)),
      load: () => data.session.message.find(route.sessionID, messageID),
      settled: async () => { revealMessage(messageID); await settledTranscript() },
      jump: () => jumpToResidentMessage(messageID),
    })
      .then((result) => {
        if (result !== "missing") return
        toast.show({
          message: "Message is no longer available. Retry timeline after history reload.",
          variant: "error",
        })
      })
      .catch((error) => toast.error(error))
  }
  const previousMessage = async (matches: (message: SessionMessageInfo) => boolean) => {
    const sessionID = route.sessionID
    while (route.sessionID === sessionID) {
      if (disposed) return undefined
      const message = data.session.message.list(sessionID).findLast(matches)
      if (message || !data.session.message.history(sessionID)?.before || client.connection.status() !== "connected") return message
      await data.session.message.loadOlder(sessionID)
    }
    return undefined
  }

  const findMatches = createMemo(() => {
    const query = findQuery().trim().toLocaleLowerCase()
    if (!query) return []
    return messages().flatMap((message) => {
      const entries = message.type === "user"
        ? [{ partID: "message", text: message.text }]
        : message.type === "assistant"
          ? message.content.flatMap((part, index) => {
              if (part.type === "text") return [{ partID: `text:${message.content.slice(0, index).filter((item) => item.type === "text").length}`, text: part.text }]
              if (part.type !== "tool" || !transcriptToolPartVisible(part, activeSkills(), !session()?.parentID)) return []
              const input = typeof part.state.input === "string" ? {} : part.state.input
              return [{ partID: part.id, text: [part.name, primitiveInputSummary(safeToolSummaryInput(input))].filter(Boolean).join(" ") }]
            })
          : message.type === "shell"
            ? [{ partID: "message", text: `${message.command} ${message.output?.output ?? ""}` }]
            : []
      return entries.flatMap((entry) => {
        const text = entry.text.toLocaleLowerCase()
        const matches = []
        let offset = 0
        while ((offset = text.indexOf(query, offset)) !== -1) {
          matches.push({ messageID: message.id, partID: entry.partID, offset, length: query.length })
          offset += query.length
        }
        return matches
      })
    }).filter((match) => rows.some((row) => sessionRowMessageID(row) === match.messageID) && Boolean(scroll.getRenderable(match.messageID)))
  })
  const findMatchID = (match: { messageID: string; partID: string; offset: number }) => `${match.messageID}\0${match.partID}\0${match.offset}`
  const findIndex = createMemo(() => Math.max(0, findMatches().findIndex((match) => findMatchID(match) === findMatchKey())))
  const activeFindMatch = createMemo(() => findMatches().find((match) => findMatchID(match) === findMatchKey()) ?? findMatches()[0])
  const openFind = () => {
    setFindOpen(true)
    setFindQuery("")
    setFindMatchKey("")
    requestAnimationFrame(() => findInput?.focus())
  }
  const closeFind = () => {
    setFindOpen(false)
    findInput?.blur()
    prompt?.focus()
  }
  const moveFind = (direction: 1 | -1) => {
    const matches = findMatches()
    if (!matches.length) return
    const current = matches.findIndex((match) => findMatchID(match) === findMatchKey())
    const next = (Math.max(0, current) + direction + matches.length) % matches.length
    const match = matches[next]
    if (!match) return
    setFindMatchKey(findMatchID(match))
    if (scroll.getRenderable(match.messageID)) jumpToResidentMessage(match.messageID)
  }
  const keymap = Keymap.use()
  createEffect(() => {
    if (!findOpen()) return
    return keymap.intercept("key", ({ event, consume }) => {
      const key = event.name.toLowerCase()
      if (key === "return" || key === "enter") {
        consume()
        moveFind(event.shift ? -1 : 1)
        return
      }
      if (key === "down" || key === "arrowdown" || key === "arrow_down") {
        consume()
        moveFind(1)
        return
      }
      if (key === "up" || key === "arrowup" || key === "arrow_up") {
        consume()
        moveFind(-1)
      }
    }, { priority: 100 })
  })

  function toBottom() {
    clearMessageNavigation()
    setWindowTail(undefined)
    setFollowing(true)
    setTimeout(() => {
      if (!scroll || scroll.isDestroyed || !rows.length) return
      scroll.scrollTo(scroll.scrollHeight)
    }, 50)
  }

  const globalCommands = [
    {
      title: "Load older history", id: "session.history.older", group: "Session",
      enabled: () => !!history()?.before || mountedStart() > 0,
      run: () => void pageHistory(),
    },
    {
      title: "Retry history", id: "session.history.retry", group: "Session",
      enabled: () => history()?.status === "error", run: retryHistory,
    },
    {
      id: "session.captured-changes.retry",
      title: "Retry captured changes",
      group: "Session",
      enabled: () => Boolean(capturedChildren.status(dispatchedChildKey().split(","))?.error),
      run: () => {
        capturedChildren.retry()
        dialog.clear()
      },
    },
    {
      id: "session.page.up",
      title: "Page up",
      group: "Session",
      palette: undefined,
      run: () => {
        clearMessageNavigation()
        scroll.scrollBy(-scroll.height / 2)
        dialog.clear()
      },
    },
    {
      id: "session.page.down",
      title: "Page down",
      group: "Session",
      palette: undefined,
      run: () => {
        clearMessageNavigation()
        scroll.scrollBy(scroll.height / 2)
        dialog.clear()
      },
    },
    {
      id: "session.line.up",
      title: "Line up",
      group: "Session",
      palette: undefined,
      run: () => {
        clearMessageNavigation()
        scroll.scrollBy(-1)
        dialog.clear()
      },
    },
    {
      id: "session.line.down",
      title: "Line down",
      group: "Session",
      palette: undefined,
      run: () => {
        clearMessageNavigation()
        scroll.scrollBy(1)
        dialog.clear()
      },
    },
    {
      id: "session.half.page.up",
      title: "Half page up",
      group: "Session",
      palette: undefined,
      run: () => {
        clearMessageNavigation()
        scroll.scrollBy(-scroll.height / 4)
        dialog.clear()
      },
    },
    {
      id: "session.half.page.down",
      title: "Half page down",
      group: "Session",
      palette: undefined,
      run: () => {
        clearMessageNavigation()
        scroll.scrollBy(scroll.height / 4)
        dialog.clear()
      },
    },
  ]

  const baseAndUnfocusedCommands = [
    {
      id: "session.first",
      title: "First message",
      description: "Scroll to the start of the transcript",
      group: "Session",
      run: () => {
        clearMessageNavigation()
        setFollowing(false)
        void (async () => {
          const sessionID = route.sessionID
          while (route.sessionID === sessionID && data.session.message.history(sessionID)?.before && client.connection.status() === "connected") {
            if (disposed) return
            await data.session.message.loadOlder(sessionID)
          }
          if (disposed || route.sessionID !== sessionID) return
          setWindowEnd(MAX_MOUNTED_ROWS)
          await settledTranscript()
          if (!disposed && route.sessionID === sessionID) scroll.scrollTo(0)
        })().catch(toast.error)
        dialog.clear()
      },
    },
    {
      id: "session.last",
      title: "Last message",
      description: "Scroll to the end of the transcript",
      group: "Session",
      run: () => {
        clearMessageNavigation()
        setWindowTail(undefined)
        setFollowing(true)
        void settledTranscript().then(() => { if (!disposed && !scroll.isDestroyed) scroll.scrollTo(scroll.scrollHeight) })
        dialog.clear()
      },
    },
  ]

  const baseCommands = createMemo(() => [
    {
      id: "project.notification.open",
      title: "Open notifying Project member",
      group: "Projects",
      bind: "o",
      enabled: !projectsTabActive() && !!navigationMessage() && !!projectNotification(data.session.message.get(route.sessionID, navigationMessage()!)?.metadata),
      run: () => {
        const notification = projectNotification(data.session.message.get(route.sessionID, navigationMessage() ?? "")?.metadata)
        if (notification) openProjectSession(notification.sessionID)
      },
    },
    {
      id: "project.members",
      title: "Project members",
      group: "Projects",
      enabled: !!projectOwner() && !btw(),
      run: () => {
        if (projectsTabActive()) setComposer("open", false)
        else openProjectsTab()
        dialog.clear()
      },
    },
    {
      id: "project.settings",
      title: "Project settings",
      group: "Projects",
      enabled: !!projectOwner(),
      slash: { name: "project-settings" },
      run: openProjectSettings,
    },
    {
      title: "Find in loaded history",
      id: "session.find",
      group: "Session",
      run: () => openFind(),
    },
    {
      title: "Share session",
      id: "session.share",
      suggested: route.type === "session",
      group: "Session",
      slash: { name: "share" },
      run: () => unavailable("Sharing"),
    },
    {
      title: "Rename session",
      id: "session.rename",
      group: "Session",
      slash: { name: "rename" },
      run: () => DialogSessionRename.show(dialog, route.sessionID, session()?.title),
    },
    {
      title: "Jump to message",
      id: "session.timeline",
      group: "Session",
      slash: { name: "timeline" },
      run: () => {
        dialog.replace(() => (
          <DialogTimeline
            sessionID={route.sessionID}
            onMove={jumpToMessage}
            setPrompt={(value) => promptRef.current?.set(value)}
          />
        ))
      },
    },
    {
      title: "Session skills",
      id: "session.skills",
      group: "Session",
      run: () => {
        dialog.replace(() => <DialogSessionSkills sessionID={route.sessionID} location={location()} />)
      },
    },
    {
      title: "Fork session",
      id: "session.fork",
      group: "Session",
      slash: { name: "fork" },
      run: () => {
        dialog.replace(() => (
          <DialogFork
            sessionID={route.sessionID}
            onMove={(messageID) => {
              if (!messageID) return
              jumpToMessage(messageID)
            }}
          />
        ))
      },
    },
    {
      title: daybreakTitle(session()?.daybreak),
      id: "session.daybreak.toggle",
      group: "Session",
      slash: { name: "daybreak", arguments: true as const },
      run: (input?: string) => {
        const plan = daybreakPlan({
          current: session()?.daybreak,
          advertised: daybreakPrograms(),
          argument: input,
        })
        if (plan.type === "reject") {
          toast.show({ message: plan.message, variant: "error", duration: 3000 })
          return
        }
        void client.api.session.daybreak
          .set({ sessionID: route.sessionID, daybreak: plan.daybreak })
          .then(() => toast.show({ message: daybreakSuccessLabel(plan.daybreak), variant: "success", duration: 3000 }))
          .catch((error) => toast.show({ message: errorMessage(error), variant: "error", duration: 5000 }))
      },
    },
    {
      title: !autonomy() ? "Goal: unknown" : autonomy()?.goal?.status === "active" ? "Goal: on (toggle off)" : "Goal: off (toggle on)",
      id: "session.autonomy.goal.toggle",
      group: "Session",
      run: () => {
        const current = autonomy()
        if (!current) {
          refreshAutonomy(route.sessionID)
          toast.show({ message: "Goal state unknown; reloading", variant: "info", duration: 3000 })
          return
        }
        const action = goalToggleAction(current)
        if (action.type === "stop") {
          updateAutonomy({ goal: null })
          return
        }
        if (action.type === "resume") {
          updateAutonomy({ goal: action.text })
          return
        }
        DialogSessionGoal.show(
          dialog,
          route.sessionID,
          undefined,
          (state) => acceptAutonomy(route.sessionID, state),
        )
      },
    },
    {
      title: "Compact session",
      id: "session.compact",
      group: "Session",
      slash: {
        name: "compact",
        aliases: ["summarize"],
      },
      run: () => {
        void client.api.session.compact({ sessionID: route.sessionID }).catch(toast.error)
        dialog.clear()
      },
    },
    {
      title: "Unshare session",
      id: "session.unshare",
      group: "Session",
      enabled: false,
      slash: { name: "unshare" },
      run: () => unavailable("Unsharing"),
    },
    {
      title: "Undo previous message",
      id: "session.undo",
      group: "Session",
      slash: { name: "undo" },
      run: async () => {
        const boundary = session()?.revert?.messageID
        const message = await previousMessage(
          (message) =>
            message.type === "user" && !!message.text.trim() && (!boundary || message.id < boundary),
        )
        if (message?.type !== "user") {
          toast.show({ message: "Nothing to undo", variant: "error", duration: 3000 })
          dialog.clear()
          return
        }
        void client.api.session.revert
          .stage({ sessionID: route.sessionID, messageID: message.id })
          .then(() =>
            prompt?.set({
              ...projectedPromptInput(message),
              pasted: [],
            }),
          )
          .catch((error) => toast.show({ message: errorMessage(error), variant: "error", duration: 5000 }))
        dialog.clear()
      },
    },
    {
      title: "Redo",
      id: "session.redo",
      group: "Session",
      enabled: !!session()?.revert?.messageID,
      slash: { name: "redo" },
      run: () => {
        void (async () => {
          const error = await client.api.session.revert.clear({ sessionID: route.sessionID }).then(
            () => undefined,
            (error) => error,
          )
          if (error) toast.show({ message: errorMessage(error), variant: "error", duration: 5000 })
          dialog.clear()
        })()
      },
    },
    {
      title: sidebarVisible() ? "Hide sidebar" : "Show sidebar",
      id: "session.sidebar.toggle",
      group: "Session",
      run: () => {
        batch(() => {
          const isVisible = sidebarVisible()
          void configState
            .update((draft) => {
              draft.session = { ...draft.session, sidebar: isVisible ? "hide" : "auto" }
            })
            .catch(toast.error)
          setSidebarOpen(!isVisible)
        })
        dialog.clear()
      },
    },
    {
      title: (() => {
        const next = nextThinkingMode(thinkingMode())
        if (next === "hide") return "Collapse thinking"
        return "Expand thinking"
      })(),
      id: "session.toggle.thinking",
      group: "Session",
      slash: {
        name: "thinking",
        aliases: ["toggle-thinking"],
      },
      run: () => {
        void configState
          .update((draft) => {
            draft.session = { ...draft.session, thinking: nextThinkingMode(thinkingMode()) }
          })
          .catch(toast.error)
        dialog.clear()
      },
    },
    {
      title: "Toggle session scrollbar",
      id: "session.toggle.scrollbar",
      group: "Session",
      run: () => {
        void configState
          .update((draft) => {
            draft.session = { ...draft.session, scrollbar: !showScrollbar() }
          })
          .catch(toast.error)
        dialog.clear()
      },
    },
    {
      title: groupExploration() ? "Show tool calls individually" : "Group related tool calls",
      id: "session.toggle.exploration_grouping",
      group: "Session",
      run: () => {
        void configState
          .update((draft) => {
            draft.session = { ...draft.session, grouping: groupExploration() ? "none" : "auto" }
          })
          .catch(toast.error)
        dialog.clear()
      },
    },
    {
      title: "Jump to last user message",
      id: "session.messages_last_user",
      group: "Session",
      run: async () => {
        const message = await previousMessage((message) => message.type === "user" && !!message.text.trim())
        if (message) jumpToMessage(message.id)
      },
    },
    {
      title: "Next message",
      id: "session.message.next",
      group: "Session",
      palette: undefined,
      run: () => scrollToMessage("next", dialog),
    },
    {
      title: "Previous message",
      id: "session.message.previous",
      group: "Session",
      palette: undefined,
      run: () => scrollToMessage("prev", dialog),
    },
    {
      title: "Next user message",
      id: "session.message.user.next",
      group: "Session",
      palette: undefined,
      run: () => scrollToMessage("next", dialog, true),
    },
    {
      title: "Previous user message",
      id: "session.message.user.previous",
      group: "Session",
      palette: undefined,
      run: () => scrollToMessage("prev", dialog, true),
    },
    {
      title: "Copy last assistant message",
      id: "messages.copy",
      group: "Session",
      run: async () => {
        const revertID = session()?.revert?.messageID
        const lastAssistantMessage = await previousMessage(
          (msg) => msg.type === "assistant" && (!revertID || msg.id < revertID),
        )
        if (lastAssistantMessage?.type !== "assistant") {
          toast.show({ message: "No assistant messages found", variant: "error" })
          dialog.clear()
          return
        }

        const textParts = lastAssistantMessage.content.filter((part) => part.type === "text")
        if (textParts.length === 0) {
          toast.show({ message: "No text parts found in last assistant message", variant: "error" })
          dialog.clear()
          return
        }

        const text = textParts
          .map((part) => part.text)
          .join("\n")
          .trim()
        if (!text) {
          toast.show({
            message: "No text content found in last assistant message",
            variant: "error",
          })
          dialog.clear()
          return
        }

        clipboard
          .write?.(text)
          .then(() => toast.show({ message: "Message copied to clipboard!", variant: "success" }))
          .catch(() => toast.show({ message: "Failed to copy to clipboard", variant: "error" }))
        dialog.clear()
      },
    },
    {
      title: "Copy session transcript",
      id: "session.copy",
      group: "Session",
      slash: {
        name: "copy",
      },
      run: async () => {
        try {
          const sessionData = session()
          if (!sessionData) return
          const transcript = formatSessionTranscript(sessionData, await client.api.message.list({ sessionID: sessionData.id }), showThinking())
          await clipboard.write?.(transcript)
          toast.show({ message: "Session transcript copied to clipboard!", variant: "success" })
        } catch {
          toast.show({ message: "Failed to copy session transcript", variant: "error" })
        }
        dialog.clear()
      },
    },
    {
      title: "Export Remote attachment",
      id: "session.attachment.export",
      group: "Session",
      enabled: !!process.env.YCODING_REMOTE_ATTACHMENT_PROFILE && !!client.baseUrl(),
      run: () => {
        const profile = process.env.YCODING_REMOTE_ATTACHMENT_PROFILE
        const backend = client.baseUrl()
        if (!profile || !backend) return
        const sessionID = route.sessionID
        const epoch = client.api.transport.connectionEpoch
        const current = () =>
          !disposed &&
          route.sessionID === sessionID &&
          epoch === client.api.transport.connectionEpoch &&
          client.connection.status() === "connected"
        const options = messages().flatMap((message) =>
          message.type === "user"
            ? (message.files ?? []).map((file) => ({
                title: escapeTerminalText(file.name ?? file.content.digest),
                value: file.content.digest,
              }))
            : [],
        )
        dialog.replace(() => (
          <DialogSelect
            title="Export Remote attachment"
            options={options}
            onSelect={async ({ value: digest }) => {
              dialog.clear()
              try {
                const { readRelayAttachment } = await import("../../../../remote/src/bun-attachment")
                const file = await readRelayAttachment(
                  profile,
                  { sessionID, digest },
                  attachmentLifetime.signal,
                  backend,
                )
                if (!current()) return
                if (!file) throw new Error("The Remote attachment profile belongs to a different backend.")
                const filepath = path.join(tmpdir(), `attachment-${crypto.randomUUID()}`)
                await writeFile(filepath, Buffer.from(file.data, "base64"), { flag: "wx", mode: 0o600 })
                if (!current()) return await unlink(filepath)
                await DialogExportResult.show(dialog, filepath)
              } catch (error) {
                if (current()) toast.error(error)
              }
            }}
          />
        ))
      },
    },
    {
      title: "Export session transcript",
      id: "session.export",
      group: "Session",
      slash: {
        name: "export",
      },
      run: async () => {
        try {
          const sessionData = session()
          if (!sessionData) return

          const options = await DialogExportOptions.show(dialog, showThinking())

          if (options === null) return

          const content =
            options.format === "markdown"
              ? formatSessionTranscript(sessionData, await client.api.message.list({ sessionID: sessionData.id }), options.thinking)
              : await (async () => {
                  if (options.debug) {
                    const events: { readonly created: number }[] = []
                    for await (const event of client.api.session.log({ sessionID: sessionData.id, follow: false })) {
                      if (event.type !== "log.synced") events.push(event)
                    }
                    // Durable events stay in aggregate order even when their wall-clock timestamps differ.
                    client.connection.internal.history().forEach((event) => {
                      const index = events.findIndex((item) => item.created > event.created)
                      if (index === -1) {
                        events.push(event)
                        return
                      }
                      events.splice(index, 0, event)
                    })
                    return JSON.stringify({ info: sessionData, events }, null, 2) + EOL
                  }

                  const messages = await client.api.message.list({ sessionID: sessionData.id })
                  return JSON.stringify({ info: sessionData, messages }, null, 2) + EOL
                })()

          if (options.action === "copy") {
            await clipboard.write?.(content)
            dialog.clear()
            toast.show({ message: "Copied to clipboard", variant: "success" })
            return
          }

          const filepath = path.join(
            tmpdir(),
            `session-${crypto.randomUUID()}.${options.format === "markdown" ? "md" : "json"}`,
          )
          await writeExport(filepath, content)
          await DialogExportResult.show(dialog, filepath)
        } catch {
          toast.show({ message: "Failed to export session", variant: "error" })
        }
        dialog.clear()
      },
    },
    {
      title: "Inspect Session terminal",
      id: "session.terminal.inspect",
      group: "Session",
      enabled: !!session(),
      run: () => {
        const owner = session()
        if (!owner) return
        dialog.replace(() => <DialogSessionTerminals sessionID={owner.id} location={owner.location} />)
      },
    },
    {
      title: "Background blocking tools",
      id: "session.background",
      group: "Session",
      enabled: data.session.status(route.sessionID) === "running",
      run: () => {
        void client.api.session.background({ sessionID: route.sessionID })
        dialog.clear()
      },
    },
    {
      title: "Open swarm board",
      id: SWARM_BOARD_COMMAND,
      group: "Session",
      enabled: swarmAvailable(),
      run: () => {
        dialog.replace(() => <SwarmBoard sessionID={route.sessionID} />)
      },
    },
    {
      title: "Toggle subagent picker",
      id: "session.child.first",
      group: "Session",
      enabled: !btw(),
      run: () => {
        if (disabled() || composer.open || (session()?.parentID && !btw())) {
          setComposer("open", false)
        } else {
          setComposer({ open: true, tab: "subagents" })
        }
        dialog.clear()
      },
    },
    {
      title: projectOwner()?.role === "member" ? "Go to Project Master" : "Go to parent session",
      id: "session.parent",
      group: "Session",
      enabled: !!session()?.parentID || projectOwner()?.role === "member",
      run: () => {
        if (projectOwner()?.role === "member") return navigateProjectMember("up")
        const parentID = session()?.parentID
        if (parentID) {
          navigate({
            type: "session",
            sessionID: parentID,
          })
        }
        dialog.clear()
      },
    },
    {
      title: projectOwner()?.role === "member" ? "Next Project member" : "Next subagent",
      id: "session.child.next",
      group: "Session",
      enabled: subagent() || projectOwner()?.role === "member",
      run: () => {
        if (projectOwner()?.role === "member") navigateProjectMember("right")
        else navigateSibling(1)
      },
    },
    {
      title: projectOwner()?.role === "member" ? "Previous Project member" : "Previous subagent",
      id: "session.child.previous",
      group: "Session",
      enabled: subagent() || projectOwner()?.role === "member",
      run: () => {
        if (projectOwner()?.role === "member") navigateProjectMember("left")
        else navigateSibling(-1)
      },
    },
  ])

  const commands = createMemo(() =>
    [...globalCommands, ...baseAndUnfocusedCommands, ...baseCommands()].map(
      (command) =>
        ({
          bind: false,
          palette: true as const,
          ...command,
        }) satisfies KeymapCommand,
    ),
  )

  Keymap.createLayer(() => ({
    mode: "global",
    commands: commands(),
    bindings: globalCommands.map((command) => command.id),
  }))

  Keymap.createLayer(() => ({
    enabled: () => renderer.currentFocusedEditor === null,
    bindings: baseAndUnfocusedCommands.map((command) => command.id),
  }))

  Keymap.createLayer(() => ({
    bindings: [...baseAndUnfocusedCommands, ...baseCommands()].map((command) => command.id),
  }))

  return (
    <context.Provider
        value={{
          get width() {
            return contentWidth()
          },
          sessionID: route.sessionID,
          thinkingMode,
          showThinking,
          groupExploration,
          diffWrapMode,
          models,
          config,
        }}
      >
        <SessionMemoryCommand sessionID={route.sessionID} />
        <Show when={contextReady() && location()}>
          {(ownerLocation) => <SessionIsolatedBrowserCommand sessionID={route.sessionID} location={ownerLocation()} />}
        </Show>
      <Header
        path={location()?.directory}
        branch={branch()}
        agent={headerAgent()}
        pendingAgent={pendingHeaderAgent()}
        profile={pendingHeaderProfile() ?? headerProfile()}
        model={headerModel()}
        daybreak={headerDaybreak()}
        variant={headerVariant()}
        pendingModel={pendingHeaderModel()}
        pendingVariant={pendingHeaderVariant()}
        state={headerState()}
        connection={connectionNotice()}
        subagent={subagent()}
        sideChat={btw()}
      />
      <box flexDirection="row" flexGrow={1} minHeight={0}>
        <box flexGrow={1} minHeight={0}>
          <Show
            when={contextReady()}
            fallback={
              <>
                <box flexGrow={1} minHeight={0} />
                <box paddingLeft={3} paddingBottom={2} flexShrink={0}>
                  <text fg={theme.text.subdued}>Message YCoding…</text>
                </box>
              </>
            }
          >
            <box flexGrow={1} minHeight={0} paddingLeft={2} paddingRight={2} gap={1}>
              <SessionInteractionControl sessionID={route.sessionID} />
              <Show when={subagent()}>
                <SubagentSiblingSwitcher />
              </Show>
              <Show when={btw() && parentID()}>
                {(id) => <BtwContext parentID={id()} />}
              </Show>
              <Show when={hiddenCount() > 0}>
                <box paddingLeft={1} flexShrink={0}>
                  <text fg={theme.text.subdued}>
                    {hiddenCount()} loaded rows outside this render window — {MAX_MOUNTED_ROWS} rows mounted at most
                  </text>
                </box>
              </Show>
              <scrollbox
                ref={(r) => {
                  scroll = r
                }}
                viewportOptions={{
                  paddingRight: showScrollbar() ? 1 : 0,
                }}
                contentOptions={{ overflow: "scroll" }}
                verticalScrollbarOptions={{
                  paddingLeft: 1,
                  visible: showScrollbar(),
                  trackOptions: {
                    backgroundColor: theme.raise(theme.background.surface.offset),
                    foregroundColor: theme.border.default,
                  },
                }}
                stickyScroll={!paging() && rows.length > 0 && !navigationMessage() && !restoringViewport()}
                stickyStart="bottom"
                marginTop={session()?.parentID ? 1 : 0}
                flexGrow={1}
                scrollAcceleration={scrollAcceleration()}
              >
                <Show when={!blockedQuestion() && historyLabel()}>
                  <box id="session-history-status" height={1} paddingLeft={1} flexShrink={0}>
                    <text
                      fg={history()?.status === "error" ? theme.text.action.primary.default : theme.text.subdued}
                      onMouseUp={() => history()?.status === "error" ? retryHistory() : void pageHistory()}
                    >{historyLabel()}</text>
                  </box>
                </Show>
                <Show when={blockedQuestion()}>
                  {(question) => (
                    <SubagentBlockedSurface
                      title={session()?.title ?? "Subagent"}
                      body={blockedBody()}
                      activity={blockedActivity()}
                      blockedAt={currentTask()?.question?.time}
                      question={question()}
                    />
                  )}
                </Show>
                <For each={mountedRows()}>
                  {(row, index) => (
                    <>
                      <SessionRowView
                        row={row}
                        message={(messageID) => data.session.message.get(route.sessionID, messageID)}
                        activeSkills={activeSkills}
                        compaction={(jobID) => data.session.compaction.get(route.sessionID, jobID)}
                        history={() => data.session.compaction.history(route.sessionID)}
                        assistantIdentity={assistantIdentity()}
                        hideSubagentTools={!session()?.parentID}
                        boundaryID={mountedBoundaries()[index()]}
                        findActiveMatch={activeFindMatch}
                        width={contentWidth()}
                        hidden={!!blockedQuestion()}
                        running={data.session.status(route.sessionID) === "running"}
                        guardrail={(requestID) => setGuardrailReview(requestID)}
                        subagent={(sessionID) => navigate({ type: "session", sessionID })}
                      />
                      <Show when={capturedAnchors().get(row)}>
                        {(capture) => (
                          <box width="100%" marginTop={1} flexShrink={0} visible={!blockedQuestion()}>
                            <FileChangeBlock
                              files={capture().files}
                              label="Captured changes"
                              collapsed
                              incomplete={!!capture().hydration}
                              loading={capture().hydration?.loading && capture().files.length > 0}
                            />
                            <Show when={(capture().hydration?.loading && capture().files.length === 0) || (capture().hydration?.failed ?? 0) > 0 || capture().hydration?.error}>
                              <box paddingLeft={8} flexDirection="column">
                                <text
                                  fg={capture().hydration?.loading && !capture().hydration?.failed ? theme.text.subdued : theme.text.feedback.warning.default}
                                >
                                  {capture().hydration?.loading && !capture().hydration?.failed
                                    ? "Child changes loading…"
                                    : (capture().hydration?.failed ?? 0) > 0
                                      ? `${capture().hydration?.failed} ${capture().hydration?.failed === 1 ? "child" : "children"} unavailable`
                                      : "Child membership unavailable"}
                                </text>
                                <Show when={capture().hydration?.error}>
                                  <text fg={theme.text.subdued}>{capture().hydration?.error}</text>
                                  <text
                                    fg={theme.text.action.primary.default}
                                    onMouseUp={() => capturedChildren.retry(capture().children)}
                                  >
                                    Retry child changes
                                  </text>
                                </Show>
                              </box>
                            </Show>
                          </box>
                        )}
                      </Show>
                    </>
                  )}
                </For>
                <Show when={!blockedQuestion() && liveTail()}>
                  {(label) => (
                    <box id="session-live-tail" paddingLeft={1} marginTop={1} flexShrink={0}>
                      <Spinner color={theme.text.subdued} frames={DOT_TRAIL_FRAMES} interval={160}>{label()}</Spinner>
                    </box>
                  )}
                </Show>
                <BackgroundToolHint messages={messages()} />
                <Show when={mountedEnd() < rows.length}>
                  <text fg={theme.text.subdued} onMouseUp={() => void pageHistory("newer")}>Newer loaded history available</text>
                </Show>
                <Show when={subagent()}>
                  <SubagentTodos sessionID={route.sessionID} />
                </Show>
                <Show when={session()?.revert?.messageID}>
                  <RevertMessage
                    count={
                      messages().filter(
                        (message) => message.id >= session()!.revert!.messageID && message.type === "user",
                      ).length
                    }
                    files={session()!.revert!.files ?? []}
                  />
                </Show>
                <Show when={navigationSlack()}>
                  {(height) => <box id={NAVIGATION_SLACK_ID} height={height()} flexShrink={0} />}
                </Show>
              </scrollbox>
            </box>
            <box
              flexShrink={0}
              maxHeight={activeGuardrailRequest() || permissions().length > 0 ? "100%" : undefined}
              minHeight={0}
              paddingBottom={
                disabled() || (projectsTabActive() && dimensions().height <= 24)
                  ? 0
                  : Math.max(1, Math.min(4, Math.floor(dimensions().height / 16)))
              }
            >
              <Show when={findOpen()}>
                <box flexDirection="row" alignItems="center" paddingLeft={3} paddingRight={3} gap={1} flexShrink={0}>
                  <text fg={theme.text.label}>Find</text>
                  <input
                    ref={(value: InputRenderable) => {
                      findInput = value
                      value.traits = { status: "FILTER" }
                    }}
                    onInput={(value) => {
                      setFindQuery(value)
                      const first = findMatches()[0]
                      setFindMatchKey(first ? findMatchID(first) : "")
                      const match = findMatches()[0]
                      if (match && scroll.getRenderable(match.messageID)) jumpToResidentMessage(match.messageID)
                    }}
                    onSubmit={() => moveFind(1)}
                    onKeyDown={(event) => {
                      const key = event.name.toLowerCase()
                      if (key === "escape") {
                        event.preventDefault()
                        closeFind()
                      }
                    }}
                    placeholder="Find in loaded history"
                    placeholderColor={theme.text.subdued}
                    textColor={theme.text.formfield.default}
                    focusedTextColor={theme.text.formfield.default}
                    cursorColor={theme.text.feedback.info.default}
                    focusedBackgroundColor="transparent"
                    flexGrow={1}
                  />
                  <text fg={theme.text.subdued}>{findMatches().length ? `${findIndex() + 1} of ${findMatches().length}` : findQuery() ? "No matches" : ""}</text>
                  <text fg={theme.text.subdued}>enter/↓ next · shift+enter/↑ previous · esc close</text>
                </box>
              </Show>
              <PluginSlot name="session.composer.top" input={{ sessionID: route.sessionID }} />
              <Show when={answeringChild() ?? waitingChild()}>{(task) => <SubagentQuestionNotice
                task={task()}
                answering={Boolean(answeringChild()) && !disabled() && !composer.open}
                stale={Boolean(answeringChild() && (childAnswer()?.state !== "waiting" || childAnswer()?.question?.id !== task().question?.id))}
                onAnswer={!disabled() && !answeringChild() ? () => answerChild(task()) : undefined}
              />}</Show>
              <Show when={blockedReason()}>
                {(reason) => (
                  <box paddingLeft={1} flexShrink={0}>
                    <text fg={theme.text.subdued}>{reason()}</text>
                  </box>
                )}
              </Show>
              <Show when={!blockedReason() && queuedNotice()}>
                {(notice) => (
                  <box paddingLeft={1} flexShrink={0}>
                    <text fg={theme.text.subdued}>{notice()}</text>
                  </box>
                )}
              </Show>
              <Show when={!btw()}><Composer
                sessionID={route.sessionID}
                open={composer.open}
                defaultTab={composer.tab}
                tabRequest={composer.request}
                onActiveTab={setComposerTab}
                projects={projectOwner() && coordination ? {
                  project: projectOwner()!.project,
                  currentSessionID: route.sessionID,
                  sessions: coordination.sessions,
                  service: coordination.service,
                  now: projectNow,
                  loadedAt: coordination.loadedAt,
                  onOpen: openProjectSession,
                  onSettings: openProjectSettings,
                } : undefined}
                onClose={() => setComposer("open", false)}
                onSubagentAnswer={!subagent() ? answerChild : undefined}
                prompt={composer.open && !disabled() && !answeringChild() ? <SessionPrompt /> : undefined}
              /></Show>
              <ReviewBox
                items={reviewItems()}
                currentSessionID={route.sessionID}
                deferred={autonomy()?.effective?.deferred ?? false}
                activeItemID={reviewActiveID()}
                pendingItemID={reviewPendingID()}
                failed={reviewFailed}
                onOpen={(item) => setReviewActiveID(item.itemID)}
                onJump={(sessionID) => navigate({ type: "session", sessionID })}
                onDismiss={dismissReview}
                onFocusChange={setReviewFocused}
              />
              <Switch>
                <Match when={activeGuardrailRequest()}>{(request) => <GuardrailPrompt request={request()} guardrailsMode={autonomy()?.effective?.guardrails} onClosed={() => data.session.guardrail.remove(route.sessionID, request().id)} onRetried={() => void data.session.guardrail.refresh(route.sessionID).catch(() => undefined)} />}</Match>
                <Match when={permissions().length > 0}>
                  <Show when={permissions()[0]?.id} keyed>
                    {(_) => {
                      const request = permissions()[0]
                      return request ? (
                        <PermissionPrompt request={request} directory={session()?.location.directory} />
                      ) : null
                    }}
                  </Show>
                </Match>
                <Match when={forms().length > 0}>
                  <Show when={forms()[0]?.id} keyed>
                    {(_) => {
                      const form = forms()[0]
                      return form ? <FormPrompt form={form} /> : null
                    }}
                  </Show>
                </Match>
                <Match when={blockedQuestion()}>
                  <Show when={currentTask()?.question?.id} keyed>
                    {(_) => <SubagentAnswerComposer task={currentTask()!} />}
                  </Show>
                </Match>
                <Match when={reviewActive()}>
                  {(item) => (
                    <ReviewItemEditor
                      item={item()}
                      disabled={reviewPendingID() !== undefined || reviewFailed[item().itemID] !== undefined}
                      error={reviewFailed[item().itemID]}
                      onDecide={decideReview}
                      onClose={() => setReviewActiveID(undefined)}
                    />
                  )}
                </Match>
                <Match when={session()?.parentID && !btw()}>{null}</Match>
                <Match when={!disabled() && !composer.open}>
                  <SessionPrompt visible={!answeringChild()} />
                </Match>
              </Switch>
              <Show when={answeringChild()?.question?.id} keyed>
                {(questionID) => {
                  const childID = answeringChild()!.sessionID
                  const close = () => {
                    if (answeringChild()?.sessionID === childID && answeringChild()?.question?.id === questionID)
                      setAnsweringChild(undefined)
                  }
                  return <SubagentAnswerComposer
                    task={childAnswer()!}
                    enabled={!disabled() && !composer.open}
                    onClose={close}
                    onAnswered={close}
                  />
                }}
              </Show>
              <Show when={subagent() && !blockedQuestion() && !disabled() && !reviewActive() && !answeringChild()}>
                <SubagentEconomicsSurface economics={economics()} />
              </Show>
            </box>
            </Show>
        </box>
        <Show when={contextReady() && sidebarVisible()}>
          <Switch>
            <Match when={wide()}>
              <Sidebar sessionID={route.sessionID} autonomy={autonomy()} />
            </Match>
            <Match when={!wide()}>
              <box
                position="absolute"
                top={0}
                left={0}
                right={0}
                bottom={0}
                alignItems="flex-end"
                backgroundColor={RGBA.fromInts(0, 0, 0, 70)}
              >
                <Sidebar sessionID={route.sessionID} autonomy={autonomy()} />
              </box>
            </Match>
          </Switch>
        </Show>
      </box>
      <Switch>
        <Match when={btw() && parentID()}>
          {(id) => <BtwFooter sessionID={route.sessionID} parentID={id()} autonomy={autonomy()} onOpenApproval={openApprovalSettings} />}
        </Match>
        <Match when={subagent()}>
          <SubagentFooter reviewing={disabled()} autonomy={autonomy()} onOpenApproval={openApprovalSettings} project={projectOwner()} onProjectIdentity={openProjectIdentity} onProjectTab={openProjectsTab} />
        </Match>
        <Match when={true}>
          <Footer
            branch={branch()}
            sessionID={route.sessionID}
            autonomy={autonomy()}
            project={projectOwner()}
            swarm={swarmAvailable()}
            onOpenApproval={openApprovalSettings}
            onProjectIdentity={openProjectIdentity}
            onProjectTab={openProjectsTab}
          />
        </Match>
      </Switch>
    </context.Provider>
  )

  function SessionPrompt(props: { visible?: boolean }) {
    return (
      <pluginRuntime.Slot
        name="session_prompt"
        mode="replace"
        session_id={route.sessionID}
        visible={props.visible !== false}
        disabled={props.visible === false}
        on_submit={toBottom}
        ref={bind}
      >
        <Prompt
          visible={props.visible !== false}
          focusBlocked={reviewFocused() || projectsTabActive()}
          projectMember={projectOwner()?.role === "member"}
          ref={bind}
          disabled={props.visible === false}
          submitDisabled={!sessionReady()}
          onSubmit={toBottom}
          sessionID={route.sessionID}
          branch={branch()}
          autonomy={autonomy()}
          onAutonomyUpdated={(sessionID, state) => {
            if (sessionID !== route.sessionID) return
            autonomyRefresh.invalidate()
            acceptAutonomy(sessionID, state)
          }}
          inset={{ left: 3, right: 4 }}
          placeholders={btw() ? { normal: ["Message BTW…"] } : undefined}
          right={<pluginRuntime.Slot name="session_prompt_right" session_id={route.sessionID} />}
        />
      </pluginRuntime.Slot>
    )
  }
}

export function SessionMemoryCommand(props: { sessionID: string }) {
  const dialog = useDialog()
  Keymap.createLayer(() => ({
    mode: "global",
    commands: [
      {
        title: "Session memory",
        id: "session.memory",
        group: "Session",
        bind: false,
        palette: true,
        run: () => dialog.replace(() => <DialogSessionMemory sessionID={props.sessionID} />),
      },
    ],
  }))
  return null
}

export function DialogSessionMemory(props: { sessionID: string }) {
  const data = useData()
  const dialog = useDialog()
  const { theme } = useTheme()
  const [memory, setMemory] = createSignal<DataSessionMemoryEstimate>()
  const refresh = () => setMemory(data.session.message.memory(props.sessionID))
  onMount(() => {
    dialog.setSize("large")
    refresh()
  })
  return (
    <DialogSelect
      title="Session memory"
      options={[]}
      renderFilter={false}
      locked
      bindings={[
        { bind: "r", title: "Refresh memory", group: "Dialog", run: refresh },
        { bind: "escape", title: "Close memory", group: "Dialog", run: () => dialog.clear() },
        { bind: "q", title: "Close memory", group: "Dialog", run: () => dialog.clear() },
      ]}
      emptyView={
        <box height={20} paddingLeft={4} paddingRight={4} paddingTop={1} flexDirection="column" flexShrink={0}>
          <For each={memory() ? sessionMemoryLines(memory()!) : []}>
            {(line, index) => (
              <text
                wrapMode="none"
                fg={index() === 0 || index() === 4 ? theme.text.default : theme.text.subdued}
                attributes={index() === 0 || index() === 4 ? TextAttributes.BOLD : undefined}
              >
                {line}
              </text>
            )}
          </For>
        </box>
      }
    />
  )
}

export function SessionRowView(props: {
  row: SessionRow
  message: (messageID: string) => SessionMessageInfo | undefined
  activeSkills?: () => ReadonlySet<string>
  compaction?: (jobID: string) => DataSessionCompactionLifecycle | undefined
  history?: () => CompactionHistory | undefined
  assistantIdentity?: { label: string; subagent: boolean }
  hideSubagentTools?: boolean
  boundaryID?: string
  width?: number
  hidden?: boolean
  running?: boolean
  guardrail?: (requestID: string) => void
  subagent?: (sessionID: string) => void
  findActiveMatch?: () => { messageID: string; partID: string } | undefined
}) {
  // Rows can outlive a session eviction for one reactive frame. Resolve every message-backed row
  // before mounting its component so stale refs consume no space.
  const visible = createMemo(() => {
    const row = props.row
    if (row.type === "message") {
      const message = props.message(row.messageID)
      if (message?.type === "compaction") return compactionMessageTranscriptVisible(message)
      return message !== undefined
    }
    if (row.type === "compaction") {
      const lifecycle = props.compaction?.(row.jobID)
      return lifecycle !== undefined && compactionTranscriptVisible(lifecycle)
    }
    if (row.type === "assistant-footer") return props.message(row.messageID)?.type === "assistant"
    if (row.type === "part") {
      const message = props.message(row.ref.messageID)
      if (message?.type !== "assistant") return false
      const content = resolvePart(message, row.ref.partID)
      if (content?.type === "text" && content.breaks?.length) return textSlice(content, row.ref.start).text.trim() !== ""
      return (
        content !== undefined &&
        (content.type !== "tool" || transcriptToolPartVisible(content, props.activeSkills?.(), props.hideSubagentTools))
      )
    }
    if (row.type === "group") {
      const refs = row.kind === "exploration" ? [...row.refs, ...row.pending] : row.refs
      return refs.some((ref) => {
        const message = props.message(ref.messageID)
        if (message?.type !== "assistant") return false
        const part = resolvePart(message, ref.partID)
        if (row.kind === "reasoning") return part?.type === "reasoning" && Boolean(reasoningContent(part))
        return part?.type === "tool" && transcriptToolPartVisible(part, props.activeSkills?.(), props.hideSubagentTools)
      })
    }
    return true
  })
  return (
    <Show when={visible()}>
      <box id={props.boundaryID} width="100%" marginTop={1} flexShrink={0} visible={!props.hidden}>
        <Switch>
          <Match when={props.row.type === "message" ? props.row : undefined}>
            {(row) => (
              <Show when={props.message(row().messageID)}>
                {(message) => <SessionMessageView message={message()} findActive={props.findActiveMatch?.()?.messageID === message().id && props.findActiveMatch?.()?.partID === "message"} />}
              </Show>
            )}
          </Match>
          <Match when={props.row.type === "compaction" ? props.row : undefined}>
            {(row) => (
              <Show when={props.compaction?.(row().jobID)}>
                {(item) => <CompactionLifecycleMessage lifecycle={item()} history={props.history?.()} />}
              </Show>
            )}
          </Match>
          <Match when={props.row.type === "recall" ? props.row : undefined}>
            {(row) => <SessionRecallRow entry={row().entry} width={props.width} />}
          </Match>
          <Match when={props.row.type === "lifecycle" ? props.row : undefined}>
            {(row) => <SessionLifecycleRow entry={row().entry} width={props.width} />}
          </Match>
          <Match
            when={
              props.row.type === "guardrail" || props.row.type === "subagent" || props.row.type === "task"
                ? props.row
                : undefined
            }
          >
            {(row) => (
              <SessionActivityRow
                row={row()}
                running={props.running === true}
                width={props.width}
                onGuardrail={(requestID) => props.guardrail?.(requestID)}
                onSubagent={(sessionID) => props.subagent?.(sessionID)}
              />
            )}
          </Match>
          <Match when={props.row.type === "part" ? props.row : undefined}>
            {(row) => (
              <SessionPartView
                partRef={row().ref}
                message={props.message}
                assistantIdentity={props.assistantIdentity}
                findActive={props.findActiveMatch?.()?.messageID === row().ref.messageID && props.findActiveMatch?.()?.partID === row().ref.partID}
              />
            )}
          </Match>
          <Match when={props.row.type === "group" && props.row.kind === "reasoning" ? props.row : undefined}>
            {(row) => (
              <SessionReasoningGroupView
                refs={row().refs}
                completed={row().completed}
                message={props.message}
                subagent={props.assistantIdentity?.subagent}
              />
            )}
          </Match>
          <Match when={props.row.type === "group" && props.row.kind === "exploration" ? props.row : undefined}>
            {(row) => (
              <SessionGroupView
                refs={row().refs}
                pending={row().pending}
                completed={row().completed}
                message={props.message}
                activeSkills={props.activeSkills}
                hideSubagentTools={props.hideSubagentTools}
              />
            )}
          </Match>
          <Match when={props.row.type === "assistant-footer" ? props.row : undefined}>
            {(row) => (
              <Show when={props.message(row().messageID)}>
                {(message) => (
                  <Show when={message().type === "assistant"}>
                    <AssistantFooter message={message() as SessionMessageAssistant} />
                  </Show>
                )}
              </Show>
            )}
          </Match>
        </Switch>
      </box>
    </Show>
  )
}

function BackgroundToolHint(props: { messages: SessionMessageInfo[] }) {
  const { theme } = useTheme()
  const shortcut = Keymap.useShortcut("session.background")
  const visible = createMemo(() => {
    const current = props.messages.findLast(
      (message): message is SessionMessageAssistant => message.type === "assistant" && !message.time.completed,
    )
    return (
      current?.content.some((part) => {
        if (part.type !== "tool" || part.state.status !== "running") return false
        const display = toolDisplay(part.name)
        return display === "shell" || display === "subagent"
      }) ?? false
    )
  })
  return (
    <Show when={visible() && shortcut()}>
      {(value) => (
        <box marginTop={1} paddingLeft={3} flexShrink={0}>
          <text fg={theme.text.subdued}>
            Press <span style={{ fg: theme.text.default }}>{value()}</span> to move running work to the background
          </text>
        </box>
      )}
    </Show>
  )
}

function SessionMessageView(props: { message: SessionMessageInfo; findActive?: boolean }) {
  return (
    <Switch>
      <Match when={props.message.type === "user"}>
        <UserMessage message={props.message as SessionMessageUser} findActive={props.findActive} />
      </Match>
      <Match when={props.message.type === "shell"}>
        <ShellMessage message={props.message as Extract<SessionMessageInfo, { type: "shell" }>} />
      </Match>
      <Match when={props.message.type === "agent-switched" || props.message.type === "model-switched"}>
        <SessionSwitchMessage message={props.message} />
      </Match>
      <Match
        when={props.message.type === "system" || props.message.type === "synthetic" || props.message.type === "skill"}
      >
        <Show when={props.message.type === "skill"} fallback={<SessionNoticeMessage message={props.message} />}>
          <SessionSkillMessage message={props.message as Extract<SessionMessageInfo, { type: "skill" }>} />
        </Show>
      </Match>
      <Match when={props.message.type === "compaction"}>
        <CompactionMessage message={props.message as Extract<SessionMessageInfo, { type: "compaction" }>} />
      </Match>
    </Switch>
  )
}

function SessionPartView(props: {
  partRef: PartRef
  message: (messageID: string) => SessionMessageInfo | undefined
  assistantIdentity?: { label: string; subagent: boolean }
  findActive?: boolean
}) {
  const message = createMemo(() => props.message(props.partRef.messageID))
  const part = createMemo(() => {
    const item = message()
    if (item?.type !== "assistant") return
    return resolvePart(item, props.partRef.partID)
  })
  const slice = createMemo(() => {
    const item = part()
    return item?.type === "text" ? textSlice(item, props.partRef.start) : undefined
  })
  const streaming = createMemo(() => {
    const item = message()
    return item?.type === "assistant" && item.time.completed === undefined && slice()?.tail !== false
  })
  return (
    <Show when={part()}>
      {(item) => (
        <Switch>
          <Match when={item().type === "text"}>
            <TextPart
              part={{ ...(item() as SessionMessageAssistantText), text: slice()?.text ?? "" }}
              last={false}
              streaming={streaming()}
              findActive={props.findActive}
              identity={props.partRef.partID === "text:0" && !props.partRef.start ? props.assistantIdentity : undefined}
              subagent={props.assistantIdentity?.subagent}
              index={Number(props.partRef.partID.split(":")[1])}
            />
          </Match>
          <Match when={item().type === "reasoning"}>
            <ReasoningPart
              part={item() as SessionMessageAssistantReasoning}
              message={message() as SessionMessageAssistant}
              last={false}
              subagent={props.assistantIdentity?.subagent}
            />
          </Match>
          <Match when={item().type === "tool"}>
            <ToolPart part={item() as SessionMessageAssistantTool} findActive={props.findActive} />
          </Match>
        </Switch>
      )}
    </Show>
  )
}

function SessionReasoningGroupView(props: {
  refs: PartRef[]
  completed: boolean
  message: (messageID: string) => SessionMessageInfo | undefined
  subagent?: boolean
}) {
  const ctx = use()
  const { theme, syntax } = useTheme()
  const renderer = useRenderer()
  const [expanded, setExpanded] = createSignal(false)
  const [hover, setHover] = createSignal(false)
  const parts = createMemo(() =>
    props.refs.flatMap((ref) => {
      const message = props.message(ref.messageID)
      if (message?.type !== "assistant") return []
      const part = resolvePart(message, ref.partID)
      if (part?.type !== "reasoning" || !reasoningContent(part)) return []
      return [{ message, part }]
    }),
  )
  const latest = createMemo((previous: string | null) => {
    const item = parts().at(-1)
    if (!item) return previous
    const title = reasoningSummary(reasoningContent(item.part)).title
    if (title) return title
    if (item.part.time?.completed !== undefined || item.message.time.completed !== undefined) return null
    return previous
  }, null)
  const thought = createMemo(() => {
    if (props.subagent)
      return parts()
        .map((item) => reasoningContent(item.part))
        .join(" ")
    return latest()
  })
  const duration = createMemo(() =>
    parts().reduce((total, item) => {
      const start = item.part.time?.created
      const end = item.part.time?.completed
      return total + (start === undefined || end === undefined ? 0 : Math.max(0, end - start))
    }, 0),
  )

  return (
    <Show when={parts().length > 0}>
      <Show
        when={ctx.thinkingMode() === "hide"}
        fallback={<For each={props.refs}>{(ref) => <SessionPartView partRef={ref} message={props.message} />}</For>}
      >
        <box flexDirection="column" flexShrink={0}>
          <InlineToolRow
            icon={expanded() ? "-" : "+"}
            color={hover() || expanded() ? theme.text.default : theme.text.subdued}
            complete={props.completed}
            pending={latest() ? `Thinking: ${latest()}` : "Thinking"}
            spinner={!props.completed}
            status={
              props.completed && duration() ? (
                <text flexShrink={0} fg={theme.text.subdued}>
                  {Locale.duration(duration())}
                </text>
              ) : undefined
            }
            onMouseOver={() => setHover(true)}
            onMouseOut={() => setHover(false)}
            onMouseUp={() => {
              if (renderer.getSelection()?.getSelectedText()) return
              setExpanded((value) => !value)
            }}
          >
            {props.completed ? "Thought" : latest() ? `Thinking: ${latest()}` : "Thinking"}
            <Show when={props.completed && !expanded() && thought()}>: {thought()}</Show>
            <Show when={props.completed && parts().length > 1}> · {parts().length} steps</Show>
          </InlineToolRow>
          <Show when={expanded()}>
            <box paddingLeft={8}>
              <For each={props.refs}>
                {(ref) => {
                  const message = createMemo(() => {
                    const item = props.message(ref.messageID)
                    return item?.type === "assistant" ? item : undefined
                  })
                  const part = createMemo(() => {
                    const item = message()
                    if (!item) return undefined
                    const part = resolvePart(item, ref.partID)
                    return part?.type === "reasoning" ? part : undefined
                  })
                  const content = createMemo(() => {
                    const item = part()
                    return item ? reasoningContent(item) : ""
                  })
                  return (
                    <Show when={content()}>
                      <box marginTop={1}>
                        <box
                          border={["left"]}
                          customBorderChars={SplitBorder.customBorderChars}
                          borderColor={theme.raise(theme.background.surface.offset)}
                          paddingLeft={1}
                        >
                          <code
                            filetype="markdown"
                            drawUnstyledText={false}
                            streaming={part()?.time?.completed === undefined && message()?.time.completed === undefined}
                            syntaxStyle={syntax()}
                            content={content()}
                            conceal={true}
                            fg={theme.text.subdued}
                          />
                        </box>
                      </box>
                    </Show>
                  )
                }}
              </For>
            </box>
          </Show>
        </box>
      </Show>
    </Show>
  )
}

function SessionGroupView(props: {
  refs: PartRef[]
  pending: PartRef[]
  completed: boolean
  message: (messageID: string) => SessionMessageInfo | undefined
  activeSkills?: () => ReadonlySet<string>
  hideSubagentTools?: boolean
}) {
  const { theme } = useTheme()
  const ctx = use()
  const renderer = useRenderer()
  const [expanded, setExpanded] = createSignal(false)
  const [hover, setHover] = createSignal(false)
  const parts = (refs: PartRef[]) =>
    refs.flatMap((ref) => {
      const message = props.message(ref.messageID)
      if (message?.type !== "assistant") return []
      const part = resolvePart(message, ref.partID)
      if (part?.type !== "tool" || !transcriptToolPartVisible(part, props.activeSkills?.(), props.hideSubagentTools)) return []
      return [part]
    })
  const grouped = createMemo(() => parts(props.refs))
  const pending = createMemo(() => parts(props.pending))
  const lifecycle = createMemo(() => groupedToolLifecycle([...grouped(), ...pending()]))
  const lifecyclePresentation = createMemo(() => toolLifecyclePresentation(lifecycle()))
  const active = createMemo(() => lifecycle().status === "streaming" || lifecycle().status === "running")
  const singleGrep = createMemo(() => {
    const part = grouped().length === 1 && pending().length === 0 && props.completed ? grouped()[0] : undefined
    if (part?.name.toLowerCase() !== "grep" || part.state.status !== "completed") return undefined
    const input = typeof part.state.input === "string" ? {} : part.state.input
    const pattern = stringValue(input.pattern)
    const matches = finiteNumber(toolDisplayMetadata(part.state).matches)
    if (!pattern || matches === undefined) return undefined
    return { pattern, matches, part }
  })
  const label = createMemo(() => {
    const count = grouped().length + pending().length
    return `${active() ? "Exploring" : "Explored"} — ${count} ${count === 1 ? "search" : "searches"}`
  })
  return (
    <Show when={grouped().length > 0 || pending().length > 0}>
      <Show
        when={singleGrep()}
        fallback={
          <Show
            when={ctx.groupExploration()}
            fallback={<For each={[...grouped(), ...pending()]}>{(part) => <ToolPart part={part} />}</For>}
          >
            <Show when={grouped().length > 0}>
              <InlineToolRow
                icon={active() ? "✱" : "→"}
                color={hover() ? theme.text.default : theme.text.subdued}
                complete={!active()}
                pending={label()}
                spinner={active()}
                failed={lifecyclePresentation().variant === "error"}
                warning={lifecyclePresentation().variant === "warning"}
                status={<ToolLifecycleStatus lifecycle={lifecycle()} />}
                onMouseOver={() => setHover(true)}
                onMouseOut={() => setHover(false)}
                onMouseUp={() => {
                  if (renderer.getSelection()?.getSelectedText()) return
                  setExpanded((value) => !value)
                }}
              >
                {label()}
              </InlineToolRow>
            </Show>
            <Show when={expanded() && grouped().length > 0}>
              <For each={grouped()}>{(part) => <ToolPart part={part} nested />}</For>
            </Show>
            <For each={pending()}>{(part) => <ToolPart part={part} />}</For>
          </Show>
        }
      >
        {(grep) => (
          <SessionToolActivityRow
            tool="grep"
            detail={`"${grep().pattern}"`}
            lifecycle={toolLifecycle(grep().part, {
              summary: `${grep().matches} ${grep().matches === 1 ? "match" : "matches"}`,
            })}
            width={ctx.width}
          />
        )}
      </Show>
    </Show>
  )
}

function AssistantFooter(props: { message: SessionMessageAssistant }) {
  const ctx = use()
  const local = useLocal()
  const { theme } = useTheme().contextual("elevated")
  const modelName = (ref: SessionMessageAssistant["model"]) =>
    ctx.models().find((model) => model.providerID === ref.providerID && model.id === ref.id)?.name ??
    `${ref.providerID}/${ref.id}`
  const model = createMemo(() => modelName(props.message.model))
  const duration = createMemo(() =>
    props.message.time.completed ? props.message.time.completed - props.message.time.created : 0,
  )
  const interrupted = createMemo(() => props.message.error?.message === "Step interrupted")
  const providerError = createMemo(() => Boolean(props.message.error && !interrupted()))
  return (
    <>
      <Show when={providerError()}>
        <box paddingLeft={3} flexDirection="column">
          <text fg={theme.text.feedback.error.default}>{Locale.titlecase(props.message.agent)}</text>
          <text fg={theme.text.feedback.error.default}>{safeProviderErrorMessage(props.message.error)}</text>
        </box>
      </Show>
      <For each={props.message.reroutes ?? []}>
        {(reroute) => (
          <box paddingLeft={3} marginTop={1}>
            <text fg={theme.text.feedback.warning.default}>
              ↪ Switched from {modelName(reroute.from)} to {modelName(reroute.model)}:{" "}
              {safeProviderErrorMessage(reroute.error)}
            </text>
          </box>
        )}
      </For>
      <AssistantRetry retry={props.message.retry} />
      <box paddingLeft={3} marginTop={providerError() ? 1 : 0}>
        <text>
          <Show when={!providerError()}>
            <span style={{ fg: props.message.error ? theme.text.subdued : local.agent.color(props.message.agent) }}>
              {Locale.titlecase(props.message.agent)}
            </span>
          </Show>
          <Show when={providerError()}>
            <span style={{ fg: theme.text.subdued }}>{model()}</span>
          </Show>
          <Show when={!providerError()}>
            <span style={{ fg: theme.text.subdued }}> · {model()}</span>
          </Show>
          <Show when={duration()}>
            <span style={{ fg: theme.text.subdued }}> · {Locale.duration(duration())}</span>
          </Show>
          <Show when={interrupted()}>
            <span style={{ fg: theme.text.subdued }}> · interrupted</span>
          </Show>
        </text>
      </box>
    </>
  )
}

function SessionSwitchMessage(props: { message: SessionMessageInfo }) {
  const ctx = use()
  const { theme } = useTheme()
  const text = () => {
    if (props.message.type === "agent-switched") return `Switched agent to ${props.message.agent}`
    if (props.message.type === "model-switched")
      return switchLabel(props.message.model, ctx.models(), props.message.previous)
    return ""
  }
  return (
    <box paddingLeft={3}>
      <text fg={theme.text.subdued}>{text()}</text>
    </box>
  )
}

function SessionNoticeMessage(props: { message: SessionMessageInfo }) {
  const ctx = use()
  const { theme } = useTheme()
  const route = useRoute()
  const projectNotice = () => projectNotification(props.message.metadata)
  const metadata = () => (props.message.type === "synthetic" ? props.message.metadata : undefined)
  const peer = () => dotsPeerAttribution(metadata())
  const source = () => stringValue(metadata()?.source)
  const contextSource = () => stringValue(props.message.metadata?.contextSource)
  const goalSteer = () => props.message.type === "synthetic" && recordValue(metadata()?.autonomy)?.goal === true
  const subagentNotification = () => source() === "subagent_notification"
  const completion = () => source() === "subagent" || source() === "shell"
  const state = () => stringValue(metadata()?.state)
  const actor = () => (source() === "shell" ? "Shell" : Locale.titlecase(stringValue(metadata()?.agent) ?? "Subagent"))
  const text = () => {
    if (props.message.type === "system") return props.message.text
    if (props.message.type === "synthetic")
      return props.message.metadata?.contextSource === "team-view" ? props.message.text : props.message.description ?? ""
    return ""
  }
  const dotsNotice = createMemo(() => dotsNoticeSummary(props.message))
  const notice = createMemo(() => dotsNotice() ?? noticeSummary(contextSource(), text()))
  const advisory = () => props.message.type === "synthetic" && metadata()?.decisionInputID !== undefined
  const description = () => (source() === "shell" ? text().replace(/\s+/g, " ").trim() : text())
  const status = () => {
    if (state() === "completed") return "finished"
    if (state() === "error") return "failed"
    return state() ?? "finished"
  }
  const notificationStatus = () => {
    const type = stringValue(metadata()?.type)
    if (type === "completed" || type === "failed" || type === "waiting" || type === "resumed") return type
    return "updated"
  }
  const heading = () => `${state() === "completed" ? "↳" : "!"} ${actor()} ${status()}`
  const suffix = () => Locale.truncateWidth(` · ${description()}`, Math.max(0, ctx.width - 3 - stringWidth(heading())))
  const color = () => {
    if (state() === "error") return theme.text.feedback.error.default
    if (state() === "cancelled") return theme.text.feedback.warning.default
    return theme.text.feedback.info.default
  }
  return (
    <Switch>
      <Match when={peer()}>{(sender) => <box border={["top"]} borderColor={theme.border.default} paddingLeft={1} paddingRight={1} marginTop={1}>
        <Show when={Dots.peer(metadata()) || sender().details}>
          <text fg={theme.text.feedback.info.default} wrapMode="word">{escapeTerminalText(sender().label)}</text>
        </Show>
        <text fg={theme.text.default} wrapMode="word">{props.message.type === "synthetic" ? escapeTerminalText(props.message.text) : ""}</text>
      </box>}</Match>
      <Match when={projectNotice()}>{(notice) => <box border={["top"]} borderColor={theme.border.default} paddingLeft={1} paddingRight={1} marginTop={1}>
        <box flexDirection="row"><text fg={notice().event === "failed" ? theme.text.feedback.error.default : notice().event === "escalated" ? theme.text.feedback.warning.default : theme.text.subdued} wrapMode="none" truncate flexGrow={1}>{escapeTerminalText(notice().title)} {projectNoticeLabel(notice())}</text><text fg={theme.text.feedback.info.default} onMouseUp={() => route.navigate({ type: "session", sessionID: notice().sessionID })}>[o] Open</text></box>
        <Show when={notice().excerpt}><text fg={theme.text.subdued} wrapMode="word">{escapeTerminalText(notice().excerpt)}</text></Show>
      </box>}</Match>
      <Match when={goalSteer()}>
        <box paddingLeft={1} paddingRight={1} paddingBottom={1} border={["top"]} borderColor={theme.border.default}>
          <text fg={theme.text.feedback.info.default}><b>Goal · steer</b></text>
          <text fg={theme.text.default} wrapMode="word">
            {props.message.type === "synthetic" ? props.message.text : ""}
          </text>
        </box>
      </Match>
      <Match when={subagentNotification()}>
        <SessionToolActivityRow
          tool="subagent"
          detail=""
          status={notificationStatus()}
          variant="subagent"
          width={ctx.width}
        />
      </Match>
      <Match when={completion()}>
        <box marginLeft={3}>
          <text wrapMode="none">
            <span style={{ fg: color() }}>{heading()}</span>
            <span style={{ fg: theme.text.subdued }}>{suffix()}</span>
          </text>
        </box>
      </Match>
      <Match when={advisory()}>{null}</Match>
      <Match when={true}>
        {/* Session-state and TeamView notices stay in the message store but never render. */}
        <Show when={!isInternalTranscriptEnvelope(props.message)}>
          <Show when={notice()} fallback={<RawNoticeMarkdown content={text()} />}>
            {(summary) => <SummaryNoticeMessage summary={summary()} wrap={dotsNotice() !== undefined} />}
          </Show>
        </Show>
      </Match>
    </Switch>
  )
}

function SummaryNoticeMessage(props: { summary: string; wrap?: boolean }) {
  const ctx = use()
  const { theme } = useTheme()
  return (
    <box flexDirection="column">
      <InlineToolRow icon="◈" color={theme.text.subdued} pending="Notice" complete={true}>
        Notice
      </InlineToolRow>
      <box paddingLeft={3} paddingTop={1}>
        <text fg={theme.text.subdued} wrapMode="word">{props.wrap ? props.summary : Locale.truncateWidth(props.summary, Math.max(0, ctx.width - 5))}</text>
      </box>
    </box>
  )
}

function RawNoticeMarkdown(props: { content: string }) {
  const { theme, syntax } = useTheme()
  return (
    <box flexDirection="column">
      <InlineToolRow icon="◈" color={theme.text.subdued} pending="Notice" complete={true}>
        Notice
      </InlineToolRow>
      <box paddingLeft={3} paddingTop={1}>
        <markdown
          syntaxStyle={syntax()}
          streaming={false}
          internalBlockMode="top-level"
          content={props.content}
          tableOptions={{ style: "grid" }}
          conceal={true}
          fg={theme.markdown.text}
        />
      </box>
    </box>
  )
}

function SessionSkillMessage(props: { message: Extract<SessionMessageInfo, { type: "skill" }> }) {
  const { theme, mode } = useTheme()
  const accent = () => theme.hue.accent[mode() === "light" ? 700 : 200]
  return (
    <>
      <InlineToolRow
        icon="✦"
        color={theme.text.default}
        pending="Loading skill..."
        complete={true}
        status={<StatusBadge color={accent()}>Loaded</StatusBadge>}
      >
        Skill "{props.message.name}"
      </InlineToolRow>
    </>
  )
}

function CompactionMessage(props: { message: Extract<SessionMessageInfo, { type: "compaction" }> }) {
  const message = () => legacyCompaction(props.message)
  const cancelled = () => {
    const current = message()
    return current?.status === "failed" && current.error.type === "aborted"
  }
  return (
    <Show when={message()}>
      {(item) => (
        <CompactionMarker message={item()} cancelled={cancelled()} />
      )}
    </Show>
  )
}

function legacyCompaction(message: Extract<SessionMessageInfo, { type: "compaction" }>) {
  if (!("reason" in message) || !compactionMessageTranscriptVisible(message)) return undefined
  return message
}

function compactTokenCount(tokens: number) {
  if (tokens < 1_000) return Locale.number(tokens)
  return `${Math.round(tokens / 1_000)}k`
}

function compactionLabel(lifecycle: {
  trigger?: string
  status: "pending" | "running" | "completed" | "failed"
  metrics?: { excludedMessages: number; inputTokens: number; retainedTokens: number }
  code?: string
}) {
  if (lifecycle.status === "pending") return "~ compaction pending"
  if (lifecycle.status === "running") {
    if (!lifecycle.trigger) return "~ compacting"
    return `~ compacting · ${lifecycle.trigger}`
  }
  if (lifecycle.status === "completed") {
    if (!lifecycle.metrics) return "~ compacted"
    return `~ compacted · ${lifecycle.metrics.excludedMessages} items excluded · ${compactTokenCount(lifecycle.metrics.inputTokens)} → ${compactTokenCount(lifecycle.metrics.retainedTokens)} tokens`
  }
  if (lifecycle.code === "cancelled") return "~ compaction cancelled"
  if (lifecycle.code === "superseded") return "~ compaction superseded"
  return ""
}

type CompactionHistory = {
  data: readonly { jobID: string; status: "pending" | "running" | "completed" | "failed" }[]
  completedBefore: number
  totalSavedTokens: number
}

function CompactionLifecycleMessage(props: {
  lifecycle: DataSessionCompactionLifecycle
  history?: CompactionHistory
}) {
  const { theme } = useTheme()
  const color = () => theme.text.hint
  const number = createMemo(() => {
    const index = props.history?.data.filter((job) => job.status === "completed").findIndex((job) => job.jobID === props.lifecycle.jobID)
    if (props.history === undefined || index === undefined || index < 0) return undefined
    return props.history.completedBefore + 1 + index
  })
  const reduction = createMemo(() => {
    const metrics = props.lifecycle.metrics
    if (!metrics || metrics.inputTokens === 0) return 0
    return Math.round(((metrics.inputTokens - metrics.retainedTokens) / metrics.inputTokens) * 100)
  })
  const composition = createMemo(() => {
    const metrics = props.lifecycle.metrics
    if (!metrics) return { retained: "", removed: "" }
    return contextCompositionBar(metrics.inputTokens, metrics.retainedTokens)
  })
  return (
    <box paddingLeft={1} flexDirection="column">
      <box flexDirection="row" alignItems="center">
        <box border={["top"]} borderColor={color()} flexGrow={1} />
        <box paddingLeft={1} paddingRight={1}>
          <text fg={color()}>{compactionLabel(props.lifecycle)}</text>
        </box>
        <box border={["top"]} borderColor={color()} flexGrow={1} />
      </box>
      <Show when={props.lifecycle.status === "completed" && props.lifecycle.metrics}>
        {(metrics) => (
          <box paddingLeft={3} paddingTop={1} flexDirection="column">
            <Show when={number() !== undefined}>
              <text fg={theme.text.subdued}>~{compactTokenCount(props.history?.totalSavedTokens ?? 0)} tokens saved total</text>
            </Show>
            <box border width="100%" flexDirection="row" borderColor={theme.border.default}>
              <box flexGrow={Math.max(1, metrics().inputTokens - metrics().retainedTokens)} backgroundColor={theme.text.subdued}>
                <text fg={theme.background.default}>{composition().removed}</text>
              </box>
              <box flexGrow={Math.max(1, metrics().retainedTokens)} backgroundColor={theme.background.surface.offset}>
                <text fg={theme.text.subdued}>{composition().retained}</text>
              </box>
            </box>
            <text fg={theme.text.default}>
              {number() === undefined ? "" : `Compression #${number()} `}(~{compactTokenCount(metrics().inputTokens - metrics().retainedTokens)} tokens removed, {reduction()}% reduction)
            </text>
            <text fg={theme.text.subdued}>Items: {metrics().excludedMessages} messages compressed · {Locale.todayTimeOrDateTime(props.lifecycle.time.created)}</text>
          </box>
        )}
      </Show>
    </box>
  )
}

function CompactionMarker(props: {
  message: Extract<SessionMessageInfo, { type: "compaction"; reason: "auto" | "manual" }>
  cancelled: boolean
}) {
  const { theme } = useTheme()
  const tokenLabel = createMemo(() => {
    const tokens = props.message.status === "completed" && "tokens" in props.message ? props.message.tokens : undefined
    return tokens
      ? `${Locale.number(tokens.input + tokens.output + tokens.reasoning + tokens.cache.read + tokens.cache.write)} tokens`
      : undefined
  })
  const messageLabel = createMemo(() => {
    const messages =
      props.message.status === "completed" && "messages" in props.message ? props.message.messages : undefined
    return messages === undefined ? undefined : `${messages} messages`
  })
  const color = () => theme.text.hint
  return (
    <box paddingLeft={1}>
      <box flexDirection="row" alignItems="center">
        <box border={["top"]} borderColor={color()} flexGrow={1} />
        <box flexDirection="row" gap={1} paddingLeft={1} paddingRight={1}>
          <Switch>
            <Match when={props.message.status === "running"}>
              <CompactionSpinner color={color()} />
            </Match>
          </Switch>
          <text fg={color()}>
            {props.message.status === "completed" ? "~ compacted" : "Compaction"}
            <Show when={messageLabel()}>{(value) => <span> · {value()}</span>}</Show>
            <Show when={tokenLabel()}>{(value) => <span> → {value()}</span>}</Show>
          </text>
          <Show when={props.cancelled}>
            <text fg={color()}>· cancelled</text>
          </Show>
        </box>
        <box border={["top"]} borderColor={color()} flexGrow={1} />
      </box>
    </box>
  )
}

function CompactionSpinner(props: { color: RGBA }) {
  const ctx = use()
  return (
    <Show when={ctx.config.animations ?? true} fallback={<text fg={props.color}>⋯</text>}>
      <spinner frames={SPINNER_FRAMES} interval={80} color={props.color} />
    </Show>
  )
}


function statusLabel(status: "added" | "modified" | "deleted") {
  if (status === "added") return "A"
  if (status === "deleted") return "D"
  return "M"
}

function RevertMessage(props: {
  count: number
  files: ReadonlyArray<{
    readonly file: string
    readonly status: "added" | "modified" | "deleted"
    readonly additions: number
    readonly deletions: number
  }>
}) {
  const ctx = use()
  const { theme } = useTheme().contextual("elevated")
  const route = useRouteData("session")
  const client = useClient()
  const toast = useToast()
  const renderer = useRenderer()
  const [hover, setHover] = createSignal(false)
  const redoKey = Keymap.useShortcut("session.redo")
  return (
    <box
      onMouseOver={() => setHover(true)}
      onMouseOut={() => setHover(false)}
      onMouseUp={() => {
        if (renderer.getSelection()?.getSelectedText()) return
        void (async () => {
          const error = await client.api.session.revert.clear({ sessionID: route.sessionID }).then(
            () => undefined,
            (error) => error,
          )
          if (error) toast.show({ message: errorMessage(error), variant: "error", duration: 5000 })
        })()
      }}
      flexShrink={0}
      marginTop={1}
      border={["left"]}
      customBorderChars={SplitBorder.customBorderChars}
      borderColor={theme.background.default}
    >
      <box
        paddingTop={1}
        paddingBottom={1}
        paddingLeft={2}
        backgroundColor={hover() ? theme.raise(theme.background.default) : theme.background.default}
      >
        <text fg={theme.text.subdued}>
          {props.count} message{props.count === 1 ? "" : "s"} reverted
        </text>
        <Show when={props.files.length > 0}>
          <box paddingTop={1} paddingBottom={1} flexDirection="column">
            <For each={props.files}>
              {(file) => (
                <box flexDirection="row" gap={1} flexShrink={0}>
                  <text fg={theme.text.subdued}>{statusLabel(file.status)}</text>
                  <FilePath
                    value={file.file}
                    maxWidth={Math.max(
                      2,
                      ctx.width -
                        5 -
                        (file.additions > 0 ? stringWidth(`+${file.additions}`) + 1 : 0) -
                        (file.deletions > 0 ? stringWidth(`-${file.deletions}`) + 1 : 0),
                    )}
                    fg={theme.text.default}
                  />
                  <Show when={file.additions > 0}>
                    <text fg={theme.diff.text.added}>+{file.additions}</text>
                  </Show>
                  <Show when={file.deletions > 0}>
                    <text fg={theme.diff.text.removed}>-{file.deletions}</text>
                  </Show>
                </box>
              )}
            </For>
          </box>
        </Show>
        <text fg={theme.text.subdued}>
          <span style={{ fg: theme.text.default }}>{redoKey()}</span> or /redo to restore
        </text>
      </box>
    </box>
  )
}

function ShellMessage(props: { message: Extract<SessionMessageInfo, { type: "shell" }> }) {
  const ctx = use()
  const { theme } = useTheme().contextual("elevated")
  const output = createMemo(() => stripAnsi(props.message.output?.output.trim() ?? ""))
  const warnings = createMemo(() => {
    const value = props.message.metadata?.sandboxWarnings
    return Array.isArray(value) ? value.filter((item): item is string => typeof item === "string") : []
  })
  const lifecycle = createMemo<ToolLifecycleInput>(() => ({
    status: props.message.status === "running" ? "running" : props.message.status === "exited" ? "completed" : "error",
    time: props.message.time,
    failed: props.message.status === "exited" && props.message.exit !== undefined && props.message.exit !== 0,
    cancelled: props.message.status === "killed",
    summary:
      props.message.status === "exited" && props.message.exit !== undefined
        ? `exit ${props.message.exit}`
        : props.message.status === "running"
          ? undefined
          : props.message.status,
  }))

  return (
    <box flexDirection="column">
      <SessionToolActivityRow tool={`$ ${props.message.command}`} detail="" lifecycle={lifecycle()} width={ctx.width} />
      <For each={warnings()}>
        {(warning) => (
          <text paddingLeft={10} fg={theme.text.feedback.warning.default}>
            △ {warning}
          </text>
        )}
      </For>
      <ToolOutput
        output={output()}
        error={
          props.message.status === "timeout" ||
          props.message.status === "memory-limit" ||
          (props.message.status === "exited" && props.message.exit !== undefined && props.message.exit !== 0)
        }
      />
    </box>
  )
}

function UserMessage(props: { message: SessionMessageUser; findActive?: boolean }) {
  const ctx = use()
  const data = useData()
  const send = createMemo(() => data.session.submissions.list(ctx.sessionID).find((entry) => entry.input.promptID === props.message.id), undefined, { equals: false })
  const files = createMemo(() =>
    (send()?.admitted ? projectedPromptInput(props.message).files ?? [] : send()?.input.payload.files ?? projectedPromptInput(props.message).files ?? []).map((file, index) => ({
      ...file,
      mime: props.message.files?.[index]?.mime,
    })),
  )
  const subagent = createMemo(() => Boolean(data.session.get(ctx.sessionID)?.parentID))
  const { theme, mode } = useTheme().contextual("elevated")
  const [hover, setHover] = createSignal(false)
  const dialog = useDialog()
  const renderer = useRenderer()
  const promptRef = usePromptRef()
  const skills = createMemo(() => promptSkillsFromMetadata(props.message.metadata))
  const peer = createMemo(() => {
    const sender = dotsPeerAttribution(props.message.metadata)
    return Dots.peer(props.message.metadata) || sender?.details ? sender : undefined
  })
  const peerWidth = () => Math.max(20, Math.floor(ctx.width * 0.515) - 4)
  // The bubble caps at 51.5% of the transcript width. Yoga clamps a `maxWidth` bubble's height to
  // the container instead of growing with its wrapped content, which silently dropped the
  // remainder of a long prompt. Capping the text's own width keeps the pill silhouette at every
  // width while the bubble still grows to the complete message.
  const intrinsicWidth = createMemo(() => {
    // The bubble draws a border plus one column of padding on each side, so its usable text width
    // is the 51.5% share minus those four columns.
    const cap = Math.max(20, Math.floor(ctx.width * 0.515) - 4)
    const longest = props.message.text
      .split("\n")
      .reduce((widest, line) => Math.max(widest, Math.min(cap, stringWidth(line))), 1)
    return Math.min(cap, longest)
  })
  const content = createMemo(() => segmentPromptSkills(props.message.text, skills()))
  const receipt = createMemo(() => {
    const current = send()
    const pending = data.session.pending.list(ctx.sessionID).find((item) => item.id === props.message.id)
    const pendingUser = pending?.type === "user" ? pending : undefined
    if (current?.state === "attention")
      return {
        glyph: current.phase,
        read: false,
        retry: true,
        sending: false,
        label: undefined,
        reason: current.phase.startsWith("Attachment rejected") || current.phase.startsWith("Attachment upload failed")
          ? current.error
          : undefined,
      }
    if (current && !current.admitted && !current.consumed) return { glyph: "", read: false, retry: false, sending: true, label: undefined, reason: undefined }
    if (current?.consumed || props.message.time.consumed !== undefined) return { glyph: "✓✓", read: true, retry: false, sending: false, label: undefined, reason: undefined }
    if (pendingUser?.delivery === "queue") return { glyph: "✓", read: false, retry: false, sending: false, label: "Queued", reason: undefined }
    return { glyph: "✓", read: false, retry: false, sending: false, label: undefined, reason: undefined }
  })

  return (
    <Show when={props.message.text.trim() || files().length}>
      <box width="100%" alignItems="flex-end" flexDirection="column" marginBottom={subagent() ? 0 : 2}>
        <box
          onMouseOver={() => {
            setHover(true)
          }}
          onMouseOut={() => {
            setHover(false)
          }}
          onMouseUp={() => {
            if (renderer.getSelection()?.getSelectedText()) return
            if (send() && !send()?.admitted) return
            dialog.replace(() => (
              <DialogMessage
                messageID={props.message.id}
                sessionID={ctx.sessionID}
                setPrompt={(value) => promptRef.current?.set(value)}
              />
            ))
          }}
          paddingTop={0}
          paddingBottom={0}
          paddingLeft={1}
          paddingRight={1}
          border
          borderStyle="rounded"
          // The rounded border is drawn in the bubble's own fill colour, so it reads as a pill
          // silhouette rather than an outline around the message.
          borderColor={hover() ? theme.raise(theme.background.surface.offset) : theme.background.surface.offset}
          backgroundColor={
            hover() ? theme.raise(theme.background.surface.offset) : theme.background.surface.offset
          }
          flexDirection="column"
          flexShrink={0}
        >
          <Show when={peer()}>{(sender) => <>
            <text fg={theme.text.feedback.info.default} wrapMode="word" width={peerWidth()}>{escapeTerminalText(sender().label)}</text>
            <Show when={sender().details}>{(details) => <text fg={theme.text.subdued} wrapMode="word" width={peerWidth()}>{escapeTerminalText(details())}</text>}</Show>
          </>}</Show>
          <text wrapMode="word" fg={props.findActive ? theme.text.action.primary.focused : theme.text.default} bg={props.findActive ? theme.background.action.primary.focused : undefined} width={intrinsicWidth()}>
            <For each={content()}>
              {(part) => (
                <Show when={part.type === "skill"} fallback={part.value}>
                  <span style={{ fg: theme.hue.accent[mode() === "light" ? 700 : 200], bold: true }}>
                    {part.value}
                  </span>
                </Show>
              )}
            </For>
          </text>
          <Show when={files().length}>
            <box flexDirection="row" paddingTop={1} gap={1} flexWrap="wrap">
              <For each={files()}>
                {(file) => {
                  const label = file.mime === "application/x-directory" ? "dir" : "file"
                  return (
                    <text fg={theme.text.default}>
                      <span
                        style={{
                          bg: theme.hue.accent[mode() === "light" ? 700 : 200],
                          fg: theme.background.default,
                          bold: true,
                        }}
                      >
                        {` ${label} `}
                      </span>
                      <span style={{ bg: theme.raise(theme.background.default), fg: theme.text.subdued }}>
                        {" "}
                        {file.name ?? file.uri}{" "}
                      </span>
                    </text>
                  )
                }}
              </For>
            </box>
          </Show>
        </box>
        <Show
          when={receipt().sending}
          fallback={
            <text
              id={`session.user-message.receipt.${props.message.id}`}
              wrapMode="none"
              fg={receipt().retry ? theme.text.feedback.error.default : receipt().read ? theme.text.feedback.info.default : theme.text.subdued}
              onMouseUp={() => {
                if (renderer.getSelection()?.getSelectedText()) return
                data.session.submissions.retry(ctx.sessionID, props.message.id)
              }}
            >
              <Show when={receipt().retry} fallback={receipt().label ? `${receipt().glyph} ${receipt().label}` : receipt().glyph}>
                {receipt().glyph.replace(" · Retry send", "")}
                <span style={{ fg: theme.text.action.primary.default }}> · Retry send</span>
              </Show>
            </text>
          }
        >
          <Spinner color={theme.text.subdued} frames={DOT_TRAIL_FRAMES} interval={160} />
        </Show>
        <Show when={receipt().reason}>
          {(reason) => (
            <text
              id={`session.user-message.receipt-reason.${props.message.id}`}
              wrapMode="word"
              width={Math.max(20, ctx.width - 4)}
              fg={theme.text.feedback.error.default}
            >
              {escapeTerminalText(reason())}
            </text>
          )}
        </Show>
      </box>
    </Show>
  )
}

function AssistantRetry(props: { retry: SessionMessageAssistant["retry"] }) {
  const { theme } = useTheme()
  return (
    <Show when={props.retry}>
      {(retry) => (
        <box paddingLeft={3} marginTop={1}>
          <text fg={theme.text.subdued}>
            Retry attempt {retry().attempt} scheduled: {safeProviderErrorMessage(retry().error)}
          </text>
        </box>
      )}
    </Show>
  )
}

function ExplorationSummary(props: { parts: SessionMessageAssistantTool[]; active: boolean }) {
  const { theme } = useTheme()
  const pathFormatter = usePathFormatter()
  const lifecycle = createMemo(() => groupedToolLifecycle(props.parts))
  const lifecyclePresentation = createMemo(() => toolLifecyclePresentation(lifecycle()))
  const active = createMemo(() => lifecycle().status === "streaming" || lifecycle().status === "running")
  const summary = () =>
    `${active() ? "Exploring" : "Explored"} — ${props.parts.length} ${props.parts.length === 1 ? "search" : "searches"}`
  const label = (part: SessionMessageAssistantTool) => {
    const input = typeof part.state.input === "string" ? {} : part.state.input
    const tool = toolDisplay(part.name)
    if (tool === "read") return `Read ${pathFormatter.format(stringValue(input.path))}`
    if (tool === "glob") return `Glob "${stringValue(input.pattern)}"`
    return `Grep "${stringValue(input.pattern)}"`
  }
  return (
    <box flexDirection="column">
      <InlineToolRow
        icon="✱"
        color={theme.text.subdued}
        complete={!active()}
        pending={summary()}
        spinner={active()}
        failed={lifecyclePresentation().variant === "error"}
        warning={lifecyclePresentation().variant === "warning"}
        status={<ToolLifecycleStatus lifecycle={lifecycle()} />}
      >
        {summary()}
      </InlineToolRow>
      <For each={props.parts}>
        {(part, index) => (
          <box paddingLeft={8} flexDirection="column">
            <box flexDirection="row" width="100%">
              <text
                flexShrink={1}
                truncate
                fg={part.state.status === "error" ? theme.text.feedback.error.default : theme.text.subdued}
              >
                {index() === props.parts.length - 1 ? "└" : "├"} {label(part)}
              </text>
              <box flexGrow={1} />
              <ToolLifecycleStatus lifecycle={toolLifecycle(part)} />
            </box>
            <ToolOutput
              output={
                part.state.status === "streaming"
                  ? undefined
                  : part.state.status === "error"
                    ? "Tool failed."
                    : part.state.content
                        .flatMap((content) =>
                          content.type === "text" ? [content.text] : [content.name ?? content.uri],
                        )
                        .join("\n")
              }
              error={part.state.status === "error"}
            />
          </box>
        )}
      </For>
    </box>
  )
}

function ReasoningPart(props: {
  last: boolean
  part: SessionMessageAssistantReasoning
  message: SessionMessageAssistant
  subagent?: boolean
}) {
  const { theme, syntax } = useTheme()
  const ctx = use()
  // Collapsed by default in hide mode: a single line throughout, so the
  // layout never shifts. Click to open the full markdown block, click to close.
  const [expanded, setExpanded] = createSignal(false)

  const content = createMemo(() => reasoningContent(props.part))
  const isDone = createMemo(
    () => props.part.time?.completed !== undefined || props.message.time.completed !== undefined,
  )
  const inMinimal = createMemo(() => ctx.thinkingMode() === "hide")
  const duration = createMemo(() => {
    const end = props.part.time?.completed ?? props.message.time.completed
    const start = props.part.time?.created ?? props.message.time.created
    return end === undefined ? 0 : Math.max(0, end - start)
  })
  const summary = createMemo(() => reasoningSummary(content()))
  const toggle = () => {
    if (!inMinimal()) return
    setExpanded((prev) => !prev)
  }

  return (
    <Show when={content()}>
      <box flexDirection="column" flexShrink={0}>
        <InlineToolRow
          icon={inMinimal() && !expanded() ? "+" : "-"}
          color={theme.text.subdued}
          complete={isDone()}
          pending={summary().title ? `Thinking: ${summary().title}` : "Thinking"}
          spinner={!isDone()}
          status={
            isDone() && duration() ? (
              <text flexShrink={0} fg={theme.text.subdued}>
                {Locale.duration(duration())}
              </text>
            ) : undefined
          }
          onMouseUp={toggle}
        >
          {isDone() ? "Thought" : summary().title ? `Thinking: ${summary().title}` : "Thinking"}
          <Show when={isDone() && inMinimal() && !expanded() && summary().title}>: {summary().title}</Show>
        </InlineToolRow>
        <Show when={!inMinimal() || expanded()}>
          <box marginTop={1} paddingLeft={8}>
            <box
              border={["left"]}
              customBorderChars={SplitBorder.customBorderChars}
              borderColor={theme.raise(theme.background.default)}
              paddingLeft={1}
            >
              <code
                filetype="markdown"
                drawUnstyledText={false}
                streaming={true}
                syntaxStyle={syntax()}
                content={content()}
                conceal={true}
                fg={theme.text.subdued}
              />
            </box>
          </box>
        </Show>
      </box>
    </Show>
  )
}

function reasoningContent(part: SessionMessageAssistantReasoning) {
  // OpenRouter encrypts some reasoning blocks; drop the placeholder.
  return part.text.replace("[REDACTED]", "").trim()
}

function TextPart(props: {
  last: boolean
  part: SessionMessageAssistantText
  streaming: boolean
  findActive?: boolean
  identity?: { label: string; subagent: boolean }
  subagent?: boolean
  index?: number
}) {
  const ctx = use()
  const { theme, syntax } = useTheme()
  const text = createMemo(() => props.part.text)
  const imagePlaceholder = createMemo(() => /\[Image \d+\]/.test(text()))
  // OpenTUI 0.4.5 drops bare transcript image placeholders when finalized, so wrap only that
  // model-visible marker as inline code while retaining top-level rendering for its visual shape.
  const markdown = createMemo(() =>
    props.streaming ? text() : text().replace(/\[Image (\d+)\]/g, "`[Image $1]`"),
  )
  return (
    <Show when={text()}>
      <box
        paddingLeft={props.subagent ? (text().startsWith("$") ? 4 : 1) : 1}
        paddingTop={props.identity?.subagent ? 1 : 0}
        marginTop={props.subagent && text().startsWith("$") ? 2 : props.subagent && props.index === 2 ? 4 : 0}
        flexDirection="column"
        gap={props.identity?.subagent ? 2 : props.identity ? 1 : 0}
        flexShrink={0}
        backgroundColor={props.findActive ? theme.background.action.primary.focused : undefined}
      >
        <Show when={props.identity}>
          {(identity) => (
            <text fg={identity().subagent ? theme.text.feedback.info.default : theme.text.feedback.success.default}>
              <b>{identity().label}</b>
            </text>
          )}
        </Show>
        <markdown
          syntaxStyle={syntax()}
          streaming={props.streaming}
          internalBlockMode={props.streaming || imagePlaceholder() ? "top-level" : "coalesced"}
          content={markdown()}
          tableOptions={{ style: "grid" }}
          conceal={true}
          fg={props.findActive ? theme.text.action.primary.focused : theme.markdown.text}
          bg={props.findActive ? theme.background.action.primary.focused : undefined}
        />
      </box>
    </Show>
  )
}

// Pending messages moved to individual tool pending functions

function ToolPart(props: { part: SessionMessageAssistantTool; nested?: boolean; findActive?: boolean }) {
  const ctx = use()
  const data = useData()
  const coordination = useCoordinationOptional()
  const display = createMemo(() => toolDisplay(props.part.name))

  const toolprops = {
    get metadata() {
      return toolDisplayMetadata(props.part.state)
    },
    get input() {
      return typeof props.part.state.input === "string" ? {} : props.part.state.input
    },
    get output() {
      if (props.part.state.status === "streaming") return undefined
      if (props.part.state.status === "error") return props.part.state.error.message
      return props.part.state.content
        .flatMap((content) => (content.type === "text" ? [content.text] : [content.name ?? content.uri]))
        .join("\n")
    },
    get tool() {
      return props.part.name
    },
    get structured() {
      if (props.part.state.status === "streaming") return undefined
      return props.part.state.structured
    },
    get part() {
      return props.part
    },
    get nested() {
      return props.nested
    },
  }

  const rawOutput = createMemo(
    () => !["shell", "write", "edit", "patch", "question", "subagent", "skill", "todowrite", "decision"].includes(display()),
  )
  const presentation = createMemo(() =>
    props.part.state.status === "error" || display() === "decision"
      ? undefined
      : transcriptToolPresentation({
          tool: props.part.name,
          input: props.part.state.input,
          output: toolprops.output,
          structured: toolprops.structured,
        }),
  )
  const diffPresentation = createMemo(() => {
    if (props.part.state.status !== "completed") return undefined
    const item = presentation()
    if (item?.type === "diff") return { files: [item] }
    if (item?.type === "diffs") return item
    return undefined
  })
  const commandPresentation = createMemo(() => {
    const item = presentation()
    return item?.type === "command" ? item : undefined
  })
  const activityPresentation = createMemo(() => {
    const state = props.part.state
    if (state.status !== "error" && !["generic", "shell", "subagent"].includes(display())) return
    const command = commandPresentation()
    const input = typeof state.input === "string" ? {} : state.input
    const publicInput = safeToolSummaryInput(input)
    const running = state.status === "streaming" || state.status === "running"
    // A command can complete successfully as a tool call while reporting failures in its output, so
    // the parsed result decides the marker. Board 13 shows `bun typecheck · 2 errors` as an error row.
    const commandFailed =
      command !== undefined && ("errors" in command.result ? command.result.errors > 0 : command.result.fail > 0)
    const shellID = stringValue(toolprops.metadata.shellID)
    const liveShell = display() === "shell" && shellID !== undefined ? data.shell.get(shellID) : undefined
    const background =
      (display() === "subagent" && isBackgroundSubagent(toolprops.metadata, state.status)) || liveShell !== undefined
    const tool =
      display() === "shell"
        ? (command?.command ?? safeToolDetailText(stringValue(input.command) ?? "shell"))
        : display() === "subagent"
          ? "subagent"
          : props.part.name
    const detail =
      props.part.name === "project"
        ? [stringValue(input.action), stringValue(input.sessionID) ? `→ ${coordination?.projects()?.flatMap((project) => project.members).find((member) => member.sessionID === input.sessionID)?.title ?? stringValue(input.sessionID)}` : undefined, stringValue(input.delivery)].filter(Boolean).join(" · ")
        : display() === "shell"
        ? ""
        : display() === "subagent"
          ? [stringValue(input.agent) ?? stringValue(input.subagent_type), stringValue(input.description)]
              .filter(Boolean)
              .join(" · ")
          : primitiveInputSummary(publicInput)
    const response =
      state.status === "streaming"
        ? undefined
        : {
            content: state.content,
            structured: state.structured,
            ...((state.status === "completed" || state.status === "error") && state.result !== undefined
              ? { result: state.result }
              : {}),
            ...(state.status === "error" ? { error: state.error.message } : {}),
          }
    return {
      tool: props.part.name === "project" ? "Project" : tool,
      detail,
      variant:
        display() === "subagent" && !background && !running && state.status !== "error"
          ? ("subagent" as const)
          : undefined,
      lifecycle: toolLifecycle(props.part, {
        status: background ? "running" : state.status,
        failed: commandFailed,
        summary: background
          ? "background"
          : command
            ? commandStatus(command.result)
            : undefined,
      }),
      details: {
        request: boundedToolDetailLines(state.input),
        response: boundedToolDetailLines(response),
      },
    }
  })

  const decisionPresentation = createMemo(() => {
    if (display() !== "decision") return
    const state = props.part.state
    const input = typeof state.input === "string" ? {} : state.input
    const provider = stringValue(input.provider)
    const request = recordValue(input.request)
    const questions = Array.isArray(request?.questions) ? request.questions.length : 0
    const detail = `· ${provider ?? "unknown provider"} · ${questions} ${questions === 1 ? "question" : "questions"}`
    const error = state.status === "error" ? safeToolDetailText(state.error.message).split(/\r?\n/, 1)[0] || "Decision failed" : ""
    return {
      detail: error || detail,
      lifecycle: toolLifecycle(props.part),
    }
  })

  return (
    <>
      <Switch>
        <Match when={decisionPresentation()}>
          {(item) => (
            <SessionToolActivityRow
              tool="Decision"
              detail={item().detail}
              lifecycle={item().lifecycle}
              width={ctx.width}
              findActive={props.findActive}
            />
          )}
        </Match>
        <Match when={diffPresentation()}>{(item) => <FileChangeBlock files={item().files} />}</Match>
        <Match when={activityPresentation()}>
          {(item) => (
            <SessionToolActivityRow
              tool={item().tool}
              detail={item().detail}
              variant={item().variant}
              lifecycle={item().lifecycle}
              details={item().details}
              width={ctx.width}
              findActive={props.findActive}
            />
          )}
        </Match>
        <Match when={commandPresentation()}>
          {(item) => {
            const result = item().result
            return (
              <SessionToolActivityRow
                tool={item().command}
                detail=""
                lifecycle={toolLifecycle(props.part, {
                  failed: "errors" in result ? result.errors > 0 : result.fail > 0,
                  summary: commandStatus(result),
                })}
                width={ctx.width}
                findActive={props.findActive}
              />
            )
          }}
        </Match>
        <Match when={display() === "shell"}>
          <Shell {...toolprops} />
        </Match>
        <Match when={display() === "glob"}>
          <Glob {...toolprops} />
        </Match>
        <Match when={display() === "read"}>
          <Read {...toolprops} />
        </Match>
        <Match when={display() === "grep"}>
          <Grep {...toolprops} />
        </Match>
        <Match when={display() === "webfetch"}>
          <WebFetch {...toolprops} />
        </Match>
        <Match when={display() === "websearch"}>
          <WebSearch {...toolprops} />
        </Match>
        <Match when={display() === "write"}>
          <Write {...toolprops} />
        </Match>
        <Match when={display() === "edit"}>
          <Edit {...toolprops} />
        </Match>
        <Match when={display() === "subagent"}>
          <Subagent {...toolprops} />
        </Match>
        <Match when={display() === "execute"}>
          <Execute {...toolprops} />
        </Match>
        <Match when={display() === "patch"}>
          <ApplyPatch {...toolprops} />
        </Match>
        <Match when={display() === "question"}>
          <Question {...toolprops} />
        </Match>
        <Match when={display() === "skill"}>
          <Skill {...toolprops} />
        </Match>
        <Match when={true}>
          <GenericTool {...toolprops} />
        </Match>
      </Switch>
      <Show when={rawOutput() && !presentation() && !activityPresentation()}>
        <ToolOutput
          output={display() === "execute" ? stripAnsi(toolprops.output ?? "") : toolprops.output}
          error={props.part.state.status === "error" || (display() === "execute" && toolprops.metadata.error === true)}
          nested={props.nested}
        />
      </Show>
    </>
  )
}

/**
 * File-editing tool results. A transcript is a conversation, so a change lands as a summary the
 * reader can scan — one header plus one row per file — and only opens into the full diff on the
 * transcript's usual expand interaction.
 */
function FileChangeBlock(props: { files: InlineDiffFile[]; label?: string; collapsed?: boolean; incomplete?: boolean; loading?: boolean }) {
  const { theme } = useTheme()
  const renderer = useRenderer()
  const files = createMemo(() => groupCapturedPatches(props.files.flatMap((file) => {
    const parsed = capturedPatch(file.diff, file.path, file.status)
    return parsed ? [parsed] : []
  })))
  const summary = createMemo(
    () =>
      `${props.label ?? "Edited"} ${files().length}${props.incomplete ? " known" : ""} ${files().length === 1 ? "file" : "files"}${props.incomplete ? " · incomplete" : ""}${props.loading ? " · loading" : ""}`,
  )
  const [expanded, setExpanded] = createSignal(!props.collapsed)
  const counts = createMemo(() => {
    let created = 0
    let modified = 0
    let deleted = 0
    for (const file of files()) {
      if (file.status === "created") created++
      else if (file.status === "deleted") deleted++
      else modified++
    }
    return { created, modified, deleted }
  })
  const breakdown = createMemo(() => {
    const c = counts()
    const parts: string[] = []
    if (c.created) parts.push(`${c.created} created`)
    if (c.modified) parts.push(`${c.modified} modified`)
    if (c.deleted) parts.push(`${c.deleted} deleted`)
    return parts.join(" · ")
  })

  return (
    <box flexDirection="column">
      <box
        width="100%"
        flexDirection="row"
        paddingLeft={6}
        onMouseUp={() => {
          if (renderer.getSelection()?.getSelectedText()) return
          setExpanded((value) => !value)
        }}
      >
        <text width={2} flexShrink={0} fg={theme.text.subdued}>
          {expanded() ? "-" : "+"}
        </text>
        <text flexShrink={1} wrapMode="none" truncate={true} fg={theme.text.subdued}>
          {summary()}
        </text>
        <box flexGrow={1} />
        <Show when={breakdown()}>
          {(value) => (
            <text flexShrink={0} fg={theme.text.subdued} wrapMode="none" truncate={true}>
              {value()}
            </text>
          )}
        </Show>
      </box>
      <Show when={expanded()}>
        <For each={files()}>{(file) => <FileChangeRow file={file} />}</For>
      </Show>
    </box>
  )
}

function FileChangeRow(props: { file: InlineDiffGroup }) {
  const ctx = use()
  const { theme } = useTheme()
  const pathFormatter = usePathFormatter()
  const renderer = useRenderer()
  const [expanded, setExpanded] = createSignal(false)
  return (
    <>
      <box
        paddingLeft={8}
        flexDirection="row"
        width="100%"
        onMouseUp={() => {
          if (renderer.getSelection()?.getSelectedText()) return
          setExpanded((value) => !value)
        }}
      >
        <text width={2} flexShrink={0} fg={theme.text.subdued}>
          {expanded() ? "-" : "+"}
        </text>
        <text flexShrink={1} wrapMode="none" truncate={true} fg={theme.text.default}>
          {pathFormatter.format(props.file.path)}
        </text>
        <box flexGrow={1} />
        <Show when={props.file.additions > 0}>
          <text flexShrink={0} fg={theme.diff.text.added} attributes={TextAttributes.BOLD}>
            +{props.file.additions}
          </text>
        </Show>
        <box width={3} flexShrink={0} />
        <Show when={props.file.deletions > 0}>
          <text flexShrink={0} fg={theme.diff.text.removed} attributes={TextAttributes.BOLD}>
            −{props.file.deletions}
          </text>
        </Show>
      </box>
      <Show when={expanded()}>
        <InlineDiff
          path={props.file.path}
          additions={props.file.additions}
          deletions={props.file.deletions}
          files={props.file.files}
          heading={false}
          wrapMode={ctx.diffWrapMode()}
          view={diffViewForWidth(ctx.config.diffs?.view, ctx.width - 17)}
        />
      </Show>
    </>
  )
}

type ToolProps = {
  input: Record<string, unknown>
  metadata: Record<string, unknown>
  tool: string
  output?: string
  part: SessionMessageAssistantTool
  nested?: boolean
}

function toolLifecycle(
  part: SessionMessageAssistantTool,
  options: {
    status?: ToolLifecycleInput["status"]
    failed?: boolean
    cancelled?: boolean
    summary?: string
  } = {},
): ToolLifecycleInput {
  return {
    status: options.status ?? part.state.status,
    time: part.time,
    ...(part.state.status === "error" ? { error: part.state.error } : {}),
    ...(options.failed === undefined ? {} : { failed: options.failed }),
    ...(options.cancelled === undefined ? {} : { cancelled: options.cancelled }),
    ...(options.summary === undefined ? {} : { summary: options.summary }),
  }
}

function groupedToolLifecycle(parts: SessionMessageAssistantTool[]): ToolLifecycleInput {
  if (parts.length === 0) return { status: "streaming", time: {} }
  const running = parts.some((part) => part.state.status === "running")
  const streaming = parts.some((part) => part.state.status === "streaming")
  const errors = parts.filter((part) => part.state.status === "error")
  const status = running ? "running" : streaming ? "streaming" : errors.length > 0 ? "error" : "completed"
  const created = Math.min(...parts.map((part) => part.time.created))
  const ran = Math.min(...parts.map((part) => part.time.ran ?? part.time.created))
  const completions = parts.flatMap((part) => (part.time.completed === undefined ? [] : [part.time.completed]))
  const completed = completions.length === parts.length ? Math.max(...completions) : undefined
  const firstError = errors[0]
  return {
    status,
    time: { created, ran, ...(completed === undefined ? {} : { completed }) },
    ...(firstError?.state.status === "error" ? { error: firstError.state.error } : {}),
  }
}

type TranscriptToolPresentation =
  | { type: "diff"; diff: string; path?: string; additions?: number; deletions?: number }
  | {
      type: "diffs"
      files: Array<{ diff: string; path?: string; additions?: number; deletions?: number }>
    }
  | { type: "command"; command: string; result: InlineCommandResult }

export function transcriptToolPresentation(input: {
  tool: string
  input: unknown
  output?: string
  structured?: unknown
}): TranscriptToolPresentation | undefined {
  const files = recordValue(input.structured)?.files
  const diffs = Array.isArray(files)
    ? files.flatMap((value) => {
        const file = recordValue(value)
        const patch = stringValue(file?.patch)
        if (!patch || !parseInlineDiff(patch)) return []
        return [
          {
            diff: patch,
            path: stringValue(file?.file),
            additions: finiteNumber(file?.additions),
            deletions: finiteNumber(file?.deletions),
            status: stringValue(file?.status),
          },
        ]
      })
    : []
  if (diffs.length === 1) return { type: "diff", ...diffs[0] }
  if (diffs.length > 1) return { type: "diffs", files: diffs }
  if (input.output && parseInlineDiff(input.output)) return { type: "diff", diff: input.output }
  if (toolDisplay(input.tool) !== "shell") return undefined
  const command = stringValue(recordValue(input.input)?.command)
  const result = input.output ? parseInlineCommandResult(input.output) : undefined
  if (!command || !result) return undefined
  return { type: "command", command, result }
}

function commandStatus(result: InlineCommandResult) {
  if ("errors" in result) return `${result.errors} ${result.errors === 1 ? "error" : "errors"}`
  return `${result.pass} pass · ${result.fail} fail`
}

function safeToolSummaryInput(input: Record<string, unknown>) {
  return Object.fromEntries(
    Object.entries(input).flatMap(([key, value]) =>
      omitToolDetailField(key) || secretToolDetailField(key) ? [] : [[key, safeToolDetailText(String(value))]],
    ),
  )
}

function boundedToolDetailLines(value: unknown) {
  const lines = safeToolDetailLines(value)
  if (lines.length <= 80) return lines
  return [...lines.slice(0, 79), "… additional details omitted"]
}

function safeToolDetailLines(value: unknown, depth = 0): string[] {
  if (value === undefined || value === null) return []
  if (depth >= 5) return ["… nested details omitted"]
  if (typeof value === "string") return safeToolDetailText(value).split("\n").slice(0, 20)
  if (typeof value === "number" || typeof value === "boolean") return [String(value)]
  if (Array.isArray(value))
    return value.slice(0, 20).flatMap((item) => {
      const lines = safeToolDetailLines(item, depth + 1)
      if (lines.length === 0) return []
      if (lines.length === 1) return [`- ${lines[0]}`]
      return ["-", ...lines.map((line) => `  ${line}`)]
    })
  const record = recordValue(value)
  if (!record) return []
  return Object.entries(record)
    .slice(0, 30)
    .flatMap(([key, item]) => {
      if (omitToolDetailField(key)) return []
      if (secretToolDetailField(key)) return ["[sensitive field]: [redacted]"]
      const lines = safeToolDetailLines(item, depth + 1)
      if (lines.length === 0) return []
      if (lines.length === 1) return [`${key}: ${lines[0]}`]
      return [`${key}:`, ...lines.map((line) => `  ${line}`)]
    })
}

function toolDetailWords(key: string) {
  return key
    .replace(/([a-z])([A-Z])/g, "$1_$2")
    .toLowerCase()
    .split(/[^a-z0-9]+/)
    .filter(Boolean)
}

function omitToolDetailField(key: string) {
  const words = toolDetailWords(key)
  return (
    words.includes("headers") ||
    words.includes("header") ||
    words.includes("raw") ||
    (words.includes("request") && words.includes("id"))
  )
}

function secretToolDetailField(key: string) {
  const words = toolDetailWords(key)
  return ["key", "token", "secret", "password", "authorization", "cookie", "credential"].some((word) =>
    words.includes(word),
  )
}

function safeToolDetailText(value: string) {
  const text = stripAnsi(value).trim()
  if (!text) return ""
  if (
    /request[_ -]?id|invalid\s+x-api-key|bearer\s+\S+|authorization|api[_ -]?key|credential|password|cookie|secret/i.test(
      text,
    )
  )
    return "Sensitive response detail omitted."
  if (/^[\[{]/.test(text)) {
    try {
      const parsed = JSON.parse(text)
      const lines = safeToolDetailLines(parsed)
      if (lines.length > 0) return lines.slice(0, 20).join("\n")
    } catch {}
    return text.slice(0, 2000)
  }
  return text
}

function safeProviderErrorMessage(error: SessionMessageAssistant["error"]) {
  const message = safeToolDetailText(error?.message ?? "")
  if (message && message !== "Sensitive response detail omitted.") return message
  switch (error?.type) {
    case "provider.auth":
      return "Provider authentication failed. Check the provider connection."
    case "provider.internal":
      return "The provider encountered an internal error. Retry the request."
    case "provider.transport":
      return "The provider connection was interrupted. Retry the request."
    case "provider.rate-limit":
      return "The provider rate limit was reached. Try again later."
    case "provider.quota":
      return "The provider quota was exhausted. Check the provider account."
    case "provider.content-filter":
      return "The provider blocked the response."
    case "provider.invalid-request":
      return "The provider rejected the request. Sensitive details omitted."
    case "provider.invalid-output":
      return "The provider returned an incomplete or invalid response. Retry the request."
    default:
      return "Provider request failed. Sensitive details omitted."
  }
}

function GenericTool(props: ToolProps) {
  const { theme, syntax } = useTheme()
  const args = createMemo(() => JSON.stringify(props.input, null, 2))
  const [expanded, setExpanded] = createSignal(false)
  const expandable = createMemo(() => Object.keys(props.input).length > 0)

  return (
    <BlockTool
      title={`◆ ${props.tool}`}
      part={props.part}
      spinner={props.part.state.status === "streaming" || props.part.state.status === "running"}
      onClick={expandable() ? () => setExpanded((value) => !value) : undefined}
    >
      <Show when={expanded()}>
        <box gap={1} paddingTop={1}>
          <Show when={Object.keys(props.input).length > 0}>
            <box gap={1}>
              <text>
                <span style={{ bg: theme.raise(theme.background.default), fg: theme.text.subdued }}> Input </span>
              </text>
              <box paddingLeft={1}>
                <code
                  content={args()}
                  filetype="json"
                  syntaxStyle={syntax()}
                  conceal={false}
                  drawUnstyledText={false}
                  fg={theme.text.default}
                />
              </box>
            </box>
          </Show>
        </box>
      </Show>
    </BlockTool>
  )
}

function ToolOutput(props: { output?: string; error: boolean; nested?: boolean }) {
  const ctx = use()
  const { theme } = useTheme()
  const renderer = useRenderer()
  const [expanded, setExpanded] = createSignal(false)
  const budget = createMemo(() => toolOutputBudget(ctx.width))
  const display = createMemo(() =>
    toolOutputDisplay(props.output ?? "", expanded(), budget().maxLines, budget().maxChars),
  )
  const toggle = () => {
    if (!display().expandable || renderer.getSelection()?.getSelectedText()) return
    setExpanded((value) => !value)
  }

  return (
    <Show when={display().visible}>
      <box
        paddingLeft={props.nested ? 5 : 3}
        flexDirection="column"
        flexShrink={0}
        onMouseUp={display().expandable ? toggle : undefined}
      >
        <text
          paddingLeft={3}
          fg={props.error ? theme.text.feedback.error.default : theme.text.subdued}
          wrapMode="word"
        >
          {prefixLines(display().output, display().expandable ? (expanded() ? "- " : "+ ") : "↳ ", "  ")}
        </text>
      </box>
    </Show>
  )
}

function SkillContent(props: { content: unknown }) {
  const ctx = use()
  const { theme } = useTheme()
  const renderer = useRenderer()
  const dimensions = useTerminalDimensions()
  const [expanded, setExpanded] = createSignal(false)
  const budget = createMemo(() => toolOutputBudget(ctx.width))
  const height = createMemo(() => Math.max(3, Math.floor(dimensions().height / 3)))
  const display = createMemo(() =>
    toolOutputDisplay(sessionSkillContent(props.content), expanded(), budget().maxLines, budget().maxChars),
  )
  let content: BoxRenderable | undefined
  let scroll: ScrollBoxRenderable | undefined
  const toggle = () => {
    if (!display().visible || renderer.getSelection()?.getSelectedText()) return
    setExpanded((value) => !value)
  }

  const onKeyDown = (key: { name: string }) => {
    if (key.name === "return" || key.name === "space") return toggle()
    if (!expanded()) return
    if (key.name === "up") return scroll?.scrollBy(-1)
    if (key.name === "down") return scroll?.scrollBy(1)
    if (key.name === "pageup") return scroll?.scrollBy(-height())
    if (key.name === "pagedown") return scroll?.scrollBy(height())
    if (key.name === "home") return scroll?.scrollTo(0)
    if (key.name === "end" && scroll) return scroll.scrollTo(scroll.scrollHeight)
  }

  Keymap.createLayer(() => ({
    priority: 1,
    target: () => content,
    commands: ["return", "space", "up", "down", "pageup", "pagedown", "home", "end"].map((bind) => ({
      bind,
      title: bind === "return" || bind === "space" ? "Toggle skill content" : "Scroll skill content",
      group: "Session",
      run: () => onKeyDown({ name: bind }),
    })),
  }))

  return (
    <Show when={display().visible}>
      <box
        paddingLeft={6}
        flexDirection="column"
        flexShrink={0}
        focusable
        ref={(element: BoxRenderable) => (content = element)}
        onMouseDown={() => content?.focus()}
        onMouseUp={toggle}
      >
        <text fg={theme.text.subdued}>{expanded() ? "- Skill content" : "+ Skill content"}</text>
        <Show when={expanded()}>
          <scrollbox
            ref={(element: ScrollBoxRenderable) => (scroll = element)}
            maxHeight={height()}
            scrollbarOptions={{ visible: false }}
          >
            <text fg={theme.text.subdued} wrapMode="word">
              {prefixLines(display().output, " ", " ")}
            </text>
          </scrollbox>
        </Show>
      </box>
    </Show>
  )
}

function prefixLines(output: string, first: string, rest: string) {
  return output
    .split("\n")
    .map((line, index) => `${index === 0 ? first : rest}${line}`)
    .join("\n")
}

function InlineTool(props: {
  icon: string
  iconWidth?: number
  iconColor?: RGBA
  color?: RGBA
  completeColor?: RGBA
  complete: unknown
  pending: string
  failure?: string
  spinner?: boolean
  status?: JSX.Element
  lifecycle?: ToolLifecycleInput
  failed?: boolean
  children: JSX.Element
  part: SessionMessageAssistantTool
  onClick?: () => void
  paddingLeft?: number
}) {
  const { theme } = useTheme()
  const ctx = use()
  const data = useData()
  const renderer = useRenderer()
  const [hover, setHover] = createSignal(false)
  const [errorExpanded, setErrorExpanded] = createSignal(false)

  const permission = createMemo(() => {
    const request = data.session.permission.list(ctx.sessionID)?.[0]
    return request?.source?.type === "tool" && request.source.callID === props.part.id
  })

  const error = createMemo(() => (props.part.state.status === "error" ? props.part.state.error.message : undefined))
  const lifecycle = createMemo(() => props.lifecycle ?? toolLifecycle(props.part, { failed: props.failed }))
  const lifecyclePresentation = createMemo(() => toolLifecyclePresentation(lifecycle()))

  const denied = createMemo(
    () =>
      error()?.includes("QuestionRejectedError") ||
      error()?.includes("rejected permission") ||
      error()?.includes("specified a rule") ||
      error()?.includes("user dismissed"),
  )

  const failed = createMemo(() => lifecyclePresentation().variant === "error" && !denied())
  const warning = createMemo(() => lifecyclePresentation().variant === "warning" && !denied())
  const clickable = createMemo(() => Boolean(props.onClick || error()))
  const fg = createMemo(() => {
    if (props.color) return props.color
    if (permission()) return theme.text.feedback.warning.default
    if (failed()) return theme.text.feedback.error.default
    if (props.complete && props.completeColor) return props.completeColor
    if (hover() && props.onClick) return theme.text.default
    return theme.text.subdued
  })

  return (
    <InlineToolRow
      icon={props.icon}
      iconColor={props.iconColor}
      color={fg()}
      errorColor={theme.text.feedback.error.default}
      failed={failed()}
      warning={warning()}
      denied={Boolean(denied())}
      error={error()}
      errorExpanded={errorExpanded()}
      complete={props.complete}
      pending={props.pending}
      failure={props.failure}
      spinner={props.spinner}
      status={
        <box flexDirection="row" gap={1} flexShrink={0}>
          <Show when={props.status}>{(status) => status()}</Show>
          <ToolLifecycleStatus lifecycle={lifecycle()} />
        </box>
      }
      paddingLeft={props.paddingLeft}
      onMouseOver={() => clickable() && setHover(true)}
      onMouseOut={() => setHover(false)}
      onMouseUp={() => {
        if (renderer.getSelection()?.getSelectedText()) return
        if (failed() && error()) {
          setErrorExpanded((value) => !value)
          return
        }
        props.onClick?.()
      }}
    >
      {props.children}
    </InlineToolRow>
  )
}

export function InlineToolRow(props: {
  icon: string
  iconWidth?: number
  iconColor?: RGBA
  color?: RGBA
  errorColor?: RGBA
  failed?: boolean
  warning?: boolean
  denied?: boolean
  error?: string
  errorExpanded?: boolean
  complete: unknown
  pending: string
  failure?: string
  spinner?: boolean
  status?: JSX.Element
  children: JSX.Element
  onMouseOver?: () => void
  onMouseOut?: () => void
  onMouseUp?: () => void
  paddingLeft?: number
}) {
  // Read the Session context optionally: this row is also mounted standalone by component tests and
  // by surfaces that have no Session above them, where a required read would throw.
  const ctx = useContext(context)
  // Read the theme optionally as well: this row is mounted standalone by component tests, where a
  // required read throws before anything renders. Callers already pass explicit colours.
  const theme = useContext(ThemeContext)?.theme
  const errored = createMemo(() => Boolean(props.failed || props.warning || props.denied || props.error))
  const running = createMemo(() => Boolean(props.spinner || !props.complete) && !errored())
  const marker = createMemo(() => {
    if (errored()) return "!!"
    if (running()) return ".."
    if (props.icon === "◦") return "◦"
    return "ok"
  })
  const markerColor = createMemo(() => {
    if (props.failed) return props.errorColor ?? theme?.text.feedback.error.default
    if (props.warning) return theme?.text.feedback.warning.default
    if (props.denied) return theme?.text.feedback.warning.default
    if (running()) return theme?.text.feedback.info.default
    if (props.icon === "◦") return theme?.text.feedback.info.default
    return theme?.text.feedback.success.default
  })
  const label = () => {
    if (running()) return props.pending
    if (props.failed && !props.complete) return props.failure ?? props.children
    return props.children
  }
  const labelHeight = () => {
    const value = label()
    return typeof value === "string" ? value.split("\n").length : 1
  }
  return (
    <box
      width={ctx?.width}
      paddingLeft={props.paddingLeft ?? 1}
      flexDirection="column"
      onMouseOver={props.onMouseOver}
      onMouseOut={props.onMouseOut}
      onMouseUp={props.onMouseUp}
    >
      <box width="100%" border={["top"]} borderColor={theme?.border.default} flexDirection="row">
        <text
          width={2}
          flexShrink={0}
          fg={markerColor()}
          attributes={props.denied ? TextAttributes.STRIKETHROUGH : undefined}
        >
          {marker()}
        </text>
        <SessionActivitySpacer running={running()} color={markerColor()} />
        <text
          minWidth={0}
          minHeight={labelHeight()}
          flexShrink={1}
          wrapMode="none"
          truncate={true}
          fg={props.failed ? props.errorColor : (props.color ?? theme?.text.default)}
          attributes={props.denied ? TextAttributes.STRIKETHROUGH : undefined}
        >
          {label()}
        </text>
        <box flexGrow={1} />
        <Show when={props.status}>{(status) => status()}</Show>
      </box>
      <Show when={props.failed && props.errorExpanded}>
        <box paddingLeft={7} paddingTop={1}>
          <text fg={props.errorColor}>{safeToolDetailText(props.error ?? "")}</text>
        </box>
      </Show>
    </box>
  )
}

function StatusBadge(props: { children: string; color?: RGBA }) {
  const { theme } = useTheme()
  return (
    <text flexShrink={0} bg={theme.raise(theme.background.default)} fg={props.color ?? theme.text.subdued}>
      {" "}
      {props.children}{" "}
    </text>
  )
}

function BlockTool(props: {
  title?: string
  path?: { label: string; value: string }
  children?: JSX.Element
  onClick?: () => void
  part?: SessionMessageAssistantTool
  spinner?: boolean
}) {
  const { theme } = useTheme().contextual("elevated")
  const ctx = use()
  const data = useData()
  const renderer = useRenderer()
  const [hover, setHover] = createSignal(false)
  const error = createMemo(() => (props.part?.state.status === "error" ? props.part.state.error.message : undefined))
  const permission = createMemo(() => {
    if (!props.part) return false
    const request = data.session.permission.list(ctx.sessionID)?.[0]
    return request?.source?.type === "tool" && request.source.callID === props.part.id
  })
  const lifecycle = createMemo(() => (props.part ? toolLifecycle(props.part) : undefined))
  const lifecycleWidth = createMemo(() => {
    const item = lifecycle()
    return item ? stringWidth(toolLifecyclePresentation(item).status) + 1 : 0
  })
  return (
    <Show
      when={!props.spinner}
      fallback={
        <SessionToolActivityRow
          tool={(props.title ?? props.path?.label ?? "Working").replace(/^# /, "")}
          detail={props.path?.value ?? ""}
          lifecycle={lifecycle()}
          variant={props.part ? undefined : "running"}
          status={props.part ? undefined : "running"}
          width={ctx.width}
        />
      }
    >
      <box
        border={["left"]}
        paddingTop={1}
        paddingBottom={1}
        paddingLeft={2}
        gap={1}
        backgroundColor={hover() ? theme.raise(theme.background.default) : theme.background.default}
        customBorderChars={SplitBorder.customBorderChars}
        borderColor={theme.background.default}
        onMouseOver={() => props.onClick && setHover(true)}
        onMouseOut={() => setHover(false)}
        onMouseUp={() => {
          if (renderer.getSelection()?.getSelectedText()) return
          props.onClick?.()
        }}
      >
        <Show when={props.path || props.title || props.part}>
          <box width="100%" flexDirection="row" gap={1} minWidth={0}>
            <Show
              when={props.path}
              fallback={
                <Show when={props.title}>
                  {(title) => (
                    <text
                      flexShrink={1}
                      truncate
                      fg={permission() ? theme.text.feedback.warning.default : theme.text.subdued}
                    >
                      {title()}
                    </text>
                  )}
                </Show>
              }
            >
              {(path) => (
                <box flexDirection="row" gap={1} minWidth={0} flexShrink={1}>
                  <text flexShrink={0} fg={permission() ? theme.text.feedback.warning.default : theme.text.subdued}>
                    {path().label}
                  </text>
                  <FilePath
                    value={path().value}
                    maxWidth={Math.max(2, ctx.width - 4 - lifecycleWidth() - stringWidth(path().label))}
                    fg={permission() ? theme.text.feedback.warning.default : theme.text.subdued}
                  />
                </box>
              )}
            </Show>
            <box flexGrow={1} />
            <Show when={lifecycle()}>{(item) => <ToolLifecycleStatus lifecycle={item()} />}</Show>
          </box>
        </Show>
        {props.children}
        <Show when={error()}>
          <text fg={theme.text.feedback.error.default}>{safeToolDetailText(error() ?? "")}</text>
        </Show>
      </box>
    </Show>
  )
}

function Shell(props: ToolProps) {
  const { theme } = useTheme()
  const ctx = use()
  const client = useClient()
  const data = useData()
  const permission = createMemo(() => {
    const request = data.session.permission.list(ctx.sessionID)?.[0]
    return request?.source?.type === "tool" && request.source.callID === props.part.id
  })
  const color = createMemo(() => (permission() ? theme.text.feedback.warning.default : theme.text.default))
  const shellID = createMemo(() => stringValue(props.metadata.shellID))
  const liveShell = createMemo(() => {
    const id = shellID()
    return id ? data.shell.get(id) : undefined
  })
  const backgroundRunning = createMemo(() => Boolean(liveShell()))
  const isRunning = createMemo(() => props.part.state.status === "running" || backgroundRunning())
  const command = createMemo(() => stringValue(props.input.command))
  const [expanded, setExpanded] = createSignal(false)
  const [backgroundOutput, setBackgroundOutput] = createSignal("")
  let loading = false
  const loadBackgroundOutput = async () => {
    const id = shellID()
    if (!id || loading) return
    loading = true
    const location = data.session.get(ctx.sessionID)?.location
    await client.api.shell
      .output({
        id,
        limit: 1024 * 1024,
        location: location ? { directory: location.directory, workspace: location.workspaceID } : undefined,
      })
      .then((response) => setBackgroundOutput(stripAnsi(response.data.output.trim())))
      .catch(() => undefined)
    loading = false
  }
  createEffect(() => {
    if (!expanded() || !backgroundRunning()) return
    const interval = setInterval(() => void loadBackgroundOutput(), 1_000)
    onCleanup(() => clearInterval(interval))
  })
  const output = createMemo(() => {
    if (props.part.state.status === "streaming") return ""
    if (shellID()) return expanded() ? backgroundOutput() : ""
    const content = props.part.state.content[0]
    return stripAnsi(content?.type === "text" ? content.text.trim() : "")
  })
  const maxLines = 10
  const maxChars = createMemo(() => maxLines * Math.max(20, ctx.width - 6))
  const input = createMemo(() => (command() ? `${isRunning() ? "" : "$ "}${command()}` : ""))
  const content = createMemo(() => [input(), output()].filter(Boolean).join("\n\n"))
  const collapsed = createMemo(() => collapseToolOutput(content(), maxLines, maxChars()))
  const limited = createMemo(() => {
    if (expanded() || !collapsed().overflow) return content()
    return collapsed().output
  })
  const expandable = createMemo(() => Boolean(shellID()) || collapsed().overflow)
  const toggle = () => {
    const next = !expanded()
    setExpanded(next)
    if (next) void loadBackgroundOutput()
  }

  return (
    <BlockTool part={props.part} onClick={expandable() ? toggle : undefined}>
      <box gap={1}>
        <Show
          when={command()}
          fallback={
            isRunning() || props.part.state.status === "streaming" ? (
              <Spinner color={color()}>Writing command...</Spinner>
            ) : (
              <text fg={theme.text.subdued}>Writing command...</text>
            )
          }
        >
          <Show
            when={isRunning()}
            fallback={
              <text>
                <span style={{ fg: theme.text.default }}>{limited().slice(0, input().length)}</span>
                <span style={{ fg: theme.text.subdued }}>{limited().slice(input().length)}</span>
              </text>
            }
          >
            <Spinner color={color()}>
              <span style={{ fg: theme.text.default }}>{limited().slice(0, input().length)}</span>
              <span style={{ fg: theme.text.subdued }}>{limited().slice(input().length)}</span>
            </Spinner>
          </Show>
        </Show>
        <Show when={shellID()}>
          <StatusBadge>Background</StatusBadge>
        </Show>
      </box>
    </BlockTool>
  )
}

function Write(props: ToolProps) {
  const { theme, syntax } = useTheme()
  const pathFormatter = usePathFormatter()
  const code = createMemo(() => {
    return stringValue(props.input.content) ?? ""
  })

  return (
    <Switch>
      <Match when={props.metadata.diagnostics !== undefined}>
        <BlockTool
          path={{ label: "# Wrote", value: pathFormatter.format(stringValue(props.input.path)) }}
          part={props.part}
        >
          <line_number fg={theme.text.subdued} minWidth={3} paddingRight={1}>
            <code
              conceal={false}
              fg={theme.text.default}
              filetype={filetype(stringValue(props.input.path))}
              syntaxStyle={syntax()}
              content={code()}
            />
          </line_number>
          <Diagnostics diagnostics={props.metadata.diagnostics} filePath={stringValue(props.input.path) ?? ""} />
        </BlockTool>
      </Match>
      <Match when={true}>
        <InlineTool icon="←" pending="Preparing write..." complete={stringValue(props.input.path)} part={props.part}>
          Write {pathFormatter.format(stringValue(props.input.path))}
        </InlineTool>
      </Match>
    </Switch>
  )
}

function Glob(props: ToolProps) {
  const pathFormatter = usePathFormatter()
  return (
    <InlineTool
      icon="✱"
      pending="Finding files..."
      complete={stringValue(props.input.pattern)}
      part={props.part}
      paddingLeft={props.nested ? 8 : undefined}
    >
      Glob "{stringValue(props.input.pattern)}"{" "}
      <Show when={stringValue(props.input.path)}>in {pathFormatter.format(stringValue(props.input.path))} </Show>
      <Show when={finiteNumber(props.metadata.count)}>
        ({finiteNumber(props.metadata.count)} {finiteNumber(props.metadata.count) === 1 ? "match" : "matches"})
      </Show>
    </InlineTool>
  )
}

function Read(props: ToolProps) {
  const { theme } = useTheme()
  const pathFormatter = usePathFormatter()
  const isRunning = createMemo(() => props.part.state.status === "running")
  const loaded = createMemo(() => {
    if (props.part.state.status !== "completed") return []
    const value = props.metadata.loaded
    if (!value || !Array.isArray(value)) return []
    return value.filter((p): p is string => typeof p === "string")
  })
  return (
    <>
      <InlineTool
        icon="→"
        pending="Reading file..."
        complete={stringValue(props.input.path)}
        spinner={isRunning()}
        part={props.part}
        paddingLeft={props.nested ? 8 : undefined}
      >
        Read {pathFormatter.format(stringValue(props.input.path))}
      </InlineTool>
      <For each={loaded()}>
        {(filepath) => (
          <box paddingLeft={props.nested ? 5 : 3}>
            <text paddingLeft={3} fg={theme.text.subdued}>
              ↳ Loaded {pathFormatter.format(filepath)}
            </text>
          </box>
        )}
      </For>
    </>
  )
}

function Grep(props: ToolProps) {
  const pathFormatter = usePathFormatter()
  return (
    <InlineTool
      icon="✱"
      pending="Searching content..."
      complete={stringValue(props.input.pattern)}
      part={props.part}
      paddingLeft={props.nested ? 8 : undefined}
    >
      Grep "{stringValue(props.input.pattern)}"{" "}
      <Show when={stringValue(props.input.path)}>in {pathFormatter.format(stringValue(props.input.path))} </Show>
      <Show when={finiteNumber(props.metadata.matches)}>
        ({finiteNumber(props.metadata.matches)} {finiteNumber(props.metadata.matches) === 1 ? "match" : "matches"})
      </Show>
    </InlineTool>
  )
}

function WebFetch(props: ToolProps) {
  return (
    <InlineTool icon="%" pending="Fetching from the web..." complete={stringValue(props.input.url)} part={props.part}>
      WebFetch {stringValue(props.input.url)}
    </InlineTool>
  )
}

function WebSearch(props: ToolProps) {
  return (
    <InlineTool icon="◈" pending="Searching web..." complete={stringValue(props.input.query)} part={props.part}>
      {webSearchProviderLabel(props.metadata.provider)} "{stringValue(props.input.query)}"{" "}
      <Show when={finiteNumber(props.metadata.numResults)}>({finiteNumber(props.metadata.numResults)} results)</Show>
    </InlineTool>
  )
}

function Subagent(props: ToolProps) {
  const { navigate } = useRoute()
  const data = useData()
  const sessionID = createMemo(() => stringValue(props.metadata.sessionID) ?? stringValue(props.metadata.sessionId))
  const description = createMemo(() => stringValue(props.input.description))
  const isRunning = createMemo(() => {
    const id = sessionID()
    return props.part.state.status === "running" || Boolean(id && data.session.status(id) === "running")
  })

  return (
    <InlineTool
      icon={isRunning() ? "│" : props.part.state.status === "completed" ? "✓" : "│"}
      spinner={isRunning()}
      complete={description()}
      pending="Delegating..."
      part={props.part}
      onClick={() => {
        const id = sessionID()
        if (id) navigate({ type: "session", sessionID: id })
      }}
      status={
        isBackgroundSubagent(props.metadata, props.part.state.status) ? (
          <StatusBadge>Background</StatusBadge>
        ) : undefined
      }
    >
      {`${Locale.titlecase(stringValue(props.input.agent) ?? stringValue(props.input.subagent_type) ?? "General")} Subagent — ${description() ?? "Subagent"}`}
    </InlineTool>
  )
}

export function isBackgroundSubagent(
  metadata: Record<string, unknown>,
  status: SessionMessageAssistantTool["state"]["status"],
) {
  return status === "completed" && metadata.status === "running"
}

export function formatSubagentRetry(attempt: number, message: string) {
  return `Retrying (attempt ${attempt}) · ${message}`
}

type ExecuteCall = { tool: string; status: "running" | "completed" | "error"; input?: Record<string, unknown> }

function executeCalls(value: unknown): ExecuteCall[] {
  if (!Array.isArray(value)) return []
  return value.flatMap((call) => {
    const item = recordValue(call)
    const tool = stringValue(item?.tool)
    const status = stringValue(item?.status)
    if (!tool || !status || !["running", "completed", "error"].includes(status)) return []
    return [{ tool, status: status as ExecuteCall["status"], input: recordValue(item?.input) }]
  })
}

// The `execute` tool streams child tool calls through metadata, not a child session like Task.
function Execute(props: ToolProps) {
  const { theme } = useTheme()
  const isLoading = createMemo(() => props.part.state.status === "streaming" || props.part.state.status === "running")
  const calls = createMemo(() => executeCalls(props.metadata.toolCalls))
  const hasRuntimeError = createMemo(() => props.metadata.error === true)
  const content = createMemo(() => {
    const lines = ["execute"]
    for (const call of calls()) {
      const args = primitiveInputSummary(call.input ?? {})
      const status = call.status === "running" ? "running" : call.status === "completed" ? "done" : "failed"
      lines.push(`↳ ${call.tool}${args ? ` ${args}` : ""} · ${status}`)
    }
    return lines.join("\n")
  })

  return (
    <InlineTool
      icon={hasRuntimeError() ? "✗" : props.part.state.status === "completed" ? "✓" : "│"}
      color={hasRuntimeError() ? theme.text.feedback.error.default : undefined}
      spinner={isLoading()}
      pending={content()}
      complete={true}
      failed={hasRuntimeError()}
      lifecycle={toolLifecycle(props.part, { failed: hasRuntimeError() })}
      part={props.part}
    >
      {content()}
    </InlineTool>
  )
}

function Edit(props: ToolProps) {
  const ctx = use()
  const { theme, syntax } = useTheme()
  const pathFormatter = usePathFormatter()

  const view = createMemo(() => {
    const diffView = ctx.config.diffs?.view
    if (diffView === "unified") return "unified"
    if (diffView === "split") return "split"
    // Default to "auto" behavior
    return ctx.width > 120 ? "split" : "unified"
  })

  const file = createMemo(() => parseApplyPatchFiles(props.metadata.files)[0])
  const path = createMemo(() => file()?.relativePath ?? stringValue(props.input.path))

  return (
    <Switch>
      <Match when={props.part.state.status === "streaming" || props.part.state.status === "running"}>
        <SessionToolActivityRow
          tool="Edit"
          detail={path() ? pathFormatter.format(path()) : "Preparing edit..."}
          lifecycle={toolLifecycle(props.part)}
          width={ctx.width}
        />
      </Match>
      <Match when={file()}>
        {(item) => (
          <BlockTool path={{ label: "← Edit", value: pathFormatter.format(path()) }} part={props.part}>
            <box paddingLeft={1}>
              <diff
                diff={item().patch}
                view={view()}
                filetype={filetype(path())}
                syntaxStyle={syntax()}
                showLineNumbers={true}
                width="100%"
                wrapMode={ctx.diffWrapMode()}
                fg={theme.text.default}
                addedBg={theme.diff.background.added}
                removedBg={theme.diff.background.removed}
                contextBg={theme.diff.background.context}
                addedSignColor={theme.diff.highlight.added}
                removedSignColor={theme.diff.highlight.removed}
                lineNumberFg={theme.diff.lineNumber.text}
                lineNumberBg={theme.diff.background.context}
                addedLineNumberBg={theme.diff.lineNumber.background.added}
                removedLineNumberBg={theme.diff.lineNumber.background.removed}
              />
            </box>
            <Diagnostics diagnostics={props.metadata.diagnostics} filePath={stringValue(props.input.path) ?? ""} />
          </BlockTool>
        )}
      </Match>
      <Match when={true}>
        <BlockTool
          path={
            stringValue(props.input.path)
              ? { label: "← Edit", value: pathFormatter.format(stringValue(props.input.path)) }
              : undefined
          }
          title={stringValue(props.input.path) ? undefined : "# Preparing edit..."}
          part={props.part}
        />
      </Match>
    </Switch>
  )
}

function ApplyPatch(props: ToolProps) {
  const ctx = use()
  const { theme, syntax } = useTheme()
  const pathFormatter = usePathFormatter()
  const files = createMemo(() => parseApplyPatchFiles(props.metadata.files))
  const targets = createMemo(() => {
    const patch = stringValue(props.input.patchText)
    if (!patch) return []
    return [...patch.matchAll(/\*\*\* (?:Add|Update|Delete) File: ([^\r\n]+)/g)].map((match) => match[1].trim())
  })
  const applied = createMemo(() => {
    const applied = props.metadata.applied
    if (!Array.isArray(applied)) return []
    return applied.flatMap((value) => {
      const item = recordValue(value)
      const type = stringValue(item?.type)
      const resource = stringValue(item?.resource)
      return type && resource ? [{ type, resource }] : []
    })
  })
  const view = createMemo(() => {
    if (ctx.config.diffs?.view === "unified") return "unified"
    if (ctx.config.diffs?.view === "split") return "split"
    return ctx.width > 120 ? "split" : "unified"
  })

  return (
    <Switch>
      <Match when={files().length > 0}>
        <box flexDirection="column" gap={1}>
          <For each={files()}>
            {(file) => (
              <BlockTool
                path={{
                  label: file.type === "add" ? "# Created" : file.type === "delete" ? "# Deleted" : "← Patched",
                  value: pathFormatter.format(file.relativePath),
                }}
                part={props.part}
              >
                <Show
                  when={file.type !== "delete"}
                  fallback={
                    <text fg={theme.diff.text.removed}>
                      -{file.deletions} line{file.deletions !== 1 ? "s" : ""}
                    </text>
                  }
                >
                  <box paddingLeft={1}>
                    <diff
                      diff={file.patch}
                      view={view()}
                      filetype={filetype(file.relativePath)}
                      syntaxStyle={syntax()}
                      showLineNumbers={true}
                      width="100%"
                      wrapMode={ctx.diffWrapMode()}
                      fg={theme.text.default}
                      addedBg={theme.diff.background.added}
                      removedBg={theme.diff.background.removed}
                      contextBg={theme.diff.background.context}
                      addedSignColor={theme.diff.highlight.added}
                      removedSignColor={theme.diff.highlight.removed}
                      lineNumberFg={theme.diff.lineNumber.text}
                      lineNumberBg={theme.diff.background.context}
                      addedLineNumberBg={theme.diff.lineNumber.background.added}
                      removedLineNumberBg={theme.diff.lineNumber.background.removed}
                    />
                  </box>
                </Show>
              </BlockTool>
            )}
          </For>
        </box>
      </Match>
      <Match when={applied().length > 0}>
        <box flexDirection="column" gap={1}>
          <For each={applied()}>
            {(file) => (
              <BlockTool
                path={{
                  label: file.type === "add" ? "# Created" : file.type === "delete" ? "# Deleted" : "← Patched",
                  value: pathFormatter.format(file.resource),
                }}
                part={props.part}
              >
                <FilePath
                  value={file.resource}
                  maxWidth={Math.max(2, ctx.width - 3)}
                  fg={file.type === "delete" ? theme.diff.text.removed : theme.text.subdued}
                />
              </BlockTool>
            )}
          </For>
        </box>
      </Match>
      <Match when={true}>
        <SessionToolActivityRow
          tool={props.part.state.status === "error" ? "# Patch failed" : "Patching"}
          detail={targets().length === 1 ? pathFormatter.format(targets()[0]) : ""}
          lifecycle={toolLifecycle(props.part)}
          width={ctx.width}
        />
      </Match>
    </Switch>
  )
}

function Question(props: ToolProps) {
  const { theme } = useTheme()
  const questions = createMemo(() => parseQuestions(props.input.questions))
  const answers = createMemo(() => parseQuestionAnswers(props.metadata.answers))
  const timedOut = createMemo(() => finiteNumber(props.metadata.timedOutAfterSeconds) !== undefined)
  const count = createMemo(() => questions().length)

  function format(answer?: ReadonlyArray<string>) {
    if (timedOut()) return "(timed out)"
    if (props.metadata.deferredItemID !== undefined) return "(awaiting review)"
    if (props.metadata.reviewFull === true) return "(review box full)"
    if (!answer?.length) return "(no answer)"
    return answer.join(", ")
  }

  return (
    <Switch>
      <Match when={answers()}>
        <BlockTool title="# Questions" part={props.part}>
          <box gap={1}>
            <For each={questions()}>
              {(q, i) => (
                <box flexDirection="column">
                  <text fg={theme.text.subdued}>{q.question}</text>
                  <text fg={timedOut() ? theme.text.feedback.warning.default : theme.text.default}>
                    {format(answers()?.[i()])}
                  </text>
                  <FormAssessment value={props.metadata.assessment} source={props.metadata.source} fieldKey={`q${i()}`} grades multiple={q.multiple === true} settled={answers()?.[i()]?.length ? props.metadata.automatic === true ? "automatic" : "client" : undefined} />
                </box>
              )}
            </For>
          </box>
        </BlockTool>
      </Match>
      <Match when={true}>
        <InlineTool icon="→" pending="Asking questions..." complete={count()} part={props.part}>
          Asked {count()} question{count() !== 1 ? "s" : ""}
        </InlineTool>
      </Match>
    </Switch>
  )
}

function Skill(props: ToolProps) {
  const { theme, mode } = useTheme()
  const accent = () => theme.hue.accent[mode() === "light" ? 700 : 200]
  const name = createMemo(() => stringValue(props.metadata.name) ?? stringValue(props.input.id))
  return (
    <>
      <InlineTool
        icon="✦"
        pending="Loading skill..."
        complete={props.part.state.status === "completed"}
        completeColor={props.part.state.status === "completed" ? theme.text.default : undefined}
        status={
          props.part.state.status === "completed" ? <StatusBadge color={accent()}>Loaded</StatusBadge> : undefined
        }
        part={props.part}
      >
        Skill "{name()}"
      </InlineTool>
      <Show when={props.part.state.status === "completed"}>
        <SkillContent content={props.output} />
      </Show>
    </>
  )
}

function Diagnostics(props: { diagnostics: unknown; filePath: string }) {
  const { theme } = useTheme()
  const terminalEnvironment = useTuiTerminalEnvironment()
  const errors = createMemo(() => {
    const normalized = normalizePath(
      typeof props.filePath === "string" ? props.filePath : "",
      terminalEnvironment.platform,
    )
    return parseDiagnostics(props.diagnostics, normalized)
  })

  return (
    <Show when={errors().length}>
      <box>
        <For each={errors()}>
          {(diagnostic) => (
            <text fg={theme.text.feedback.error.default}>
              Error [{diagnostic.range.start.line + 1}:{diagnostic.range.start.character + 1}] {diagnostic.message}
            </text>
          )}
        </For>
      </box>
    </Show>
  )
}

function stringValue(value: unknown) {
  return typeof value === "string" ? value : undefined
}

const toolDisplays = new Set([
  "shell",
  "glob",
  "read",
  "grep",
  "webfetch",
  "websearch",
  "write",
  "edit",
  "subagent",
  "execute",
  "patch",
  "question",
  "decision",
  "todowrite",
  "skill",
])

export function toolDisplay(tool: string) {
  const normalized = canonicalToolName(tool)
  return toolDisplays.has(normalized) ? normalized : "generic"
}

function recordValue(value: unknown): Record<string, unknown> | undefined {
  if (typeof value !== "object" || value === null || Array.isArray(value)) return
  return value as Record<string, unknown>
}

function transcriptToolPartVisible(part: SessionMessageAssistantTool, activeSkills?: ReadonlySet<string>, hideSubagentTools = false) {
  if (hideSubagentTools && toolDisplay(part.name) === "subagent") return false
  if (part.name === "goal" || part.name !== "execute" && capturedPartPatches(part).length > 0) return false
  if (part.name !== "skill") return true
  if (part.state.status === "completed") return recordValue(recordValue(part.state)?.structured)?.alreadyActive !== true
  const id = recordValue(recordValue(part.state)?.input)?.id
  return typeof id !== "string" || activeSkills?.has(id) !== true
}

function formatSessionTranscript(session: SessionInfo, messages: SessionMessageInfo[], thinking: boolean) {
  const body = messages.flatMap((message) => {
    if (isCompactionCheckpoint(message) && message.type === "synthetic")
      return [`## Compaction checkpoint\n\n${checkpointSummary(message.text)}`]
    if (message.type === "user") return [`## User\n\n${message.text}`]
    if (message.type === "shell")
      return [`## Shell\n\n\`\`\`\n$ ${message.command}\n${message.output?.output ?? ""}\n\`\`\``]
    if (message.type !== "assistant") return []
    const content = message.content.flatMap((item) => {
      if (item.type === "text") return [item.text]
      if (item.type === "reasoning") return thinking ? [`_Thinking:_\n\n${item.text}`] : []
      const input = typeof item.state.input === "string" ? item.state.input : JSON.stringify(item.state.input, null, 2)
      const output =
        item.state.status === "error"
          ? item.state.error.message
          : item.state.status === "streaming"
            ? ""
            : item.state.content
                .flatMap((entry) => (entry.type === "text" ? [entry.text] : [entry.name ?? entry.uri]))
                .join("\n")
      return [`**Tool: ${item.name}**\n\n**Input:**\n\`\`\`json\n${input}\n\`\`\`\n\n${output}`]
    })
    return [`## Assistant\n\n${content.join("\n\n")}`]
  })
  return `# ${session.title}\n\n**Session ID:** ${session.id}\n**Created:** ${new Date(session.time.created).toLocaleString()}\n**Updated:** ${new Date(session.time.updated).toLocaleString()}\n\n---\n\n${body.join("\n\n---\n\n")}\n`
}

function checkpointSummary(text: string) {
  return /<summary>\n([\s\S]*)\n<\/summary>\s*<\/conversation-checkpoint>/.exec(text)?.[1] ?? text
}

export function parseApplyPatchFiles(value: unknown) {
  if (!Array.isArray(value)) return []
  return value.flatMap((item) => {
    const file = recordValue(item)
    if (!file) return []
    const status = stringValue(file.status)
    const type =
      stringValue(file.type) ??
      (status === "added" ? "add" : status === "deleted" ? "delete" : status === "modified" ? "update" : undefined)
    const relativePath = stringValue(file.file) ?? stringValue(file.relativePath)
    const filePath = stringValue(file.filePath) ?? relativePath
    const patch = stringValue(file.patch)
    const additions = finiteNumber(file.additions)
    const deletions = finiteNumber(file.deletions)
    if (
      !type ||
      !relativePath ||
      !filePath ||
      patch === undefined ||
      additions === undefined ||
      deletions === undefined
    )
      return []
    return [{ type, relativePath, filePath, patch, additions, deletions, movePath: stringValue(file.movePath) }]
  })
}

export function parseQuestions(value: unknown) {
  if (!Array.isArray(value)) return []
  return value.flatMap((item) => {
    const entry = recordValue(item)
    const question = stringValue(entry?.question)
    return question
      ? [{ question, ...(typeof entry?.multiple === "boolean" ? { multiple: entry.multiple } : {}) }]
      : []
  })
}

export function parseQuestionAnswers(value: unknown) {
  if (!Array.isArray(value)) return
  return value.map((answer) =>
    Array.isArray(answer) ? answer.filter((item): item is string => typeof item === "string") : [],
  )
}

export function parseDiagnostics(value: unknown, filePath: string) {
  const diagnostics = recordValue(value)?.[filePath]
  if (!Array.isArray(diagnostics)) return []
  return diagnostics
    .flatMap((item) => {
      const diagnostic = recordValue(item)
      const start = recordValue(recordValue(diagnostic?.range)?.start)
      const line = finiteNumber(start?.line)
      const character = finiteNumber(start?.character)
      const message = stringValue(diagnostic?.message)
      if (diagnostic?.severity !== 1 || line === undefined || character === undefined || !message) return []
      return [{ range: { start: { line, character } }, message }]
    })
    .slice(0, 3)
}
