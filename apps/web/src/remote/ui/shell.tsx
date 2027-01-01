import { PhoneAccess, PhoneAccountResult } from "./phone/details/access"
import { PhoneWorkspace } from "./phone/workspace"
import { createPhoneNavigation, screenDestinations, sessionRetired } from "./phone/navigation"
import { RemovalNotices } from "./phone/removal-notices"
import { createComposerMemory, ComposerMemoryContext } from "./composer-memory"
import { isSessionID, noticeSequence } from "@ycoding-ai/remote"
import { hasTranscriptTool } from "./session-tool-nav"
import { CueRecallPage, ManualTakeoverPage, NewChatLocationPage, PendingMessagesPage, ProfileEffortPage, PromptMapPage, SideChatsPage, ToolDetailsPage } from "./session-tool-pages"
import { VoiceAudioDialog } from "./voice-audio-settings"
import { setVoiceConnection, setVoiceReadiness, setVoiceSettingsOpen, voiceAccount, composerVoiceBusy, setConversationBusy, voiceChatPlan, voiceConnection, voicePreferences, voiceReadiness, voiceRoute, voiceSelection, voiceUnreadable } from "../voice-preference"
import { openVoiceAudio } from "../voice-audio"
import { playCue } from "../voice-audition"
import { checkRemoteVoice, openRemoteVoice, remoteVoiceError } from "../voice-remote"
import { VoiceConversationPanel } from "./voice-conversation"
import { For, Show, createComputed, createEffect, createMemo, createRenderEffect, createSignal, on, onCleanup, onMount, untrack, type JSX } from "solid-js"
import { Portal } from "solid-js/web"
import { createThrottler } from "@tanstack/solid-pacer"
import { useLocation, useNavigate, useRouter } from "@tanstack/solid-router"
import { browserStorage } from "../../lib/storage"
import { projectHomeRouteOptions, projectScreenRouteOptions, sessionsRouteOptions } from "../../routes"
import { Link } from "../../ui/link"
import { Chip } from "../../ui/chip"
import { Collapsible } from "../../ui/collapsible"
import { Icon, type IconName } from "../../ui/icon"
import { approvalModeWord, approvalWord, executionModeWord, nextApprovalMode, nextExecutionMode } from "../autonomy"
import { Modal } from "../../ui/modal"
import { watchKeyboardChrome } from "../../ui/visual-viewport"
import { CustomSelect } from "../../ui/custom-select"
import { ThemeToggle } from "../../ui/site"
import { RecoveryPage, StartPage } from "./access-pages"
import { AccessNavigation } from "./access-navigation"
import { isAlertDeviceID, readSessionSearch, sessionSearch } from "../alert"
import { AnswerLinkNotice, connectAnswers } from "./intelligent/answer-link"
import { useRemote } from "../context"
import { createVoiceSession, playVoiceTransitionCue, voiceScope, type VoiceSessionState } from "../voice-session"
import { captureWatchDelay, createMeetingWorkspace, isMeetingJumpScreen, meetingUnreadable, phaseOf, textOf, readMeetingReadiness, readMeetingScreen, readVoiceReadiness, setMeetingReadiness, type MeetingScreen } from "../meeting"
import { MeetingBar } from "./meeting"
import { MeetingScreenHost, type MeetingScreenHostProps } from "./meeting-jump"
import { createMeetingDraft } from "./meeting-surfaces"
import { preloadKeepAwake, preloadWorkspaces } from "../preload"
import { SIGN_IN_PROVIDERS } from "../http"
import { createInviteHttp } from "../http"
import { normalizeAccessKey } from "../invite"
import {
  generationSpeedDisplay,
} from "../projection"
import {
  collapsedDecisionLabel,
  type DockedDecision,
  nextCollapsedKey,
  actionableDecisions,
  focusedDecision,
  subagentQuestionHeader,
  withQueuePosition,
} from "../decision-dock"
import { selectedConnectorWorkspace, type RemoteStoreState, type SessionInfoView } from "../store"
import {
  boundPlacement,
  standalonePlacement,
  accountReadState,
  cachedSessionsView,
  childQuestionBlocked,
  connectionLabel,
  deviceAvailabilityView,
  hasWaitingSession,
  heldSend,
  remoteEntryView,
  waitingSessionCount,
  sessionAvailabilityView,
  sessionProjectLabel,
  summarizeConnection,
  workspaceLabels,
  telemetryConsentAlert, telemetryConsentNoticeView,
  selectedTranscript,
  type DeviceAvailabilityView,
  type TranscriptPresentation,
} from "../view-model"
import { officeInputFromRemote } from "../office/adapter"
import { projectOffice } from "../office/model"
import { OfficeWorkspace } from "../office/OfficeWorkspace"
import { OfficeBar, OfficeFloor } from "../office/OfficeFloor"
import type { OfficeActor } from "../office/types"
import { createOfficeSettings, type OfficeSettingsStore, type WorkspacePresentation } from "../office/storage"
import { Composer, type ComposerApproval } from "./composer"
import { readSessionBranch, readSessionDirectory } from "./agent-branch"
import { CommandPalette, WorkspacePalette, focusComposerField, type PaletteHandlers } from "./command-palette"
import type { PaletteModelBinding } from "./command-palette-model"
import { modelSelectionKey } from "./composer-logic"
import { NewSessionButton, NewSessionComposer, WorkspaceOverview } from "./new-session"
import { applySelectedFocusSuggestion } from "./landing-model"
import { ProviderConnect } from "./provider-connect"
import { DotsConnection } from "./dots-connection"
import type { CatalogTarget } from "../catalog"
import { ProjectsPage, ProjectPanel, ProjectsDialogs, ProjectStatus, ProjectFreshness, createProjectsData } from "./projects"
import { WorkspacesPage } from "./workspaces"
import { createRemoteQuery } from "../query"
import { liveCounts, projectOf, type ProjectDetail } from "../coordination"
import { UsagePage } from "./usage"
import { ArtifactDock } from "./artifact-dock"
import { SessionFilesPage } from "./session-files"
import { QuickActivity, QuickDock, QuickSessions, QuickSettings, dockTitles, type DockScreen } from "./quick-dock"
import { UsageDock } from "./usage-dock"
import { readDockReturn } from "./usage-period"
import { onScreenEvent } from "./intelligent/screen-events"
import { isIntelligentNavScreen, routeIntelligentScreen } from "./intelligent/screen-nav"
import { AccountSettings, moveRadio, DeviceSettings } from "./settings"
import { bindWorkspaceDisplay, SettingsPage } from "./settings-page"
import { RequestCard } from "./conversation"
import { FocusChanges } from "./focus-changes"
import { changesIdentity } from "./focus-changes-view"
import { PendingDecisions } from "./pending-decisions"
import { DecisionHistoryPage, ReviewBox, ReviewItemCard, TeamReviewPage } from "./review-box"
import { RequestPage, type RequestPageScreen } from "./request-page"
import { SkillConflictPage } from "./skill-conflict"
import { PresenceList } from "./presence-list"
import { TranscriptNavigation } from "./transcript-nav"
import { ATELIER_PANEL_ID, ATELIER_VIEWS, atelierShortcut, atelierTabID, createAtelierView, plainShortcutBlocked, runAtelierShortcut, runComposerShortcut, type AtelierView, type AtelierViewStore } from "./atelier-view"
import { AtelierViewTabs } from "./board"
import { SessionBoard } from "./session-board"
import { EvidenceContext } from "./evidence-context"
import { CompanionPanel, createReadingRoom, ReaderPanels, ReaderSwitch, type ReadingRoom } from "./reading-room"
import { JumpControls, jumpBehavior } from "./transcript-rail"
import { createNotificationInbox, NotificationCenter, NotificationsInboxPage, ToastLayer } from "./notifications"
import { TodoPanel } from "./todo-panel"
import { SessionIdentity } from "./session-identity"
import { ManageSessionScreen, SessionManageActions } from "./session-actions"
import { LoadingPlaceholder } from "./loading"
import { SubagentBar, TeamAnswerForm } from "./subagent-bar"
import { createRowVirtualizer, sameKeys, scrollParent } from "./virtual-rows"
import { RunningExecution, TeamOpsWorkspace, TeamView, type TeamOpsDetailRef } from "./team-view"
import { isDeferredQuestion, type TeamActionOutcome, readableSessionTitle } from "./team-model"
import { parseOpsScreenEvent, parseProjectScreenEvent, resolveOpsScreenSelection, type OpsMachineRef, type OpsProjectRef, type OpsView } from "./team-ops"
import { createSwarmExecution } from "./team-children"
import { interactionControlVisible, interactionViewLabel } from "../interaction-control"
import { accessCapabilities, missingInteractionAccess } from "./access-capabilities"
import type { AccessReportState } from "./access-capabilities"
import { IdleControlPill, InteractionControl, InteractionPreview, isAllowedSettingsUrl } from "./interaction-control"
import { MacSetupPanel } from "./interaction-control-mac"
import { ReviewCount } from "./review-count"
import { settingsDestination } from "./settings-navigation"
import { applyVoiceScreenEvent, VoiceAudioPage } from "./voice-audio-page"
import { FocusContext } from "./focus-context"
import { SharedCompanionSurface, SharedContextBreakdownPanel, SharedDestinations, SharedWorkspaceFrame, WORKSPACE_DESTINATIONS, type SharedDestination } from "./shared-workspace"
import { AudioAccessPages, createScreenGuide, createScreenReview, ScreenGuide, GridGlyph, ScreenIndexDialog, ScreenReviewBar, SuitePages, WorkspaceOpsNav } from "./screen-index"
import {
  dispatchScreenRouteEvent,
  formatScreenHash,
  isFilesScreenNumber,
  isRoutableScreenNumber,
  isUsageReportScreenNumber,
  isValidScreenNumber,
  parseScreenHash,
  SCREEN_LIST,
  screenByNumber,
  screenReviewKey,
  shouldShowOpsNav,
  type OpsNavTarget,
} from "./screen-index-model"
import { workspaceDisplay, updateWorkspaceDisplay, matchesWorkspaceKey } from "./workspace-display"
import { ComponentStatePanel } from "./component-states"
import { resolveComponentStateTransition, type ComponentStateScreen, type ComposerHeldMutation } from "./component-states-model"
import { activityCounts } from "./team-model"
import { McpApp } from "./mcp-app"
import "./top-bar.css"
import "./management-pages.css"
import "./telemetry-consent.css"
import { appCandidate, currentAppSource, McpAppResult, type AppSource, type OpenMcpApp } from "./mcp-app-result"
import { toolDisplayName } from "../presentation/tool-display"
import { SessionGoalPage, SessionStatusDetails } from "./status-bar"
import { StatusFooter, StatusFooterTail, openCommandPalette } from "./status-footer"
import { sessionActivity, sessionCostText } from "./status-footer-model"
import { isManagedSubagent, siblingTargets } from "./team-model"
import { interactionWatched } from "./management-pages-model"
import {
  activeWorkspaceTool,
  applyCompanionClose,
  captureFocusAnchor,
  captureVisibleFocusAnchor,
  settingsCloseTarget,
  settingsSessionReturn,
  type SettingsOrigin,
  companionEdgeForDisplay,
  isCompanionExplicitlyClosed,
  isMeetingOpenOnDevice,
  missingCapabilityKeys,
  readCapabilityMap,
  recordCompanionExplicitClose,
  resolveFocusAnchor,
  resolveSettingsCatalogTarget,
  screenRouteHash,
  shouldAutoOpenCompanion,
  shouldShowPresentationSwitch,
  remoteActivityDestinations,
  remoteSurfaceComposition,
  connectionStatusView,
  connectionUpdate,
  crossWorkspaceSessionStatus,
  filterSessionLibraryRows,
  sessionChips,
  sessionNeedsAttention,
  prioritizePanelSessions,
  groupRailSessions,
  sessionFilterCounts,
  sessionFilters,
  sessionRowSignal,
  transcriptContextMessages,
  sessionCompanionSummary,
  routePanelExitMs,
  views,
  shouldClearOverlayOnDeviceChange,
  visibleCarouselSessions,
  type CachedFocusPosition,
  type CompanionCloseScope,
  type RemoteView,
  type SessionLibraryLifecycle,
} from "./shell-model"
export { filterSessionLibraryRows, type SessionLibraryLifecycle } from "./shell-model"

type SuiteOverlayScreen = 64 | 67 | 68 | 69 | 70 | 72 | 73 | 74 | 75 | 76 | 77 | 78 | 79 | 80 | 88 | 89 | 90 | 91 | 92 | 93 | 94 | 95 | 96 | 97 | 98 | 99 | 100 | 112 | 116

const requestPageScreen = (screen: number): RequestPageScreen | undefined =>
  screen === 89 || screen === 90 || screen === 91 || screen === 92 || screen === 93 ? screen : undefined

function suiteOverlaySpec(screen: number): { readonly screen: SuiteOverlayScreen; readonly group: string } | undefined {
  if (screen === 64) return { screen: 64, group: "Access & navigation" }
  if (screen === 67) return { screen: 67, group: "Access & navigation" }
  if (screen === 68) return { screen: 68, group: "Access & navigation" }
  if (screen === 69) return { screen: 69, group: "Access & navigation" }
  if (screen === 70) return { screen: 70, group: "Access & navigation" }
  if (screen === 72) return { screen: 72, group: "Session tools" }
  if (screen === 73) return { screen: 73, group: "Session tools" }
  if (screen === 74) return { screen: 74, group: "Session tools" }
  if (screen === 112 || screen === 116) return { screen, group: "Audio & access" }
  if (screen === 75 || screen === 76 || screen === 77) return { screen, group: "Session tools" }
  if (screen === 78 || screen === 79) return { screen, group: "Session tools" }
  if (screen === 80) return { screen: 80, group: "Session tools" }
  if (screen === 88) return { screen: 88, group: "Decisions & recovery" }
  if (screen === 89) return { screen: 89, group: "Decisions & recovery" }
  if (screen === 90) return { screen: 90, group: "Decisions & recovery" }
  if (screen === 91) return { screen: 91, group: "Decisions & recovery" }
  if (screen === 92) return { screen: 92, group: "Decisions & recovery" }
  if (screen === 93) return { screen: 93, group: "Decisions & recovery" }
  if (screen === 94) return { screen: 94, group: "Decisions & recovery" }
  if (screen === 95) return { screen: 95, group: "Decisions & recovery" }
  if (screen === 96 || screen === 97 || screen === 98) return { screen, group: "Files & results" }
  if (screen === 99) return { screen: 99, group: "Files & results" }
  if (screen === 100) return { screen: 100, group: "Files & results" }
  return undefined
}


function McpResultPicker(props: { readonly scope: string; readonly close: () => void; readonly sessions: () => void }) {
  const remote = useRemote()
  const [selection, select] = createSignal<AppSource>()
  const candidates = createMemo(() => {
    const state = remote.state()
    const view = state.view
    const deviceID = state.activeDeviceID
    if (!deviceID || !view || view.id !== state.activeSessionID) return []
    return view.messages.flatMap(message => message.kind !== "assistant" || message.shortened || !message.id.trim() ? [] : message.parts.flatMap(part => {
      if (!appCandidate(part)) return []
      const source: AppSource = {
        deviceID, generation: state.generation, sessionID: view.id, sourceEpoch: view.sourceEpoch,
        messageID: message.id, callID: part.callID, name: part.name, completed: part.completed,
      }
      return [{ source, part }]
    }))
  })
  const selected = createMemo(() => {
    const source = selection()
    return source && currentAppSource(source, remote.state()) ? source : undefined
  })
  createEffect(() => {
    if (selection() && !selected()) select(undefined)
  })
  return <section class="mcp-app-result" data-mcp-picker="true" aria-label="Completed tool results">
    <Show when={selected()} keyed fallback={<>
      <p class="companion__note" role="status">{candidates().length ? "Choose a completed tool result to check for an MCP app." : "Open a Session with a completed tool result to inspect an MCP app."}</p>
      <Show when={!candidates().length}><button type="button" class="button button--secondary" onClick={props.sessions}>Open Sessions</button></Show>
      <For each={candidates()}>{(candidate, index) => <button type="button" class="button button--secondary" data-mcp-result={candidate.source.callID} onClick={() => select(candidate.source)}>
        {index() + 1} · {toolDisplayName(candidate.part.name, candidate.part.structured)}
      </button>}</For>
    </>}>{source => {
      const current = () => currentAppSource(source, remote.state())
      const text = createMemo(() => {
        const result = candidates().find(item => item.source.messageID === source.messageID && item.source.callID === source.callID)
        const output = result?.part.content.flatMap(block => block.kind === "text" ? [block.text] : []).join("\n") ?? ""
        return output.length > 4000 ? `${output.slice(0, 4000)}…` : output
      })
      return <>
        <button type="button" class="button button--ghost" onClick={() => select(undefined)}>All completed results</button>
        <h3 class="companion__heading">{toolDisplayName(source.name)}</h3>
        <Show when={text()}><pre class="output"><code>{text()}</code></pre></Show>
        <Show when={remote.state().transport.kind === "open"} fallback={<p role="status">Reconnect to this machine to open the MCP app.</p>}>
        <McpAppResult scope={props.scope} text={text()} load={async () => current() ? remote.store.loadMcpApp(source.sessionID, source.messageID, source.callID) : undefined}
          handlers={{
            callTool: async (tool, args) => current() ? remote.store.callMcpAppTool(source.sessionID, source.messageID, source.callID, tool, args) : undefined,
            readResource: async uri => current() ? remote.store.readMcpAppResource(source.sessionID, source.messageID, source.callID, uri) : undefined,
            sendMessage: async text => {
              if (!current() || !await remote.store.sendPrompt({ text, delivery: "queue", evidenceCurrent: current })) throw new Error("The message was not confirmed for this tool result.")
            },
          }}
          onOpen={app => {
            if (!current()) return
            const scope = props.scope
            props.close()
            window.dispatchEvent(new CustomEvent("ycoding:companion-app", { detail: { ...app, get scope() { return current() ? scope : undefined } } }))
          }} />
        </Show>
      </>
    }}</Show>
  </section>
}

export function RemoteShell(props: { readonly path: () => string }): JSX.Element {
  bindWorkspaceDisplay()
  const remote = useRemote()
  const inbox = createNotificationInbox()
  const navigate = useNavigate()
  const router = useRouter()
  const search = useLocation({ select: (location): Readonly<Record<string, unknown>> => location.search })
  const originWorkspaceID = () => {
    const workspaceID = search().workspace_id
    return typeof workspaceID === "string" ? workspaceID : undefined
  }
  const state = () => remote.state()
  const readPhoneLayout = () => getComputedStyle(document.documentElement).getPropertyValue("--yc-phone-layout").trim() === "1"
  const [phoneLayout, setPhoneLayout] = createSignal(readPhoneLayout())
  const navigation = createPhoneNavigation(phoneLayout)
  const memory = createComposerMemory()
  let rememberWide: ((from: AtelierView) => void) | undefined
  let openWide: ((sessionID: string) => void) | undefined
  const [readingWide, setReadingWide] = createSignal(false)
  const [watchingWide, setWatchingWide] = createSignal(false)
  const [guideView, setGuideView] = createSignal<AtelierView>()
  const savedAtelier = createAtelierView(phoneLayout, undefined, from => rememberWide?.(from), () => state().activeSessionID)
  const atelier: AtelierViewStore = {
    ...savedAtelier,
    view: () => {
      if (!phoneLayout()) return guideView() ?? savedAtelier.view()
      const id = navigation.page().id
      return id === "board" || id === "timeline" ? id : "focus"
    },
    set: (next, immediate) => {
      if (!phoneLayout()) return savedAtelier.set(next, immediate)
      const sessionID = state().activeSessionID
      if (sessionID && !sessionRetired(state(), sessionID) && navigation.page().id !== next) navigation.go(next, { sessionID })
    },
  }
  let projectOpener: HTMLElement | undefined
  const syncLayout = () => {
    const phone = readPhoneLayout()
    if (phone === phoneLayout()) return
    const transferMeeting = phone && meetingScreen() ? audioScreen() : undefined
    const id = state().activeSessionID
    const editing = document.activeElement?.matches("textarea.composer__input")
    const landing = phone && view() === "/remote" && document.querySelector(".route-panel:not([inert]) .new-session-composer")
    const workspaceID = originWorkspaceID()
    const target = workspaceID ? { workspaceID } : undefined
    const draft = landing && memory.snapshot(target)
    const continueLanding = draft && (editing || draft.text || draft.context.attachments.length || draft.pastes.length || memory.reading(memory.scope(target)))
    const project = id && !sessionRetired(state(), id) && projects.currentSessionID() === id && projects.membership()
    const transferProject = project && (phone
      ? document.querySelector("dialog.project-sheet[open], .project-desktop:not([hidden]):focus-within")
      : navigation.page().owner === id && (document.activeElement === projectOpener || document.activeElement?.closest("dialog.phone-sheet[open] .phone-project-context")))
    projectOpener = undefined
    if (phone) {
      rememberWide?.(atelier.view())
      if (id && navigation.page().owner === id && navigation.page().id === "focus") navigation.page().anchor = atelier.memory(id).anchor
    } else {
      navigation.remember()
      if (id && navigation.page().owner === id && navigation.page().id === "focus") atelier.remember(id, { anchor: navigation.page().anchor })
      if (transferProject && navigation.sheet()?.id === "run") navigation.back()
    }
    setPhoneLayout(phone)
    if (transferMeeting !== undefined) {
      navigation.screen(transferMeeting)
      return
    }
    if (continueLanding && navigation.page().id === "home" && !navigation.sheet()) navigation.newChat(workspaceID, true)
    if (editing && !document.querySelector("dialog[open]")) {
      if (phone && navigation.page().id === "focus") {
        navigation.setEditorHidden(false)
        navigation.page().focus = ".phone-compose .composer__input"
      }
      if (!phone && view() === "/remote/session") window.dispatchEvent(new Event("ycoding:composer-expand"))
      document.querySelector<HTMLTextAreaElement>(".phone-compose .composer__input, .route-panel:not([inert]) .composer__input")?.focus({ preventScroll: true })
    }
    if (!id || !transferProject || document.querySelector("dialog[open]")) return
    if (!phone) {
      document.querySelector<HTMLElement>(".project-context-toggle")?.focus({ preventScroll: true })
      return
    }
    if (navigation.page().owner !== id || navigation.page().id !== "focus") return
    projectOpener = document.querySelector<HTMLElement>(".phone__header .phone__heading") ?? undefined
    if (!projectOpener) return
    projectOpener.focus({ preventScroll: true })
    navigation.showSheet("run", { sessionID: id })
    document.querySelector<HTMLElement>('dialog.phone-sheet[open] .phone-project-context [aria-label="Project"]')?.focus()
  }
  const coarse = matchMedia("(pointer: coarse)")
  window.addEventListener("resize", syncLayout)
  coarse.addEventListener("change", syncLayout)
  onCleanup(() => {
    window.removeEventListener("resize", syncLayout)
    coarse.removeEventListener("change", syncLayout)
  })
  const [newSessionWorkspace, setNewSessionWorkspace] = createSignal<{ readonly deviceID: string | undefined; readonly workspaceID: string }>()
  const newSessionWorkspaceID = () => {
    const entry = newSessionWorkspace()
    return entry && entry.deviceID === state().activeDeviceID ? entry.workspaceID : undefined
  }
  const setNewSessionWorkspaceID = (workspaceID: string | undefined) => {
    setNewSessionWorkspace(workspaceID ? { deviceID: state().activeDeviceID, workspaceID } : undefined)
  }
  const savedOffice = createOfficeSettings()
  const office: OfficeSettingsStore = {
    ...savedOffice,
    presentation: () => atelier.inCreatedSession() ? "conversation" : savedOffice.presentation(),
    present: (next) => {
      atelier.clearCreated()
      return savedOffice.present(next)
    },
  }
  const activeDeviceName = () => {
    const device = state().devices.find((entry) => entry.id === state().activeDeviceID)
    return device === undefined ? summarizeConnection(state().connection).label : remote.deviceName(device)
  }
  createEffect(() => {
    const scope = remote.scope()
    const owner = state().owner?.id
    const connection = scope && owner && state().connection.kind === "connected" && state().transport.kind === "open"
      ? { key: `${scope.deviceID}:${scope.generation}`, machine: activeDeviceName(), runtime: JSON.stringify([owner, scope.deviceID]) }
      : undefined
    untrack(() => setVoiceConnection(connection))
  })
  onCleanup(() => setVoiceConnection(undefined))
  const view = (): RemoteView => views.find((entry) => entry === props.path()) ?? "/remote"
  const entry = () => remoteEntryView(accountReadState({ connection: state().connection, owner: state().owner }))
  const canCreateSession = () => state().connection.kind === "connected" && state().transport.kind === "open"
  const meetingWorkspaceID = () => phoneLayout() && !navigation.page().owner
    ? navigation.page().workspace ?? state().selectedWorkspaceID ?? selectedConnectorWorkspace(state(), newSessionWorkspaceID())
    : selectedConnectorWorkspace(state(), newSessionWorkspaceID())
  const meeting = createMeetingWorkspace(remote.store.link, () => canCreateSession() ? remote.scope() : undefined, meetingWorkspaceID)
  const [meetingReturn, setMeetingReturn] = createSignal<{ sessionID: string; workspaceID: string; meetingID: string; deviceID: string }>()
  const [audioScreen, setAudioScreen] = createSignal<number>()
  const audioActive = createMemo(() => audioScreen() !== undefined)
  const [suiteOverlay, setSuiteOverlay] = createSignal<SuiteOverlayScreen>()
  const suitePageActive = createMemo(() => suiteOverlay() !== undefined)
  const meetingScreen = () => readMeetingScreen(audioScreen() ?? 0)
  const meetingAccount = remote.select(state => state.owner?.id)
  const meetingMachine = remote.select(state => state.activeDeviceID)
  const meetingDraft = createMemo(on([meetingAccount, meetingMachine], () => {
    const draft = createMeetingDraft()
    draft.mic[1](false)
    return draft
  }))
  const meetingSession = () => {
    const session = state().selectedSessionInfo
    const workspaceID = meetingWorkspaceID()
    if (!workspaceID || !session || session.parentID || session.scope !== "bound" || session.archived || !session.directory ||
      session.id !== state().activeSessionID || sessionRetired(state(), session.id) || state().deletedSessionIDs?.includes(session.id)) return undefined
    if (phoneLayout() && navigation.page().owner && navigation.page().owner !== session.id) return undefined
    return selectedConnectorWorkspace({ sessionGroups: state().sessionGroups, selectedSessionInfo: session }) === workspaceID ? session.id : undefined
  }
  const activeMeetingID = () => meeting.reopened()?.item.id ?? meeting.room()?.meetingID
  const MeetingPage = (page: Pick<MeetingScreenHostProps, "openScreen" | "onOpenSession" | "onScreenChange" | "onBack"> & { readonly leaveReview?: () => void }) => {
    const openWork = (sessionID: string) => {
      const deviceID = state().activeDeviceID
      const workspaceID = meetingWorkspaceID()
      const meetingID = activeMeetingID()
      if (!deviceID || !workspaceID || !meetingID || !canCreateSession() || !isSessionID(sessionID) || sessionRetired(state(), sessionID)) return
      setMeetingReturn({ deviceID, workspaceID, meetingID, sessionID })
      page.leaveReview?.()
      page.onOpenSession?.(sessionID)
    }
    return <MeetingScreenHost draft={meetingDraft()} sessionID={meetingSession()} deviceName={activeDeviceName()}
      projectName={state().sessionGroups.find(group => group.id === meetingWorkspaceID())?.name}
      variant="inline" openScreen={page.openScreen} listenScreenEvents={false} meeting={meeting}
      connected={canCreateSession()} generation={state().generation} deviceID={state().activeDeviceID} workspaceID={meetingWorkspaceID()}
      onOpenSession={page.onOpenSession} onOpenWork={openWork} onScreenChange={page.onScreenChange} onBack={page.onBack} />
  }
  const phoneMeetingPage = (number: number) => <MeetingPage openScreen={readMeetingScreen(number)} onOpenSession={navigation.openSession}
    onBack={navigation.back} onScreenChange={next => {
      if (!next) return navigation.back()
      const screen = SCREEN_LIST.find(entry => readMeetingScreen(entry.number) === next)?.number
      const id = screen && screenDestinations[screen - 1]
      if (id && screen !== number) navigation.go(id, { screen })
    }} />
  const linkedMeeting = () => {
    const link = meetingReturn()
    return link && !meeting.revoked() && !sessionRetired(state(), link.sessionID) && state().activeSessionID === link.sessionID &&
      state().activeDeviceID === link.deviceID && meetingWorkspaceID() === link.workspaceID && activeMeetingID() === link.meetingID
  }
  const meetingBar = (back: () => void) => <Show when={linkedMeeting()}>
    <div class="meeting-bar" role="region" aria-label="Linked meeting">
      <button type="button" class="button button--ghost button--small" onClick={() => { if (linkedMeeting()) back() }}><Icon name="arrow-left" size={16} />Back to meeting</button>
      <span>{meeting.reopened()?.item.title ?? textOf(meeting.room()?.snapshot.title)}</span>
    </div>
  </Show>
  const backToPhoneMeeting = () => {
    const prior = navigation.visit().stack.at(-2)
    if (prior?.target.screen === 27 && prior.device === state().activeDeviceID) return navigation.back()
    navigation.screen(27)
  }
  createEffect(on(remote.select(current => current.owner?.id), (_, previous) => {
    if (previous === undefined) return
    setMeetingReturn(undefined)
    meeting.clear()
  }, { defer: true }))
  let previousDeviceID: string | undefined = untrack(() => state().activeDeviceID)
  createEffect(on(remote.select(current => current.activeDeviceID), (deviceID) => {
    const clear = shouldClearOverlayOnDeviceChange(previousDeviceID, deviceID)
    previousDeviceID = deviceID
    if (!clear) return
    setMeetingReturn(undefined)
    setAudioScreen(undefined)
    setSuiteOverlay(undefined)
    meeting.clear()
  }, { defer: true }))
  const readinessTarget = createMemo(() => {
    const scope = canCreateSession() ? remote.scope() : undefined
    const workspaceID = meetingWorkspaceID()
    const owner = state().owner?.id
    return scope && workspaceID && owner ? { key: JSON.stringify([owner, scope.deviceID, scope.generation, workspaceID]), scope, workspaceID } : undefined
  }, undefined, { equals: (previous, next) => previous?.key === next?.key })
  createComputed(on(() => readinessTarget()?.key, () => {
    setMeetingReadiness(undefined)
    setVoiceReadiness(undefined)
  }))
  createEffect(() => {
    const target = readinessTarget()
    if (!target) return
    let cancelled = false
    onCleanup(() => { cancelled = true })
    void untrack(() => meeting.capabilities(target.scope, target.workspaceID)).then(result => {
      if (cancelled || readinessTarget()?.key !== target.key) return
      setMeetingReadiness(readMeetingReadiness(result))
      setVoiceReadiness(readVoiceReadiness(result))
    }, () => {
      if (cancelled || readinessTarget()?.key !== target.key) return
      setMeetingReadiness(meetingUnreadable)
      setVoiceReadiness(voiceUnreadable)
    })
  })
  onCleanup(() => {
    setMeetingReadiness(undefined)
    setVoiceReadiness(undefined)
  })
  const requested = () => view() === "/remote/session" ? readSessionSearch(search()) : undefined
  const ownsSessionRoute = () => {
    const target = requested()
    return target === undefined ? state().activeSessionID === undefined : target.sessionID === state().activeSessionID &&
      (target.deviceID === undefined || target.deviceID === state().activeDeviceID)
  }
  const [routeError, setRouteError] = createSignal<string>()
  connectAnswers({ state, atelier, requested, routeError, open: (deviceID, sessionID) => {
    if (deviceID === state().activeDeviceID && sessionRetired(state(), sessionID)) return
    void navigate({ to: "/remote/session", search: sessionSearch(sessionID, deviceID), replace: true })
  } })
  const ownsSessionDevice = () => {
    const deviceID = requested()?.deviceID
    return routeError() === undefined && (deviceID === undefined || deviceID === state().activeDeviceID)
  }
  let readAlert: string | undefined
  let reread: string | undefined
  const usageDevice = () => { const deviceID = search().device_id; return view() === "/remote/usage" && typeof deviceID === "string" ? deviceID : undefined }
  const [usageLanded, setUsageLanded] = createSignal<string>()
  const [activation, setActivation] = createSignal(0)
  const ownsUsageRoute = () => usageDevice() === undefined || usageDevice() === usageLanded()
  const usageActive = () => view() === "/remote/usage" && routeError() === undefined && ownsUsageRoute()
  const sessionsDevice = () => { const deviceID = search().device_id; return view() === "/remote/sessions" && typeof deviceID === "string" ? deviceID : undefined }
  const [sessionsLanded, setSessionsLanded] = createSignal<string>()
  const ownsSessionsRoute = () => sessionsDevice() === undefined || sessionsDevice() === sessionsLanded()
  const sessionsActive = () => view() === "/remote/sessions" && routeError() === undefined && ownsSessionsRoute()
  const sessionsRoute = (hash?: string) => sessionsRouteOptions(state().activeDeviceID ?? sessionsDevice(), hash)
  const projectID = () => {
    const groupID = search().group_id
    return view() === "/remote/projects" && typeof groupID === "string" ? groupID : undefined
  }
  const projectDevice = () => projectID() === undefined ? undefined : search().device_id
  const projectsActive = () => view() === "/remote/projects" && routeError() === undefined && (projectID() === undefined || isAlertDeviceID(projectDevice()) && projectDevice() === state().activeDeviceID)
  type OfflineTarget = { readonly landing: string; run: number }
  let landingRun = 0
  let sessionLanded: string | undefined
  let leavingSession: string | undefined
  let offlineRead: ReturnType<typeof setTimeout> | undefined
  let offlineReads = 0
  let offlineTarget: OfflineTarget | undefined
  const offlineTargetLive = (target: OfflineTarget) => offlineTarget === target && target.run === landingRun
  const armOfflineRead = (target: OfflineTarget) => {
    if (offlineRead !== undefined) return
    offlineRead = setTimeout(() => {
      offlineRead = undefined
      if (!offlineTargetLive(target)) return
      offlineReads += 1
      untrack(() => { void remote.store.load().finally(() => { if (offlineTargetLive(target)) armOfflineRead(target) }) })
    }, Math.min(2_000 * 2 ** offlineReads, 60_000))
  }
  const holdOfflineTarget = (landing: string) => {
    if (offlineTarget?.landing === landing) offlineTarget.run = landingRun
    else {
      clearTimeout(offlineRead)
      offlineRead = undefined
      offlineReads = 0
      offlineTarget = { landing, run: landingRun }
    }
    armOfflineRead(offlineTarget)
  }
  onCleanup(() => {
    clearTimeout(offlineRead)
    offlineRead = undefined
    offlineTarget = undefined
  })
  const landOnMachine = (deviceID: string, landing: string, copy: { readonly unavailable: string; readonly offline: string }) => {
    const device = state().devices.find((item) => item.id === deviceID)
    if ((device?.status !== "active" || !device.online) && deviceID !== state().activeDeviceID && reread !== landing) {
      reread = landing
      untrack(() => { void remote.store.load() })
      return false
    }
    if (device === undefined || device.status !== "active") { offlineTarget = undefined; setRouteError(copy.unavailable); return false }
    if (!device.online) { setRouteError(copy.offline); holdOfflineTarget(landing); return false }
    offlineTarget = undefined
    if (deviceID !== state().activeDeviceID) { untrack(() => remote.store.connect(deviceID)); return false }
    return true
  }
  createEffect(() => {
    const target = requested()
    const usage = usageDevice()
    const sessionsMachine = sessionsDevice()
    const groupID = projectID()
    const projectMachine = projectDevice()
    const attempt = activation()
    landingRun += 1
    setRouteError(undefined)
    if (sessionsMachine !== undefined) {
      if (state().owner === undefined || sessionsMachine === sessionsLanded()) return
      const copy = { unavailable: "The machine for this Sessions link is unavailable to this account.", offline: "The machine for this Sessions link is offline. Reconnect that machine to open its Sessions." }
      if (!isAlertDeviceID(sessionsMachine)) setRouteError(copy.unavailable)
      else if (landOnMachine(sessionsMachine, JSON.stringify(["sessions", sessionsMachine, attempt]), copy)) setSessionsLanded(sessionsMachine)
      return
    }
    setSessionsLanded(undefined)
    if (usage !== undefined) {
      if (state().owner === undefined || usage === usageLanded()) return
      const copy = { unavailable: "The machine for this Usage link is unavailable to this account.", offline: "The machine for this Usage link is offline. Reconnect that machine to open its Usage." }
      if (!isAlertDeviceID(usage)) setRouteError(copy.unavailable)
      else if (landOnMachine(usage, JSON.stringify([usage, attempt]), copy)) setUsageLanded(usage)
      return
    }
    setUsageLanded(undefined)
    if (groupID !== undefined) {
      if (!/^cgrp_[A-Za-z0-9_-]{1,91}$/.test(groupID) || !isAlertDeviceID(projectMachine)) {
        setRouteError("The Project link is invalid. Select a Project from Projects.")
      } else if (state().owner !== undefined && state().activeDeviceID !== projectMachine) {
        landOnMachine(projectMachine, JSON.stringify([projectMachine, groupID, attempt]), {
          unavailable: "The machine for this Project is unavailable to this account.", offline: "The machine for this Project is offline. Reconnect it to open the Project.",
        })
      }
      return
    }
    if (target === undefined) {
      if (view() === "/remote/session" && search().session_id !== undefined) setRouteError("The Session link is invalid. Select a Session from Sessions.")
      return
    }
    if (state().owner === undefined) return
    const sessionKey = JSON.stringify([target.deviceID ?? "", target.sessionID, target.noticeID ?? "", attempt])
    if (target.deviceID !== undefined && sessionLanded !== sessionKey) {
      if (!landOnMachine(target.deviceID, sessionKey, {
        unavailable: "The machine for this Session is unavailable to this account.", offline: "The machine for this Session is offline. Reconnect that machine to open its Session." })) return
      sessionLanded = sessionKey
    }
    if (state().activeDeviceID === undefined || target.deviceID && target.deviceID !== state().activeDeviceID) return
    if (sessionRetired(state(), target.sessionID)) {
      if (leavingSession === sessionKey) return
      leavingSession = sessionKey
      untrack(() => {
        remote.store.leaveRemovedSession(target.sessionID)
        if (!phoneLayout()) {
          setSuiteOverlay(undefined)
          void navigate({ ...sessionsRoute(), replace: true }).finally(() => { leavingSession = undefined })
          return
        }
        if (navigation.page().owner === target.sessionID) navigation.reset("sessions")
        leavingSession = undefined
      })
      return
    }
    if (!canCreateSession()) return
    if (target.noticeID !== undefined && target.deviceID === state().activeDeviceID && readAlert !== `${target.deviceID}:${target.noticeID}`) {
      readAlert = `${target.deviceID}:${target.noticeID}`
      untrack(() => { void remote.store.readNotification(target.noticeID!) })
    }
    if (state().activeSessionID !== target.sessionID) untrack(() => { void remote.store.selectSession(target.sessionID) })
  })
  const openFromAlert = (value: unknown) => {
    const sessionID = Reflect.get(Object(value), "sessionID")
    const deviceID = Reflect.get(Object(value), "deviceID")
    const noticeID = Reflect.get(Object(value), "noticeID")
    if (typeof sessionID !== "string" || !isSessionID(sessionID) || (!deviceID || deviceID === state().activeDeviceID) && sessionRetired(state(), sessionID)) return
    setSuiteOverlay(undefined)
    setActivation((count) => count + 1)
    void navigate({ to: "/remote/session", search: sessionSearch(sessionID, isAlertDeviceID(deviceID) ? deviceID : undefined, typeof noticeID === "string" && noticeSequence(noticeID) !== undefined ? noticeID : undefined) })
  }
  const openUsage = (deviceID: string, hash?: string) => {
    if (view() === "/remote/usage") {
      setAudioScreen(undefined)
      setSuiteOverlay(undefined)
    }
    setActivation((count) => count + 1)
    void navigate({ to: "/remote/usage", search: { device_id: deviceID }, ...(hash ? { hash } : {}) })
  }
  const alertEvent = (event: Event) => openFromAlert(event instanceof CustomEvent ? event.detail : undefined)
  const workerMessage = (event: MessageEvent) => {
    const type = Reflect.get(Object(event.data), "type")
    if (type === "ycoding:open-session") openFromAlert(event.data)
    if (type === "ycoding:open-usage") {
      const deviceID = Reflect.get(Object(event.data), "deviceID")
      if (isAlertDeviceID(deviceID)) openUsage(deviceID)
    }
  }
  window.addEventListener("ycoding:open-session", alertEvent)
  navigator.serviceWorker?.addEventListener("message", workerMessage)
  onCleanup(() => {
    window.removeEventListener("ycoding:open-session", alertEvent)
    navigator.serviceWorker?.removeEventListener("message", workerMessage)
  })
  const meetingWatch = createMemo(() => {
    const target = readinessTarget()
    if (!target) return undefined
    const session = state().view
    const attached = meeting.room()?.workspaceID === target.workspaceID
    const shown = (phoneLayout() ? navigation.meetingActive() : meetingScreen()) || attached || session?.title === "Meeting analysis" || session?.messages.some(message => message.kind === "assistant" && message.parts.some(part => part.kind === "tool" && part.name === "meeting"))
    return shown ? target.key : undefined
  })
  createEffect(on(meetingWatch, key => {
    const target = readinessTarget()
    if (!target || !key) return
    const controller = new AbortController()
    let timer: ReturnType<typeof setTimeout> | undefined
    const watch = async () => {
      if (!document.hidden) await meeting.follow(target.scope, target.workspaceID, controller.signal)
      if (!controller.signal.aborted) timer = setTimeout(watch, document.hidden ? 3000 : captureWatchDelay(meeting.room()?.snapshot))
    }
    void watch()
    onCleanup(() => {
      controller.abort()
      clearTimeout(timer)
    })
  }))
  const projects = createProjectsData(() => true, id => phoneLayout() ? navigation.openSession(id) : openWide?.(id))
  const reader = createReadingRoom(atelier, () => phoneLayout() ? navigation.reading() : readingWide(), phoneLayout)
  const selectedID = remote.select(current => current.activeSessionID)
  const recovery = remote.select(connectionUpdate)
  const watchTeam = createMemo(() => !!selectedID() && (phoneLayout() ? navigation.watchesTeam() : view() === "/remote/session"))
  const watchInteraction = createMemo(() => phoneLayout() ? !!selectedID() && navigation.watchesInteraction() : watchingWide())
  createEffect(on(watchTeam, enabled => remote.store.watchTeam(enabled)))
  createEffect(on(watchInteraction, enabled => remote.store.watchInteraction(enabled)))
  onCleanup(() => {
    remote.store.watchTeam(false)
    remote.store.watchInteraction(false)
  })
  const settingsReturn = () => {
    const target = settingsSessionReturn(history.state?.settingsSession, state().owner?.id, state().activeDeviceID)
    return target && !sessionRetired(state(), target.session_id) ? target : undefined
  }
  return <ComposerMemoryContext.Provider value={memory}>
    <PhoneAccountResult />
    <Show when={entry() === "workspace"} fallback={<Show when={phoneLayout()} fallback={<SignInScreen />}><PhoneAccess /></Show>}>
      <WorkspacePalette>
        <Show when={phoneLayout()} fallback={<WideWorkspace />}>
          <EvidenceContext.Provider value={reader.evidence}>
            <PhoneWorkspace navigation={navigation} reader={reader} atelier={atelier} projects={projects} office={office} inbox={inbox}
              meeting={meeting} meetingDraft={meetingDraft()} workspaceID={meetingWorkspaceID()} routeError={routeError()}
              machine={activeDeviceName()} meetingPage={phoneMeetingPage} notices={<>
                <Show when={navigation.page().id === "focus" && !navigation.page().fresh && navigation.page().owner === state().activeSessionID && !routeError()}>{meetingBar(backToPhoneMeeting)}</Show>
                <Notices/>
              </>} />
            <PhoneToasts />
          </EvidenceContext.Provider>
        </Show>
        <span class="visually-hidden" role="status" aria-live="polite" aria-label="Connection update">{recovery()}</span>
      </WorkspacePalette>
    </Show>
  </ComposerMemoryContext.Provider>

  function WideWorkspace(): JSX.Element {
    const [navOpen, setNavOpen] = createSignal(false)
    const [navClosing, setNavClosing] = createSignal(false)
    const [navGeneration, setNavGeneration] = createSignal(1)
    createEffect(on(remote.select(current => current.hiddenSessionIDs), hidden => {
      if (!hidden?.length) return
      if (settingsOrigin && hidden.includes(readSessionSearch(settingsOrigin.search)?.sessionID ?? "")) settingsOrigin = undefined
      const current = providerConnect()?.target
      if (current && "sessionID" in current && hidden.includes(current.sessionID)) setProviderConnect(undefined)
      const closed = state().closedSessionID
      if (!state().activeSessionID && closed && hidden.includes(closed)) {
        setSuiteOverlay(undefined)
        setTeamVisible(false)
        setTeamOpen(false)
        setFloor(undefined)
      }
    }))
    const [providerConnect, setProviderConnect] = createSignal<{ readonly target: CatalogTarget; readonly returnFocus: HTMLElement; readonly deviceID: string | undefined; readonly generation: number }>()
    const [dotsConnection, setDotsConnection] = createSignal<HTMLElement>()
    let closeSessionsSheet: (() => void) | undefined
    let navTrigger: HTMLButtonElement | undefined
    let workspaceNavTrigger: HTMLButtonElement | undefined
    let drawerTop = 0
    let drawerAnchor: { readonly id: string; readonly offset: number } | undefined
    let drawerRestoring = false
    const closeNav = () => {
      if (!navOpen()) return
      if (closeSessionsSheet) closeSessionsSheet()
      else setNavOpen(false)
    }
    const [projectCollapsed, setProjectCollapsed] = createSignal(true)
    const projectMedia = window.matchMedia("(min-width: 1024px)")
    const [projectDocked, setProjectDocked] = createSignal(projectMedia.matches)
    const syncProjectLayout = () => setProjectDocked(projectMedia.matches)
    projectMedia.addEventListener("change", syncProjectLayout)
    onCleanup(() => projectMedia.removeEventListener("change", syncProjectLayout))
    let projectContextTrigger: HTMLButtonElement | undefined
    let projectContextPanel: HTMLElement | undefined
    const closeProjectContext = () => {
      setProjectCollapsed(true)
      projectContextTrigger?.focus({ preventScroll: true })
    }
    const [teamOpen, setTeamOpen] = createSignal(false)
    const [reviewRequest, setReviewRequest] = createSignal(0)
    const [contextTarget, setContextTarget] = createSignal<number>()
    const [companionTab, setCompanionTab] = createSignal<"activity" | "running" | "changes" | "context">("activity")
    const [paletteApproval, setPaletteApproval] = createSignal<ComposerApproval>()
    const registerPaletteApproval = (approve: ComposerApproval) => {
      setPaletteApproval(() => approve)
      return () => setPaletteApproval((current) => current === approve ? undefined : current)
    }
    const [paletteModels, setPaletteModels] = createSignal<ReadonlyMap<string, PaletteModelBinding>>(new Map())
    const registerPaletteModel = (binding: PaletteModelBinding) => {
      setPaletteModels((current) => new Map(current).set(binding.key, binding))
      return () => setPaletteModels((current) => {
        if (current.get(binding.key) !== binding) return current
        const next = new Map(current)
        next.delete(binding.key)
        return next
      })
    }
    const settingsTarget = (): CatalogTarget | undefined =>
      resolveSettingsCatalogTarget({
        activeDeviceID: state().activeDeviceID,
        ownerID: state().owner?.id,
        activeSessionID: state().activeSessionID,
        settingsSession: settingsReturn() ? history.state?.settingsSession : undefined,
        newSessionWorkspace: newSessionWorkspace(),
        selectedWorkspaceID: state().selectedWorkspaceID,
        sessionGroups: state().sessionGroups,
      })
    const settingsBinding = () => {
      const key = modelSelectionKey(settingsTarget(), state().activeDeviceID, state().generation)
      return key ? paletteModels().get(key) : undefined
    }
    const paletteModel = () => {
      const target = view() === "/remote" ? newSessionWorkspaceID() ? { workspaceID: newSessionWorkspaceID()! } : undefined : view() === "/remote/session" && state().activeSessionID ? { sessionID: state().activeSessionID! } : undefined
      const key = modelSelectionKey(target, state().activeDeviceID, state().generation)
      return key ? paletteModels().get(key) : undefined
    }
    const [teamVisible, setTeamVisible] = createSignal(false)
    const [teamEntering, setTeamEntering] = createSignal(false)
    const teamClosing = () => teamVisible() && !teamOpen()
    let companionTrigger: HTMLElement | undefined
    let teamLayer: HTMLElement | undefined
    let teamFrame: number | undefined
    onCleanup(() => {
      if (teamFrame !== undefined) cancelAnimationFrame(teamFrame)
    })
    let loadedControlsRoot: string | undefined
    const interactionMedia = window.matchMedia("(min-width: 1280px)")
    const [interactionDocked, setInteractionDocked] = createSignal(interactionMedia.matches)
    const moveInteractionPreview = () => {
      remote.store.revealInteraction(false)
      setInteractionDocked(interactionMedia.matches)
    }
    interactionMedia.addEventListener("change", moveInteractionPreview)
    onCleanup(() => interactionMedia.removeEventListener("change", moveInteractionPreview))
    let releaseKeyboardChrome: (() => void) | undefined
    const bindKeyboardChrome = (element: HTMLDivElement) => {
      releaseKeyboardChrome?.()
      releaseKeyboardChrome = watchKeyboardChrome(element)
    }
    onCleanup(() => releaseKeyboardChrome?.())

    const guide = createScreenGuide(() => JSON.stringify([state().owner?.id, state().activeDeviceID, state().generation, state().transport.kind, state().activeSessionID, props.path()]))
    createRenderEffect(() => {
      const screen = guide.scene()?.screen
      const active = screen && props.path() === "/remote/session" && state().activeSessionID && state().view?.id === state().activeSessionID
      setGuideView(active && screen === 2 ? "board" : active && screen === 3 ? "timeline" : active && screen === 18 ? "focus" : undefined)
    })
    let scrollHost: HTMLDivElement | undefined
    const [composerMetadataMount, setComposerMetadataMount] = createSignal<HTMLDivElement>()
    let jumpSlot: HTMLDivElement | undefined
    let cachedFocusPosition: CachedFocusPosition | undefined
    const rememberReader = (sessionID: string, from: AtelierView) => {
      if (from !== "focus") {
        atelier.rememberScroll(sessionID, from, scrollHost?.scrollTop ?? 0)
        return
      }
      const liveSessionID = state().history !== undefined ? state().activeSessionID : undefined
      const live = captureVisibleFocusAnchor(scrollHost, liveSessionID === sessionID && !conversationHidden())
      const resolved = resolveFocusAnchor({ sessionID, liveSessionID, live, cached: cachedFocusPosition })
      cachedFocusPosition = resolved.cached
      atelier.remember(sessionID, { anchor: resolved.anchor })
    }
    const captureVisibleConversation = () => {
      const current = state().activeSessionID
      if (current !== undefined && !conversationHidden() && state().history !== undefined) rememberReader(current, untrack(atelier.view))
    }
    const scrollTo = (top: number) => {
      if (!scrollHost) return
      scrollHost.scrollTop = top
      scrollHost.dispatchEvent(new Event("scroll"))
    }
    onCleanup(router.subscribe("onBeforeNavigate", ({ fromLocation, toLocation }) => {
      if (fromLocation === undefined) return
      if (fromLocation.pathname === toLocation.pathname && fromLocation.searchStr === toLocation.searchStr) return
      captureVisibleConversation()
    }))
    let previousScrollContext = { route: view(), sessionID: state().activeSessionID }
    createRenderEffect(() => {
      const route = view()
      const sessionID = state().activeSessionID
      if (route === previousScrollContext.route && sessionID === previousScrollContext.sessionID) return
      const routeChanged = previousScrollContext.route !== route
      const previousSessionID = previousScrollContext.sessionID
      if ((routeChanged || previousSessionID !== sessionID) && previousScrollContext.route === "/remote/session" && previousSessionID !== undefined) {
        rememberReader(previousSessionID, untrack(atelier.view))
      }
      if (previousSessionID !== sessionID) cachedFocusPosition = undefined
      if (routeChanged) {
        setAudioScreen(undefined)
        setSuiteOverlay(undefined)
      }
      previousScrollContext = { route, sessionID }
      if (routeChanged && route !== "/remote/session" && scrollHost) queueMicrotask(() => { if (view() === route) scrollTo(0) })
    })
    const floorScope = createMemo(() => JSON.stringify([state().owner?.id, state().activeDeviceID, state().activeSessionID]))
    const [floor, setFloor] = createSignal<{ readonly scope: string; readonly selection?: string; readonly map: boolean }>()
    const activeFloor = () => floor()?.scope === floorScope() ? floor() : undefined
    createEffect(() => {
      if (floor() && !activeFloor() && view() === "/remote/session" && ownsSessionRoute()) setFloor(undefined)
    })
    const officeShown = () => view() === "/remote/session" && ownsSessionDevice() && (activeFloor() !== undefined && ownsSessionRoute() || office.presentation() === "office")
    const activeSession = () => state().selectedSessionInfo ?? state().sessions.find((session) => session.id === state().activeSessionID)
    const selected = () => activeSession() !== undefined
    const selectedLoading = () => selected() && state().history === undefined && state().notice === undefined &&
      state().connection.kind === "connected" && state().transport.kind === "open" && selectedTranscript(state()).state === "loading"
    const managedChild = () => isManagedSubagent(activeSession())
    const warmable = remote.select((current) => current.transport.kind === "open" && current.connection.kind === "connected" && current.sessionListStatus === "ready" ? current.generation : undefined)
    let warmup: { readonly generation: number; readonly timer: ReturnType<typeof setTimeout> } | undefined
    createEffect(() => {
      const generation = warmable()
      if (generation === undefined || selectedLoading() || warmup?.generation === generation) return
      clearTimeout(warmup?.timer)
      // Once the workspace settles, read the cheap pages' data so their first visit paints at once; Usage reads when its page opens.
      warmup = { generation, timer: setTimeout(() => {
        if (state().generation !== generation) return
        preloadKeepAwake(remote)
        preloadWorkspaces(remote)
      }, 1_500) }
    })
    onCleanup(() => clearTimeout(warmup?.timer))
    const childParentID = () => activeSession()?.parentID
    const sideChatParentID = () => {
      const session = activeSession()
      return session?.agent === "btw" && session.parentID !== undefined && ownsSessionDevice() && ownsSessionRoute()
        ? session.parentID
        : undefined
    }
    const sideChatParentTitle = () => {
      const parentID = sideChatParentID()
      if (parentID === undefined) return "source session"
      return state().sessions.find((item) => item.id === parentID)?.title
        ?? (state().selectedSessionInfo?.id === parentID ? state().selectedSessionInfo?.title : undefined)
        ?? "source session"
    }
    const composerSessionID = () => managedChild() ? childParentID() : state().activeSessionID
    const siblingTasks = () => state().team?.rootID === childParentID() ? state().team?.tasks ?? [] : []
    const currentTask = () => siblingTasks().find((task) => task.sessionID === activeSession()?.id)
    const siblingNavigation = () => siblingTargets(siblingTasks(), activeSession()?.id ?? "")
    const composition = () => remoteSurfaceComposition(view(), selected() && ownsSessionDevice())
    let settingsOrigin: SettingsOrigin | undefined
    createEffect(() => {
      const to = view()
      if (to !== "/remote/settings") {
        settingsOrigin = { to, search: search(), owner: state().owner?.id, device: state().activeDeviceID, reviewScreen: untrack(reviewAt) }
        return
      }
      const origin = settingsOrigin
      if (origin?.to !== "/remote/session" || !origin.owner || !origin.device) return
      const session = readSessionSearch(origin.search)
      if (!session || sessionRetired(state(), session.sessionID) || (session.deviceID && session.deviceID !== origin.device)) return
      router.history.flush()
      if (settingsSessionReturn(history.state?.settingsSession, origin.owner, origin.device)?.session_id === session.sessionID) return
      const settingsSession = { owner: origin.owner, ...sessionSearch(session.sessionID, origin.device) }
      history.replaceState({ ...history.state, settingsSession }, "")
    })
    const readAgentDirectory = (sessionID: string, signal: AbortSignal) => {
      const current = remote.scope()
      return current ? readSessionDirectory(remote.store.link, current, sessionID, signal) : Promise.resolve(undefined)
    }
    const readAgentBranch = (sessionID: string, signal: AbortSignal) => {
      const current = remote.scope()
      return current ? readSessionBranch(remote.store.link, current, sessionID, signal) : Promise.resolve(undefined)
    }
    const settingsVisible = () => view() === "/remote/settings" && audioScreen() === undefined && !suitePageActive()
    const closeSettings = () => {
      const target = settingsCloseTarget(settingsOrigin, { owner: state().owner?.id, device: state().activeDeviceID, reviewAt: reviewAt() })
      setPendingHashScreen(undefined)
      if (target && !(target.to === "/remote/session" && sessionRetired(state(), readSessionSearch(target.search)?.sessionID ?? ""))) {
        setReviewAt(target.reviewScreen)
        void navigate({ to: target.to, search: target.search, ...(target.hash ? { hash: target.hash } : {}) })
        return
      }
      setReviewAt(undefined)
      const restored = settingsReturn()
      if (restored) {
        void navigate({ to: "/remote/session", search: restored })
        return
      }
      ensureActiveSessionRoute()
    }
    const viewClass = () => view() === "/remote" || view() === "/remote/session" ? "conversation" : view().slice("/remote/".length)
    const [paletteHost, setPaletteHost] = createSignal<HTMLElement>()
    const [settingsPageID, setSettingsPageID] = createSignal<number>()
    const suitePageSpec = () => {
      const screen = suiteOverlay()
      return screen === undefined ? undefined : suiteOverlaySpec(screen)
    }
    createEffect(() => {
      if (suitePageActive() && scrollHost) scrollHost.scrollTop = 0
    })
    const accessPage = () => audioScreen() === 113 || audioScreen() === 114 || audioScreen() === 115
    const voicePage = () => audioScreen() === 28
    let voiceOrigin: number | undefined
    createEffect(on(remote.select(current => current.generation), () => { cachedFocusPosition = undefined }, { defer: true }))
    const [listedGeneration, setListedGeneration] = createSignal<number>()
    createEffect(() => {
      if (state().sessionListStatus === "ready" || state().sessionListStatus === "error") setListedGeneration(state().generation)
    })
    const [newSessionVisited, setNewSessionVisited] = createSignal(false)
    const openSessionsNavigation = (trigger: HTMLButtonElement) => {
      navTrigger = trigger
      if (navClosing()) {
        setNavGeneration((generation) => generation + 1)
        setNavClosing(false)
      }
      setNavOpen(true)
    }
    const newSessionOpen = () => view() === "/remote"
    const firstInventoryLoading = () => state().sessionListStatus === "loading" && listedGeneration() !== state().generation
    const showNewSession = () => newSessionOpen() && !firstInventoryLoading()
    createEffect(() => { if (newSessionOpen()) setNewSessionVisited(true) })
    const conversationHidden = () => suitePageActive() || audioScreen() !== undefined || view() !== "/remote/session" || !ownsSessionRoute() || routeError() !== undefined || (officeShown() && selected())
    const openWorkspaceNewSession = (workspaceID: string) => {
      if (!canCreateSession()) return
      setSuiteOverlay(undefined)
      remote.store.selectWorkspace(workspaceID)
      closeNav()
      void navigate({ to: "/remote", search: { workspace_id: workspaceID, device_id: state().activeDeviceID } })
    }
    const openNewSession = (source?: "sessions") => {
      if (!canCreateSession()) return
      const opener = navOpen() ? navTrigger : undefined
      if (audioActive()) exitScreenReview()
      setSuiteOverlay(undefined)
      closeNav()
      void navigate({ to: "/remote", search: { ...(source === undefined ? {} : { ...(state().selectedWorkspaceID === undefined ? {} : { workspace_id: state().selectedWorkspaceID }), source }), device_id: state().activeDeviceID } }).then(() => {
        if (opener && !opener.isConnected && view() === "/remote" && document.activeElement === document.body) {
          workspaceNavTrigger?.focus({ preventScroll: true })
        }
      })
    }
    const workspaceShortcut = (event: KeyboardEvent) => {
      if (matchesWorkspaceKey(event, "new")) {
        if (!canCreateSession()) return
        event.preventDefault()
        openNewSession()
        return
      }
      if (matchesWorkspaceKey(event, "commands")) {
        if (document.querySelector("dialog[open]") !== null) return
        event.preventDefault()
        const opener = document.activeElement instanceof HTMLElement && document.activeElement !== document.body ? document.activeElement : document.querySelector<HTMLElement>(".app-header__palette") ?? document.body
        openCommandPalette(opener)
        return
      }
      if (matchesWorkspaceKey(event, "settings")) {
        if (document.querySelector("dialog[open]") !== null) return
        event.preventDefault()
        if (audioScreen()) return navigateAudio(49)
        setSuiteOverlay(undefined)
        setOpsView(undefined)
        void navigate({ to: "/remote/settings" })
      }
    }
    document.addEventListener("keydown", workspaceShortcut)
    onCleanup(() => document.removeEventListener("keydown", workspaceShortcut))
    const viewShortcut = (event: KeyboardEvent) => {
      if (audioScreen() || suitePageActive() || !workspaceTabsShown() || officeShown() || document.querySelector("dialog[open]")) return
      if (matchesWorkspaceKey(event, "focus")) {
        event.preventDefault()
        atelier.set("focus")
        return
      }
      const shortcut = atelierShortcut(event)
      if (shortcut?.kind === "select" && shortcut.view === "focus" && !["Alt+2", "Mod+2"].includes(workspaceDisplay().keys.focus)) return
      if (runAtelierShortcut(event, atelier.view(), atelier.set, () => plainShortcutBlocked(event.target))) return
      runComposerShortcut(event, () => plainShortcutBlocked(event.target), () => {
        const field = document.querySelector<HTMLTextAreaElement>(".composer-resident:not([inert]) .composer__input")
        if (!field || field.disabled) return false
        focusComposerField()
        return true
      })
    }
    document.addEventListener("keydown", viewShortcut)
    onCleanup(() => document.removeEventListener("keydown", viewShortcut))
    let focusAfterSelection: string | undefined
    const navigateToSession = (sessionID: string) => {
      if (sessionRetired(state(), sessionID)) return navigate({ ...sessionsRoute(), replace: true })
      const current = state().activeSessionID
      if (current !== undefined && !conversationHidden() && state().history !== undefined) rememberReader(current, atelier.view())
      setSuiteOverlay(undefined)
      focusAfterSelection = view() !== "/remote/session" ? sessionID : undefined
      closeNav()
      return navigate({ to: "/remote/session", search: sessionSearch(sessionID, state().activeDeviceID), replace: newSessionOpen() })
    }
    const openSession = (sessionID: string) => { void navigateToSession(sessionID) }
    const openTurn = (sessionID: string, turnID: string) => {
      void navigateToSession(sessionID)
      if (office.presentation() === "office") office.present("conversation")
      atelier.set("focus", true)
      atelier.remember(sessionID, { anchor: { top: 0, key: turnID } })
    }
    const openMappedTurn = (sessionID: string, turnID: string) => {
      const back = atelier.memory(sessionID).anchor ?? { top: Number.MAX_SAFE_INTEGER }
      openTurn(sessionID, turnID)
      atelier.remember(sessionID, { anchor: { top: 0, key: turnID, back } })
    }
    createEffect(() => {
      const route = view()
      const activeSessionID = state().activeSessionID
      const loading = selectedLoading()
      const opening = newSessionOpen()
      if (focusAfterSelection !== undefined && route !== "/remote/session" && route !== "/remote" && !loading) { focusAfterSelection = undefined; return }
      if (focusAfterSelection === undefined || focusAfterSelection !== activeSessionID || loading || opening) return
      const sessionID = focusAfterSelection
      queueMicrotask(() => {
        if (focusAfterSelection !== sessionID || state().activeSessionID !== sessionID || newSessionOpen()) return
        const target = document.querySelector<HTMLElement>(".top-bar .top-bar__switcher")
        target?.focus({ preventScroll: true })
        if (document.activeElement === target) focusAfterSelection = undefined
      })
    })
    let dispatchToken = 0
    let dispatchFrame: number | undefined
    const [pendingHashScreen, setPendingHashScreen] = createSignal<number>()
    const cancelScreenDispatch = () => {
      dispatchToken += 1
      if (dispatchFrame !== undefined) {
        cancelAnimationFrame(dispatchFrame)
        dispatchFrame = undefined
      }
    }
    onCleanup(cancelScreenDispatch)
    const openFromTeam = (sessionID: string) => {
      cancelScreenDispatch()
      setPendingHashScreen(undefined)
      closeTeam()
      const opened = navigateToSession(sessionID)
      const refocusTrigger = () => { if (document.activeElement === document.body) companionReturnTarget()?.focus({ preventScroll: true }) }
      refocusTrigger()
      void opened.then(refocusTrigger)
    }
    const openCreatedSession = (sessionID: string) => {
      atelier.focusCreated(sessionID)
      setNewSessionVisited(false)
      openSession(sessionID)
    }
    openWide = openSession
    rememberWide = from => {
      const sessionID = state().activeSessionID
      if (sessionID && view() === "/remote/session" && !conversationHidden()) rememberReader(sessionID, from)
    }
    onCleanup(() => {
      rememberWide = undefined
      openWide = undefined
      setGuideView(undefined)
      setSuiteOverlay(undefined)
      setAudioScreen(undefined)
      setReadingWide(false)
      setWatchingWide(false)
    })
    const [reviewAt, setReviewAt] = createSignal<number>()
    const [projectScreen, setProjectScreen] = createSignal<number>()
    const projectsOverview = () => (projectScreen() ?? 7) === 7 && projectID() === undefined && !projects.creating()
    const activeProjectScreen = () => projectsOverview() ? 7 : projectScreen() === 7 ? 83 : projectScreen() ?? (projects.creating() ? 82 : 83)
    const openProjectHome = (groupID: string | undefined, replace = false) => {
      const current = state().activeSessionID
      if (current !== undefined && !conversationHidden() && state().history !== undefined) rememberReader(current, atelier.view())
      setSuiteOverlay(undefined)
      const deviceID = state().activeDeviceID
      const reviewScreen = reviewAt()
      const hash = reviewScreen === undefined ? undefined : screenRouteHash(reviewScreen, true)
      setProjectScreen(groupID === undefined ? undefined : 83)
      void navigate(projectHomeRouteOptions(groupID, deviceID, replace, hash))
    }
    const swarm = createSwarmExecution(() => state().team?.rootID, () => projectOf(projects.groups(), state().team?.rootID ?? state().activeSessionID ?? "")?.detail)
    const sessionProject = (id: string) => {
      const project = projects.ready() ? projectOf(projects.groups(), id) : undefined
      return project === undefined ? undefined : { id: project.detail.id, role: project.role, name: project.detail.name }
    }
    const projectContext = () => view() === "/remote/session" ? projects.membership() : undefined
    const visibleVoiceScope = () => conversationHidden() || officeShown() || newSessionOpen() ? undefined : activeVoiceScope()
    const activeVoiceScope = () => {
      const session = activeSession()
      if (!session || session.id !== state().activeSessionID ||
        standalonePlacement(session.scope, state().view?.scope) || !projects.connected() || !projects.ready() || projects.query().isError) return undefined
      return voiceScope(session, projectContext())
    }
    const [projectSheet, setProjectSheet] = createSignal<number>()
    let closeProjectSheet: () => void
    let projectSheetGeneration = 0
    const projectOpen = () => projectSheet() !== undefined || projectDocked() && !projectCollapsed()
    const openProjectContext = () => {
      if (!projectDocked()) { setProjectSheet(++projectSheetGeneration); return }
      if (!projectCollapsed()) { closeProjectContext(); return }
      setProjectCollapsed(false)
      projectContextPanel?.focus({ preventScroll: true })
    }
    const dismissProjectContext = (event: KeyboardEvent) => {
      if (event.defaultPrevented || event.key !== "Escape" || projectCollapsed() || document.querySelector("dialog[open]")) return
      event.preventDefault()
      event.stopPropagation()
      closeProjectContext()
    }
    const projectPlacement = createMemo(() => `${state().activeDeviceID}:${projectContext()?.detail.id ?? ""}`)
    createEffect(on(projectPlacement, () => {
      setProjectCollapsed(true)
      setProjectSheet(undefined)
    }, { defer: true }))
    createEffect(on(projectDocked, (docked) => {
      if (!docked && !projectCollapsed()) {
        setProjectCollapsed(true)
        setProjectSheet(++projectSheetGeneration)
      }
    }))
    const reviewView = () => ownsSessionDevice() && ownsSessionRoute() && state().view?.id === state().activeSessionID ? state().view?.review : undefined
    const suiteSessionScoped = () => (view() === "/remote/session" ? ownsSessionDevice() && ownsSessionRoute() : routeError() === undefined) && state().view?.id === state().activeSessionID
    const suiteSelection = () => selected() && (view() !== "/remote/session" || ownsSessionRoute()) && ownsSessionDevice()
    const suiteSessionID = () => suiteSelection() && suiteSessionScoped() ? state().activeSessionID : undefined
    const suiteModel = () => {
      const sessionID = suiteSessionID()
      const key = sessionID && modelSelectionKey({ sessionID }, state().activeDeviceID, state().generation)
      return key ? paletteModels().get(key) : undefined
    }
    const toolsAvailable = () => suiteSelection() && suiteSessionScoped() && !!state().view?.messages.some(hasTranscriptTool)
    const suiteTargetForScreen = (screen: number) => {
      if (screen === 79 && toolsAvailable()) return undefined
      if (screen === 116 && suiteSelection() && interactionControlVisible(state().interaction)) return undefined
      return suiteOverlaySpec(screen)
    }
    const suiteReviewView = () => suiteSessionScoped() ? state().view?.review : undefined
    const suiteDecisionHistory = () => suiteSessionScoped() ? state().view?.guardrailDecisions : undefined
    const [usageScreen, setUsageScreen] = createSignal<number>()
    createEffect(() => {
      if (managedChild() && state().team?.status === "ready" && currentTask()?.tokens === undefined) void remote.store.loadSelectedSubagentEconomics()
    })
    createEffect(() => setWatchingWide(interactionWatched({
      conversationShown: !conversationHidden(), takeoverShown: suiteOverlay() === 116 && suiteSelection(),
      settingsPageID: settingsPageID(), sessionSelected: selected(),
    })))
    createEffect(() => {
      if (interactionDocked() && (!teamOpen() || companionTab() !== "activity")) remote.store.revealInteraction(false)
    })
    createEffect(() => {
      const team = state().team
      if (!teamOpen() || newSessionOpen() || team?.status !== "ready") { loadedControlsRoot = undefined; return }
      if (loadedControlsRoot === team.rootID) return
      loadedControlsRoot = team.rootID
      void remote.store.loadTeamControls()
    })
    const companionReturnTarget = () => {
      const trigger = companionTrigger
      return trigger && trigger.isConnected && trigger.getClientRects().length > 0 && !trigger.closest("[inert]")
        ? trigger
        : trigger?.dataset.key
          ? [...document.querySelectorAll<HTMLElement>(`.status-footer__item[data-key="${trigger.dataset.key}"]`)].find((node) => !node.closest("[inert]") && node.getClientRects().length > 0)
          : undefined
    }
    const [dockScreen, setDockScreen] = createSignal<DockScreen>()
    const [idlePill, setIdlePill] = createSignal(false)
    const idleScope = createMemo(() => idlePill() && !conversationHidden() && state().activeSessionID !== undefined && !interactionControlVisible(state().interaction) ? floorScope() : undefined)
    const questionReceipt = (id: string) => {
      const sessionID = state().activeSessionID
      const mutation = state().mutations.find(item => item.id === id && item.sessionID === sessionID && item.kind === "prompt")
      if (mutation) return mutation.state
      const view = state().view
      return view && view.id === sessionID && view.messages.some(item => item.kind === "user" && item.id === id) ? "sent" : "removed"
    }
    const [usageProject, setUsageProject] = createSignal<string>()
    const companionStorage = () => browserStorage("sessionStorage")
    const companionCloseScope = (): CompanionCloseScope => ({
      ownerID: state().owner?.id,
      deviceID: state().activeDeviceID,
      sessionID: view() === "/remote/session" && ownsSessionRoute() && ownsSessionDevice() ? state().activeSessionID : undefined,
    })
    const closeCompanion = (explicit: boolean) => {
      if (!teamOpen()) return
      applyCompanionClose(companionStorage(), companionCloseScope(), {
        explicit,
        dockActive: dockScreen() !== undefined,
      })
      setTeamOpen(false)
      companionReturnTarget()?.focus({ preventScroll: true })
      const layer = teamLayer
      requestAnimationFrame(() => void Promise.allSettled(layer?.getAnimations().map((animation) => animation.finished) ?? []).then(() => { if (!teamOpen()) setTeamVisible(false) }))
    }
    const closeTeam = () => closeCompanion(false)
    const dismissCompanion = () => closeCompanion(true)
    const showTeam = (focusTab: boolean, dock?: DockScreen) => {
      if (dock === undefined) recordCompanionExplicitClose(companionStorage(), companionCloseScope(), false)
      setFloor(undefined)
      setDockScreen(dock)
      const active = document.activeElement
      if ((!teamOpen() || focusTab) && !teamLayer?.contains(active)) {
        companionTrigger = active instanceof HTMLElement && active !== document.body ? active : document.querySelector<HTMLElement>(".app-header__team") ?? undefined
      }
      if (office.presentation() === "office") office.present("conversation")
      setTeamEntering(true)
      setTeamVisible(true)
      setTeamOpen(true)
      teamLayer?.getBoundingClientRect()
      teamFrame = requestAnimationFrame(() => setTeamEntering(false))
      if (focusTab) queueMicrotask(() => teamLayer?.querySelector<HTMLElement>('[role="tab"][aria-selected="true"]')?.focus({ preventScroll: true }))
    }
    const openTeam = () => { setSuiteOverlay(undefined); showTeam(true) }
    const openActivity = () => { setSuiteOverlay(undefined); setCompanionTab("activity"); openTeam() }
    const openReviewDock = () => { setSuiteOverlay(undefined); setCompanionTab("activity"); setReviewRequest((value) => value + 1); showTeam(false); queueMicrotask(() => teamLayer?.querySelector<HTMLElement>('[role="tab"][data-tab="review"]')?.focus()) }
    const revealInteraction = (revealed: boolean) => {
      if (revealed && interactionDocked()) {
        setCompanionTab("activity")
        showTeam(false)
      }
      remote.store.revealInteraction(revealed)
    }
    const openCompanion = (event: Event) => {
      if (event instanceof CustomEvent && event.detail === "review") return openReviewDock()
      if (!(event instanceof CustomEvent) || !["activity", "running", "changes", "context"].includes(event.detail)) return
      setCompanionTab(event.detail)
      openTeam()
    }
    window.addEventListener("ycoding:open-companion", openCompanion)
    onCleanup(() => window.removeEventListener("ycoding:open-companion", openCompanion))
    const appScope = createMemo(() => state().activeDeviceID !== undefined && state().activeSessionID !== undefined
      ? JSON.stringify([state().activeDeviceID, state().generation, state().activeSessionID])
      : undefined)
    const [companionApp, setCompanionApp] = createSignal<OpenMcpApp>()
    createEffect(() => { void appScope(); setCompanionApp(undefined) })
    const openCompanionApp = (event: Event) => {
      if (!(event instanceof CustomEvent) || !appScope() || event.detail?.scope !== appScope()) return
      setCompanionApp(event.detail)
      setCompanionTab("activity")
      openTeam()
    }
    window.addEventListener("ycoding:companion-app", openCompanionApp)
    onCleanup(() => window.removeEventListener("ycoding:companion-app", openCompanionApp))
    const dismissTeam = (event: KeyboardEvent) => {
      if (event.key !== "Escape" || event.defaultPrevented || !teamOpen()) return
      const target = event.target instanceof Node ? event.target : undefined
      if (!(target && teamLayer?.contains(target))) {
        if (document.querySelector("dialog[open], .mini-composer__suggestions, .mini-picker__surface, .session-status__popover, .message-action-overlay, .evidence-desk")) return
        if (atelier.view() === "focus" && atelier.memory(state().activeSessionID).origin !== undefined) return
        if (sessionStatusShown() && state().view?.status === "running" && state().transport.kind === "open" && state().connection.kind !== "offline") return
      }
      event.preventDefault()
      dismissCompanion()
    }
    document.addEventListener("keydown", dismissTeam)
    onCleanup(() => document.removeEventListener("keydown", dismissTeam))
    const prefillComposer = (text: string) => {
      const sessionID = composerSessionID()
      if (sessionID === undefined) return
      const draft = state().drafts[sessionID] ?? ""
      remote.store.setDraft(sessionID, draft.startsWith(text) ? draft : `${text}${draft}`)
      window.dispatchEvent(new Event("ycoding:composer-expand"))
      showConversation()
      if (view() !== "/remote/session") void navigate({ to: "/remote/session", search: sessionSearch(sessionID, state().activeDeviceID) })
      focusComposerField()
    }
    const applyFocusSuggestion = (targetSessionID: string, text: string) => {
      if (view() === "/remote/session" && (!ownsSessionRoute() || !ownsSessionDevice())) return
      const current = remote.store.container.state
      const applied = applySelectedFocusSuggestion({
        targetSessionID,
        activeSessionID: current.activeSessionID,
        composerSessionID: composerSessionID(),
        viewSessionID: current.view?.id,
        managedChild: managedChild(),
        readDraft: (id) => remote.store.container.state.drafts[id],
        suggestion: text,
        setDraft: remote.store.setDraft,
      })
      if (!applied) return
      window.dispatchEvent(new Event("ycoding:composer-expand"))
      showConversation()
      if (view() !== "/remote/session") void navigate({ to: "/remote/session", search: sessionSearch(targetSessionID, current.activeDeviceID) })
      focusComposerField()
    }
    const paletteHandlers: Omit<PaletteHandlers, "openTeam"> = {
      go: (target) => {
        if (target === "new") { openNewSession(); return }
        if (target === "session") {
          const sessionID = state().activeSessionID
          if (sessionID !== undefined) void navigate({ to: "/remote/session", search: sessionSearch(sessionID, state().activeDeviceID) })
          return
        }
        void navigate({ to: `/remote/${target}` })
      },
      openSession,
      atelierView: atelier.set,
      draft: prefillComposer,
      approvalMode: (mode, sessionID) => { void paletteApproval()?.(mode, sessionID) },
      connectProvider: (target, returnFocus) => setProviderConnect({ target, returnFocus, deviceID: state().activeDeviceID, generation: state().generation }),
      dotsConnection: setDotsConnection,
    }
    createEffect(() => {
      const current = providerConnect()
      if (current && (current.deviceID !== state().activeDeviceID || current.generation !== state().generation)) setProviderConnect(undefined)
    })
    const connectFromUsage = (event: Event) => {
      const sessionID = state().activeSessionID ?? state().sessions[0]?.id
      const returnFocus = event instanceof CustomEvent && event.detail?.returnFocus instanceof HTMLElement ? event.detail.returnFocus : undefined
      if (sessionID !== undefined && returnFocus !== undefined) paletteHandlers.connectProvider({ sessionID }, returnFocus)
    }
    window.addEventListener("ycoding:connect-provider", connectFromUsage)
    onCleanup(() => window.removeEventListener("ycoding:connect-provider", connectFromUsage))
    const paletteSessionSelected = () => selected() && (view() !== "/remote/session" || (ownsSessionDevice() && ownsSessionRoute()))
    const opsProjects = createMemo((): readonly OpsProjectRef[] => {
      const deviceID = state().activeDeviceID
      return projects.groups().map((group) => ({
        id: group.detail.id,
        roots: [group.detail.master.sessionID, ...group.detail.members.map(member => member.sessionID)],
        name: group.detail.name,
        ...(group.detail.master.directory ? { directory: group.detail.master.directory } : {}),
        ...(deviceID ? { machineID: deviceID } : {}),
      }))
    })
    const opsMachines = createMemo((): readonly OpsMachineRef[] =>
      state().devices.map((device) => ({
        id: device.id,
        name: remote.deviceName(device),
      })),
    )
    const openSettingsUrl = (url: string) => {
      if (isAllowedSettingsUrl(url)) window.open(url, "_blank", "noopener,noreferrer")
    }
    const [voicePanelOpen, setVoicePanelOpen] = createSignal(false)
    const [macSetupOpen, setMacSetupOpen] = createSignal(false)
    let voicePanelReturn: HTMLElement | undefined
    let macSetupReturn: HTMLElement | undefined
    const [macReport, setMacReport] = createSignal(readCapabilityMap(undefined))
    const macCapabilities = () => macReport().capabilities
    const macMachine = () => macReport().machine
    const missingMacCapabilities = createMemo(() => missingCapabilityKeys(macCapabilities()))
    const interactionPlatform = () => {
      const status = state().interaction?.status
      return status && typeof status !== "string" && "platform" in status ? status.platform : undefined
    }
    const accessSource = createMemo(() => {
      const owner = state().owner?.id
      const scope = remote.scope()
      const sessionID = state().activeSessionID
      if (!canCreateSession() || !owner || !scope || !sessionID) return undefined
      return { ...scope, owner, sessionID }
    }, undefined, { equals: (a, b) => a?.owner === b?.owner && a?.sessionID === b?.sessionID && a?.deviceID === b?.deviceID && a?.generation === b?.generation })
    const [accessState, setAccessState] = createSignal<AccessReportState>("idle")
    const access = accessCapabilities(accessSource, setMacReport, setAccessState)
    const refreshMacCapabilities = () => { void access.refresh(remote.store.link.request) }
    const showAccess = createMemo(() => audioScreen() === 115 || dockScreen() === 6 || macSetupOpen() || interactionControlVisible(state().interaction))
    createEffect(on(accessSource, () => access.clear(), { defer: true }))
    createEffect(on([accessSource, showAccess], ([source, visible]) => {
      if (source && visible) refreshMacCapabilities()
    }))
    onCleanup(access.clear)
    const captureFocus = () => document.activeElement instanceof HTMLElement ? document.activeElement : document.body
    const openVoiceConversation = () => {
      voicePanelReturn = captureFocus()
      setVoicePanelOpen(true)
    }
    const openMacSetup = () => {
      macSetupReturn = captureFocus()
      setMacSetupOpen(true)
    }
    window.addEventListener("ycoding:open-voice-conversation", openVoiceConversation)
    window.addEventListener("ycoding:open-mac-setup", openMacSetup)
    onCleanup(() => {
      window.removeEventListener("ycoding:open-voice-conversation", openVoiceConversation)
      window.removeEventListener("ycoding:open-mac-setup", openMacSetup)
    })
    const openProjectTeam = (groupID: string, rootID?: string) => {
      const group = projects.groups().find(entry => entry.detail.id === groupID)?.detail
      if (!group) return
      const roots = [group.master, ...group.members].map(member => member.sessionID)
      const target = rootID ?? state().team?.rootID ?? state().activeSessionID
      cancelScreenDispatch()
      setPendingHashScreen(undefined)
      setOpsView("team")
      setProjectFilter(groupID)
      setOpsDetailTarget(undefined)
      closeTeam()
      openSession(target && roots.includes(target) ? target : group.master.sessionID)
    }
    const projectWorkspaces = createRemoteQuery(remote.store.queryClient, () => remote.queries.workspaces(
      remote.scope(), projects.connected() && projectsActive() && projectsOverview() && projects.groups().length > 0,
    ))
    const projectWork = (project: () => ProjectDetail) => {
      const work = createRemoteQuery(remote.store.queryClient, () => remote.queries.projectWork(remote.scope(), project(), projects.connected() && projectsActive()))
      return () => ({ ...work().data, error: work().error?.message, machineName: opsMachines().find(machine => machine.id === state().activeDeviceID)?.name })
    }
    const controlProject = async (groupID: string, action: "stop" | "restart" | "remove"): Promise<TeamActionOutcome> => {
      const scope = remote.scope()
      const project = projects.groups().find(entry => entry.detail.id === groupID)?.detail
      if (!scope || !project || projects.pending()) return { status: "failed", message: "Refresh the Project before changing its tasks." }
      const outcome = await remote.queries.controlProjectTasks(scope, groupID, project.revision, action)
      if (scope.deviceID !== remote.scope()?.deviceID || scope.generation !== remote.scope()?.generation) return { status: "unknown", message: "The connection changed. Check the Project before retrying." }
      return outcome
    }
    const openWorkspaceNewProject = (workspaceID: string) => {
      remote.store.selectWorkspace(workspaceID)
      projects.setCreating(true)
      setProjectScreen(82)
      void navigate({ to: "/remote/projects" })
    }
    const openDecision = (key: string) => {
      const sessionID = state().activeSessionID
      showConversation()
      atelier.set("focus")
      requestAnimationFrame(() => {
        if (state().activeSessionID === sessionID) window.dispatchEvent(new CustomEvent("ycoding:open-decision", { detail: key }))
      })
    }
    const teamView = () => <>
      <PendingDecisions decisions={actionableDecisions({ view: state().view, team: state().team, activeSessionID: state().activeSessionID })} sessionID={state().activeSessionID ?? ""} team={state().team} sessions={state().sessions} onOpen={openDecision} />
      <Show when={companionApp()?.scope === appScope() ? companionApp() : undefined}>{(app) => <section aria-label="MCP App in companion">
        <button type="button" class="companion__action" onClick={() => setCompanionApp(undefined)}>Close App</button>
        <McpApp view={app().view} handlers={app().handlers} fallback={<pre class="output"><code>{app().text}</code></pre>} />
      </section>}</Show>
      <Show when={interactionDocked() && teamOpen() && companionTab() === "activity" && state().interaction?.revealed ? state().interaction : undefined}>
        {(interaction) => <InteractionPreview view={interaction()} />}
      </Show>
      <TeamView
        onReadBranch={readAgentBranch} onReadDirectory={readAgentDirectory}
      connected={state().transport.kind === "open"}
      connectionKey={`${state().activeDeviceID}:${state().generation}`}
      reviewEnabled reviewRequest={reviewRequest()} reviewCount={() => reviewView()?.items.length ?? 0} reviewContent={<ReviewBox review={reviewView} onOpenSession={openFromTeam} />} reviewItems={reviewView()?.items} onDecideRecovery={(itemID, choice) => remote.store.decideReview(itemID, { kind: "recovery", choice })}
      data={() => state().team!} currentSessionID={state().activeSessionID ?? ""} now={Date.now} sheet={true}
      answerBlocked={childQuestionBlocked(state().view, state().activeSessionID)} onClose={dismissCompanion} onOpen={openFromTeam} onCancel={remote.store.cancelSubagent} onAnswer={remote.store.answerSubagent} onPin={remote.store.pinSubagent} onContinueRecovery={remote.store.continueRecovery}
      onLoadOlder={remote.store.loadMoreTeam} onViewShell={remote.store.teamShellOutput} onKillShell={remote.store.killTeamShell}
      projects={opsProjects()} machines={opsMachines()} activeMachineID={state().activeDeviceID} opsView={opsView()} openMachineMenu={openMachineMenu()}
      onOpenProject={id => openProjectHome(id)}
      onMessageSubagent={remote.store.messageSubagent} onResumeSubagent={remote.store.resumeSubagent} onRemoveSubagent={remote.store.removeSubagent} onRestoreSubagent={remote.store.restoreSubagent}
      onRemoveShell={remote.store.removeTeamShell} onRestoreShell={remote.store.restoreTeamShell} onRestartShell={remote.store.restartTeamShell}
      onOpenSideChat={openFromTeam} onCreateSideChat={remote.store.createSideChat} onLoadOlderSideChats={remote.store.loadMoreSideChats} swarm={swarm.execution} swarmReadStatus={swarm.status} />
    </>
    const contextWindow = () => state().view?.contextWindow
    const companionSummary = () => sessionCompanionSummary(state().view, activeSession()?.model)
    const approvalPending = () => state().mutations.some((entry) => entry.sessionID === state().view?.id && entry.kind === "autonomy" && entry.state === "sending" && entry.input.permissions !== undefined)
    const executionPending = () => state().mutations.some((entry) => entry.sessionID === state().view?.id && entry.kind === "autonomy" && entry.state === "sending" && entry.input.execution !== undefined)
    const goalLabel = () => state().view?.autonomy === undefined ? "Not received" : state().view?.autonomy?.goal?.status === "active" ? "Active" : state().view?.autonomy?.goal ? "Stopped" : "Off"
    const jumpFromDock = (id: number) => handleScreenJump(id, reviewAt() !== undefined)
    const teamContent = () => <Show when={dockScreen()} fallback={companionContent()}>{screen =>
      <QuickDock screen={screen()} side={workspaceDisplay().side} choose={tab => {
        jumpFromDock(tab === "activity" ? 5 : tab === "running" ? 13 : tab === "changes" ? 21 : 14)
      }}>
        <Show when={screen() === 4 && appScope()} keyed>{_scope =>
          <QuickSessions meetings={meeting} workspace={meetingWorkspaceID()} connected={canCreateSession()}
            create={() => { closeTeam(); const workspaceID = meetingWorkspaceID(); if (workspaceID) openWorkspaceNewSession(workspaceID); else openNewSession() }} library={() => jumpFromDock(71)}
            open={id => { closeTeam(); openSession(id) }} recap={() => jumpFromDock(27)} />
        }</Show>
        <Show when={screen() === 20 && appScope()} keyed>{_scope => <ArtifactDock />}</Show>
        <Show when={screen() === 5 || screen() === 13}>
          <QuickActivity runningOnly={screen() === 13} reader={reader} projects={opsProjects()} machines={opsMachines()} jump={jumpFromDock}
            inspect={detail => {
              cancelScreenDispatch()
              setPendingHashScreen(undefined)
              const targetScreen = detail.kind === "agent" ? 11 : 12
              const preserveHash = reviewAt() !== undefined
              const hash = screenRouteHash(targetScreen, preserveHash)
              if (preserveHash) {
                setReviewAt(targetScreen)
                if (location.hash !== formatScreenHash(targetScreen)) {
                  history.replaceState(history.state, "", formatScreenHash(targetScreen))
                }
              }
              closeTeam()
              if (!ensureActiveSessionRoute(hash)) return
              setOpsDetailTarget(detail)
              setOpsView(detail.kind === "agent" ? "subagents" : "shells")
            }} openOwner={openFromTeam} />
        </Show>
        <Show when={screen() === 6}>
          <QuickSettings
            goalText={state().view?.autonomy?.goal?.status === "active" ? state().view?.autonomy?.goal?.text : undefined}
            goalLabel={goalLabel()}
            agentLabel={activeSession()?.agent ?? "Default agent"}
            reasoningLabel={activeSession()?.model?.variant ?? "Default"}
            macMachine={macMachine()}
            macCapabilities={macCapabilities()}
            onOpenAgent={() => {
              const agent = document.querySelector<HTMLButtonElement>('.composer-resident:not([inert]) .mini-picker__trigger[aria-label="Agent"]')
              if (!agent || !agent.getClientRects().length || agent.disabled) return jumpFromDock(55)
              closeTeam()
              agent.click()
            }}
            jump={jumpFromDock}
          />
        </Show>
        <Show when={screen() === 16 || screen() === 17}>
        <UsageDock returnScreen={screen() === 17 ? 17 : 16} initialRange={screen() === 17 ? "4w" : "7d"} initialMetric={screen() === 17 ? "cost" : "tokens"} initialOpenQuota={screen() === 17}
          onRefreshQuotas={() => {
            const scope = remote.scope()
            if (scope) void remote.queries.refreshUsage(scope)
          }}
          onOpenReports={() => handleScreenJump(117, reviewAt() !== undefined, false)}
          onOpenProject={key => { handleScreenJump(123, reviewAt() !== undefined, false); setUsageProject(key) }}
          onOpenContext={() => handleScreenJump(14, reviewAt() !== undefined)} />
        </Show>
      </QuickDock>
    }</Show>
    const changesView = createMemo(() => reader.changesView(changesIdentity(state())))
    const companionHeading = () => {
      if (dockScreen() !== undefined) return undefined
      if (companionTab() === "context") return "Context"
      if (companionTab() === "changes") return changesView().section[0]() === "review" ? "Review" : "Changes"
      return undefined
    }
    const companionContent = () => <Show when={!newSessionOpen()} fallback={<SharedCompanionSurface
      active={companionTab()} heading={companionHeading()} onSelect={setCompanionTab}
      activityContent={<button type="button" class="companion__action" onClick={() => { closeTeam(); void navigate(sessionsRoute()) }}>Open a Session to see activity</button>}
      changesContent={<p class="companion__note">Open a Session to inspect its file changes.</p>}
      contextContent={<SharedContextBreakdownPanel fallbackText="Send a message to see context usage for this chat." onOpenUsage={openUsagePage} />}
    />}><SharedCompanionSurface
      runningContent={<RunningExecution data={() => state().team!} onOpen={openSession} />}
      active={companionTab()} heading={companionHeading()} onSelect={setCompanionTab}
      headerActions={<>
        <button type="button" class="companion__pill" aria-label={`Goal · ${goalLabel()}`} data-tooltip={`Goal · ${goalLabel()}`} onClick={() => { closeTeam(); prefillComposer("/goal ") }}>Goal<Show when={companionTab() !== "activity"}> · {goalLabel()}</Show></button>
        <button type="button" class="companion__pill" aria-busy={approvalPending() || undefined} aria-label={companionSummary()?.autonomyLabel ?? "Approval: Unknown"} aria-description={approvalPending() ? "Updating approval…" : companionSummary()?.autonomyLabel ? `Switch to ${approvalWord(nextApprovalMode(state().view?.autonomy?.effective ?? state().view?.autonomy))}` : undefined} disabled={!canCreateSession() || !state().view?.autonomy} onClick={() => { const view = state().view; if (view?.autonomy) void paletteApproval()?.(nextApprovalMode(view.autonomy.effective ?? view.autonomy), view.id) }}>{approvalModeWord(state().view?.autonomy?.effective ?? state().view?.autonomy)}<Show when={approvalPending()}><span aria-hidden="true">…</span></Show></button>
        <Show when={companionSummary()?.executionLabel}>{(label) => <button type="button" class="companion__pill" data-execution={companionSummary()?.execution} aria-busy={executionPending() || undefined} aria-label={`Execution: ${label()}`} aria-description={executionPending() ? "Updating execution…" : `Switch to ${executionModeWord(nextExecutionMode(companionSummary()?.execution))}`} disabled={!canCreateSession()} onClick={() => { const view = state().view; if (view?.autonomy) void remote.store.setExecution(nextExecutionMode(view.autonomy.effective?.execution ?? view.autonomy.execution)) }}>{label()}<Show when={executionPending()}><span aria-hidden="true">…</span></Show></button>}</Show>
      </>} beforeTabs={<SessionStatusDetails />}
      activitySubtitle={<>{state().view?.status ?? "Status not received"} · {activeDeviceName()} · {activeSession()?.directory ? sessionProjectLabel(activeSession() ?? {}) : "No workspace selected"}</>}
      onRefresh={() => void remote.store.loadTeamControls(true)}
      activityContent={<>{teamView()}<Show when={state().view?.capturedChanges?.length}><button type="button" class="companion__action" onClick={() => setCompanionTab("changes")}>Changes</button></Show></>}
      changesContent={<Show when={companionTab() === "changes"}><FocusChanges room={reader} /></Show>}
      contextContent={<Show when={companionTab() === "context"}><FocusContext initialScreen={contextTarget()} parentDetails={<SharedContextBreakdownPanel used={companionSummary()?.contextUsed} capacity={companionSummary()?.contextCapacity} label={companionSummary()?.contextLabel} staleReason={companionSummary()?.contextProvenance} fraction={companionSummary()?.contextFraction} remaining={contextWindow() ? Math.max(0, contextWindow()!.limit - contextWindow()!.used) : undefined} stepDiagnostics={contextWindow()?.stepDiagnostics} modelLabel={contextWindow() ? `${contextWindow()!.model.providerID} · ${contextWindow()!.model.id}` : undefined} nearLimit={contextWindow() ? contextWindow()!.used / contextWindow()!.limit >= 0.88 : false} breakdown={contextWindow()?.breakdown} contextMessagesLabel="Loaded transcript messages" contextMessages={state().view === undefined ? undefined : transcriptContextMessages(state().view!.messages)} onOpenUsage={() => { const deviceID = state().activeDeviceID; if (deviceID) openUsage(deviceID); else void navigate({ to: "/remote/usage" }) }} onCompact={() => void remote.store.compactSession()} compactDisabled={!canCreateSession() || managedChild()} />} /></Show>} /></Show>

    const connectedLanding = () => showNewSession() && state().activeDeviceID !== undefined && state().connection.kind === "connected"
    const workspaceTabsShown = () => sessionStatusShown() || connectedLanding()
    const teamAvailable = () => connectedLanding() || (sessionStatusShown() && ownsSessionRoute() && (state().team !== undefined || dockScreen() === 20))
    const teamShown = () => teamVisible() && teamAvailable()
    const teamClass = () => `team-control__panel${teamEntering() ? " team-control--entering" : ""}${!teamOpen() ? " team-control--exiting" : ""}`
    const teamWorkbench = () => <Show when={teamShown()}>
      <CompanionPanel title={dockScreen() ? dockTitles[dockScreen()!] : undefined} heading={companionHeading()} room={reader} open={teamOpen()} class={teamClass()} ref={(element) => { teamLayer = element }} onClose={dismissCompanion} onDockSide={(side) => { if (workspaceDisplay().side !== side) updateWorkspaceDisplay({ side }) }}>{teamContent()}</CompanionPanel>
    </Show>

    const destinations = (): readonly SharedDestination[] => remoteActivityDestinations({
      view: view(),
      sessionID: state().activeSessionID,
      requests: state().view?.requests.length ?? 0,
      waiting: waitingSessionCount(state().sessionStatus),
    }).map((item) => ({ id: item.id, label: item.label, icon: item.icon, current: item.current, ariaLabel: item.ariaLabel, ...(item.badge ? { badge: { count: item.badge.count, label: item.badge.label } } : {}), href: router.buildLocation(item.route === "/remote/session" && state().activeSessionID !== undefined ? { to: item.route, search: sessionSearch(state().activeSessionID!, state().activeDeviceID) } : { to: item.route }).publicHref }))
    const navigationAttention = useNavigationAttention()
    const managementPage = () => suitePageActive() || (view() !== "/remote/session" && view() !== "/remote")
    const switcherRepository = () => managementPage() ? undefined : activeSession()?.directory && view() === "/remote/session" ? sessionProjectLabel(activeSession() ?? {}) : activeDeviceName()
    const switcherTitle = () => {
      const spec = suitePageSpec()
      if (spec !== undefined) return screenByNumber(spec.screen)?.name ?? spec.group
      return view() === "/remote/session" ? activeSession() ? readableSessionTitle(activeSession()?.title) : noSessionTitle : view() === "/remote" ? "New chat" : WORKSPACE_DESTINATIONS.find((item) => item.route === view())?.label ?? "Workspace"
    }
    const activity = () => sessionStatusShown() ? sessionActivity(state().view) : undefined
    const sessionCost = () => {
      const usage = state().sessionUsage
      return sessionStatusShown() && usage !== undefined && usage.sessionID === state().view?.id ? sessionCostText(usage.total) : undefined
    }
    const footerSession = () => !newSessionOpen() && state().view !== undefined && state().activeSessionID !== undefined && ownsSessionDevice()
    const navigateUsagePage = (hash?: string) => { const deviceID = state().activeDeviceID; if (deviceID) openUsage(deviceID, hash); else void navigate({ to: "/remote/usage", ...(hash ? { hash } : {}) }) }
    const openUsagePage = () => navigateUsagePage()
    const composerHostsFooter = () => !suitePageActive() && view() === "/remote/session" && selected() && !managedChild() && !officeShown() && !selectedLoading() && ownsSessionRoute()
    let priorFooterHost = untrack(composerHostsFooter)
    let pendingFooterKey: { readonly key: string; readonly element: HTMLElement } | undefined
    createRenderEffect(() => {
      const hosting = composerHostsFooter()
      if (hosting === priorFooterHost) return
      priorFooterHost = hosting
      const focused = document.activeElement instanceof HTMLElement ? document.activeElement.closest<HTMLElement>(".status-footer__item") : null
      if (focused?.dataset.key) pendingFooterKey = { key: focused.dataset.key, element: focused }
    })
    createEffect(() => {
      void composerHostsFooter()
      const pending = pendingFooterKey
      if (!pending) return
      pendingFooterKey = undefined
      if (document.activeElement === pending.element && pending.element.isConnected && !pending.element.closest("[inert]") && pending.element.getClientRects().length > 0) return
      const peer = [...document.querySelectorAll<HTMLElement>(`.status-footer__item[data-key="${pending.key}"]`)].find((node) => !node.closest("[inert]") && node.getClientRects().length > 0)
      peer?.focus({ preventScroll: true })
    })
    const sessionStatusShown = () => !suitePageActive() && view() === "/remote/session" && selected() && ownsSessionDevice()
    const componentShown = () => componentState() !== undefined && (sessionStatusShown() || state().activeSessionID === undefined)
    createRenderEffect(() => setReadingWide(sessionStatusShown() && !conversationHidden()))
    let previousDisplaySide = untrack(() => workspaceDisplay().side)
    createEffect(() => {
      const side = workspaceDisplay().side
      const sideChanged = side !== previousDisplaySide
      previousDisplaySide = side
      const current = untrack(() => reader.panel("companion"))
      const edge = companionEdgeForDisplay({ side, sideChanged, mode: current.mode, edge: current.edge })
      if (edge === undefined) return
      reader.update("companion", (panel) => ({ ...panel, mode: "docked", edge }))
    })
    let startupPanelApplied = false
    createEffect(() => {
      const sessionShown = connectedLanding() || (sessionStatusShown() && ownsSessionRoute())
      const hasTeam = teamAvailable()
      const officeVisible = officeShown()
      if (!sessionShown || !hasTeam || officeVisible || startupPanelApplied) return
      startupPanelApplied = true
      if (!untrack(() => shouldAutoOpenCompanion({
        alreadyApplied: false,
        startup: workspaceDisplay().startup,
        explicitlyClosed: isCompanionExplicitlyClosed(companionStorage(), companionCloseScope()),
        sessionShown,
        hasTeam,
        officeShown: officeVisible,
        phoneLayout: false,
        viewportWidth: window.innerWidth,
      }))) return
      setCompanionTab("context")
      setTeamVisible(true)
      setTeamOpen(true)
    })
    const review = createScreenReview(() => state().transport.kind === "open" && state().connection.kind === "connected"
      ? screenReviewKey(state().owner?.id, state().activeDeviceID) : undefined)
    const guideDetail = (index: number) => {
      const room = meeting.room()
      const current = room && room.scope.generation === state().generation && room.scope.deviceID === state().activeDeviceID && room.workspaceID === meetingWorkspaceID() && room.sessionID === state().activeSessionID ? room : undefined
      const notes = current && textOf(current.notes?.meetingId) === current.meetingID ? current.notes : undefined
      if (index === 0) return textOf(notes?.segments.at(-1)?.text) || (current ? "Waiting for speech" : "Open a meeting with a transcript.")
      if (index === 1) return textOf(notes?.findings.find(item => item.segmentIds.length > 0)?.text) || "Open a meeting with a linked finding."
      if (index === 2) return current ? "Ask privately in the meeting Session." : "Open a meeting to ask a question."
      if (index === 3 || index === 4) {
        const session = activeSession()
        return session && session.id === state().activeSessionID ? session.title : "Open a Session to explore its history."
      }
      if (index === 5) return "Open a Session with a 3D answer."
      if (index === 6) return "Use the assembly’s spread control."
      if (index === 7) return "Select a part in the 3D viewer."
      if (index === 8) return `${voiceRoute(voicePreferences().source).label} · Open Voice & audio to preview.`
      if (index === 9 || index === 10) {
        const status = state().interaction?.status
        if (status && accessSource()) return interactionViewLabel(status)
        return index === 9 ? "Check Mac access in Live Control." : "Drawing needs an authorized target."
      }
      return textOf(notes?.summary) || "Open a completed meeting to read its recap."
    }
    const [screenIndexOpen, setScreenIndexOpen] = navigation.directory
    const [componentState, setComponentState] = createSignal<ComponentStateScreen>()
    const [componentOverlayClose, setComponentOverlayClose] = createSignal(0)
    const [opsView, setOpsView] = createSignal<Exclude<OpsView, "projects">>()
    const [projectFilter, setProjectFilter] = createSignal<string>()
    createEffect(() => { if (opsView() !== "team") setProjectFilter(undefined) })
    const [opsDetailTarget, setOpsDetailTarget] = createSignal<TeamOpsDetailRef>()
    const fullOpsMode = () => {
      const current = opsView()
      return current === "team" || current === "subagents" || current === "shells" ? current : undefined
    }
    const fullOpsShown = () => !suitePageActive() && view() === "/remote/session" && fullOpsMode() !== undefined && state().team !== undefined
    const floorShown = () => officeShown() && activeFloor() !== undefined && !fullOpsMode() && !audioScreen() && !suitePageActive() && selected() && ownsSessionRoute()
    const floorDesks = () => floorShown() && !activeFloor()?.map
    const openFloor = () => {
      if (!ensureActiveSessionRoute()) return
      captureVisibleConversation()
      setSuiteOverlay(undefined)
      closeTeam()
      setOpsDetailTarget(undefined)
      setOpsView(undefined)
      setFloor({ scope: floorScope(), selection: activeFloor()?.selection, map: false })
    }
    const closeFloor = () => {
      cancelScreenDispatch()
      setFloor(undefined)
    }
    const showConversation = () => {
      closeFloor()
      if (office.presentation() === "office") office.present("conversation")
    }
    const inspectOfficeTask = (actor: OfficeActor) => {
      if (!floorShown() || !activeFloor() || !ownsSessionRoute()) return
      const current = state()
      if (actor.kind === "session") {
        if (actor.sessionID !== (current.team?.rootID ?? current.activeSessionID)) return
        showConversation()
        openSession(actor.sessionID)
        return
      }
      if (current.transport.kind !== "open" || current.team?.status !== "ready" || actor.teamRootSessionID !== current.team.rootID ||
        !current.team.tasks.some(task => task.sessionID === actor.sessionID && task.parentID === actor.teamRootSessionID)) return
      cancelScreenDispatch()
      setOpsDetailTarget({ kind: "agent", id: actor.sessionID })
      setOpsView("subagents")
    }
    const navigateFromOffice = (screen: number) => {
      if (!floorShown()) return
      if (screen === 8) {
        cancelScreenDispatch()
        setOpsDetailTarget(undefined)
        setOpsView("team")
        return
      }
      handleScreenJump(screen, false)
    }
    const [openMachineMenu, setOpenMachineMenu] = createSignal(0)
    let screensButton: HTMLButtonElement | undefined
    let screenIndexReturn: HTMLElement | undefined
    const closeScreenIndex = () => {
      setScreenIndexOpen(false)
      if (location.hash === "#screens") history.replaceState(history.state, "", reviewAt() === undefined ? `${location.pathname}${location.search}` : formatScreenHash(reviewAt()!))
      const target = screenIndexReturn?.isConnected ? screenIndexReturn : screensButton
      screenIndexReturn = undefined
      target?.focus({ preventScroll: true })
    }
    const openScreenIndex = () => {
      screenIndexReturn = document.activeElement instanceof HTMLElement && document.activeElement !== document.body ? document.activeElement : screensButton
      setScreenIndexOpen(true)
    }
    const ensureActiveSessionRoute = (hash?: string) => {
      const sessionID = state().activeSessionID
      if (sessionID !== undefined) {
        if (view() !== "/remote/session") void navigate({ to: "/remote/session", search: sessionSearch(sessionID, state().activeDeviceID), ...(hash ? { hash } : {}) })
        return true
      }
      if (view() !== "/remote") void navigate({ to: "/remote", ...(hash ? { hash } : {}) })
      return false
    }
    const requiresSessionForScreen = (screen: number): boolean => {
      if (screen === 5 || screen === 87 || screen === 116) return true
      if ((screen >= 8 && screen <= 15) || (screen >= 18 && screen <= 22) || (screen >= 31 && screen <= 41) || (screen >= 43 && screen <= 45)) return true
      if (screen === 48 || (screen >= 73 && screen <= 80) || (screen >= 89 && screen <= 93) || (screen >= 96 && screen <= 98)) return true
      return false
    }
    const isAudioPage = (screen: number) => isMeetingJumpScreen(screen) || screen === 28 || screen === 115
    const expectedRouteForScreen = (screen: number, hasSession: boolean): RemoteView | undefined => {
      if (!hasSession && screen === 99) return "/remote/sessions"
      if (hasSession && (screen === 4 || screen === 6)) return "/remote/session"
      if (screen === 4 || screen === 71) return "/remote/sessions"
      if (isAudioPage(screen)) return undefined
      if (suiteTargetForScreen(screen) !== undefined) return undefined
      if (screen === 6 || settingsDestination(screen) !== undefined) return "/remote/settings"
      if (screen === 7 || (screen >= 82 && screen <= 86)) return "/remote/projects"
      if (screen === 16 || screen === 17) return hasSession ? "/remote/session" : "/remote/usage"
      if (isUsageReportScreenNumber(screen)) return "/remote/usage"
      if (screen === 81) return "/remote/workspaces"
      if (screen === 72) return "/remote"
      if (screen === 69 || screen === 70) return undefined
      return hasSession ? "/remote/session" : undefined
    }
    const currentHeldComposerSend = (current: RemoteStoreState, id?: string): ComposerHeldMutation | undefined => {
      const sessionID = current.activeSessionID
      if (!sessionID) return undefined
      const item = current.mutations.findLast((entry) =>
        (id === undefined || entry.id === id) &&
        entry.sessionID === sessionID &&
        (entry.kind === "prompt" || entry.kind === "command") &&
        (heldSend(entry) || entry.phase === "evidence" && entry.state !== "sending"),
      )
      if (!item || item.state === "sending") return undefined
      return { id: item.id, label: item.label, state: item.state, phase: item.phase, detail: item.detail }
    }
    const openNotificationsInbox = () => {
      const trigger = document.querySelector<HTMLButtonElement>(".yc-notification-center__trigger")
      if (trigger && trigger.getAttribute("aria-expanded") !== "true") trigger.click()
    }
    const closeTransientScreenModals = () => {
      if (voicePanelOpen()) setVoicePanelOpen(false)
      if (macSetupOpen()) setMacSetupOpen(false)
      const trigger = document.querySelector<HTMLButtonElement>(".yc-notification-center__trigger")
      if (trigger && trigger.getAttribute("aria-expanded") === "true") trigger.click()
    }
    const routeScreenTarget = (screen: number, hash?: string) => {
      const hashOption = hash ? { hash } : {}
      const suiteTarget = suiteTargetForScreen(screen)
      if (screen !== 87 && screen !== 53 && screen !== 49 && screen !== 69) {
        setFloor(undefined)
        if ((screen >= 1 && screen <= 3 || screen === 79 || screen === 116) && office.presentation() === "office") office.present("conversation")
      }
      setUsageProject(undefined)
      if (dockScreen() && screen !== 16 && screen !== 17 && !(dockScreen() === 20 && screen === 99)) closeTeam()
      setUsageScreen(screen === 16 || screen === 17 || isUsageReportScreenNumber(screen) ? screen : undefined)
      setProjectScreen(screen >= 82 && screen <= 86 ? screen : screen === 7 ? 7 : undefined)
      closeTransientScreenModals()
      if (screen === 28 && !voicePage()) voiceOrigin = meetingScreen() ? audioScreen() : undefined
      const transition = resolveComponentStateTransition(componentState(), screen)
      if (transition.closeOverlay) setComponentOverlayClose((value) => value + 1)
      if (transition.active === undefined && componentState() !== undefined) setComponentState(undefined)
      if (suiteTarget !== undefined && !(screen === 99 && state().activeSessionID === undefined)) {
        captureVisibleConversation()
        setOpsView(undefined)
        closeTeam()
        setSuiteOverlay(suiteTarget.screen)
        setAudioScreen(undefined)
        return
      }
      if (isAudioPage(screen)) {
        captureVisibleConversation()
        setOpsView(undefined)
        closeTeam()
        setAudioScreen(screen)
        setSuiteOverlay(undefined)
        return
      }
      const destination = expectedRouteForScreen(screen, state().activeSessionID !== undefined)
      if (destination === undefined || destination === view()) {
        setAudioScreen(undefined)
        setSuiteOverlay(undefined)
      }
      if (transition.active !== undefined) {
        ensureActiveSessionRoute(hash)
        captureVisibleConversation()
        atelier.set("focus", true)
        closeTeam()
        setOpsView(undefined)
        setComponentState(transition.active)
        if (transition.expandComposer) window.dispatchEvent(new Event("ycoding:composer-expand"))
        return
      }
      if (screen === 1) { closeTeam(); ensureActiveSessionRoute(hash); atelier.set("focus", true); setOpsView(undefined); return }
      if (screen === 2) { ensureActiveSessionRoute(hash); atelier.set("board", true); closeTeam(); setOpsView(undefined); return }
      if (screen === 3) { ensureActiveSessionRoute(hash); atelier.set("timeline", true); closeTeam(); setOpsView(undefined); return }
      if ((screen === 4 || screen === 5 || screen === 6 || screen === 20) && state().activeSessionID !== undefined) {
        ensureActiveSessionRoute(hash)
        atelier.set("focus", true)
        setOpsView(undefined)
        if (screen === 5) setCompanionTab("activity")
        showTeam(false, screen)
        return
      }
      if (screen === 4 || screen === 71 || screen === 73) { setOpsView(undefined); void navigate(sessionsRoute(hash)); return }
      if (screen === 6 || settingsDestination(screen) !== undefined) {
        applyVoiceScreenEvent(screen)
        setOpsView(undefined)
        if (view() !== "/remote/settings") void navigate({ to: "/remote/settings", ...hashOption })
        return
      }
      if (screen === 81) { setOpsView(undefined); void navigate({ to: "/remote/workspaces", ...hashOption }); return }
      if (screen === 7 || (screen >= 82 && screen <= 86)) { setOpsView(undefined); void navigate(projectScreenRouteOptions(view(), search(), hash)); return }
      if (screen === 87) {
        openFloor()
        return
      }
      if (screen === 116) {
        setOpsView(undefined)
        ensureActiveSessionRoute(hash)
        const status = state().interaction?.status
        if (status && typeof status !== "string" && status.state === "active") revealInteraction(true)
        return
      }
      if (screen === 16 || screen === 17 || isUsageReportScreenNumber(screen)) {
        setOpsView(undefined)
        if ((screen === 16 || screen === 17) && state().activeSessionID !== undefined) {
          ensureActiveSessionRoute(hash)
          showTeam(false, screen)
          return
        }
        navigateUsagePage(hash)
        return
      }
      if (screen === 5) {
        void navigate(sessionsRoute(hash))
        return
      }
      const opsTarget = parseOpsScreenEvent(screen)
      if (opsTarget && opsTarget.opsView !== "projects") {
        if (!ensureActiveSessionRoute(hash)) { void navigate(sessionsRoute(hash)); return }
        captureVisibleConversation()
        setOpsView(opsTarget.opsView)
        if (opsTarget.machineMenuOpen) setOpenMachineMenu((value) => value + 1)
        if (opsTarget.opsView === "running") {
          setOpsDetailTarget(undefined)
          setCompanionTab("running")
          showTeam(false, 13)
          return
        }
        const team = state().team
        const resolved = team ? resolveOpsScreenSelection(screen, team.tasks, team.shells) : undefined
        setOpsDetailTarget(
          opsTarget.detailKind === "agent"
            ? { kind: "agent", id: resolved?.selectedTaskID ?? "" }
            : opsTarget.detailKind === "shell"
              ? { kind: "shell", id: resolved?.selectedShellID ?? "" }
              : undefined,
        )
        closeTeam()
        return
      }
      if (screen === 14 || screen === 15 || screen === 40 || screen === 41) {
        ensureActiveSessionRoute(hash)
        setOpsView(undefined)
        setContextTarget(screen)
        setCompanionTab("context")
        showTeam(false)
        return
      }
      if (screen === 18 || screen === 19 || screen === 45) {
        if (!ensureActiveSessionRoute(hash)) return
        atelier.set("focus", true)
        closeTeam()
        setOpsView(undefined)
        return
      }
      if (screen === 21 || screen === 22) {
        if (!ensureActiveSessionRoute(hash)) return
        setOpsView(undefined)
        changesView().section[1](screen === 22 ? "review" : "changes")
        setCompanionTab("changes")
        showTeam(false)
        return
      }
      if (screen === 99) {
        if (state().activeSessionID === undefined) {
          void navigate(sessionsRoute(hash))
          return
        }
        ensureActiveSessionRoute(hash)
        atelier.set("board", true)
        setOpsView(undefined)
        showTeam(false, 20)
        return
      }
      if ((screen >= 31 && screen <= 33) || screen === 43 || screen === 48) {
        setIdlePill(true)
        ensureActiveSessionRoute(hash)
        return
      }
      if ((screen >= 34 && screen <= 38) || screen === 44) {
        if (!ensureActiveSessionRoute(hash)) return
        atelier.set("focus", true)
        closeTeam()
        setOpsView(undefined)
        window.dispatchEvent(new Event("ycoding:composer-expand"))
        return
      }
      if (isFilesScreenNumber(screen) || (screen >= 75 && screen <= 80)) {
        if (!ensureActiveSessionRoute(hash)) return
        atelier.set("focus", true)
        closeTeam()
        setOpsView(undefined)
      }
    }
    const scheduleScreenDispatch = (screen: number, preserveHash: boolean) => {
      cancelScreenDispatch()
      const token = dispatchToken
      const expectedView = expectedRouteForScreen(screen, state().activeSessionID !== undefined)
      let remaining = 30
      const tryDispatch = () => {
        if (token !== dispatchToken) return
        if (expectedView === undefined || view() === expectedView || remaining <= 0) {
          dispatchFrame = undefined
          if (preserveHash && reviewAt() === screen && location.hash !== formatScreenHash(screen)) {
            history.replaceState(history.state, "", formatScreenHash(screen))
          }
          dispatchScreenRouteEvent(screen)
          return
        }
        remaining -= 1
        dispatchFrame = requestAnimationFrame(tryDispatch)
      }
      queueMicrotask(tryDispatch)
    }
    const handleScreenJump = (screen: number, trackReview = true, updateHash = true) => {
      if (!isRoutableScreenNumber(screen)) return
      setPendingHashScreen(undefined)
      if (updateHash) setScreenIndexOpen(false)
      const priorReview = untrack(reviewAt)
      if (settingsDestination(screen) !== undefined && view() !== "/remote/settings") {
        settingsOrigin = { to: view(), search: search(), owner: state().owner?.id, device: state().activeDeviceID, reviewScreen: priorReview }
      }
      const preserveHash = trackReview && isValidScreenNumber(screen)
      const hash = screenRouteHash(screen, preserveHash)
      if (preserveHash) {
        setReviewAt(screen)
        if (updateHash && location.hash !== formatScreenHash(screen)) {
          history.replaceState(history.state, "", formatScreenHash(screen))
        }
      }
      routeScreenTarget(screen, hash)
      scheduleScreenDispatch(screen, preserveHash)
    }
    const applyScreenHash = (event?: HashChangeEvent) => {
      if (location.hash === "#screens") {
        cancelScreenDispatch()
        openScreenIndex()
        return
      }
      if (event && screenIndexOpen()) setScreenIndexOpen(false)
      const screen = parseScreenHash(location.hash)
      if (screen === undefined) {
        cancelScreenDispatch()
        setPendingHashScreen(undefined)
        if (reviewAt() !== undefined) clearScreenReview()
        return
      }
      const sessionDock = screen === 4 || screen === 6 || screen === 16 || screen === 17 || (screen >= 88 && screen <= 95) || screen === 99 || screen === 100
      const awaitingTarget = requested() !== undefined && !ownsSessionRoute()
      const sessionRequired = requiresSessionForScreen(screen)
      const needsSelection = sessionRequired && screen !== 79 && screen !== 116
      if ((needsSelection && state().activeSessionID === undefined) || (awaitingTarget && (sessionDock || sessionRequired))) {
        cancelScreenDispatch()
        setPendingHashScreen(screen)
        setReviewAt(screen)
        return
      }
      handleScreenJump(screen, true, false)
    }
    createEffect(() => {
      const screen = pendingHashScreen()
      if (screen === undefined || state().activeSessionID === undefined || requested() && !ownsSessionRoute()) return
      setPendingHashScreen(undefined)
      if (parseScreenHash(location.hash) === screen) untrack(() => handleScreenJump(screen, true, false))
    })
    window.addEventListener("hashchange", applyScreenHash)
    onCleanup(() => window.removeEventListener("hashchange", applyScreenHash))
    let dockReturnFrame: number | undefined
    const reopenUsageDock = () => {
      if (dockReturnFrame !== undefined) cancelAnimationFrame(dockReturnFrame)
      dockReturnFrame = undefined
      const back = readDockReturn(history.state)
      if (!back) return
      let remaining = 30
      const reopen = () => {
        if (view() !== back.path && remaining > 0) {
          remaining -= 1
          dockReturnFrame = requestAnimationFrame(reopen)
          return
        }
        dockReturnFrame = undefined
        if (view() === back.path) handleScreenJump(back.screen, reviewAt() !== undefined, false)
      }
      dockReturnFrame = requestAnimationFrame(reopen)
    }
    window.addEventListener("popstate", reopenUsageDock)
    onCleanup(() => {
      window.removeEventListener("popstate", reopenUsageDock)
      if (dockReturnFrame !== undefined) cancelAnimationFrame(dockReturnFrame)
    })
    onMount(() => {
      applyScreenHash()
    })
    const onWorkspaceNavigate = (event: Event) => {
      if (event instanceof CustomEvent && isRoutableScreenNumber(event.detail)) handleScreenJump(event.detail, false)
    }
    window.addEventListener("ycoding-navigate", onWorkspaceNavigate)
    onCleanup(() => window.removeEventListener("ycoding-navigate", onWorkspaceNavigate))
    const onShellScreen = (event: Event) => {
      if (event instanceof CustomEvent && typeof event.detail === "number") setIdlePill((event.detail >= 31 && event.detail <= 33) || event.detail === 43 || event.detail === 48)
      if (!(event instanceof CustomEvent)) return
      if (isValidScreenNumber(event.detail)) {
        if (isAudioPage(event.detail)) {
          if (event.detail !== audioScreen()) routeScreenTarget(event.detail)
          return
        }
        const suiteTarget = suiteTargetForScreen(event.detail)
        if (suiteTarget !== undefined) {
          if (suiteTarget.screen !== suiteOverlay()) routeScreenTarget(event.detail)
          return
        }
        if ((event.detail === 21 || event.detail === 22) && suitePageActive()) routeScreenTarget(event.detail)
        setAudioScreen(undefined)
        setSuiteOverlay(undefined)
      }
      const opsTarget = parseOpsScreenEvent(event.detail)
      const eventHash = typeof event.detail === "number" ? screenRouteHash(event.detail, reviewAt() === event.detail) : undefined
      const eventHashOption = eventHash ? { hash: eventHash } : {}
      if (opsTarget) {
        if (opsTarget.opsView === "projects") {
          setOpsView(undefined)
          setProjectScreen(83)
          if (view() !== "/remote/projects") void navigate(projectScreenRouteOptions(view(), search(), eventHash))
          return
        }
        setOpsView(opsTarget.opsView)
        if (opsTarget.machineMenuOpen) setOpenMachineMenu((value) => value + 1)
        if (opsTarget.opsView === "running") {
          setOpsDetailTarget(undefined)
          setCompanionTab("running")
          showTeam(false, 13)
          return
        }
        const team = state().team
        const resolved = team ? resolveOpsScreenSelection(event.detail, team.tasks, team.shells) : undefined
        setOpsDetailTarget(
          opsTarget.detailKind === "agent"
            ? { kind: "agent", id: resolved?.selectedTaskID ?? "" }
            : opsTarget.detailKind === "shell"
              ? { kind: "shell", id: resolved?.selectedShellID ?? "" }
              : undefined,
        )
        closeTeam()
        return
      }
      const projectTarget = parseProjectScreenEvent(event.detail)
      if (projectTarget) {
        if (projectTarget.surface === "workspaces") {
          setOpsView(undefined)
          if (view() !== "/remote/workspaces") void navigate({ to: "/remote/workspaces", ...eventHashOption })
          return
        }
        if (projectTarget.surface === "office") {
          if (!floorShown()) openFloor()
          return
        }
        setOpsView(undefined)
        setProjectScreen(typeof event.detail === "number" && (event.detail === 7 || event.detail >= 82 && event.detail <= 86) ? event.detail : undefined)
        if (view() !== "/remote/projects") void navigate(projectScreenRouteOptions(view(), search(), eventHash))
        return
      }
    }
    window.addEventListener("ycoding-screen", onShellScreen)
    onCleanup(() => window.removeEventListener("ycoding-screen", onShellScreen))
    const opsCounts = createMemo(() => {
      const team = state().team
      if (!team) return undefined
      return activityCounts(team)
    })
    const opsContextPercent = () => {
      const cw = contextWindow()
      if (!cw || cw.limit <= 0) return undefined
      return Math.min(100, Math.max(0, Math.round((cw.used / cw.limit) * 100)))
    }
    const activeOpsNav = (): OpsNavTarget | undefined => {
      if (view() === "/remote/projects") return "projects"
      if (view() === "/remote/usage") return "usage"
      const full = fullOpsMode()
      if (full !== undefined && view() === "/remote/session") return full
      if (teamAvailable() && teamOpen()) {
        if (dockScreen()) return dockScreen() === 16 || dockScreen() === 17 ? "usage" : undefined
        if (companionTab() === "context") return "context"
        if (companionTab() === "activity") {
          return "team"
        }
      }
      return undefined
    }
    const handleOpsNavigate = (target: OpsNavTarget) => {
      if (target === "projects") { handleScreenJump(7, false); return }
      if (target === "team") { handleScreenJump(8, false); return }
      if (target === "subagents") { handleScreenJump(9, false); return }
      if (target === "shells") { handleScreenJump(10, false); return }
      if (target === "context") { handleScreenJump(14, false); return }
      handleScreenJump(16, false)
    }

    const clearScreenReview = () => {
      cancelScreenDispatch()
      setComponentState(undefined)
      setAudioScreen(undefined)
      setSuiteOverlay(undefined)
      setPendingHashScreen(undefined)
      setReviewAt(undefined)
      if (parseScreenHash(location.hash) !== undefined) history.replaceState(history.state, "", `${location.pathname}${location.search}`)
    }
    const exitScreenReview = () => {
      clearScreenReview()
      queueMicrotask(() => (screensButton?.isConnected ? screensButton : workspaceNavTrigger)?.focus({ preventScroll: true }))
    }
    const closeSuitePage = () => {
      if (reviewAt() !== undefined) return exitScreenReview()
      setSuiteOverlay(undefined)
      queueMicrotask(() => (workspaceNavTrigger?.isConnected ? workspaceNavTrigger : screensButton)?.focus({ preventScroll: true }))
    }
    const prerequisitePage = () => suiteOverlay() === 79 || suiteOverlay() === 116
    createEffect(on(suiteOverlay, screen => {
      if (!prerequisitePage()) return
      queueMicrotask(() => {
        if (screen === suiteOverlay()) scrollHost?.querySelector<HTMLElement>(".route-panel:not([inert]) > .suite-page .preferences__heading h1")?.focus({ preventScroll: true })
      })
    }))
    createEffect(() => {
      if (suiteOverlay() !== 116 || !suiteSelection() || !interactionControlVisible(state().interaction)) return
      ensureActiveSessionRoute(screenRouteHash(116, reviewAt() === 116))
      if (view() === "/remote/session") setSuiteOverlay(undefined)
    })
    const navigateAudio = (screen: number) => handleScreenJump(screen, reviewAt() !== undefined)
    const changeMeetingScreen = (next: MeetingScreen | undefined) => {
      if (!next) return exitScreenReview()
      const target = SCREEN_LIST.find(entry => readMeetingScreen(entry.number) === next)
      if (target && target.number !== audioScreen()) navigateAudio(target.number)
    }
    const backAudio = () => {
      if (voicePage() && voiceOrigin !== undefined) return navigateAudio(voiceOrigin)
      if (meetingScreen() && meetingScreen() !== "home") return navigateAudio(23)
      exitScreenReview()
    }
    const pageEscape = (event: KeyboardEvent) => {
      if (event.key !== "Escape" || event.defaultPrevented || (!voicePage() && audioScreen() !== 115 && !prerequisitePage()) || document.querySelector("dialog[open]")) return
      if (event.target instanceof HTMLElement && event.target.closest("input, textarea, select, [role='menu']")) return
      event.preventDefault()
      if (prerequisitePage()) return closeSuitePage()
      backAudio()
    }
    window.addEventListener("keydown", pageEscape)
    onCleanup(() => window.removeEventListener("keydown", pageEscape))
    const componentStateBar = () => <header class="audio-bar component-state-bar" data-toast-clearance>
      <button class="audio-bar__brand" type="button" aria-label="YCoding menu" aria-haspopup="dialog" onClick={event => openSessionsNavigation(event.currentTarget)}>
        <img src="/brand/ycoding-mark.svg" alt="" width="23" height="23" /><span>YCoding</span>
      </button>
      <span class="audio-bar__trail">/</span>
      <button type="button" class="audio-bar__trail" onClick={openScreenIndex}>Pages</button>
      <span class="audio-bar__trail">/</span>
      <span class="audio-bar__trail">Component states</span>
      <div class="audio-bar__tools">
        <button type="button" class="button button--ghost button--small" aria-label="Commands" onClick={event => openCommandPalette(event.currentTarget)}>
          <Icon name="search" size={16} />
        </button>
        <NotificationCenter inbox={inbox} onOpenSession={openSession} onOpenTurn={openTurn} onOpenUsage={openUsage} />
        <button type="button" class="button button--ghost button--small" aria-label="Close component states" onClick={() => {
          setComponentState(undefined)
          if (parseScreenHash(location.hash) !== undefined) history.replaceState(history.state, "", `${location.pathname}${location.search}`)
          screensButton?.focus({ preventScroll: true })
        }}>
          <Icon name="close" size={16} />
        </button>
      </div>
    </header>
    const audioBar = () => <header class="audio-bar" data-toast-clearance>
      <button class="audio-bar__brand" type="button" aria-label="YCoding menu" aria-haspopup="dialog" onClick={event => openSessionsNavigation(event.currentTarget)}>
        <img src="/brand/ycoding-mark.svg" alt="" width="23" height="23" /><span>YCoding</span>
      </button>
      <span class="audio-bar__trail">/</span>
      <Show when={accessPage()} fallback={
        <Show when={voicePage()} fallback={<>
          <button type="button" class="audio-bar__trail" onClick={() => navigateAudio(23)}>Meetings</button>
          <Show when={meetingScreen() !== "home" && meetingScreen() !== "sources"}>
            <span class="audio-bar__trail">/</span><span class="audio-bar__trail">{meetingScreen() === "recap" ? "Recap" : "Live"}</span>
          </Show>
        </>}>
          <button type="button" class="audio-bar__trail" onClick={() => navigateAudio(56)}>Settings</button>
          <span class="audio-bar__trail">/</span><span class="audio-bar__trail">Voice &amp; audio</span>
        </Show>
      }><span class="audio-bar__trail">Audio &amp; access</span></Show>
      <div class="audio-bar__tools">
        <Show when={accessPage()} fallback={
          <Show when={voicePage()} fallback={<>
            <button type="button" aria-label="Open workspace" onClick={exitScreenReview}><Icon name="panel-left" size={18} /><span>Workspace</span></button>
            <button type="button" aria-label="Live Control" onClick={() => navigateAudio(115)}><Icon name="pointer" size={18} /><span>Live Control</span></button>
            <button type="button" aria-label="Voice & audio" onClick={() => navigateAudio(28)}><Icon name="audio-lines" size={18} /><span>Voice &amp; audio</span></button>
          </>}>
            <button type="button" aria-label="Back" onClick={backAudio}><Icon name="arrow-left" size={18} /><span>{voiceOrigin === 27 ? "Recap" : voiceOrigin !== undefined ? "Meetings" : "Back"}</span></button>
          </Show>
        }>
          <button type="button" aria-label="Settings" onClick={() => navigateAudio(49)}><Icon name="settings" size={18} /></button>
          <button type="button" aria-label="Return to workspace" onClick={exitScreenReview}><Icon name="close" size={18} /></button>
        </Show>
        <button type="button" ref={screensButton} aria-label="Review all screens" aria-haspopup="dialog" onClick={openScreenIndex}><GridGlyph /></button>
      </div>
    </header>
    const meetingPage = () => <MeetingPage openScreen={meetingScreen()} onOpenSession={openSession}
      leaveReview={clearScreenReview} onScreenChange={changeMeetingScreen} onBack={backAudio} />
    const macSetupPanel = () => <MacSetupPanel
      capabilities={macCapabilities()}
      features={{
        macControl: macCapabilities().accessibility !== undefined || macCapabilities().screenRecording !== undefined || interactionControlVisible(state().interaction),
        voice: voiceReadiness()?.enabled === true,
        chrome: macCapabilities().extensionAttended !== undefined,
      }}
      machine={macMachine() ?? activeDeviceName()}
      report={accessState()}
      onRefresh={refreshMacCapabilities}
      onOpenSettings={openSettingsUrl}
      onOpenLiveControl={() => { setMacSetupOpen(false); if (audioScreen()) exitScreenReview(); ensureActiveSessionRoute(); revealInteraction(true) }}
    />
    return (
        <div ref={bindKeyboardChrome} class={`app app--${viewClass()}${audioScreen() ? " app--audio" : ""}${meetingScreen() ? " app--meetings" : ""}${suitePageActive() ? " app--suite" : ""}${view() === "/remote/session" && selected() && ownsSessionDevice() ? " app--selected" : view() === "/remote" ? " app--empty" : ""}${view() === "/remote/session" && managedChild() ? " app--managed-child" : ""}${view() === "/remote/session" && selectedLoading() ? " app--selected-loading" : ""}${officeShown() && !fullOpsMode() ? " app--office" : ""}${showNewSession() ? " app--new-session" : ""}${teamOpen() && teamAvailable() ? " app--team-open" : ""}`}>
          <a class="skip-link" href="#remote-main">Skip to content</a>
          <EvidenceContext.Provider value={reader.evidence}>
            <VoiceAudioDialog />
            <CommandPalette inbox={inbox} pageHost={suiteOverlay() === 69 ? paletteHost() : undefined} view={view()} canCreateSession={canCreateSession()} sessionSelected={paletteSessionSelected()} managedChild={managedChild()} workspaceID={newSessionWorkspaceID()} modelBinding={paletteModel()} hasTeam={sessionStatusShown()} atelierView={sessionStatusShown() && !officeShown() ? atelier.view() : undefined} handlers={{ ...paletteHandlers, openTeam, onReturnToIndex: openScreenIndex }} />
          <SharedWorkspaceFrame topBar={<>
            <Show when={componentState() === undefined} fallback={componentStateBar()}>
            <Show when={!audioScreen()} fallback={audioBar()}>
            <Show when={!floorDesks()} fallback={<OfficeBar onIndex={openScreenIndex} onSettings={() => navigateFromOffice(49)} onMenu={openSessionsNavigation} onClose={closeFloor} />}>
            <AtelierTopBar
              switcher={{ expanded: navOpen() && !navClosing(), attention: navigationAttention().sessions, repository: switcherRepository(), title: switcherTitle(), ref: (element) => { workspaceNavTrigger = element }, onOpen: openSessionsNavigation }}
              middle={<><Show when={projectsActive() && audioScreen() === undefined && !suitePageActive()}><nav class="atelier-tabs project-views" aria-label="Session views"><For each={ATELIER_VIEWS}>{option => <button type="button" class="atelier-tabs__tab" onClick={() => handleScreenJump(option.id === "focus" ? 1 : option.id === "board" ? 2 : 3, reviewAt() !== undefined)}>{option.label}</button>}</For></nav></Show><Show when={workspaceTabsShown() && !officeShown() && !suitePageActive()}><AtelierViewTabs value={atelier.view()} onChange={atelier.set} /></Show><Show when={sessionStatusShown()}><Show when={shouldShowPresentationSwitch({ sessionStatusShown: sessionStatusShown(), phoneLayout: false, presentation: office.presentation(), suitePageActive: suitePageActive() })}><PresentationSwitch value={office.presentation()} attention={(state().view?.requests.length ?? 0) > 0} onChange={next => { if (next === "conversation") showConversation() }} /></Show><Show when={reviewView()?.items.length}>{(count) => <ReviewCount count={count()} onOpen={openReviewDock} />}</Show></Show></>}
              actions={<Show when={settingsVisible() || suitePageActive()} fallback={<>
                <Show when={activity()}>{(current) => <span class="top-bar__activity" data-tone={current().tone} role="status"><span class="top-bar__activity-dot" aria-hidden="true" />{current().word}</span>}</Show>
                <Show when={sessionCost()}>{(cost) => <span class="top-bar__cost" aria-label={`Session cost ${cost()}`}>{cost()}</span>}</Show>
                <Show when={sessionStatusShown() ? companionSummary() : undefined}>{(summary) => <Show when={summary().executionLabel}>{(execution) => <button type="button" class="top-bar__mode" data-execution={summary().execution} aria-label={`${summary().autonomyLabel ?? "Approval: Unknown"} · Execution: ${execution()}`} data-tooltip={`${summary().autonomyLabel ?? "Approval: Unknown"} · Execution: ${execution()}`} aria-controls="session-companion-panel" aria-expanded={teamOpen() && companionTab() === "activity"} onClick={() => { setCompanionTab("activity"); openTeam() }}><Show when={reader.enabled() && phoneLayout()} fallback={execution().toLowerCase()}><Icon name="shield" size={18} /></Show></button>}</Show>}</Show>
                <Show when={projectContext()}>{(context) => <button ref={projectContextTrigger} type="button" class="button button--ghost button--icon project-context-toggle" aria-label="Project" data-tooltip="Project" aria-expanded={projectOpen()} aria-controls={projectDocked() && projectSheet() === undefined ? "project-context-panel" : undefined} aria-haspopup={projectDocked() && projectSheet() === undefined ? undefined : "dialog"} data-stale={projects.freshness().stale} aria-description={`${liveCounts(context().detail).waiting} waiting${projects.freshness().stale ? ` · ${projects.freshness().text}` : ""}`} onClick={openProjectContext} onKeyDown={dismissProjectContext}><Icon name="team" size={18} /></button>}</Show>
                <RemoteConnection />
                <button type="button" class="button button--ghost button--icon top-bar__utility" aria-label="Meetings" data-tooltip="Meetings" onClick={() => handleScreenJump(23, false)}><Icon name="audio-lines" size={18} /></button>
                <button type="button" class="button button--ghost button--icon top-bar__utility" aria-label="Live Control" data-tooltip="Live Control" onClick={openMacSetup}><Icon name="pointer" size={18} /></button>
                <button type="button" class="button button--ghost button--icon top-bar__utility" aria-label="Voice & audio" data-tooltip="Voice & audio" onClick={() => handleScreenJump(56, false)}><Icon name="settings" size={18} /></button>
                <button type="button" class="button button--ghost button--icon top-bar__utility" aria-label="Quick settings" data-tooltip="Quick settings" onClick={() => handleScreenJump(6, false)}><Icon name="settings" size={18} /></button>
                <NotificationCenter inbox={inbox} onOpenSession={openSession} onOpenTurn={openTurn} onOpenUsage={openUsage} />
                <Show when={reader.enabled()}><ReaderSwitch room={reader} /></Show>
              </>}>
                  <RemoteConnection />
                  <span class="top-bar__settings-note">{activeDeviceName() ?? "This browser"}</span>
                  <button type="button" class="top-bar__settings-close" aria-label={suitePageActive() ? "Close" : "Close settings"} data-tooltip={suitePageActive() ? "Close" : "Close settings"} onClick={suitePageActive() ? closeSuitePage : closeSettings}><Icon name="close" size={18} /></button>
              </Show>}
            />
            </Show>
            </Show>
            </Show>
            <Show when={sessionStatusShown() && meeting.room()?.sessionID === state().activeSessionID && meeting.room()?.scope.deviceID === state().activeDeviceID}>
              <MeetingBar managedByHost meeting={meeting} activity={state().view?.id === meeting.room()?.sessionID ? activity()?.word : undefined} connected={canCreateSession()} generation={state().generation} />
            </Show>
            <Show when={!audioActive() && sessionStatusShown() && ownsSessionRoute()}>
              {meetingBar(() => navigateAudio(27))}
            </Show>
          </>} opsNav={<Show when={componentState() === undefined && !suitePageActive() && shouldShowOpsNav({ audioActive: audioActive(), settingsVisible: settingsVisible(), floorDesks: floorDesks(), usageActive: usageActive(), sessionsActive: sessionsActive(), workspacesActive: view() === "/remote/workspaces", projectsActive: view() === "/remote/projects" && !projectsOverview(), reviewAt: reviewAt() })}>
            <WorkspaceOpsNav
              active={activeOpsNav()}
              subagents={opsCounts()?.subagents === undefined ? undefined : { count: opsCounts()!.subagents!, partial: opsCounts()!.partialTasks }}
              shells={opsCounts()?.shells === undefined ? undefined : { count: opsCounts()!.shells!, partial: opsCounts()!.partialShells }}
              contextPercent={opsContextPercent()}
              screensRef={(element) => { screensButton = element }}
              onNavigate={handleOpsNavigate}
              onOpenScreens={openScreenIndex}
            />
          </Show>} footer={
            <Show when={guide.current()} fallback={<ScreenReviewBar
              unscoped={!review.scoped()}
              reviewAt={reviewAt()}
              checked={reviewAt() !== undefined && review.checked().has(reviewAt()!)}
              onOpenIndex={openScreenIndex}
              saveError={review.saveError()} onToggleCheck={review.toggle}
              onStep={(screen) => handleScreenJump(screen, true)}
              onExit={exitScreenReview}
            />}>
              <ScreenGuide guide={guide} detail={guideDetail} onOpen={screen => handleScreenJump(screen, false)} />
            </Show>
          } workspaceLead={<Show when={componentState() === undefined}><ConsentNotice /></Show>} workspaceClass={projectContext() && !audioScreen() && !suitePageActive() && componentState() === undefined && !floorDesks() ? "workspace workspace--project" : "workspace"} workspaceAside={<Show when={!floorDesks() && audioScreen() === undefined && !suitePageActive() && componentState() === undefined && projectContext() && projectDocked() ? projectContext() : undefined}>{(context) => <aside ref={projectContextPanel} id="project-context-panel" class="project-desktop" tabindex="-1" hidden={projectCollapsed()} inert={projectCollapsed()} aria-label="Project context" onKeyDown={dismissProjectContext}>
            <div class="project-topbar"><For each={[state().activeSessionID]}>{() => {
                    const [identityOpen, setIdentityOpen] = createSignal(true)
                    const master = () => context().role === "master"
                    const role = () => master() ? "Master" : "Member"
                    return <>
                      <div class="project-heading">
                        <div class="project-heading__identity">
                          <h1>{master() ? context().detail.name : readableSessionTitle(activeSession()?.title)}</h1>
                          <Show when={!master()}><span class="project-meta">{context().detail.name}</span></Show>
                        </div>
                        <button type="button" class="button button--ghost button--icon" aria-label="Close project" data-tooltip="Close project" onClick={closeProjectContext}><Icon name="close" size={16} /></button>
                      </div>
                      <div class="project-heading__status">
                        <span class={`project-badge${master() ? " project-badge--master" : ""}`}>{role()}</span>
                        <ProjectStatus data={projects} project={{ active: context().detail.active }} />
                        <ProjectFreshness data={projects} />
                      </div>
                      <div class="project-actions project-heading__actions" role="group" aria-label="Project actions">
                        <button type="button" class="button button--ghost" onClick={() => openProjectHome(context().detail.id)}><Icon name="sessions" size={16} />Project home</button>
                        <Show when={!master()}><button type="button" class="button button--ghost button--icon" aria-label="Back to project chat" data-tooltip="Back to project chat" onClick={() => openSession(context().detail.master.sessionID)}><Icon name="arrow-left" size={16} /></button></Show>
                        <button type="button" class="button button--ghost button--icon" aria-label="Activity" data-tooltip="Activity" onClick={() => { closeProjectContext(); openActivity() }}><Icon name="panel-left" size={16} /></button>
                        <button type="button" class="button button--ghost button--icon project-heading__refresh" aria-label="Refresh project" data-tooltip="Refresh project" disabled={projects.query().isFetching} onClick={projects.refresh}><Icon name="refresh" size={16} /></button>
                        <button type="button" class="button button--ghost button--icon" aria-label="Project identity details" aria-expanded={identityOpen()} aria-controls="project-identity-details" data-tooltip="Project identity details" onClick={() => setIdentityOpen((open) => !open)}><Icon name={identityOpen() ? "chevron-up" : "chevron-down"} size={16} /></button>
                      </div>
                      <Collapsible id="project-identity-details" open={identityOpen()} class="project-identity-details">
                        <div class="project-context">
                          <strong>{role()} of {context().detail.name}</strong>
                          <span class="project-meta">{master() ? "Master:" : "· master"} {context().detail.master.title}</span>
                          <Show when={!context().detail.active}>
                            <Show when={context().detail.pausedReason}><ProjectStatus data={projects} project={context().detail} /></Show>
                            <span class="project-meta">Send a message in the Master chat to resume.</span>
                          </Show>
                        </div>
                      </Collapsible>
                    </>
                  }}</For></div>
            <For each={[context().detail.id]}>{() => <ProjectPanel data={projects} project={context().detail} />}</For>
          </aside>}</Show>}>
              <Show when={!audioScreen() && !suitePageActive() && componentState() === undefined}>{teamWorkbench()}</Show>
              <Show when={reader.enabled()}><ReaderPanels room={reader}
                sessions={() => <SessionPanel project={sessionProject} onSelectSession={openSession} />}
                newChat={() => <NewSessionButton disabled={!canCreateSession()} onClick={() => openNewSession()} />} /></Show>
              <Show when={!conversationHidden() && interactionControlVisible(state().interaction) ? state().interaction : undefined}>{(interaction) =>
                <InteractionControl view={interaction()} inlinePreview={!interactionDocked()} machine={macMachine() ?? activeDeviceName()} missingCapabilities={missingInteractionAccess(missingMacCapabilities(), interactionPlatform())} onRefreshAccess={refreshMacCapabilities} onOpenSettings={openSettingsUrl} onReveal={revealInteraction} onStop={remote.store.stopInteraction} onResume={remote.store.resumeInteraction} onRefresh={remote.store.refreshInteraction} onSteer={remote.store.steerInteraction} onPause={remote.store.pauseInteraction} onStopAction={remote.store.stopInteractionAction} />
              }</Show>
              <Show when={idleScope()} keyed>{scope =>
                <IdleControlPill onSend={(text, id) => scope === idleScope() ? remote.store.sendPrompt({ text, id, delivery: "steer" }) : Promise.resolve(false)} receipt={questionReceipt} onClose={() => setIdlePill(false)} missingCapabilities={missingMacCapabilities()} onOpenSettings={openSettingsUrl} />
              }</Show>
              <Show when={componentShown() ? componentState() : undefined}>{(active) =>
                <ComponentStatePanel
                  screen={active()}
                  atelierView={atelier.view()}
                  machineName={activeDeviceName()}
                  sessionID={state().activeSessionID}
                  reviewSaveError={review.saveError()}
                  pendingRequests={state().view?.requests.length ?? 0}
                  running={state().view?.status === "running"}
                  canSend={!managedChild() && state().activeSessionID !== undefined}
                  sendDisabled={standalonePlacement(state().selectedSessionInfo?.scope, state().view?.scope)}
                  pendingPromptCount={state().view?.messages.filter((message) => message.kind === "user" && message.state === "pending").length ?? 0}
                  heldSend={currentHeldComposerSend(state())}
                  onRetrySend={(id) => {
                    const current = state()
                    if (managedChild() || standalonePlacement(current.selectedSessionInfo?.scope, current.view?.scope)) return
                    if (current.transport.kind !== "open" || current.connection.kind !== "connected") return
                    if (!currentHeldComposerSend(current, id)) return
                    void remote.store.retryMutation(id)
                  }}
                  onDismissSend={(id) => {
                    if (!currentHeldComposerSend(state(), id)) return
                    remote.store.dismissMutation(id)
                  }}
                  recovery={{
                    transportKind: state().transport.kind,
                    connectionKind: state().connection.kind,
                    liveStatus: state().live?.sessionID === state().activeSessionID ? state().live?.status : undefined,
                    liveVerified: state().live?.sessionID === state().activeSessionID ? state().live?.verified : undefined,
                    liveDetail: state().live?.sessionID === state().activeSessionID ? state().live?.cause?.message : undefined,
                    sessionStatus: state().view?.status,
                    messageCount: state().view?.messages.length ?? 0,
                    contextUsed: contextWindow()?.used,
                    contextLimit: contextWindow()?.limit,
                  }}
                  closeOverlayToken={componentOverlayClose()}
                  onSelectScreen={(screen) => handleScreenJump(screen, reviewAt() !== undefined)}
                  onSetAtelierView={(next) => atelier.set(next, true)}
                  onOpenReview={openReviewDock}
                  onOpenScreenIndex={openScreenIndex}
                  onOpenSessionsSheet={(opener) => openSessionsNavigation(opener)}
                  onOpenCommandPalette={(opener) => openCommandPalette(opener)}
                  onOpenNotifications={openNotificationsInbox}
                  onOpenVoiceSettings={() => setVoiceSettingsOpen(true)}
                  onOpenVoicePanel={openVoiceConversation}
                  onOpenAppearance={() => handleScreenJump(49, reviewAt() !== undefined)}
                  onOpenUsage={() => handleScreenJump(16, reviewAt() !== undefined)}
                  onFocusComposer={focusComposerField}
                  onExpandComposer={() => window.dispatchEvent(new Event("ycoding:composer-expand"))}
                  onAttachFile={() => document.querySelector<HTMLInputElement>(".composer-resident:not([inert]) .composer__file-input")?.click()}
                  onReconnect={state().activeDeviceID ? () => { remote.store.connect(state().activeDeviceID!) } : undefined}
                  onClose={() => {
                    setComponentState(undefined)
                    if (parseScreenHash(location.hash) !== undefined) history.replaceState(history.state, "", `${location.pathname}${location.search}`)
                    screensButton?.focus({ preventScroll: true })
                  }}
                />
              }</Show>
              <div class="workspace__scroll" hidden={componentShown()} ref={scrollHost} onScroll={() => {
                if (!scrollHost || conversationHidden() || atelier.view() !== "focus") return
                const sessionID = state().activeSessionID
                if (sessionID === undefined || state().history === undefined) return
                const captured = captureFocusAnchor(scrollHost)
                if (captured.kind === "anchor") {
                  cachedFocusPosition = { sessionID, position: captured.position }
                  return
                }
                if (captured.kind === "tail") cachedFocusPosition = { sessionID, position: undefined }
              }}>
                <Notices />
                <Show when={fullOpsShown()} fallback={
                <Show when={!suitePageActive() && state().activeSessionID === undefined && !selected() && state().sessions.length === 0 &&
                  (state().connection.kind === "loading" || state().connection.kind === "connecting")}
                  fallback={<>
                    <RoutePanel active={!conversationHidden()} class="remote-conversation-view">
                      <Show when={!selectedLoading()} fallback={<LoadingPlaceholder kind="screen" label="Loading session…" />}>
                        <ConversationView reader={reader} active={!conversationHidden()} canCreateSession={canCreateSession()} onNewSession={openNewSession} onOpenSession={openSession} onSuggest={managedChild() ? undefined : applyFocusSuggestion} atelier={atelier} />
                      </Show>
                    </RoutePanel>
                    <Show when={!suitePageActive() && view() === "/remote" && state().activeDeviceID === undefined}><DeviceNotice /></Show>
                    <RoutePanel active={audioScreen() === undefined && !suitePageActive() && view() === "/remote" && firstInventoryLoading()}><LoadingPlaceholder kind="screen" label="Gathering your Sessions…" /></RoutePanel>
                    <RoutePanel active={audioScreen() === undefined && !suitePageActive() && showNewSession()} landingView={atelier.view()} preserve={newSessionVisited()} onInteract={() => setNewSessionVisited(true)}><For each={showNewSession() || newSessionVisited() ? [state().activeDeviceID] : []}>{() => <NewSessionComposer view={atelier.view()} registerPaletteModel={registerPaletteModel} onOpenSession={openSession} workspaceID={originWorkspaceID()} repositoryRequired={remote.store.repositoryRequired} onCreated={openCreatedSession} onWorkspaceChange={setNewSessionWorkspaceID} />}</For></RoutePanel>
                    <RoutePanel active={audioScreen() === undefined && !suitePageActive() && view() === "/remote/session" && routeError() !== undefined}><p class="notice-strip" role="alert">{routeError()}</p></RoutePanel>
                    <RoutePanel active={audioScreen() === undefined && !suitePageActive() && officeShown() && selected()}>
                      <OfficePresentation active={officeShown() && selected() && !audioScreen() && !suitePageActive()} office={office} onConversation={showConversation} floor={activeFloor()} onIndex={openScreenIndex} onClose={closeFloor} onNavigate={navigateFromOffice}
                        onSelectSession={openSession} onOpenTask={inspectOfficeTask} onOpenFloor={openFloor}
                        onFloorChange={(selection, map) => { if (floorShown()) setFloor({ scope: floorScope(), selection, map }) }} />
                    </RoutePanel>
                    <RoutePanel active={audioScreen() === undefined && !suitePageActive() && view() === "/remote/sessions" && !sessionsActive()}><Show when={routeError()} fallback={<LoadingPlaceholder kind="screen" label="Finding the Sessions machine…" />}><p class="notice-strip" role="alert">{routeError()}</p></Show></RoutePanel>
                    <RoutePanel active={audioScreen() === undefined && !suitePageActive() && sessionsActive()}>
                      <SuitePages screen={71} group="Session tools" wide hideHeading active={audioScreen() === undefined && !suitePageActive() && sessionsActive()} onNavigate={screen => handleScreenJump(screen, reviewAt() !== undefined)} onIndex={openScreenIndex} onCommands={openCommandPalette}>
                        <SessionsPage
                          project={sessionProject}
                          canCreateSession={canCreateSession()}
                          onNewSession={() => openNewSession()}
                          onNewWorkspaceSession={() => openNewSession("sessions")}
                          onSelectSession={openSession}
                        />
                      </SuitePages>
                    </RoutePanel>
                    <RoutePanel active={audioScreen() === undefined && !suitePageActive() && view() === "/remote/projects" && !projectsActive()}><Show when={routeError()} fallback={<LoadingPlaceholder kind="screen" label="Finding the Project’s machine…" />}><p class="notice-strip" role="alert">{routeError()} <Link to="/remote/projects">Back to Projects</Link></p></Show></RoutePanel>
                    <RoutePanel active={audioScreen() === undefined && !suitePageActive() && projectsActive()}>
                      <SuitePages screen={activeProjectScreen()} group="Project coordination" wide hideHeading centered bare={projectsOverview()} active={audioScreen() === undefined && !suitePageActive() && projectsActive() && !projectsOverview()} onNavigate={screen => handleScreenJump(screen, reviewAt() !== undefined)} onIndex={openScreenIndex} onCommands={openCommandPalette}>
                        <ProjectsPage data={projects} workspaces={projectWorkspaces().isSuccess ? projectWorkspaces().data : undefined} onFocus={() => handleScreenJump(1, reviewAt() !== undefined)} phoneLayout={false} active={projectsActive()} projectID={projectID()} onSelectProject={openProjectHome} work={projectWork} onOpenTeam={openProjectTeam} onRemoveProject={id => controlProject(id, "remove")} onStopProjectTasks={id => controlProject(id, "stop")} onRestartProjectTasks={id => controlProject(id, "restart")} />
                      </SuitePages>
                    </RoutePanel>
                    <RoutePanel active={audioScreen() === undefined && !suitePageActive() && view() === "/remote/workspaces"}>
                      <SuitePages screen={81} group="Project coordination" wide hideHeading centered active={audioScreen() === undefined && !suitePageActive() && view() === "/remote/workspaces"} onNavigate={screen => handleScreenJump(screen, reviewAt() !== undefined)} onIndex={openScreenIndex} onCommands={openCommandPalette}>
                        <WorkspacesPage phoneLayout={false} onNewChat={openWorkspaceNewSession} onNewProject={openWorkspaceNewProject} />
                      </SuitePages>
                    </RoutePanel>
                    <RoutePanel active={audioScreen() === undefined && !suitePageActive() && view() === "/remote/usage" && routeError() !== undefined}><p class="notice-strip" role="alert">{routeError()}</p></RoutePanel>
                    <RoutePanel active={audioScreen() === undefined && !suitePageActive() && usageActive()}>
                      <SuitePages screen={usageScreen() ?? 117} group="Usage reports" wide hideHeading active={audioScreen() === undefined && !suitePageActive() && usageActive()} onNavigate={screen => handleScreenJump(screen, reviewAt() !== undefined)} onIndex={openScreenIndex} onCommands={openCommandPalette}>
                        <UsagePage active={usageActive()} screen={usageScreen()} projectKey={usageProject()} />
                      </SuitePages>
                    </RoutePanel>
                    <RoutePanel active={audioScreen() === undefined && !suitePageActive() && view() === "/remote/settings"}><SettingsPage office={office} phoneLayout={false} target={settingsTarget()} binding={settingsBinding()} connect={paletteHandlers.connectProvider} dots={paletteHandlers.dotsConnection} onOpenSession={openSession} onShownPage={setSettingsPageID} /></RoutePanel>
                    <RoutePanel active={suitePageActive()}>
                      <Show when={suitePageSpec()}>{(spec) => (
                        <SuitePages
                          screen={spec().screen}
                          group={spec().group}
                          wide
                          centered
                          active={suitePageActive()}
                          onNavigate={(screen) => handleScreenJump(screen, reviewAt() !== undefined)}
                          onIndex={openScreenIndex}
                          onCommands={openCommandPalette}
                        >
                          <Show when={spec().screen === 64}>
                            <StartPage
                              onOpen={() => handleScreenJump(1, reviewAt() !== undefined)}
                              onSignIn={() => handleScreenJump(65, reviewAt() !== undefined)}
                              onPair={() => handleScreenJump(67, reviewAt() !== undefined)}
                              onMachine={() => handleScreenJump(59, reviewAt() !== undefined)}
                            />
                          </Show>
                          <Show when={spec().screen === 67}>
                            <DeviceSettings pairingCard onCancelPairing={() => handleScreenJump(64, reviewAt() !== undefined)} />
                          </Show>
                          <Show when={spec().screen === 68}>
                            <RecoveryPage onClose={() => handleScreenJump(1, reviewAt() !== undefined)} />
                          </Show>
                          <Show when={spec().screen === 69}>
                            <div ref={setPaletteHost} class="session-tool-page command-palette-page" />
                          </Show>
                          <Show when={spec().screen === 70}>
                            <NotificationsInboxPage
                              inbox={inbox}
                              onOpenSession={openSession}
                              onOpenTurn={openTurn}
                              onOpenUsage={openUsage}
                              onOpenSettings={() => handleScreenJump(51, reviewAt() !== undefined)}
                            />
                          </Show>
                          <Show when={spec().screen === 72}>
                            <NewChatLocationPage
                              selectedID={newSessionWorkspaceID() ?? meetingWorkspaceID()}
                              machineName={opsMachines().find((machine) => machine.id === state().activeDeviceID)?.name}
                              canCreate={canCreateSession()}
                              onSelect={setNewSessionWorkspaceID}
                              onAddFolder={() => { setSuiteOverlay(undefined); openNewSession() }}
                              onNewChat={() => { setSuiteOverlay(undefined); openNewSession() }}
                              onNewProject={() => handleScreenJump(82, reviewAt() !== undefined)}
                            />
                          </Show>
                          <Show when={spec().screen === 73}>
                            <ManageSessionScreen
                              onLibrary={() => handleScreenJump(71, reviewAt() !== undefined)}
                              onRestoreChanges={() => handleScreenJump(98, reviewAt() !== undefined)}
                              onConversation={() => handleScreenJump(1, reviewAt() !== undefined)}
                            />
                          </Show>
                          <Show when={spec().screen === 112}>
                            <VoiceConversationHost
                              sessionID={activeVoiceScope() && ownsSessionDevice() ? state().activeSessionID : undefined}
                              start={remote.store.startVoice}
                              onChooseVoice={() => handleScreenJump(56, reviewAt() !== undefined)}
                              onUseText={() => { handleScreenJump(1, reviewAt() !== undefined); queueMicrotask(focusComposerField) }}
                            />
                          </Show>
                          <Show when={spec().screen === 74}>
                            <SideChatsPage onOpenSession={openSession} />
                          </Show>
                          <Show when={spec().screen === 75}>
                            <PendingMessagesPage onComposer={() => handleScreenJump(1, reviewAt() !== undefined)} />
                          </Show>
                          <Show when={spec().screen === 76}><SessionGoalPage sessionID={suiteSessionID()} /></Show>
                          <Show when={spec().screen === 77}><ProfileEffortPage sessionID={suiteSessionID()} binding={suiteModel()} /></Show>
                          <Show when={spec().screen === 78}>
                            <PromptMapPage onOpenTurn={openMappedTurn} onTimeline={() => handleScreenJump(3, reviewAt() !== undefined)} />
                          </Show>
                          <Show when={spec().screen === 79}>
                            <ToolDetailsPage selected={suiteSelection()} available={toolsAvailable()}
                              onLibrary={() => handleScreenJump(71, reviewAt() !== undefined)}
                              onInspect={() => handleScreenJump(79, reviewAt() !== undefined)} />
                          </Show>
                          <Show when={spec().screen === 116}>
                            <ManualTakeoverPage selected={suiteSelection()}
                              onLibrary={() => handleScreenJump(71, reviewAt() !== undefined)}
                              onSetup={() => handleScreenJump(115, reviewAt() !== undefined)} />
                          </Show>
                          <Show when={spec().screen === 80}>
                            <CueRecallPage onMemorySettings={() => handleScreenJump(49, reviewAt() !== undefined)} onViewContext={() => handleScreenJump(14, reviewAt() !== undefined)} />
                          </Show>
                          <Show when={spec().screen === 88}>
                            <TeamReviewPage
                              review={suiteReviewView}
                              onOpenSession={openFromTeam}
                              onOpenHistory={() => handleScreenJump(94, reviewAt() !== undefined)}
                              onViewDiff={state().activeSessionID ? () => {
                                setSuiteOverlay(undefined)
                                ensureActiveSessionRoute()
                                setCompanionTab("changes")
                                showTeam(false)
                              } : undefined}
                            />
                          </Show>
                          <Show when={requestPageScreen(spec().screen)}>{(screen) => (
                            <RequestPage
                              screen={screen()}
                              view={() => suiteSessionScoped() ? state().view : undefined}
                              onOpenSession={openFromTeam}
                              onOpenReview={() => handleScreenJump(88, reviewAt() !== undefined)}
                              onOpenHistory={() => handleScreenJump(94, reviewAt() !== undefined)}
                            />
                          )}</Show>
                          <Show when={spec().screen === 94}>
                            <DecisionHistoryPage
                              decisions={suiteDecisionHistory}
                              onOpenReview={() => handleScreenJump(88, reviewAt() !== undefined)}
                            />
                          </Show>
                          <Show when={spec().screen === 96}>
                            <SessionFilesPage onViewChanges={() => {
                              setSuiteOverlay(undefined)
                              ensureActiveSessionRoute()
                              setCompanionTab("changes")
                              showTeam(false)
                            }} />
                          </Show>
                          <Show when={spec().screen === 97 || spec().screen === 98}>
                            <section id="session-companion-panel" aria-label="Session companion" class="session-tool-page">
                              <Show when={suiteSelection() && suiteSessionScoped()} fallback={<p class="session-tool-page__empty" role="status">Open a Session to inspect its file changes.</p>}>
                                <FocusChanges room={reader} page={spec().screen === 97 ? 97 : 98} onNavigate={screen => handleScreenJump(screen, reviewAt() !== undefined)} />
                              </Show>
                            </section>
                          </Show>
                          <Show when={spec().screen === 100}>
                            <McpResultPicker scope={appScope() ?? "no-session"} close={() => { setSuiteOverlay(undefined); ensureActiveSessionRoute() }} sessions={() => handleScreenJump(71, reviewAt() !== undefined)} />
                          </Show>
                          <Show when={spec().screen === 99}>
                            <ArtifactDock page={{
                              title: state().activeSessionID ? readableSessionTitle(state().sessions.find(session => session.id === state().activeSessionID)?.title) : "This Session",
                              onOpenShelf: () => {
                                setSuiteOverlay(undefined)
                                ensureActiveSessionRoute()
                                atelier.set("board", true)
                                setOpsView(undefined)
                                showTeam(false, 20)
                              },
                            }} />
                          </Show>
                          <Show when={spec().screen === 95}>
                            <SkillConflictPage
                              scoped={suiteSessionScoped}
                              onOpenReview={() => handleScreenJump(88, reviewAt() !== undefined)}
                              onOpenHistory={() => handleScreenJump(94, reviewAt() !== undefined)}
                            />
                          </Show>
                        </SuitePages>
                      )}</Show>
                    </RoutePanel>
                    <RoutePanel active={audioScreen() !== undefined} class="audio-page">
                      <Show when={voicePage()} fallback={
                        <Show when={accessPage()} fallback={meetingPage()}>
                          <AudioAccessPages screen={audioScreen()!} onNavigate={navigateAudio} onIndex={openScreenIndex} onCommands={openCommandPalette}>
                            <Show when={audioScreen() === 115} fallback={meetingPage()}>{macSetupPanel()}</Show>
                          </AudioAccessPages>
                        </Show>
                      }>
                        <section class="audio-voices"><h1>Voice &amp; audio</h1><VoiceAudioPage screen={28} /></section>
                      </Show>
                    </RoutePanel>
                  </>}>
                  <LoadingPlaceholder kind="screen" label="Checking account and connecting to machine…" />
                  <Show when={view() === "/remote/settings"}>
                    <div class="pane settings"><AccountSettings /></div>
                  </Show>
                </Show>
                }>
                  <TeamOpsWorkspace
                    mode={fullOpsMode()!}
                    onReadBranch={readAgentBranch} onReadDirectory={readAgentDirectory}
                    initialDetail={opsDetailTarget()}
                    initialProjectID={projectFilter()}
                    onLoadOlder={remote.store.loadMoreTeam}
                    leadName={state().team?.rootID === state().activeSessionID ? activeSession()?.agent : undefined}
                    workspaceLabel={activeFloor() ? "Office floor" : atelier.view() === "board" ? "Board" : atelier.view() === "timeline" ? "Timeline" : "Focus"}
                    onBackToWorkspace={() => { cancelScreenDispatch(); setOpsView(undefined); setOpsDetailTarget(undefined) }}
                    data={() => state().team!}
                    currentSessionID={state().activeSessionID ?? ""}
                    now={Date.now}
                    connected={state().transport.kind === "open"}
                    connectionKey={`${state().activeDeviceID}:${state().generation}`}
                    projects={opsProjects()}
                    machines={opsMachines()}
                    activeMachineID={state().activeDeviceID}
                    openMachineMenu={openMachineMenu()}
                    onOpen={id => {
                      if (activeFloor()) showConversation()
                      setOpsView(undefined)
                      setOpsDetailTarget(undefined)
                      openFromTeam(id)
                    }}
                    onOpenProject={id => { setOpsView(undefined); setOpsDetailTarget(undefined); openProjectHome(id) }}
                    onCancel={remote.store.cancelSubagent}
                    onViewShell={remote.store.teamShellOutput}
                    onKillShell={remote.store.killTeamShell}
                    onRefreshShells={() => remote.store.loadTeamControls("shells")}
                    onMessageSubagent={remote.store.messageSubagent}
                    onResumeSubagent={remote.store.resumeSubagent}
                    onRemoveSubagent={remote.store.removeSubagent}
                    onRestoreSubagent={remote.store.restoreSubagent}
                    onRemoveShell={remote.store.removeTeamShell}
                    onRestoreShell={remote.store.restoreTeamShell}
                    onRestartShell={remote.store.restartTeamShell}
                  />
                </Show>
                <div class="conversation-metadata" ref={setComposerMetadataMount} />
              </div>
              <div class="conversation-jump-slot" ref={jumpSlot} />
              <Show when={!suitePageActive() && view() === "/remote/sessions" && jumpSlot}>{(slot) => <SessionsTopAnchor slot={slot()} scroll={() => scrollHost} />}</Show>
              <Show when={audioScreen() === undefined && !suitePageActive() && !fullOpsShown() && componentState() === undefined && composition().showComposer && !officeShown() && !newSessionOpen()}>
                <TodoPanel todos={state().todos} />
              </Show>
              <Show when={selected()}>
                  <Show when={audioScreen() === undefined && !suitePageActive() && !fullOpsShown() && componentState() === undefined && sideChatParentID()}>{(parentID) =>
                    <div class="notice-strip" role="navigation" aria-label="Side chat source">
                      <button
                        type="button"
                        class="button button--secondary button--small"
                        data-action="return-to-source-session"
                        aria-label={`Back to ${sideChatParentTitle()}`}
                        onClick={() => openSession(parentID())}
                      >
                        <Icon name="arrow-left" size={16} />
                        <span>Back to {sideChatParentTitle()}</span>
                      </button>
                    </div>
                  }</Show>
                  <RoutePanel active={audioScreen() === undefined && !suitePageActive() && !managedChild() && !fullOpsShown() && (componentState() === undefined || componentState() === 134) && view() !== "/remote/projects" && (view() !== "/remote/session" || ownsSessionRoute())} preserve class="composer-resident"><Composer
                    footer={composerHostsFooter() ? <StatusFooterTail context={false} onUsage={openUsagePage} onTeam={openActivity} teamExpanded={teamOpen() && !teamClosing()} /> : undefined}
                    glow={composerHostsFooter() && !conversationHidden()}
                    activeWorkspaceTool={activeWorkspaceTool({
                      view: view(),
                      teamOpen: teamOpen() && state().team !== undefined && ownsSessionDevice() && ownsSessionRoute(),
                      companionTab: companionTab(),
                      readerSessionsOpen: reader.sessions(),
                      readerChangesOpen: reader.changes(),
                      readerTimeline: reader.timeline(),
                    })}
                    meetingActive={(() => {
                      const room = meeting.room()
                      return isMeetingOpenOnDevice({
                        activeDeviceID: state().activeDeviceID,
                        roomDeviceID: room?.scope.deviceID,
                        phase: room ? phaseOf(room.snapshot) : undefined,
                      })
                    })()}
                    registerPaletteModel={registerPaletteModel}
                    registerPaletteApproval={registerPaletteApproval}
                    sessionID={composerSessionID()}
                    voiceScope={visibleVoiceScope()}
                    companionContextOpen={teamOpen() && companionTab() === "context"}
                    onOpenContext={() => { setCompanionTab("context"); openTeam() }}
                    metadataMount={!conversationHidden() && !managedChild() && !selectedLoading() ? composerMetadataMount() : undefined}
                    running={state().view?.status === "running"}
                    sendDisabled={standalonePlacement(state().selectedSessionInfo?.scope, state().view?.scope)}
                    canSend={!managedChild() && state().activeSessionID !== undefined}
                  /></RoutePanel>
                  <RoutePanel active={audioScreen() === undefined && !suitePageActive() && !fullOpsShown() && managedChild()} class="subagent-resident">
                    <SubagentBar
                      sessionID={state().activeSessionID ?? ""}
                      parentTitle={state().sessions.some((item) => item.id === childParentID()) ? readableSessionTitle(state().sessions.find((item) => item.id === childParentID())?.title) : "Main session"}
                      agent={activeSession()?.agent ?? currentTask()?.agent} description={readableSessionTitle(currentTask()?.description ?? activeSession()?.title)}
                      status={currentTask()?.state} modelLabel={activeSession()?.modelLabel ?? currentTask()?.modelLabel}
                      economics={{ speed: generationSpeedDisplay(state().view, state().view?.model), accounting: currentTask()?.accounting, accountingUnavailable: currentTask()?.accountingUnavailable, accountingUnsupported: state().team?.accountingUnsupported, tokens: currentTask()?.tokens, cost: currentTask()?.cost, cacheHitRatio: currentTask()?.cacheHitRatio,
                        cacheRead: currentTask()?.cacheRead, cacheWrite: currentTask()?.cacheWrite, contextTotal: currentTask()?.contextTotal, contextLimit: currentTask()?.contextLimit }}
                      question={currentTask() && !isDeferredQuestion(currentTask()!, reviewView()?.items) ? currentTask()!.question : undefined}
                      answerBlocked={childQuestionBlocked(state().view, state().activeSessionID)}
                      onAnswer={(questionID, text) => remote.store.answerSubagent(activeSession()?.id ?? "", questionID, text)}
                      previousID={siblingNavigation().previous} nextID={siblingNavigation().next}
                      onMain={() => { if (childParentID()) openSession(childParentID()!) }}
                    onPrevious={() => { if (siblingNavigation().previous) openSession(siblingNavigation().previous!) }}
                    onNext={() => { if (siblingNavigation().next) openSession(siblingNavigation().next!) }} />
                  </RoutePanel>
              </Show>
              <Show when={!audioScreen() && !composerHostsFooter() && !settingsVisible() && !suitePageActive()}><StatusFooter session={footerSession()} onUsage={openUsagePage} onTeam={sessionStatusShown() ? openActivity : undefined} teamExpanded={teamOpen() && !teamClosing()} /></Show>
          </SharedWorkspaceFrame>
          </EvidenceContext.Provider>
          <ScreenIndexDialog
            open={screenIndexOpen()}
            unscoped={!review.scoped()}
            onGuide={() => { closeScreenIndex(); guide.start() }}
            reviewAt={reviewAt()}
            reviewed={review.checked()}
            onJump={(screen) => handleScreenJump(screen, true)}
            saveError={review.saveError()} onToggleCheck={review.toggle}
            onRecheckAll={() => { if (review.reset()) handleScreenJump(1, true) }}
            onClose={closeScreenIndex}
          />
          <Show when={projectContext() ? projectSheet() : undefined} keyed>{(generation) => <Show when={projectContext()}>{(context) => <Modal class="overlay--sheet project-sheet" label={context().detail.name} returnFocus={projectContextTrigger!} requestClose={close => { closeProjectSheet = close }} onClose={() => { if (projectSheet() === generation) setProjectSheet(undefined) }}><div class="project-sheet__phone-details">
            <div class="project-context"><strong>{context().role === "master" ? "Master" : "Member"} of {context().detail.name}</strong><span class="project-meta">Master: {context().detail.master.title}</span><ProjectStatus data={projects} project={context().detail} /><ProjectFreshness data={projects} /><Show when={!context().detail.active}><span class="project-meta">Send a message in the Master chat to resume.</span></Show></div>
            <div class="project-sheet__actions"><button type="button" class="button button--secondary button--small" onClick={() => { setProjectSheet(undefined); openProjectHome(context().detail.id) }}><Icon name="sessions" size={18} />Project home</button><button type="button" class="button button--secondary button--icon" aria-label="Activity" data-tooltip="Activity" onClick={() => { closeProjectSheet(); openActivity() }}><Icon name="panel-left" size={18} /></button><button type="button" class="button button--secondary button--icon" aria-label="Refresh project" data-tooltip="Refresh project" disabled={projects.query().isFetching} onClick={projects.refresh}><Icon name="refresh" size={18} /></button><Show when={context().role !== "master"}><button type="button" class="button button--secondary button--icon" aria-label="Back to project chat" data-tooltip="Back to project chat" onClick={() => { setProjectSheet(undefined); openSession(context().detail.master.sessionID) }}><Icon name="arrow-left" size={18} /></button></Show></div>
          </div><ProjectPanel data={projects} project={context().detail} onManage={() => {
            setProjectSheet(undefined)
            return projectContextTrigger!
          }} /></Modal>}</Show>}</Show>
          <ProjectsDialogs data={projects} />

          <Show when={providerConnect()}>{(connection) => <ProviderConnect target={connection().target} returnFocus={connection().returnFocus} onClose={() => setProviderConnect(undefined)} onConnected={() => { void remote.store.loadCatalog(connection().target, { refresh: true }) }} />}</Show>
          <Show when={dotsConnection()}>{(returnFocus) => <DotsConnection returnFocus={returnFocus()} onClose={() => setDotsConnection(undefined)} />}</Show>
          <Show when={voicePanelOpen()}>
            <Modal label="Voice conversation" returnFocus={voicePanelReturn ?? document.body} onClose={() => setVoicePanelOpen(false)}>
              <VoiceConversationHost
                sessionID={visibleVoiceScope() && ownsSessionDevice() && ownsSessionRoute() ? state().activeSessionID : undefined}
                start={remote.store.startVoice}
                onChooseVoice={() => { setVoicePanelOpen(false); handleScreenJump(56, false) }}
                onUseText={() => { setVoicePanelOpen(false); focusComposerField() }}
              />
            </Modal>
          </Show>
          <Show when={macSetupOpen()}>
            <Modal label="Set up Live Control" returnFocus={macSetupReturn ?? document.body} onClose={() => setMacSetupOpen(false)}>
              {macSetupPanel()}
            </Modal>
          </Show>

          <ToastLayer sessionID={state().activeSessionID ?? composerSessionID()} onOpenSession={openSession} onOpenTurn={openTurn} />

          <Show when={navOpen() ? navGeneration() : undefined} keyed>
            {(generation) => <Modal class="overlay--slideover overlay--sessions-sheet" label="Sessions" header={<><strong class="sessions-sheet__title">Session switcher</strong><NewSessionButton newChat labeled disabled={!canCreateSession()} onClick={() => openNewSession()} /><ThemeToggle /></>} returnFocus={navTrigger!} requestClose={(close) => { closeSessionsSheet = close }} onDismiss={() => setNavClosing(true)} onClose={() => {
              if (navGeneration() !== generation) return
              closeSessionsSheet = undefined
              setNavClosing(false)
              setNavOpen(false)
            }}>
              <div ref={(element) => {
                const targetTop = drawerTop
                const targetAnchor = drawerAnchor
                drawerRestoring = true
                const align = () => {
                  if (!element.isConnected || !targetAnchor) return
                  const row = [...element.querySelectorAll<HTMLElement>("[data-session-id]")].find((node) => node.dataset.sessionId === targetAnchor.id)
                  if (!row) return
                  const delta = row.getBoundingClientRect().top - element.getBoundingClientRect().top - targetAnchor.offset
                  if (Math.abs(delta) > 0.5) element.scrollTop += delta
                }
                queueMicrotask(() => {
                  if (!element.isConnected) { drawerRestoring = false; return }
                  element.scrollTop = targetTop
                  requestAnimationFrame(() => {
                    align()
                    requestAnimationFrame(() => {
                      align()
                      drawerRestoring = false
                      if (element.isConnected) drawerTop = element.scrollTop
                    })
                  })
                })
              }} class="sessions-drawer__list" onScroll={(event) => {
                if (drawerRestoring) return
                const root = event.currentTarget
                drawerTop = root.scrollTop
                const rootTop = root.getBoundingClientRect().top
                const anchor = [...root.querySelectorAll<HTMLElement>("[data-session-id]")].find((row) => row.getBoundingClientRect().bottom > rootTop)
                drawerAnchor = anchor?.dataset.sessionId ? { id: anchor.dataset.sessionId, offset: anchor.getBoundingClientRect().top - rootTop } : undefined
              }}><SessionPanel project={sessionProject} onSelectSession={id => { if (reviewAt() !== undefined) clearScreenReview(); openSession(id) }} onNavigate={closeNav} /></div>
              <aside class="sessions-drawer__rail" aria-label="Remote navigation">
                <SharedDestinations label="Workspace" items={destinations()} onNavigate={(item) => { if (reviewAt() !== undefined) clearScreenReview(); setSuiteOverlay(undefined); closeNav(); void navigate({ href: item.href }) }} />
                <div class="sessions-drawer__host"><Icon name="server" size={16} /><span>Remote host</span><strong>{activeDeviceName()}</strong></div>
              </aside>
            </Modal>}
          </Show>

        </div>
    )
  }

  function PhoneToasts() {
    const open = (sessionID: string, turnID?: string) => {
      navigation.openSession(sessionID, turnID)
      if (navigation.page().owner === sessionID && navigation.page().id === "focus" && !navigation.sheet())
        document.querySelector<HTMLElement>(".phone__scroll")?.focus({ preventScroll: true })
    }
    return <ToastLayer sessionID={selectedID()} onOpenSession={open} onOpenTurn={open} />
  }
}

function VoiceConversationHost(props: {
  readonly sessionID: string | undefined
  readonly start: Parameters<typeof openRemoteVoice>[0]
  readonly onChooseVoice: () => void
  readonly onUseText: () => void
}): JSX.Element {
  const [voiceState, setVoiceState] = createSignal<VoiceSessionState>({ kind: "idle" })
  createEffect(on(() => voiceState().kind, (kind, previous) => {
    playVoiceTransitionCue(kind, previous, voicePreferences().cue, playCue)
  }, { defer: true }))
  const plan = createMemo(() => voiceChatPlan(voicePreferences(), voiceConnection()?.machine, voiceReadiness()))
  const cloud = () => {
    const route = plan()
    return route.kind === "cloud" ? route : undefined
  }
  const providerLabel = () => {
    const route = cloud()
    if (route) {
      const provider = voiceRoute(route.provider).label
      const account = voiceAccount(voiceReadiness(), route.provider, route.routeToken)?.label ?? route.profile
      return account ? `${provider} · ${account}` : provider
    }
    return plan().kind === "local" ? "On this device" : "Voice unavailable"
  }
  const voiceName = () => voicePreferences().voices[cloud()?.provider ?? "device"]
  const identity = createMemo(() => {
    const route = cloud()
    const connection = voiceConnection()
    if (!route || !props.sessionID || !connection || composerVoiceBusy()) return undefined
    return JSON.stringify([connection.key, props.sessionID, route.key, voiceSelection(voicePreferences(), route.provider, route.routeToken)])
  })
  let started: string | undefined
  const owns = (sessionID: string, signal: AbortSignal) => !signal.aborted && started !== undefined && started === identity() && props.sessionID === sessionID
  const changed = "The Session, connection or voice route changed. Check the active account and start again."
  const voice = createVoiceSession({
    onState: (state) => {
      setVoiceState(state)
      setConversationBusy(state.kind !== "idle" && state.kind !== "error")
    },
    openAudio: (events, signal) => openVoiceAudio(events.frame, events.lost, events.playback, signal),
    openStream: (input, receive, signal) => {
      if (!owns(input.sessionID, signal)) return Promise.reject(new Error(changed))
      return openRemoteVoice(props.start, input, receive, signal)
    },
    streamError: remoteVoiceError,
    refuse: async (provider, selection, sessionID, signal) => {
      if (!owns(sessionID, signal)) return changed
      const verdict = await checkRemoteVoice(props.start, { sessionID, provider, clientEpoch: crypto.randomUUID(), ...selection, signal })
      return owns(sessionID, signal) ? verdict : changed
    },
  })
  const stop = () => {
    started = undefined
    voice.stop()
  }
  createEffect(on(identity, () => {
    if (started === undefined) return
    stop()
    setVoiceState({ kind: "error", message: changed })
  }, { defer: true }))
  window.addEventListener("pagehide", stop)
  onCleanup(() => {
    window.removeEventListener("pagehide", stop)
    stop()
  })
  const handleStart = () => {
    if (voiceState().kind !== "idle" && voiceState().kind !== "error") return
    if (composerVoiceBusy()) {
      setVoiceState({ kind: "error", message: "End the active voice chat before starting another." })
      return
    }
    if (!props.sessionID) {
      setVoiceState({ kind: "error", message: "Open an eligible Session before starting a voice conversation." })
      return
    }
    const route = plan()
    if (route.kind !== "cloud") {
      setVoiceState({ kind: "error", message: route.message })
      if (route.kind === "local") props.onChooseVoice()
      return
    }
    started = identity()
    if (!started) {
      setVoiceState({ kind: "error", message: changed })
      return
    }
    const selection = voiceSelection(voicePreferences(), route.provider, route.routeToken)
    void voice.start(props.sessionID, route.provider, route.profile && !route.routeToken ? { ...selection, profile: route.profile } : selection)
  }
  return (
    <VoiceConversationPanel
      provider={providerLabel()}
      voice={voiceName()}
      state={voiceState()}
      disclosure={cloud()?.disclosure.replace("Press the microphone again to start.", "Press Start to continue.")}
      onMute={() => {
        const current = voiceState()
        if (current.kind === "live") voice.mute(!current.muted)
      }}
      onInterrupt={() => voice.interrupt()}
      onStart={handleStart}
      onEnd={stop}
      onChooseVoice={() => { stop(); props.onChooseVoice() }}
      onUseText={() => { stop(); props.onUseText() }}
    />
  )
}

function RoutePanel(props: { readonly active: boolean; readonly landingView?: AtelierView; readonly preserve?: boolean; readonly class?: string; readonly onInteract?: () => void; readonly children: JSX.Element }): JSX.Element {
  const [mounted, setMounted] = createSignal(props.preserve === true || props.active)
  const [phase, setPhase] = createSignal<"active" | "entering" | "exiting" | "idle">(props.active ? "active" : "idle")
  let host: HTMLDivElement | undefined
  let prior = props.active
  let exitTimer: ReturnType<typeof setTimeout> | undefined
  let entranceFrame: number | undefined
  createEffect(() => {
    const active = props.active
    if (active === prior) return
    prior = active
    if (exitTimer !== undefined) clearTimeout(exitTimer)
    if (entranceFrame !== undefined) cancelAnimationFrame(entranceFrame)
    if (active) {
      setMounted(true)
      setPhase("entering")
      host?.getBoundingClientRect()
      entranceFrame = requestAnimationFrame(() => setPhase("active"))
      return
    }
    if (!mounted()) return
    const focused = document.activeElement instanceof HTMLElement && host?.contains(document.activeElement) ? document.activeElement : undefined
    const footerKey = focused?.closest<HTMLElement>(".status-footer__item")?.dataset.key
    const footerPeer = footerKey === undefined ? undefined : [...document.querySelectorAll<HTMLElement>(`.status-footer__item[data-key="${footerKey}"]`)].find((node) => !host?.contains(node) && node.getClientRects().length > 0)
    if (focused) (footerPeer ?? document.querySelector<HTMLElement>(".top-bar__switcher"))?.focus({ preventScroll: true })
    setPhase("exiting")
    exitTimer = setTimeout(() => {
      if (!props.preserve) setMounted(false)
      setPhase("idle")
    }, routePanelExitMs(document.documentElement.dataset))
  })
  onCleanup(() => {
    if (exitTimer !== undefined) clearTimeout(exitTimer)
    if (entranceFrame !== undefined) cancelAnimationFrame(entranceFrame)
  })
  const landing = () => props.active ? props.landingView : undefined
  return <Show when={mounted()}><div ref={host} id={landing() ? ATELIER_PANEL_ID : undefined} role={landing() ? "tabpanel" : undefined} aria-labelledby={landing() ? atelierTabID(landing()!) : undefined} data-session-view={landing()} onFocusIn={props.onInteract} onPointerDown={props.onInteract} onInput={props.onInteract} onDrop={props.onInteract} class={`route-panel route-panel--${phase()}${props.class ? ` ${props.class}` : ""}`} aria-hidden={props.active ? undefined : "true"} inert={!props.active}>{props.children}</div></Show>
}

/**
 * A signed-out browser sees one task: choose an OAuth provider. The workspace chrome is
 * absent because nothing in it can load before the account is known.
 */
function SignInScreen(): JSX.Element {
  const remote = useRemote()
  const [accessKey, setAccessKey] = createSignal("")
  const [keyBusy, setKeyBusy] = createSignal(false)
  const [keyError, setKeyError] = createSignal("")
  const signInWithKey = async (event: SubmitEvent) => {
    event.preventDefault()
    if (keyBusy()) return
    setKeyBusy(true)
    setKeyError("")
    const result = await createInviteHttp().signIn(normalizeAccessKey(accessKey()) ?? accessKey())
    setKeyBusy(false)
    if (result.ok) {
      setAccessKey("")
      await remote.store.load()
      return
    }
    setKeyError(result.status === 401 ? "That access key isn't valid." : result.status === 429 ? "Too many attempts. Try again later."
      : "Sign-in could not connect. Try again.")
  }
  return (
    <main id="remote-main" class="sign-in desk">
      <AccessNavigation>
      <div class="sign-in__panel">
        <img src="/brand/ycoding-mark.svg" alt="" width="48" height="48" />
        <div class="sign-in__head">
          <h2 class="sign-in__title">Sign in to YCoding</h2>
          <p class="sign-in__lede">Continue in your browser to connect this workspace.</p>
        </div>
        <Show when={remote.authError}>
          {(error) => (
            <p class="sign-in__error" role="alert">
              <Icon name="alert" size={16} />
              <span>{error()}</span>
            </p>
          )}
        </Show>
        <div class="sign-in__providers">
          <For each={SIGN_IN_PROVIDERS}>
            {(provider, index) => (
              <button
                type="button"
                class={`button ${index() === 0 ? "button--primary" : "button--secondary"} sign-in__provider`}
                onClick={() => remote.signIn(provider.id)}
              >
                {provider.label}
              </button>
            )}
          </For>
        </div>
        <Link to="/" reloadDocument class="button button--ghost">Cancel</Link>
      </div>
      <details class="access-alternative">
        <summary>Use an access key</summary>
        <div class="sign-in__or" aria-hidden="true"><span>or</span></div>
        <form class="field" onSubmit={(event) => void signInWithKey(event)}>
          <label class="field__label" for="remote-access-key">Access key</label>
          <input id="remote-access-key" class="input" value={accessKey()} onInput={(event) => setAccessKey(event.currentTarget.value)}
            autocomplete="off" spellcheck={false} autocapitalize="characters" aria-invalid={keyError() ? "true" : undefined} />
          <Show when={keyError()}><p class="sign-in__error" role="alert"><Icon name="alert" size={16} /><span>{keyError()}</span></p></Show>
          <button type="submit" class="button button--secondary sign-in__provider" disabled={keyBusy()}>{keyBusy() ? "Signing in…" : "Sign in"}</button>
        </form>
      </details>
      <details class="access-info"><summary>Remote access details</summary>
      <aside class="sign-in__trust" aria-label="Remote access details">
        <h2><Icon name="shield" size={16} />Remote access</h2>
        <div><strong>Enrolled machines</strong><p>Sign in with the account that owns the machine you want to reach.</p></div>
        <div><strong>Where work runs</strong><p>The connected machine runs tools and keeps your Sessions. This browser displays their progress.</p></div>
        <Link to="/docs/usage/remote" reloadDocument class="text-link">How remote access works</Link>
      </aside></details>
      </AccessNavigation>
    </main>
  )
}

const noSessionTitle = "No session selected"

/**
 * The Atelier top row (root DESIGN.md R23): the YCoding mark and wordmark, the Session title and
 * workspace (or the page name on a management page), the centred view switch and the status group.
 */
function AtelierTopBar(props: {
  readonly switcher: { readonly expanded: boolean; readonly attention: boolean; readonly repository?: string; readonly title: string; readonly ref: (element: HTMLButtonElement) => void; readonly onOpen: (trigger: HTMLButtonElement) => void }
  readonly middle: JSX.Element
  readonly actions: JSX.Element
}): JSX.Element {
  return <header class="app-header top-bar" data-toast-clearance>
    <div class="top-bar__start">
      <Link to="/" reloadDocument class="top-bar__brand" ariaLabel="YCoding home" data-tooltip="YCoding home"><img class="top-bar__mark" src="/brand/ycoding-mark.svg" alt="" width="20" height="20" /><span class="top-bar__wordmark">YCoding</span></Link>
      <span class="top-bar__slash" aria-hidden="true">/</span>
      <button ref={props.switcher.ref} type="button" class="top-bar__switcher" aria-haspopup="dialog" aria-expanded={props.switcher.expanded} aria-label={`${props.switcher.repository ? `${props.switcher.repository} / ` : ""}${props.switcher.title}. Open Sessions and workspace menu${props.switcher.attention ? ", a Session is waiting for your decision" : ""}`} onClick={(event) => props.switcher.onOpen(event.currentTarget)}>
        <Icon class="top-bar__menu" name="menu" size={20} />
        <Show when={props.switcher.repository}>{(repository) => <><span class="top-bar__repository">{repository()}</span><span class="top-bar__separator" aria-hidden="true">/</span></>}</Show><span class="top-bar__title">{props.switcher.title}</span><Show when={props.switcher.attention}><span class="attention-dot" aria-hidden="true" /></Show><span class="top-bar__caret" aria-hidden="true">▾</span>
      </button>
    </div>
    <div class="top-bar__middle">{props.middle}</div>
    <div class="top-bar__end">{props.actions}</div>
  </header>
}

function useNavigationAttention() {
  const remote = useRemote()
  return () => ({
    conversation: (remote.state().view?.requests.length ?? 0) > 0,
    sessions: hasWaitingSession(remote.state().sessionStatus) || (remote.state().view?.requests.length ?? 0) > 0,
  })
}

function AttentionMark(props: { readonly show: boolean }): JSX.Element {
  return (
    <Show when={props.show}>
      <span class="attention-dot" aria-hidden="true" />
    </Show>
  )
}

function ConsentNotice(): JSX.Element {
  const remote = useRemote()
  const state = () => remote.state()
  return (
      <Show when={telemetryConsentNoticeView(state().telemetryConsent, state().transport.kind === "open" && state().connection.kind === "connected")}>
        <section class="telemetry-consent" aria-labelledby="telemetry-consent-title">
          <Icon name="usage" size={20} />
          <div class="telemetry-consent__body"><h2 id="telemetry-consent-title">Help improve YCoding</h2>
            <p>Save usage, speed, and latency for each provider, model, and profile on this machine only. Nothing leaves your machine. You can change this anytime in Settings → Diagnostics.</p></div>
          <div class="telemetry-consent__actions">
            <button type="button" class="button button--primary button--small" onClick={() => void remote.store.setTelemetryConsent(true)}>Agree</button>
            <button type="button" class="button button--secondary button--small" onClick={() => void remote.store.setTelemetryConsent(false)}>Not now</button>
          </div>
        </section>
      </Show>
  )
}

/**
 * What the workspace has to say beyond the connection row: the last actionable
 * notice, and the standing warning for a command whose outcome never settled. Both are
 * content of the working column, so neither changes the height of a declared app row.
 */
function Notices(): JSX.Element {
  const remote = useRemote()
  const state = () => remote.state()
  const unsettled = () => state().mutations.filter((mutation) =>
    mutation.state === "unknown" &&
    mutation.kind !== "remove" && mutation.kind !== "prompt" && mutation.kind !== "command" && mutation.kind !== "skill" &&
    mutation.sessionID === state().activeSessionID).length
  return (
    <>
      <AnswerLinkNotice />
      <RemovalNotices />
      <Show when={telemetryConsentAlert(state().telemetryConsent)}>
        {(error) => <p class="notice-strip notice-strip--warning" role="alert"><Icon name="alert" size={16} /><span class="notice-strip__body">{error()}</span></p>}
      </Show>
      <Show when={connectionUpdate(state()) === undefined && state().notice}>
        {(notice) => (
          <p class="notice-strip" role="status">
            <Icon name="alert" size={16} />
            <span class="notice-strip__body">{notice()}</span>
            <Show when={state().carouselStatus === "error"}>
              <button type="button" class="button button--ghost button--small" onClick={remote.store.refreshSessions}>Try again</button>
            </Show>
          </p>
        )}
      </Show>
      <Show when={unsettled() > 0}>
        <p class="notice-strip notice-strip--warning" role="status">
          <Icon name="alert" size={16} />
          <span class="notice-strip__body">
            A command did not settle, so its outcome is unknown. Nothing was resent automatically.
          </span>
        </p>
      </Show>
    </>
  )
}

function RemoteConnection(): JSX.Element {
  const remote = useRemote()
  const state = () => remote.state()
  const status = () =>
    connectionStatusView({
      connection: state().connection,
      transportKind: state().transport.kind,
      activeDeviceID: state().activeDeviceID,
      advertised: state().advertised.length,
      lastRelayDrop: state().lastRelayDrop,
    })
  const label = () => connectionLabel(state().connection, state().transport)
  return <span class="remote-connection" role="status" aria-label={status()?.body ?? label()} data-tooltip={status()?.body ?? connectionUpdate(state()) ?? label()}>
    <span class={`status-dot status-dot--${status()?.tone ?? "online"}`} aria-hidden="true" />
    <span class="remote-connection-label">{label()}</span>
  </span>
}

function SessionPanel(props: {
  readonly project: (id: string) => { readonly id: string; readonly name: string } | undefined
  readonly onSelectSession: (sessionID: string) => void
  readonly onNavigate?: () => void
}): JSX.Element {
  const remote = useRemote()
  const state = () => remote.state()
  let feed: HTMLDivElement | undefined
  let feedRows: ReturnType<typeof createRowVirtualizer> | undefined
  let detachFeed = () => {}
  onMount(() => { if (feed) detachFeed = attachSessionFeed(feed, remote.store, () => feedRows) })
  onCleanup(() => detachFeed())
  const cached = () => cachedSessionsView(state().connection, state().sessions.length)
  const counts = () => sessionFilterCounts(state().sessions, state().view, state().sessionFilter)
  const railReadOnly = () => state().sessionRowsStale === true || controlsDisabled()
  const controlsDisabled = () => state().transport.kind !== "open" || cached() !== undefined || state().connection.kind !== "connected"
  return (
    <div class="pane session-panel" ref={feed}>
      <Show
        when={
          state().activeDeviceID !== undefined &&
          (state().connection.kind === "connected" ||
            state().connection.kind === "connecting" ||
            state().connection.kind === "loading" ||
            state().sessions.length > 0 ||
            state().sessionGroups.length > 0)
        }
        fallback={<Show when={state().connection.kind !== "offline"}><DeviceEmptyState onNavigate={props.onNavigate} /></Show>}
      >
        <Show when={state().sessionGroups.length > 0 || state().sessionListStatus === "loading"} fallback={<NoSessionsState />}>
          <label class="field session-search">
            <Icon name="search" size={16} class="session-search__icon" />
            <input
              class="input"
              type="search"
              aria-label="Search sessions"
              placeholder="Search sessions"
              value={state().sessionQuery}
              readOnly={controlsDisabled()}
              aria-disabled={controlsDisabled()}
              onInput={(event) => { if (!controlsDisabled()) remote.store.searchSessions(event.currentTarget.value) }}
            />
          </label>
          <div class="session-filters" role="group" aria-label="Session status">
            <For each={sessionFilters}>{(value) => {
              const label = `${value[0]?.toUpperCase()}${value.slice(1)}`
              return <button type="button" class={`session-filters__option${state().sessionFilter === value ? " session-filters__option--active" : ""}`} aria-label={counts()[value] === undefined ? undefined : `${label} ${counts()[value]}`} aria-pressed={state().sessionFilter === value} aria-disabled={controlsDisabled()} onClick={() => { if (!controlsDisabled()) remote.store.searchSessions(state().sessionQuery, value) }}>{label}<Show when={counts()[value] !== undefined}><span class="session-filters__count">{counts()[value]}</span></Show></button>
            }}</For>
          </div>
          <Show when={cached()}>{(view) => <p class="panel__note">{view().note}</p>}</Show>
          <Show when={state().sessionListNotice}>{(notice) => <p class="panel__note" role="status" aria-label="Session list status">{notice()}</p>}</Show>
          <Show when={state().sessions.length > 0} fallback={
            <Show when={state().sessionListStatus === "loading"} fallback={<NoSessionsState />}>
              <div class="session-list" aria-busy="true">
                <LoadingPlaceholder kind="session" label="Gathering your Sessions…" />
                <LoadingPlaceholder kind="session" label="Gathering your Sessions…" announce={false} />
                <LoadingPlaceholder kind="session" label="Gathering your Sessions…" announce={false} />
              </div>
            </Show>
          }>
            <SessionRailList
              project={props.project}
              onVirtualizer={(rows) => { feedRows = rows }}
              sessions={state().sessionFilter === "all" ? prioritizePanelSessions(state().sessions, state().view) : state().sessions}
              readOnly={railReadOnly()}
              busy={state().sessionRowsStale === true}
              onSelectSession={props.onSelectSession}
              onNavigate={props.onNavigate}
            />
          </Show>
          <Show when={state().sessionPaginationLoading}><LoadingPlaceholder kind="session" label="Gathering more Sessions…" /></Show>
        </Show>
      </Show>
    </div>
  )
}

type SessionProjectLookup = (id: string) => { readonly role: "master" | "member"; readonly name: string } | undefined

function SessionRailList(props: {
  readonly project: (id: string) => { readonly id: string; readonly name: string } | undefined
  readonly sessions: readonly SessionInfoView[]
  readonly readOnly: boolean
  readonly busy?: boolean
  readonly onSelectSession: (sessionID: string) => void
  readonly onNavigate?: () => void
  readonly onVirtualizer: (rows: ReturnType<typeof createRowVirtualizer>) => void
}): JSX.Element {
  let list: HTMLDivElement | undefined
  let scroller: HTMLElement | undefined
  const remote = useRemote()
  const groups = createMemo(() => groupRailSessions(props.sessions, remote.state().view, props.project, remote.state().activeDeviceID))
  const keys = createMemo(() => groups().flatMap((group) => [`section:${group.key}`, ...group.sessions.map((session) => session.id)]), [], { equals: sameKeys })
  const headings = createMemo(() => new Map(groups().map((group) => [`section:${group.key}`, group])))
  const byID = createMemo(() => new Map(props.sessions.map((session) => [session.id, session])))
  const rows = createRowVirtualizer({
    list: () => list,
    scroller: () => scroller ??= list ? scrollParent(list) : undefined,
    keys,
    estimate: () => 36,
    overscan: 6,
    layout: () => keys().length > 0,
  })
  onMount(() => props.onVirtualizer(rows))
  return (
    <div ref={list} class="session-list" role="list" aria-busy={props.busy === true} style={{ "block-size": `${rows.virtualizer.getTotalSize()}px` }}>
      <For each={rows.rendered()}>
        {(id) => {
          const row = rows.row(id)
          return (
            <Show when={!id.startsWith("section:")} fallback={<div class="session-list__row session-list__group" role="presentation" data-count={headings().get(id)?.sessions.length} data-index={row.index()} style={{ "inset-block-start": `${row.top()}px` }} ref={row.measure}><Show when={headings().get(id)}>{(group) => <span class="session-list__group-text"><span class="session-list__group-label">{group().label}</span><span class="session-list__group-detail" data-tooltip={[group().detail, group().path].filter(Boolean).join(" · ")}><bdi>{[group().detail, group().path].filter(Boolean).join(" · ")}</bdi></span></span>}</Show></div>}>
              <div class="session-list__row" role="listitem" aria-posinset={keys().slice(0, row.index() + 1).filter((key) => !key.startsWith("section:")).length} aria-setsize={props.sessions.length} data-index={row.index()} style={{ "inset-block-start": `${row.top()}px` }} ref={row.measure}>
                <SessionRow session={byID().get(id)!} busy={props.busy} readOnly={props.readOnly} onSelectSession={props.onSelectSession} onNavigate={props.onNavigate} />
              </div>
            </Show>
          )
        }}
      </For>
    </div>
  )
}

function SessionTableRows(props: {
  readonly project: SessionProjectLookup
  readonly sessions: readonly SessionInfoView[]
  readonly readOnly: boolean
  readonly onSelectSession: (sessionID: string) => void
  readonly onArchived?: (session: SessionInfoView) => void
  readonly onRemoved?: (session: SessionInfoView) => void
  readonly onVirtualizer: (rows: ReturnType<typeof createRowVirtualizer>) => void
}): JSX.Element {
  let body: HTMLDivElement | undefined
  let scroller: HTMLElement | undefined
  const keys = createMemo(() => props.sessions.map((session) => session.id), [], { equals: sameKeys })
  const byID = createMemo(() => new Map(props.sessions.map((session) => [session.id, session])))
  const rows = createRowVirtualizer({
    list: () => body,
    scroller: () => scroller ??= body ? scrollParent(body) : undefined,
    keys,
    estimate: () => 64,
    typicalSize: true,
    overscan: 6,
    layout: () => keys().length > 0,
  })
  onMount(() => props.onVirtualizer(rows))
  let listed = new Set<string>()
  createEffect(on(keys, (next) => requestAnimationFrame(() => requestAnimationFrame(() => { listed = new Set(next) }))))
  return (
    <div ref={body} class="sessions-table__body" data-stagger role="rowgroup" style={{ "block-size": `${rows.virtualizer.getTotalSize()}px` }}>
      <For each={rows.rendered()}>
        {(id) => {
          const row = rows.row(id)
          const enter = !listed.has(id)
          return <SessionSummaryRow enter={enter} project={props.project} session={byID().get(id)!} readOnly={props.readOnly} onSelectSession={props.onSelectSession} onArchived={props.onArchived} onRemoved={props.onRemoved} rowIndex={row.index() + 1} top={row.top()} measure={row.measure} />
        }}
      </For>
    </div>
  )
}

function SessionRow(props: {
  readonly session: SessionInfoView
  readonly busy?: boolean
  readonly readOnly?: boolean
  readonly onSelectSession: (sessionID: string) => void
  readonly onNavigate?: () => void
}): JSX.Element {
  const remote = useRemote()
  const active = () => remote.state().activeSessionID === props.session.id || remote.state().selectedSessionInfo?.parentID === props.session.id
  const signal = () => sessionRowSignal(props.session, remote.state().view)
  const signalGlyph = (): IconName | undefined => signal().kind === "failed" ? "alert" : signal().kind === "waiting" ? "hand" : undefined
  return (
    <button
      type="button"
      class={`session-row${active() ? " session-row--active" : ""}`}
      data-session-id={props.session.id}
      aria-pressed={active()}
      disabled={props.busy}
      aria-disabled={props.readOnly}
      onClick={() => {
        if (props.readOnly) return
        props.onSelectSession(props.session.id)
        props.onNavigate?.()
      }}
    >
      <span class="session-row__signal" data-signal={signal().kind}>
        <Show when={signalGlyph()} fallback={<span class="session-row__signal-mark" aria-hidden="true" />}>{(name) => <Icon name={name()} size={16} class="session-row__signal-mark" />}</Show>
        <Show when={signal().label}>{(label) => <span class="visually-hidden">{label()}</span>}</Show>
      </span>
      <span class="session-row__identity"><span class="session-row__name">{readableSessionTitle(props.session.title)}</span><Show when={props.session.directory}><span class="session-row__workspace">{sessionProjectLabel(props.session)}</span></Show></span>
      <Show when={signal().kind === "waiting"}><span class="session-row__state" aria-hidden="true">Waiting</span></Show>
      <For each={sessionChips(props.session, remote.state().view).filter((chip) => chip.label.startsWith("review ") || chip.origin === "dots-executor")}>{(chip) => chip.origin === undefined ? <Chip label={chip.label} tone={chip.tone} /> : <span class="chip" data-origin={chip.origin}>{chip.label}</span>}</For>
    </button>
  )
}

function SessionSummaryRow(props: {
  readonly project: SessionProjectLookup
  readonly session: SessionInfoView
  readonly readOnly?: boolean
  readonly onSelectSession: (sessionID: string) => void
  readonly onArchived?: (session: SessionInfoView) => void
  readonly onRemoved?: (session: SessionInfoView) => void
  readonly enter: boolean
  readonly rowIndex: number
  readonly top: number
  readonly measure: (element: HTMLElement) => void
}): JSX.Element {
  const remote = useRemote()
  const chips = () => sessionChips(props.session, remote.state().view, props.project(props.session.id))
  const statusChips = () => chips().filter((chip) => chip.origin === undefined)
  const originChips = () => chips().filter((chip) => chip.origin !== undefined)
  return (
    <div class="sessions-table__row" role="row" data-enter={props.enter ? "" : undefined} aria-rowindex={props.rowIndex} data-session-id={props.session.id} data-device-id={remote.state().activeDeviceID} data-workspace-id={props.session.workspaceID} data-project-id={props.session.projectID} data-index={props.rowIndex - 1} style={{ "inset-block-start": `${props.top}px` }} ref={props.measure}>
      <span class="sessions-table__title" role="cell">
        <span class="sessions-table__heading">
          <Show when={props.session.running === true}>
            <span class="live-dot" aria-hidden="true" />
          </Show>
          <Icon name="message-square" size={16} />
          <span class="sessions-table__name">{readableSessionTitle(props.session.title)}</span>
          <AttentionMark show={sessionNeedsAttention(props.session, remote.state().view)} />
          <Show when={props.session.pinnedAt !== undefined}><Icon name="pin" size={16} /><span class="visually-hidden">Pinned</span></Show>
          <span class="sessions-table__status"><For each={statusChips().filter((chip, index) => chip.label !== "Idle" && (index === 0 || chip.label.startsWith("review ") || chip.label.startsWith("Master · ") || chip.label.startsWith("Member · ")))}>{(chip) => <Chip label={chip.label} tone={chip.tone} />}</For></span>
          <For each={originChips()}>{(chip) => <span class="chip" data-origin={chip.origin}>{chip.label}</span>}</For>
        </span>
        <SessionIdentity session={props.session} />
      </span>
      <span class="sessions-table__actions" role="cell">
        <SessionManageActions session={props.session} disabled={props.readOnly} manageOnly onArchived={props.onArchived} onRemoved={props.onRemoved} />
        <button
          type="button"
          class="button button--secondary button--small sessions-table__select"
          aria-label={`Open ${readableSessionTitle(props.session.title)}`}
          disabled={props.readOnly}
          onClick={() => props.onSelectSession(props.session.id)}
        >Open</button>
      </span>
    </div>
  )
}

/**
 * The device surfaces share one honest empty state: a browser whose account read has not
 * settled is never reported as signed out, and a signed-in account with no machine is
 * never reported as having no machines at all.
 */
function DeviceEmptyState(props: { readonly onNavigate?: () => void }): JSX.Element {
  const devices = useDeviceAvailability()
  return (
    <div class="empty">
      <p class="empty__title">{devices().title}</p>
      <p>{devices().body}</p>
      <DeviceActions view={devices} onNavigate={props.onNavigate} />
    </div>
  )
}

/** The machine's availability on the new-chat surface: why a chat cannot start and what to do about it. */
function DeviceNotice(): JSX.Element {
  const devices = useDeviceAvailability()
  return <div class="notice-strip device-notice" role="status">
    <p><strong>{devices().title}</strong> {devices().body}</p>
    <DeviceActions view={devices} />
  </div>
}

/** What the reader can do about the device state: run the connect command or open settings. */
function DeviceActions(props: { readonly view: () => DeviceAvailabilityView; readonly onNavigate?: () => void }): JSX.Element {
  return (
    <>
      <Show when={props.view().command}>
        {(command) => (
          <figure class="code-block">
            <figcaption class="code-block__head">
              <span class="code-block__label">On the machine running YCoding</span>
              <button
                type="button"
                class="button button--ghost button--small code-block__copy"
                onClick={() => void navigator.clipboard?.writeText(command())}
              >
                <Icon name="copy" size={16} />
                Copy command
              </button>
            </figcaption>
            <pre tabindex="0">
              <code>{command()}</code>
            </pre>
          </figure>
        )}
      </Show>
      <Show when={props.view().showSettings}>
        <Link to="/remote/settings" class="button button--secondary button--small" onClick={props.onNavigate}>
          Open settings
        </Link>
      </Show>
    </>
  )
}

function useDeviceAvailability() {
  const remote = useRemote()
  return () =>
    deviceAvailabilityView(
      accountReadState({ connection: remote.state().connection, owner: remote.state().owner }),
      remote.state().devices.length,
      {
        devices: remote.state().devices.map((device) => ({ ...device, name: remote.deviceName(device) })),
        activeDeviceID: remote.state().activeDeviceID,
        sessionCount: remote.state().sessions.length,
        unreachable: remote.state().connection.kind === "offline",
      },
    )
}

function NoSessionsState(props: { readonly filtered?: boolean }): JSX.Element {
  const remote = useRemote()
  const state = () => remote.state()
  const isFiltered = () => props.filtered === true || state().sessionQuery !== "" || state().sessionFilter !== "all"
  const availability = () => sessionAvailabilityView(state().connection, state().sessions.length, state().sessionListStatus, {
    filtered: isFiltered(),
    inventoryFailed: state().sessionGroups.length === 0 && state().carouselStatus === "error",
    hasWorkspaceGroups: state().sessionGroups.length > 0,
    hasUnlistedSessions: visibleCarouselSessions(state().carouselSessions, state().sessions).length > 0,
  })
  return (
    <div class="empty" role="status">
      <p class="empty__title">{availability()?.title ?? (isFiltered() ? "Nothing matches that filter." : "No Sessions yet")}</p>
      <p>{availability()?.body ?? (isFiltered() ? "Try fewer words or another status." : "Start YCoding in a project folder on this machine and it shows up here.")}</p>
      <Show when={availability()?.note}>{(note) => <p class="panel__note">{note()}</p>}</Show>
      <Show when={availability()?.retryable}><button type="button" class="button button--secondary" disabled={state().transport.kind !== "open"} onClick={() => remote.store.refreshSessions()}>Refresh sessions</button></Show>
    </div>
  )
}

/** The transcript area of a selected Session with no resident messages: only a verified transcript is empty. */
function TranscriptState(props: { readonly presentation: TranscriptPresentation }): JSX.Element {
  const copy = () => {
    const presentation = props.presentation
    if (presentation.state === "unavailable") return { title: "Conversation unavailable", body: presentation.detail }
    if (presentation.state === "recovering" && !presentation.verified)
      return { title: "Reconnecting to this session", body: presentation.detail ?? "Waiting for the machine to send this session's history." }
    if (presentation.state === "disconnected" && !presentation.verified)
      return { title: "History not loaded", body: "This session's history loads when the connection to the machine returns." }
    return { title: "No messages yet", body: "Send a prompt below to start work in this session." }
  }
  return <Show when={props.presentation.state !== "loading"} fallback={<LoadingPlaceholder kind="conversation" label="Loading conversation…" />}>
    <div class="empty" role="status" data-transcript-state={props.presentation.state}>
      <p class="empty__title">{copy().title}</p>
      <p>{copy().body}</p>
    </div>
  </Show>
}

function ConversationView(props: {
  readonly reader: ReadingRoom
  readonly active: boolean
  readonly canCreateSession: boolean
  readonly onNewSession: () => void
  readonly onOpenSession: (sessionID: string) => void
  readonly onSuggest?: (sessionID: string, text: string) => void
  readonly atelier: AtelierViewStore
}): JSX.Element {
  const remote = useRemote()
  const state = () => remote.state()
  const view = () => state().view
  const messages = () => view()?.messages ?? []
  const decisions = props.reader.decisions
  const sessionView = () => props.atelier.view()
  let conversation: HTMLDivElement | undefined
  const [answerNotice, setAnswerNotice] = createSignal<string>()
  createEffect(on([() => props.active, () => state().activeSessionID, sessionView], () => setAnswerNotice(undefined), { defer: true }))
  onCleanup(onScreenEvent(screen => {
    setAnswerNotice(undefined)
    if (!props.active || !isIntelligentNavScreen(screen) || screen === 20) return
    const result = routeIntelligentScreen(screen, conversation)
    if (!result.matched) setAnswerNotice(result.fallback)
  }))
  const sessionID = () => state().activeSessionID ?? ""
  const selectedSession = () => {
    const id = state().activeSessionID
    if (id === undefined) return undefined
    const info = state().selectedSessionInfo
    return info?.id === id ? info : state().sessions.find((item) => item.id === id)
  }
  const selectedHasWorkspace = () => {
    const info = selectedSession()
    const currentView = state().view?.id === state().activeSessionID ? state().view : undefined
    if (standalonePlacement(info?.scope, currentView?.scope)) return false
    return boundPlacement(info?.scope, currentView?.scope) || Boolean(info?.workspaceID || info?.directory)
  }
  const suggestForSelected = (text: string) => {
    const target = state().view?.id ?? state().activeSessionID
    if (target !== undefined) props.onSuggest?.(target, text)
  }
  const memory = () => props.atelier.memory(state().activeSessionID)
  const remember = (patch: Parameters<AtelierViewStore["remember"]>[1]) => props.atelier.remember(sessionID(), patch)
  const [returned, setReturned] = createSignal<string>()
  createEffect(on(() => state().activeSessionID, () => setReturned(undefined), { defer: true }))
  createEffect(on(sessionView, (current) => { if (current !== "focus") remember({ origin: undefined }) }, { defer: true }))
  const viewOrder = (entry: AtelierView) => ATELIER_VIEWS.findIndex((candidate) => candidate.id === entry)
  const [viewShift, setViewShift] = createSignal(0)
  createRenderEffect(on(sessionView, (current, previous) => setViewShift(previous === undefined ? 0 : Math.sign(viewOrder(current) - viewOrder(previous)))))
  createRenderEffect(on(() => state().activeSessionID, () => setViewShift(0), { defer: true }))
  const openUnit = (unitID: string, sheetID: string, messageID?: string) => {
    const from = sessionView()
    props.reader.evidence.close()
    props.atelier.set("focus")
    remember({
      anchor: { top: 0, key: messageID ?? unitID },
      ...(from !== "focus" ? { origin: { view: from, sheet: sheetID } } : {}),
    })
  }
  const [collapsedKey, setCollapsedKey] = createSignal<string>()
  const decisionScope = createMemo(() => JSON.stringify([state().activeDeviceID, state().generation, state().activeSessionID]))
  const [chosenKey, setChosenKey] = createSignal<string>()
  const focused = createMemo(() => focusedDecision(decisions(), chosenKey()))
  createEffect(on(decisionScope, () => {
    setCollapsedKey(undefined)
    setChosenKey(undefined)
  }))
  createEffect(() => {
    const current = focused()
    setCollapsedKey((value) => nextCollapsedKey(value, current ? [current] : []))
  })
  const collapseDock = () => {
    const current = focused()
    if (sessionView() !== "focus" || current === undefined || collapsedKey() === current.key) return false
    setCollapsedKey(current.key)
    return true
  }
  onMount(() => {
    const onCollapse = (event: Event) => {
      if (props.active && collapseDock()) event.preventDefault()
    }
    const onKeyDown = (event: KeyboardEvent) => {
      if (!props.active || event.defaultPrevented || event.key !== "Escape") return
      if (document.querySelector("dialog[open], .mini-composer__suggestions, .mini-picker__surface, .session-status__popover, .message-action-overlay")) return
      if (props.reader.evidence.visible() && !document.activeElement?.closest("input, textarea, select, [contenteditable='true']")) {
        event.preventDefault()
        if (!props.reader.evidence.back()) {
          const wasInDesk = !!document.activeElement?.closest(".evidence-desk")
          props.reader.evidence.close()
          queueMicrotask(() => {
            if (wasInDesk || !document.activeElement || document.activeElement === document.body || !document.activeElement.isConnected) {
              document.querySelector<HTMLElement>('.atelier-tabs [aria-selected="true"]')?.focus({ preventScroll: true })
            }
          })
        }
        return
      }
      if (collapseDock()) {
        event.preventDefault()
        return
      }
      if (view()?.status === "running" && state().transport.kind === "open" && state().connection.kind !== "offline" &&
        !document.activeElement?.closest("input, textarea, select, [contenteditable='true']")) {
        event.preventDefault()
        void remote.store.interrupt(state().activeSessionID)
        return
      }
      const from = memory().origin
      if (sessionView() !== "focus" || from === undefined) return
      if (document.activeElement instanceof HTMLElement && document.activeElement.closest("input, textarea, select, [contenteditable='true']")) return
      event.preventDefault()
      setReturned(from.sheet)
      props.atelier.set(from.view)
    }
    const onReopen = () => {
      if (props.active && collapsedKey() !== undefined) setCollapsedKey(undefined)
    }
    const onOpenDecision = (event: Event) => {
      if (!props.active || !(event instanceof CustomEvent) || typeof event.detail !== "string") return
      setChosenKey(event.detail)
      setCollapsedKey(undefined)
      queueMicrotask(() => {
        const target = document.getElementById("pending-requests")
        target?.scrollIntoView({ block: "nearest" })
        target?.focus({ preventScroll: true })
      })
    }
    window.addEventListener("keydown", onKeyDown)
    window.addEventListener("ycoding:open-decision", onOpenDecision)
    window.addEventListener("ycoding:collapse-decision-dock", onCollapse)
    window.addEventListener("ycoding:reopen-decision-dock", onReopen)
    onCleanup(() => {
      window.removeEventListener("keydown", onKeyDown)
      window.removeEventListener("ycoding:open-decision", onOpenDecision)
      window.removeEventListener("ycoding:collapse-decision-dock", onCollapse)
      window.removeEventListener("ycoding:reopen-decision-dock", onReopen)
    })
  })
  const docked = createMemo(() => {
    const first = focused()
    if (first === undefined || sessionView() !== "focus" || collapsedKey() === first.key) return []
    return [first]
  })
  const collapsed = () => {
    const first = focused()
    return first !== undefined && sessionView() === "focus" && collapsedKey() === first.key ? collapsedDecisionLabel(first) : undefined
  }
  const decisionCard = (decision: () => DockedDecision) => {
    const first = untrack(decision)
    const position = () => ({ index: Math.max(0, decisions().findIndex((entry) => entry.key === first.key)) + 1, total: decisions().length })
    if (first.source === "review") {
      const item = () => { const current = decision(); return current.source === "review" ? current.item : first.item }
      return <Show when={decisions().some(entry => entry.key === first.key)}><ReviewItemCard item={item} onOpenSession={props.onOpenSession} position={position()} /></Show>
    }
    if (first.kind === "subagent_question") {
      const current = () => { const latest = decision(); return latest.source === "live" && latest.kind === "subagent_question" ? latest : first }
      return <article class="request request--subagent_question" data-child-question={current().question.id}>
        <header class="request__header"><Icon name="chat" size={16} /><span>{withQueuePosition(subagentQuestionHeader(), position().index, position().total)}</span></header>
        <dl class="request__fields">
          <dt>Session</dt><dd>{current().task.agent ?? "Subagent"} · {current().task.description}</dd>
        </dl>
        <TeamAnswerForm question={current().question} blocked={childQuestionBlocked(view(), state().activeSessionID)} onAnswer={(id, text) => remote.store.answerSubagent(current().task.sessionID, id, text)} />
      </article>
    }
    const request = () => { const current = decision(); return current.source === "live" && current.kind !== "subagent_question" ? current.request : first.request }
    return <RequestCard request={request} activeSessionID={state().activeSessionID} position={position()} />
  }
  const devices = useDeviceAvailability()
  const blocked = () => state().activeDeviceID === undefined || state().connection.kind === "offline"
  const availability = () => blocked()
    ? devices()
    : sessionAvailabilityView(state().connection, state().sessions.length, state().sessionListStatus, {
      hasWorkspaceGroups: state().sessionGroups.length > 0,
      hasUnlistedSessions: visibleCarouselSessions(state().carouselSessions, state().sessions).length > 0,
    })
  return (
    <Show
      when={state().activeSessionID !== undefined}
      fallback={
        <Show
          when={props.canCreateSession && !blocked() && state().sessionListStatus === "loading"}
          fallback={
            <div class="empty-conversation">
              <div class="page-head">
                <div>
                  <h1 class="page-head__title">{availability()?.title ?? noSessionTitle}</h1>
                  <p class="page-head__support">
                    {availability()?.body ?? "Select a session to view its conversation."}
                  </p>
                </div>
              </div>
              <div class="pane">
                <Show when={blocked()}>
                  <DeviceActions view={devices} />
                </Show>
                <NewSessionButton disabled={!props.canCreateSession} onClick={props.onNewSession} />
                <Link to="/docs/usage/remote" reloadDocument class="button button--secondary button--small">
                  How remote access works
                </Link>
              </div>
            </div>
          }
        >
          <LoadingPlaceholder kind="screen" label="Gathering your Sessions…" />
        </Show>
      }
    >
      <div ref={conversation} class="pane conversation-pane" id={props.active ? ATELIER_PANEL_ID : undefined} role="tabpanel" aria-labelledby={atelierTabID(sessionView())} data-session-view={sessionView()} style={{ "--view-shift": String(viewShift()) }}>
        <Show when={messages().length > 0 || selectedTranscript(state()).state === "empty"} fallback={<TranscriptState presentation={selectedTranscript(state())} />}>
          <Show when={sessionView() === "focus"} fallback={
            <SessionBoard reader={props.reader} mode={sessionView() === "timeline" ? "timeline" : "board"} sessionID={sessionID()} zoom={memory().zoom} onZoom={(zoom) => remember({ zoom })}
              scrollTop={(mode) => memory().scroll[mode]} decisions={decisions()} renderDecision={decisionCard}
              onOpenUnit={openUnit} onOpenSession={props.onOpenSession} onOpenTeam={() => window.dispatchEvent(new CustomEvent("ycoding:open-companion", { detail: "running" }))} returned={returned()} onReturned={() => setReturned(undefined)} />
          }>
            <Show when={messages().length > 0} fallback={
              <section class="landing landing__body session-overview" data-transcript-state="empty" aria-label="No messages yet">
                <WorkspaceOverview selected view="focus" hasWorkspace={selectedHasWorkspace()} onOpenSession={props.onOpenSession} onSuggest={props.onSuggest ? suggestForSelected : undefined} />
              </section>
            }>
              <TranscriptNavigation messages={messages} decisions={view()?.guardrailDecisions} active={props.active} waiting={decisions().length > 0} position={memory().anchor} onPositioned={() => remember({ anchor: undefined })} />
            </Show>
          </Show>
        </Show>
        <Show when={answerNotice()}>{notice =>
          <p class="transcript-navigation__history-error" role="status" ref={element => queueMicrotask(() => element.scrollIntoView({ block: "nearest" }))}>{notice()}</p>
        }</Show>
        <div id="pending-requests" class="requests" tabindex="-1" aria-label="Pending requests">
          <Show when={collapsed()}>{(summary) =>
            <button type="button" class="decision-dock__collapsed" onClick={() => setCollapsedKey(undefined)}>
              <span class="decision-dock__pending">{summary().kind} pending</span>
              <span class="decision-dock__hint"> · Enter to review</span>
            </button>
          }</Show>
          <PresenceList items={docked()} keyOf={(entry) => entry.key}>{decisionCard}</PresenceList>
        </div>
      </div>
    </Show>
  )
}

const presentations: readonly { readonly id: WorkspacePresentation; readonly label: string; readonly icon: IconName }[] = [
  { id: "conversation", label: "Conversation", icon: "chat" },
  { id: "office", label: "Office", icon: "office" },
]

function PresentationSwitch(props: {
  readonly value: WorkspacePresentation
  readonly attention: boolean
  readonly onChange: (value: WorkspacePresentation) => void
}): JSX.Element {
  const flagged = (id: WorkspacePresentation) => props.attention && id === "conversation"
  const [indicator, setIndicator] = createSignal({ left: 0, width: 0, ready: false })
  let switcher: HTMLDivElement | undefined
  const positionIndicator = () => {
    const selected = switcher?.querySelector<HTMLButtonElement>('[role="radio"][aria-checked="true"]')
    if (selected) setIndicator({ left: selected.offsetLeft, width: selected.offsetWidth, ready: true })
  }
  const pacedIndicator = createThrottler(positionIndicator, { wait: 50 })
  createEffect(() => { props.value; queueMicrotask(positionIndicator) })
  onMount(() => {
    positionIndicator()
    const observer = new ResizeObserver(pacedIndicator.maybeExecute)
    if (switcher) {
      observer.observe(switcher)
      switcher.querySelectorAll('[role="radio"]').forEach((button) => observer.observe(button))
    }
    window.addEventListener("resize", pacedIndicator.maybeExecute)
    onCleanup(() => { observer.disconnect(); window.removeEventListener("resize", pacedIndicator.maybeExecute) })
  })
  return (
    <div ref={switcher} class="presentation-switch filters" role="radiogroup" aria-label="Workspace view"
      style={{ "--presentation-left": `${indicator().left}px`, "--presentation-width": `${indicator().width}px` }}>
      <span class="presentation-switch__indicator" classList={{ "presentation-switch__indicator--ready": indicator().ready }} aria-hidden="true" />
      <div class="presentation-switch__options">
      <For each={presentations}>
        {(option, index) => (
          <button
            type="button"
            role="radio"
            aria-checked={props.value === option.id}
            tabIndex={props.value === option.id ? 0 : -1}
            class={`filters__option${props.value === option.id ? " filters__option--active" : ""}${flagged(option.id) ? " filters__option--attention" : ""}`}
            aria-label={flagged(option.id) ? `${option.label}, waiting for your decision` : undefined}
            onClick={() => props.onChange(option.id)}
            onKeyDown={(event) => moveRadio(event, index(), presentations.length, (next) => {
              const selected = presentations[next]
              if (selected) props.onChange(selected.id)
            })}
          >
            <Icon name={option.icon} size={16} />
            {option.label}
            <AttentionMark show={flagged(option.id)} />
          </button>
        )}
      </For>
      </div>
    </div>
  )
}

function OfficePresentation(props: {
  readonly active: boolean
  readonly office: OfficeSettingsStore
  readonly onConversation: () => void
  readonly floor?: { readonly selection?: string; readonly map: boolean }
  readonly onSelectSession: (sessionID: string) => void
  readonly onOpenTask: (actor: OfficeActor) => void
  readonly onFloorChange: (id: string | undefined, map: boolean) => void
  readonly onClose: () => void
  readonly onIndex: () => void
  readonly onOpenFloor: () => void
  readonly onNavigate: (screen: number) => void
}): JSX.Element {
  const remote = useRemote()
  createEffect(() => remote.store.watchFamilyActivity(props.active))
  onCleanup(() => remote.store.watchFamilyActivity(false))
  const snapshot = createMemo(() => projectOffice(officeInputFromRemote(remote.state()), props.office.preferences()))
  const requestCount = () => {
    const state = remote.state()
    return state.view?.id === state.activeSessionID ? state.view?.requests.length ?? 0 : 0
  }
  const showRequests = () => {
    const session = remote.state().activeSessionID
    props.onConversation()
    requestAnimationFrame(() => {
      if (remote.state().activeSessionID !== session || props.active) return
      const target = document.getElementById("pending-requests")
      target?.scrollIntoView({ block: "start" })
      target?.focus()
    })
  }
  const showMap = () => props.floor === undefined || props.floor.map
  const mapSnapshot = createMemo(() => {
    const data = snapshot()
    const floor = props.floor
    if (!floor?.map) return data
    return { ...data, actors: data.actors.map(actor => ({ ...actor, name: actor.role, selected: floor.selection ? actor.sessionID === floor.selection : actor.selected })) }
  })
  const loadMore = () => void remote.store.loadMoreTeam()
  return <Show when={props.active}><Show when={showMap()} fallback={
    <OfficeFloor snapshot={snapshot()} preferences={props.office.preferences()} selectedID={props.floor?.selection} requestCount={requestCount()}
      onOpenTask={props.onOpenTask} onSelect={id => props.onFloorChange(id, false)} onClose={props.onClose} onIndex={props.onIndex}
      onNavigate={props.onNavigate} onMap={() => props.onFloorChange(props.floor?.selection, true)} onShowRequests={showRequests} onLoadMoreTeam={loadMore} />
  }>
    <OfficeWorkspace
      snapshot={mapSnapshot()}
      preferences={props.office.preferences()}
      renderKey={`${props.office.preferences().quality}:${props.office.generation()}`}
      requestCount={requestCount()}
      onSelectSession={id => props.floor ? props.onFloorChange(id, false) : props.onSelectSession(id)}
      onNormalView={props.onConversation}
      onShowRequests={showRequests}
      onOpenFloor={props.onOpenFloor}
      onLoadMoreTeam={loadMore}
    />
  </Show></Show>
}

/**
 * The transcript keyed by message ID. A projection update replaces the message object,
 * so the row identity comes from the message ID alone: that is what keeps an open tool
 * body, an expanded output page, and the focus of the control that opened it.
 */
function SessionsTopAnchor(props: { readonly slot: HTMLElement; readonly scroll: () => HTMLElement | undefined }): JSX.Element {
  const [scrolled, setScrolled] = createSignal(false)
  createEffect(() => {
    const root = props.scroll()
    if (!root) return
    const update = () => setScrolled(root.scrollTop > 8)
    update()
    root.addEventListener("scroll", update, { passive: true })
    onCleanup(() => root.removeEventListener("scroll", update))
  })
  return <Portal mount={props.slot}><JumpControls onTop={scrolled() ? () => props.scroll()?.scrollTo({ top: 0, behavior: jumpBehavior() }) : undefined} /></Portal>
}

function SessionsPage(props: {
  readonly project: SessionProjectLookup
  readonly canCreateSession: boolean
  readonly onNewSession: () => void
  readonly onNewWorkspaceSession: () => void
  readonly onSelectSession: (sessionID: string) => void
}): JSX.Element {
  const remote = useRemote()
  let feed: HTMLDivElement | undefined
  let feedRows: ReturnType<typeof createRowVirtualizer> | undefined
  let detachFeed = () => {}
  onMount(() => { if (feed) detachFeed = attachSessionFeed(feed, remote.store, () => feedRows) })
  onCleanup(() => detachFeed())
  const sessions = () => remote.state().sessions
  const [lifecycleFilter, setLifecycleFilter] = createSignal<SessionLibraryLifecycle>("all")
  const [archivedUndo, setArchivedUndo] = createSignal<{ readonly id: string; readonly title: string; readonly kind: "archived" | "removed" }>()
  const [undoBusy, setUndoBusy] = createSignal(false)
  const [undoError, setUndoError] = createSignal("")
  let undoRevision = 0
  onCleanup(() => { undoRevision += 1 })
  const undoScope = createMemo(() => JSON.stringify([remote.state().activeDeviceID, remote.state().selectedWorkspaceID]))
  createEffect(on(undoScope, () => {
    undoRevision += 1
    setArchivedUndo(undefined)
    setUndoBusy(false)
    setUndoError("")
  }, { defer: true }))
  createEffect(() => {
    const entry = archivedUndo()
    if (entry && sessions().some((session) => session.id === entry.id && !session.archived)) {
      undoRevision += 1
      setArchivedUndo(undefined)
      setUndoBusy(false)
      setUndoError("")
    }
  })
  const recentCount = () => sessions().filter((session) => !session.archived && session.removed !== true).length
  const archivedCount = () => sessions().filter((session) => session.archived && session.removed !== true).length
  const removedCount = () => sessions().filter((session) => session.removed === true).length
  const displayedSessions = () => filterSessionLibraryRows(sessions(), lifecycleFilter())
  const cached = () => cachedSessionsView(remote.state().connection, remote.state().sessions.length)
  const workspaceTitle = () => {
    const selected = remote.state().selectedWorkspaceID
    return selected === undefined ? "Sessions" : workspaceLabels(remote.state().sessionGroups).get(selected) ?? "Sessions"
  }
  const otherWorkspaceSessions = createMemo(() => {
    const selectedWorkspace = remote.state().selectedWorkspaceID
    const residentIDs = new Set(sessions().map((entry) => entry.id))
    return visibleCarouselSessions(remote.state().carouselSessions, sessions())
      .filter((entry) => !residentIDs.has(entry.id) && (selectedWorkspace === undefined || entry.workspaceID !== selectedWorkspace))
      .slice(0, 10)
  })
  const undoArchive = async () => {
    const entry = archivedUndo()
    if (!entry || undoBusy() || remote.state().transport.kind !== "open") return
    const revision = undoRevision
    setUndoBusy(true)
    setUndoError("")
    const result = await remote.store.restoreSession(entry.id)
    if (revision !== undoRevision) return
    setUndoBusy(false)
    if (result.status !== "ok") {
      setUndoError(result.message)
      return
    }
    setArchivedUndo(undefined)
  }
  return (
    <div class="sessions-page" ref={feed}>
      <div class="page-head"><div><span class="suite-page__group">Session tools</span><h1 class="page-head__title">Session library</h1></div><NewSessionButton labeled disabled={!props.canCreateSession} onClick={props.onNewSession} /></div>
      <Show
        when={remote.state().sessionGroups.length > 0 || remote.state().sessionListStatus === "loading"}
        fallback={
          <div class="pane sessions-page__empty">
            <Show when={remote.state().activeDeviceID !== undefined} fallback={<DeviceEmptyState />}>
              <NoSessionsState />
            </Show>
          </div>
        }
      >
        <div class="sessions-page__layout">
          <section class="pane sessions-page__content" aria-labelledby="sessions-page-title">
            <div class="session-filters" role="group" aria-label="Session status">
              <details class="sessions-page__more"><summary>Status</summary>
              <For each={["all", "waiting", "running", "idle"] as const}>
                {(value) => (
                  <button
                    type="button"
                    class={`session-filters__option${lifecycleFilter() === "all" && remote.state().sessionFilter === value ? " session-filters__option--active" : ""}`}
                    aria-pressed={lifecycleFilter() === "all" && remote.state().sessionFilter === value}
                    disabled={remote.state().transport.kind !== "open" || cached() !== undefined}
                    onClick={() => {
                      setLifecycleFilter("all")
                      remote.store.searchSessions(remote.state().sessionQuery, value)
                    }}
                  >
                    {value[0]?.toUpperCase()}{value.slice(1)} ({value === "all" ? sessions().length : sessions().filter((session) => value === "waiting" ? sessionNeedsAttention(session, remote.state().view) : value === "running" ? !sessionNeedsAttention(session, remote.state().view) && session.running === true : !sessionNeedsAttention(session, remote.state().view) && session.running !== true && !session.archived).length})
                  </button>
                )}
              </For>
              </details>
              <div class="session-filters__lifecycle" role="group" aria-label="Lifecycle">
                <button
                  type="button"
                  class={`session-filters__option${lifecycleFilter() === "recent" ? " session-filters__option--active" : ""}`}
                  aria-pressed={lifecycleFilter() === "recent"}
                  disabled={remote.state().transport.kind !== "open" || cached() !== undefined}
                  onClick={() => {
                    setLifecycleFilter("recent")
                    if (remote.state().sessionFilter !== "all") remote.store.searchSessions(remote.state().sessionQuery, "all")
                  }}
                >
                  Recent ({recentCount()})
                </button>
                <button
                  type="button"
                  class={`session-filters__option${lifecycleFilter() === "archived" ? " session-filters__option--active" : ""}`}
                  aria-pressed={lifecycleFilter() === "archived"}
                  disabled={remote.state().transport.kind !== "open" || cached() !== undefined}
                  onClick={() => {
                    setLifecycleFilter("archived")
                    if (remote.state().sessionFilter !== "all") remote.store.searchSessions(remote.state().sessionQuery, "all")
                  }}
                >
                  Archived ({archivedCount()})
                </button>
                <button
                  type="button"
                  class={`session-filters__option${lifecycleFilter() === "removed" ? " session-filters__option--active" : ""}`}
                  aria-pressed={lifecycleFilter() === "removed"}
                  disabled={remote.state().transport.kind !== "open" || cached() !== undefined}
                  onClick={() => {
                    setLifecycleFilter("removed")
                    if (remote.state().sessionFilter !== "all") remote.store.searchSessions(remote.state().sessionQuery, "all")
                  }}
                >
                  Removed ({removedCount()})
                </button>
              </div>
            </div>
            <div class="sessions-page__find">
              <details class="sessions-page__more"><summary>More</summary>
            <div class="sessions-page__toolbar">
              <div class="sessions-page__heading">
                <h2 id="sessions-page-title" class="sessions-page__title">{workspaceTitle()}</h2>
                <span class="chip sessions-page__count">{advertisedCount(sessions().length)} loaded</span>
              </div>
              <NewSessionButton secondary workspace={remote.state().selectedWorkspaceID === undefined ? undefined : workspaceTitle()} disabled={!props.canCreateSession} onClick={props.onNewWorkspaceSession} />
            </div>
<div class="sessions-page__workspace-select"><WorkspaceSelector /></div></details>
              <div class="filter-bar">
                <label class="field" style={{ flex: "1" }}>
                  <span class="visually-hidden">Filter sessions</span>
                  <input
                    class="input"
                    type="search"
                    placeholder="Search sessions…"
                    value={remote.state().sessionQuery}
                    disabled={remote.state().transport.kind !== "open" || cached() !== undefined}
                    onInput={(event) => remote.store.searchSessions(event.currentTarget.value)}
                  />
                </label>
              </div>
            </div>
            <Show when={cached()}>{(view) => <p class="panel__note">{view().note}</p>}</Show>
            <Show when={archivedUndo()}>{(entry) => (
              <div class="sessions-page__undo" role="status">
                <span>{entry().kind === "removed" ? <>Removed <strong>{entry().title}</strong> from workspace.</> : <>Archived <strong>{entry().title}</strong>.</>}</span>
                <button type="button" class="button button--secondary button--small" disabled={undoBusy() || remote.state().transport.kind !== "open"} onClick={() => void undoArchive()}>{undoBusy() ? "Restoring…" : entry().kind === "removed" ? "Undo removal" : "Restore"}</button>
                <Show when={undoError()}>{(message) => <span class="session-actions__error" role="alert">{message()}</span>}</Show>
              </div>
            )}</Show>
            <Show when={otherWorkspaceSessions().length > 0}>
              <section class="sessions-page__cross-workspace" aria-label="Active across workspaces">
                <div class="sessions-page__cross-workspace-head">
                  <h3 class="sessions-page__cross-workspace-title">Active in other workspaces</h3>
                </div>
                <ul class="sessions-page__cross-workspace-list">
                  <For each={otherWorkspaceSessions()}>{(entry) => {
                    const waiting = () => sessionNeedsAttention(entry, remote.state().view)
                    const statusText = () => crossWorkspaceSessionStatus(entry, remote.state().view)
                    return <li>
                      <button
                        type="button"
                        class="sessions-page__cross-workspace-item"
                        data-session-id={entry.id}
                        aria-label={`Open ${readableSessionTitle(entry.title)} in ${entry.workspaceName}`}
                        aria-description={statusText()}
                        disabled={cached() !== undefined}
                        onClick={() => props.onSelectSession(entry.id)}
                      >
                        <Show when={entry.running === true && !waiting()}><span class="live-dot" aria-hidden="true" /></Show>
                        <AttentionMark show={waiting()} />
                        <span class="sessions-page__cross-workspace-name">{readableSessionTitle(entry.title)}</span>
                        <span class="sessions-page__cross-workspace-ws">{entry.workspaceName}</span>
                        <Show when={entry.origin === "dots-executor"}><span class="chip" data-origin="dots-executor">Dots</span></Show>
                      </button>
                    </li>
                  }}</For>
                </ul>
              </section>
            </Show>
            <p class="panel__note">Showing {displayedSessions().length} loaded · {displayedSessions().filter((session) => session.pinnedAt !== undefined).length} pinned</p>
            <Show when={remote.state().sessionHasNext}><button type="button" class="button button--secondary button--small" disabled={remote.state().sessionPaginationLoading || remote.state().sessionListStatus !== "ready"} onClick={() => void remote.store.nextSessionsPage()}>Load older Sessions</button></Show>
            <Show when={remote.state().sessionListNotice}>{(notice) => <p class="panel__note" role="status" aria-label="Session list status">{notice()}</p>}</Show>
            <Show when={displayedSessions().length > 0} fallback={
              <Show when={remote.state().sessionListStatus === "loading"} fallback={<NoSessionsState filtered={lifecycleFilter() !== "all"} />}>
                <div class="sessions-results" aria-busy="true">
                  <div class="sessions-table">
                    <LoadingPlaceholder kind="session" label="Gathering your Sessions…" />
                    <LoadingPlaceholder kind="session" label="Gathering your Sessions…" announce={false} />
                    <LoadingPlaceholder kind="session" label="Gathering your Sessions…" announce={false} />
                  </div>
                </div>
              </Show>
            }>
              <div class="sessions-results" aria-busy={remote.state().sessionRowsStale === true}>
                <div class="sessions-table" role="table" aria-label="Sessions" aria-rowcount={displayedSessions().length}>
                  <SessionTableRows
                    project={props.project}
                    onVirtualizer={(rows) => { feedRows = rows }}
                    sessions={displayedSessions()}
                    readOnly={cached() !== undefined || remote.state().sessionRowsStale === true}
                    onSelectSession={props.onSelectSession}
                    onArchived={(session) => { undoRevision += 1; setUndoBusy(false); setUndoError(""); setArchivedUndo({ id: session.id, title: session.title, kind: "archived" }) }}
                    onRemoved={(session) => { undoRevision += 1; setUndoBusy(false); setUndoError(""); setArchivedUndo({ id: session.id, title: session.title, kind: "removed" }) }}
                  />
                </div>
              </div>
            </Show>
            <Show when={remote.state().sessionPaginationLoading}><LoadingPlaceholder kind="session" label="Gathering more Sessions…" /></Show>
          </section>
        </div>
      </Show>
    </div>
  )
}

function WorkspaceSelector(): JSX.Element {
  const remote = useRemote()
  const labels = createMemo(() => workspaceLabels(remote.state().sessionGroups))
  return (
    <Show when={remote.state().sessionGroups.length > 0}>
      <div class="workspace-select">
        <span class="workspace-select__label">Workspace</span>
        <CustomSelect
          label="Workspace"
          sheetTitle="Select workspace"
          sheetSubtitle="Repositories with sessions on this machine"
          placeholder="Select a workspace"
          value={remote.state().selectedWorkspaceID}
          disabled={remote.state().transport.kind !== "open" || remote.state().connection.kind === "offline"}
          options={remote.state().sessionGroups.map((group) => ({ value: group.id, label: labels().get(group.id) ?? group.directory }))}
          onChange={(workspaceID) => remote.store.selectWorkspace(workspaceID)}
        />
      </div>
    </Show>
  )
}

function attachSessionFeed(element: HTMLDivElement, store: ReturnType<typeof useRemote>["store"], virtualRows: () => ReturnType<typeof createRowVirtualizer> | undefined) {
  const root = scrollParent(element)
  if (!root) return () => {}
  let direction = 0
  let gesture = false
  let lastTop = root.scrollTop
  let position: { readonly id: string; readonly offset: number } | undefined
  let resident = store.state().sessions
  let restore: number | undefined
  let revealed: { readonly rows: ReturnType<typeof createRowVirtualizer>; readonly id: string } | undefined
  const cancelRestore = () => {
    if (restore !== undefined) cancelAnimationFrame(restore)
    restore = undefined
    revealed?.rows.release(revealed.id)
    revealed = undefined
  }
  let context = `${store.state().activeDeviceID}:${store.state().selectedWorkspaceID}:${store.state().sessionQuery}:${store.state().sessionFilter}`
  const unsubscribe = store.subscribe(() => {
    const next = `${store.state().activeDeviceID}:${store.state().selectedWorkspaceID}:${store.state().sessionQuery}:${store.state().sessionFilter}`
    if (next === context) {
      if (resident === store.state().sessions || position === undefined) return
      resident = store.state().sessions
      cancelRestore()
      restore = requestAnimationFrame(() => {
        restore = undefined
        const anchor = position
        const rows = virtualRows()
        const index = anchor === undefined ? undefined : rows?.indexByKey().get(anchor.id)
        if (!anchor || !rows || index === undefined) return
        gesture = false
        direction = 0
        rows.reveal(anchor.id)
        revealed = { rows, id: anchor.id }
        const offset = rows.virtualizer.getOffsetForIndex(index, "start")
        if (offset !== undefined) rows.write(root, offset[0] - anchor.offset)
        restore = requestAnimationFrame(() => {
          restore = undefined
          const row = [...element.querySelectorAll<HTMLElement>("[data-session-id]")].find((row) => row.dataset.sessionId === anchor.id)
          if (row) rows.write(root, root.scrollTop + row.getBoundingClientRect().top - root.getBoundingClientRect().top - anchor.offset)
          rows.release(anchor.id)
          revealed = undefined
        })
      })
      return
    }
    context = next
    cancelRestore()
    position = undefined
    store.setSessionListAnchor(undefined)
    gesture = false
    direction = 0
    lastTop = root.scrollTop
  })
  const check = () => {
    if (!gesture || direction === 0 || store.state().sessionPageLoading || store.state().sessionListStatus !== "ready") return
    if (direction > 0 && root.scrollHeight - root.scrollTop - root.clientHeight < 250 && store.state().sessionHasNext) {
      gesture = false
      direction = 0
      void store.nextSessionsPage().then(() => { lastTop = root.scrollTop })
    }
    if (direction < 0 && root.scrollTop < 250 && store.state().sessionHasPrevious) {
      gesture = false
      direction = 0
      void store.previousSessionsPage().then(() => { lastTop = root.scrollTop })
    }
  }
  const pacedCheck = createThrottler(check, { wait: 100 })
  const wheel = (event: WheelEvent) => { gesture = true; direction = Math.sign(event.deltaY); check() }
  let touchY = 0
  const touchStart = (event: TouchEvent) => { gesture = true; touchY = event.changedTouches[0]?.clientY ?? 0 }
  const touch = (event: TouchEvent) => { direction = Math.sign(touchY - (event.changedTouches[0]?.clientY ?? touchY)); check() }
  const pointer = () => { gesture = true }
  const key = (event: KeyboardEvent) => {
    if (!root.contains(document.activeElement) && document.activeElement !== document.body) return
    if (["ArrowDown", "PageDown", "End", " "].includes(event.key)) direction = 1
    if (["ArrowUp", "PageUp", "Home"].includes(event.key)) direction = -1
    if (direction !== 0) gesture = true
  }
  const scroll = () => {
    if (gesture && root.scrollTop !== lastTop) direction = Math.sign(root.scrollTop - lastTop)
    lastTop = root.scrollTop
    const bounds = root.getBoundingClientRect()
    const row = [...element.querySelectorAll<HTMLElement>("[data-session-id]")].find((row) => row.getBoundingClientRect().bottom > bounds.top && row.getBoundingClientRect().top < bounds.bottom)
    position = row?.dataset.sessionId === undefined ? undefined : { id: row.dataset.sessionId, offset: row.getBoundingClientRect().top - bounds.top }
    store.setSessionListAnchor(position?.id)
    pacedCheck.maybeExecute()
  }
  root.addEventListener("wheel", wheel, { passive: true })
  root.addEventListener("touchstart", touchStart, { passive: true })
  root.addEventListener("touchend", touch, { passive: true })
  root.addEventListener("pointerdown", pointer, { passive: true })
  document.addEventListener("keydown", key)
  root.addEventListener("scroll", scroll, { passive: true })
  return () => {
    unsubscribe()
    cancelRestore()
    pacedCheck.cancel()
    root.removeEventListener("wheel", wheel)
    root.removeEventListener("touchstart", touchStart)
    root.removeEventListener("touchend", touch)
    root.removeEventListener("pointerdown", pointer)
    document.removeEventListener("keydown", key)
    root.removeEventListener("scroll", scroll)
  }
}

function advertisedCount(count: number): string {
  return `${count} ${count === 1 ? "session" : "sessions"}`
}
