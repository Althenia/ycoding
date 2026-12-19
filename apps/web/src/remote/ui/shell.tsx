import { isSessionID, noticeSequence } from "@ycoding-ai/remote"
import { VoiceAudioDialog } from "./voice-audio-settings"
import { setVoiceConnection, setVoiceReadiness, setVoiceSettingsOpen, voiceChatPlan, voiceConnection, voiceGate, voicePreferences, voiceReadiness, voiceSelection, voiceUnreadable } from "../voice-preference"
import { openVoiceAudio } from "../voice-audio"
import { checkRemoteVoice, openRemoteVoice, remoteVoiceError } from "../voice-remote"
import { VoiceConversationPanel } from "./voice-conversation"
import { For, Show, createComputed, createEffect, createMemo, createRenderEffect, createSignal, on, onCleanup, onMount, untrack, type JSX } from "solid-js"
import { Portal } from "solid-js/web"
import { createThrottler } from "@tanstack/solid-pacer"
import { useLocation, useNavigate, useRouter } from "@tanstack/solid-router"
import { Link } from "../../ui/link"
import { Chip } from "../../ui/chip"
import { Collapsible } from "../../ui/collapsible"
import { Icon, type IconName } from "../../ui/icon"
import { approvalModeWord, approvalWord, executionModeWord, nextApprovalMode, nextExecutionMode } from "../autonomy"
import { Modal } from "../../ui/modal"
import { watchKeyboardChrome } from "../../ui/visual-viewport"
import { CustomSelect } from "../../ui/custom-select"
import { ThemeToggle } from "../../ui/site"
import { AccessNavigation } from "./access-navigation"
import { isAlertDeviceID, readSessionSearch, sessionSearch } from "../alert"
import { AnswerLinkNotice, connectAnswers } from "./intelligent/answer-link"
import { useRemote } from "../context"
import { createVoiceSession, voiceScope, type VoiceSessionState } from "../voice-session"
import { createMeetingWorkspace, isMeetingJumpScreen, meetingUnreadable, phaseOf, readMeetingReadiness, readMeetingScreen, readVoiceReadiness, setMeetingReadiness, type MeetingScreen } from "../meeting"
import { MeetingBar } from "./meeting"
import { MeetingScreenHost } from "./meeting-jump"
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
  subagentQuestionHeader,
  withQueuePosition,
} from "../decision-dock"
import { selectedConnectorWorkspace, type RemoteStoreState, type SessionInfoView } from "../store"
import {
  standalonePlacement,
  accountReadState,
  cachedSessionsView,
  childQuestionBlocked,
  connectionLabel,
  deviceAvailabilityView,
  hasWaitingSession,
  remoteEntryView,
  waitingSessionCount,
  sessionAvailabilityView,
  sessionProjectLabel,
  summarizeConnection,
  workspaceLabels,
  telemetryConsentNoticeView,
  transcriptPresentation,
  type DeviceAvailabilityView,
  type TranscriptPresentation,
} from "../view-model"
import { officeInputFromRemote } from "../office/adapter"
import { projectOffice } from "../office/model"
import { OfficeWorkspace } from "../office/OfficeWorkspace"
import { createOfficeSettings, type OfficeSettingsStore, type WorkspacePresentation } from "../office/storage"
import { Composer, type ComposerApproval } from "./composer"
import { CommandPalette, focusComposerField, type PaletteHandlers } from "./command-palette"
import type { PaletteModelBinding } from "./command-palette-model"
import { modelSelectionKey } from "./composer-logic"
import { NewSessionButton, NewSessionComposer, WorkspaceOverview } from "./new-session"
import { ProviderConnect } from "./provider-connect"
import { DotsConnection } from "./dots-connection"
import type { CatalogTarget } from "../catalog"
import { ProjectsPage, ProjectPanel, ProjectsDialogs, ProjectStatus, ProjectFreshness, createProjectsData } from "./projects"
import { WorkspacesPage } from "./workspaces"
import { liveCounts, projectOf } from "../coordination"
import { UsagePage } from "./usage"
import { ArtifactDock } from "./artifact-dock"
import { QuickAction, QuickActivity, QuickDock, QuickSessions, dockTitles, type DockScreen } from "./quick-dock"
import { UsageDock } from "./usage-dock"
import { onScreenEvent } from "./intelligent/screen-events"
import { isIntelligentNavScreen, routeIntelligentScreen, type JumpElement } from "./intelligent/screen-nav"
import { AccountSettings, moveRadio } from "./settings"
import { bindWorkspaceDisplay, SettingsPage } from "./settings-page"
import { RequestCard } from "./conversation"
import { FocusChanges } from "./focus-changes"
import { ReviewBox, ReviewItemCard } from "./review-box"
import { PresenceList } from "./presence-list"
import { TranscriptNavigation, type TranscriptPosition } from "./transcript-nav"
import { ATELIER_PANEL_ID, ATELIER_VIEWS, atelierShortcut, atelierTabID, createAtelierView, plainShortcutBlocked, runAtelierShortcut, runComposerShortcut, type AtelierView, type AtelierViewStore } from "./atelier-view"
import { AtelierViewTabs } from "./board"
import { SessionBoard } from "./session-board"
import { EvidenceContext } from "./evidence-context"
import { CompanionPanel, createReadingRoom, ReaderPanels, ReaderSwitch, type ReadingRoom } from "./reading-room"
import { JumpControls, jumpBehavior } from "./transcript-rail"
import { NotificationCenter, ToastLayer } from "./notifications"
import { TodoPanel } from "./todo-panel"
import { SessionManageActions } from "./session-actions"
import { RunningSessions } from "./running-sessions"
import { LoadingPlaceholder } from "./loading"
import { SubagentBar, TeamAnswerForm } from "./subagent-bar"
import { createRowVirtualizer, sameKeys, scrollParent } from "./virtual-rows"
import { RunningExecution, TeamOpsWorkspace, TeamView, type TeamOpsDetailRef } from "./team-view"
import { isDeferredQuestion, type TeamActionOutcome } from "./team-model"
import { isShellRunning, isTaskRunning, parseOpsScreenEvent, parseProjectScreenEvent, projectScopedTargets, resolveOpsScreenSelection, summarizeBatchOutcomes, type OpsMachineRef, type OpsProjectRef, type OpsView } from "./team-ops"
import { createSwarmExecution } from "./team-children"
import { interactionControlVisible } from "../interaction-control"
import { InteractionControl, InteractionPreview, isAllowedSettingsUrl } from "./interaction-control"
import { MacSetupPanel } from "./interaction-control-mac"
import { settingsDestination } from "./settings-navigation"
import { applyVoiceScreenEvent } from "./voice-audio-page"
import { FocusContext } from "./focus-context"
import { SharedCompanionSurface, SharedContextBreakdownPanel, SharedDestinations, SharedWorkspaceFrame, WORKSPACE_DESTINATIONS, type SharedDestination } from "./shared-workspace"
import { createScreenReview, ScreenIndexDialog, ScreenReviewBar, WorkspaceOpsNav } from "./screen-index"
import {
  dispatchScreenRouteEvent,
  formatScreenHash,
  isFilesScreenNumber,
  isRoutableScreenNumber,
  isUsageReportScreenNumber,
  isValidScreenNumber,
  parseScreenHash,
  screenReviewKey,
  type OpsNavTarget,
} from "./screen-index-model"
import { workspaceDisplay, updateWorkspaceDisplay, matchesWorkspaceKey } from "./workspace-display"
import { ComponentStatePanel } from "./component-states"
import { resolveComponentStateTransition, type ComponentStateScreen } from "./component-states-model"
import { activityCounts } from "./team-model"
import { McpApp } from "./mcp-app"
import "./top-bar.css"
import "./management-pages.css"
import type { OpenMcpApp } from "./mcp-app-result"
import { SessionStatusDetails } from "./status-bar"
import { StatusFooter, StatusFooterTail, openCommandPalette } from "./status-footer"
import { sessionActivity, sessionCostText } from "./status-footer-model"
import { isManagedSubagent, siblingTargets } from "./team-model"
import {
  activeWorkspaceTool,
  settingsSessionReturn,
  companionEdgeForDisplay,
  isMeetingOpenOnDevice,
  missingCapabilityKeys,
  readCapabilityMap,
  shouldAutoOpenCompanion,
  remoteActivityDestinations,
  remoteSurfaceComposition,
  connectionStatusView,
  sessionChips,
  sessionNeedsAttention,
  prioritizePanelSessions,
  groupRailSessions,
  sessionFilterCounts,
  sessionFilters,
  sessionRowSignal,
  transcriptContextMessages,
  sessionCompanionSummary,
  summarizeSession,
  routePanelExitMs,
  views,
  visibleCarouselSessions,
  type RemoteView,
} from "./shell-model"


export function RemoteShell(props: { readonly path: () => string }): JSX.Element {
  bindWorkspaceDisplay()
  const remote = useRemote()
  const navigate = useNavigate()
  const router = useRouter()
  const search = useLocation({ select: (location): Readonly<Record<string, unknown>> => location.search })
  const originWorkspaceID = () => {
    const workspaceID = search().workspace_id
    return typeof workspaceID === "string" ? workspaceID : undefined
  }
  const [navOpen, setNavOpen] = createSignal(false)
  const [navClosing, setNavClosing] = createSignal(false)
  const [navGeneration, setNavGeneration] = createSignal(1)
  const [newSessionWorkspaceID, setNewSessionWorkspaceID] = createSignal<string>()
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
  const settingsTarget = (): CatalogTarget | undefined => {
    const sessionID = state().activeSessionID
    const workspaceID = newSessionWorkspaceID()
    return sessionID ? { sessionID } : workspaceID ? { workspaceID } : undefined
  }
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
  const readPhoneLayout = () => getComputedStyle(document.documentElement).getPropertyValue("--yc-phone-layout").trim() === "1"
  const [phoneLayout, setPhoneLayout] = createSignal(readPhoneLayout())
  const interactionMedia = window.matchMedia("(min-width: 1280px)")
  const [interactionDocked, setInteractionDocked] = createSignal(interactionMedia.matches)
  const moveInteractionPreview = () => {
    remote.store.revealInteraction(false)
    setInteractionDocked(interactionMedia.matches)
  }
  interactionMedia.addEventListener("change", moveInteractionPreview)
  onCleanup(() => interactionMedia.removeEventListener("change", moveInteractionPreview))
  const updatePhoneLayout = createThrottler(() => setPhoneLayout(readPhoneLayout()), { wait: 50 })
  window.addEventListener("resize", updatePhoneLayout.maybeExecute)
  onCleanup(() => window.removeEventListener("resize", updatePhoneLayout.maybeExecute))
  let releaseKeyboardChrome: (() => void) | undefined
  const bindKeyboardChrome = (element: HTMLDivElement) => {
    releaseKeyboardChrome?.()
    releaseKeyboardChrome = watchKeyboardChrome(element)
  }
  onCleanup(() => releaseKeyboardChrome?.())

  const atelier = createAtelierView(phoneLayout, undefined, (from) => {
    const sessionID = state().activeSessionID
    if (sessionID !== undefined && view() === "/remote/session" && !conversationHidden()) rememberReader(sessionID, from)
  }, () => state().activeSessionID)
  const savedOffice = createOfficeSettings()
  const office: OfficeSettingsStore = {
    ...savedOffice,
    presentation: () => atelier.inCreatedSession() ? "conversation" : savedOffice.presentation(),
    present: (next) => {
      atelier.clearCreated()
      savedOffice.present(next)
    },
  }
  const state = () => remote.state()
  const activeDeviceName = () => {
    const device = state().devices.find((entry) => entry.id === state().activeDeviceID)
    return device === undefined ? summarizeConnection(state().connection).label : remote.deviceName(device)
  }
  createEffect(() => {
    const scope = remote.scope()
    if (!scope) return setVoiceConnection(undefined)
    setVoiceConnection({
      key: `${scope.deviceID}:${scope.generation}`,
      machine: activeDeviceName(),
    })
  })
  onCleanup(() => setVoiceConnection(undefined))
  const view = (): RemoteView => views.find((entry) => entry === props.path()) ?? "/remote"
  let scrollHost: HTMLDivElement | undefined
  const [composerMetadataMount, setComposerMetadataMount] = createSignal<HTMLDivElement>()
  let jumpSlot: HTMLDivElement | undefined
  let lastPosition: TranscriptPosition | undefined
  const rememberReader = (sessionID: string, from: AtelierView) => {
    if (from === "focus") atelier.remember(sessionID, { anchor: lastPosition })
    else atelier.rememberScroll(sessionID, from, scrollHost?.scrollTop ?? 0)
  }
  const scrollTo = (top: number) => {
    if (!scrollHost) return
    scrollHost.scrollTop = top
    scrollHost.dispatchEvent(new Event("scroll"))
  }
  let previousScrollContext = { route: view(), sessionID: state().activeSessionID }
  createEffect(() => {
    const route = view()
    const sessionID = state().activeSessionID
    if (route === previousScrollContext.route && sessionID === previousScrollContext.sessionID) return
    const routeChanged = previousScrollContext.route !== route
    if (routeChanged && previousScrollContext.route === "/remote/session" && previousScrollContext.sessionID !== undefined) rememberReader(previousScrollContext.sessionID, atelier.view())
    previousScrollContext = { route, sessionID }
    if (routeChanged && route !== "/remote/session" && scrollHost) queueMicrotask(() => { if (view() === route) scrollTo(0) })
  })
  const officeShown = () => view() === "/remote/session" && ownsSessionDevice() && !phoneLayout() && office.presentation() === "office"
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
  const composerSessionID = () => managedChild() ? childParentID() : state().activeSessionID
  const siblingTasks = () => state().team?.rootID === childParentID() ? state().team?.tasks ?? [] : []
  const currentTask = () => siblingTasks().find((task) => task.sessionID === activeSession()?.id)
  const siblingNavigation = () => siblingTargets(siblingTasks(), activeSession()?.id ?? "")
  const composition = () => remoteSurfaceComposition(view(), selected() && ownsSessionDevice())
  let settingsOrigin: { to: RemoteView; search: Readonly<Record<string, unknown>>; owner?: string; device?: string } | undefined
  createEffect(() => {
    const to = view()
    if (to !== "/remote/settings") {
      settingsOrigin = { to, search: search(), owner: state().owner?.id, device: state().activeDeviceID }
      return
    }
    const origin = settingsOrigin
    if (origin?.to !== "/remote/session" || !origin.owner || !origin.device) return
    const session = readSessionSearch(origin.search)
    if (!session || (session.deviceID && session.deviceID !== origin.device)) return
    router.history.flush()
    if (settingsSessionReturn(history.state?.settingsSession, origin.owner, origin.device)?.session_id === session.sessionID) return
    const settingsSession = { owner: origin.owner, ...sessionSearch(session.sessionID, origin.device) }
    history.replaceState({ ...history.state, settingsSession }, "")
  })
  const settingsVisible = () => view() === "/remote/settings" && meetingScreen() === undefined
  const closeSettings = () => {
    const origin = settingsOrigin
    setReviewAt(undefined)
    pendingHashScreen = undefined
    if (origin && origin.owner === state().owner?.id && origin.device === state().activeDeviceID) {
      void navigate({ to: origin.to, search: origin.search })
      return
    }
    const restored = settingsSessionReturn(history.state?.settingsSession, state().owner?.id, state().activeDeviceID)
    if (restored) {
      void navigate({ to: "/remote/session", search: restored })
      return
    }
    ensureActiveSessionRoute()
  }
  const viewClass = () => view() === "/remote" || view() === "/remote/session" ? "conversation" : view().slice("/remote/".length)
  const entry = () => remoteEntryView(accountReadState({ connection: state().connection, owner: state().owner }))
  const canCreateSession = () => state().connection.kind === "connected" && state().transport.kind === "open"
  const meeting = createMeetingWorkspace(remote.store.link, () => canCreateSession() ? remote.scope() : undefined)
  const [meetingScreen, setMeetingScreen] = createSignal<MeetingScreen | undefined>()
  const meetingWorkspaceID = () => selectedConnectorWorkspace(state(), newSessionWorkspaceID())
  createEffect(on(remote.select(current => current.activeDeviceID), () => { setMeetingScreen(undefined); meeting.clear() }, { defer: true }))
  const readinessTarget = createMemo(() => {
    const scope = canCreateSession() ? remote.scope() : undefined
    const workspaceID = meetingWorkspaceID()
    return scope && workspaceID ? { key: `${scope.deviceID}:${scope.generation}:${workspaceID}`, scope, workspaceID } : undefined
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
      if (cancelled) return
      setMeetingReadiness(readMeetingReadiness(result))
      setVoiceReadiness(readVoiceReadiness(result))
    }, () => {
      if (cancelled) return
      setMeetingReadiness(meetingUnreadable)
      setVoiceReadiness(voiceUnreadable)
    })
  })
  onCleanup(() => {
    setMeetingReadiness(undefined)
    setVoiceReadiness(undefined)
  })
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
  const conversationHidden = () => meetingScreen() !== undefined || view() !== "/remote/session" || !ownsSessionRoute() || routeError() !== undefined || (officeShown() && selected())
  const openWorkspaceNewSession = (workspaceID: string) => {
    if (!canCreateSession()) return
    remote.store.selectWorkspace(workspaceID)
    closeNav()
    void navigate({ to: "/remote", search: { workspace_id: workspaceID, device_id: state().activeDeviceID } })
  }
  const openNewSession = (source?: "sessions") => {
    if (!canCreateSession()) return
    const opener = navOpen() ? navTrigger : undefined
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
      setOpsView(undefined)
      void navigate({ to: "/remote/settings" })
    }
  }
  document.addEventListener("keydown", workspaceShortcut)
  onCleanup(() => document.removeEventListener("keydown", workspaceShortcut))
  const viewShortcut = (event: KeyboardEvent) => {
    if (!workspaceTabsShown() || officeShown() || document.querySelector("dialog[open]")) return
    if (matchesWorkspaceKey(event, "focus")) {
      event.preventDefault()
      atelier.set("focus")
      return
    }
    const shortcut = atelierShortcut(event)
    if (shortcut?.kind === "select" && shortcut.view === "focus" && workspaceDisplay().keys.focus !== "Alt+2") return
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
    const current = state().activeSessionID
    if (current !== undefined && !conversationHidden() && state().history !== undefined) rememberReader(current, atelier.view())
    focusAfterSelection = view() !== "/remote/session" ? sessionID : undefined
    closeNav()
    return navigate({ to: "/remote/session", search: sessionSearch(sessionID, state().activeDeviceID), replace: newSessionOpen() })
  }
  const openSession = (sessionID: string) => { void navigateToSession(sessionID) }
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
  const openFromTeam = (sessionID: string) => {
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
  const projects = createProjectsData(() => true, openSession)
  const openProjectHome = (groupID: string | undefined, replace = false) => {
    const current = state().activeSessionID
    if (current !== undefined && !conversationHidden() && state().history !== undefined) rememberReader(current, atelier.view())
    const deviceID = state().activeDeviceID
    void navigate({ to: "/remote/projects", search: groupID === undefined ? {} : { group_id: groupID, device_id: deviceID }, replace })
  }
  const swarm = createSwarmExecution(() => state().team?.rootID, () => projectOf(projects.groups(), state().team?.rootID ?? state().activeSessionID ?? "")?.detail)
  const sessionProject = (id: string) => {
    const project = projects.ready() ? projectOf(projects.groups(), id) : undefined
    return project === undefined ? undefined : { id: project.detail.id, role: project.role, name: project.detail.name }
  }
  const projectContext = () => view() === "/remote/session" ? projects.membership() : undefined
  const visibleVoiceScope = () => {
    const session = activeSession()
    if (conversationHidden() || officeShown() || newSessionOpen() || !session || session.id !== state().activeSessionID ||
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
  const requested = () => view() === "/remote/session" ? readSessionSearch(search()) : undefined
  const ownsSessionRoute = () => {
    const target = requested()
    return target === undefined ? state().activeSessionID === undefined : target.sessionID === state().activeSessionID &&
      (target.deviceID === undefined || target.deviceID === state().activeDeviceID)
  }
  const [routeError, setRouteError] = createSignal<string>()
  connectAnswers({ state, atelier, routeError, open: (deviceID, sessionID) => void navigate({ to: "/remote/session", search: sessionSearch(sessionID, deviceID), replace: true }) })
  const ownsSessionDevice = () => {
    const deviceID = requested()?.deviceID
    return routeError() === undefined && (deviceID === undefined || deviceID === state().activeDeviceID)
  }
  const reviewView = () => ownsSessionDevice() && ownsSessionRoute() && state().view?.id === state().activeSessionID ? state().view?.review : undefined
  let readAlert: string | undefined
  let reread: string | undefined
  const usageDevice = () => { const deviceID = search().device_id; return view() === "/remote/usage" && typeof deviceID === "string" ? deviceID : undefined }
  const [usageLanded, setUsageLanded] = createSignal<string>()
  const [activation, setActivation] = createSignal(0)
  const ownsUsageRoute = () => usageDevice() === undefined || usageDevice() === usageLanded()
  const [usageScreen, setUsageScreen] = createSignal<number>()
  const usageActive = () => view() === "/remote/usage" && routeError() === undefined && ownsUsageRoute()
  const projectID = () => {
    const groupID = search().group_id
    return view() === "/remote/projects" && typeof groupID === "string" ? groupID : undefined
  }
  const projectDevice = () => projectID() === undefined ? undefined : search().device_id
  const projectsActive = () => view() === "/remote/projects" && routeError() === undefined && (projectID() === undefined || isAlertDeviceID(projectDevice()) && projectDevice() === state().activeDeviceID)
  type OfflineTarget = { readonly landing: string; run: number }
  let landingRun = 0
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
    const groupID = projectID()
    const projectMachine = projectDevice()
    const attempt = activation()
    landingRun += 1
    setRouteError(undefined)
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
    if (target.deviceID !== undefined &&
      !landOnMachine(target.deviceID, JSON.stringify([target.deviceID, target.sessionID, target.noticeID, attempt]), {
        unavailable: "The machine for this Session is unavailable to this account.", offline: "The machine for this Session is offline. Reconnect that machine to open its Session." })) return
    if (state().transport.kind !== "open" || state().connection.kind !== "connected") return
    if (target.noticeID !== undefined && target.deviceID === state().activeDeviceID && readAlert !== `${target.deviceID}:${target.noticeID}`) {
      readAlert = `${target.deviceID}:${target.noticeID}`
      untrack(() => { void remote.store.readNotification(target.noticeID!) })
    }
    if (state().activeSessionID !== target.sessionID) untrack(() => { void remote.store.selectSession(target.sessionID) })
  })
  createEffect(() => {
    if (managedChild() && state().team?.status === "ready" && currentTask()?.tokens === undefined) void remote.store.loadSelectedSubagentEconomics()
  })
  createEffect(() => remote.store.watchTeam(view() === "/remote/session" && state().activeSessionID !== undefined))
  onCleanup(() => remote.store.watchTeam(false))
  createEffect(() => remote.store.watchInteraction(!conversationHidden() && selected()))
  onCleanup(() => remote.store.watchInteraction(false))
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
  const closeTeam = () => {
    if (!teamOpen()) return
    setTeamOpen(false)
    companionReturnTarget()?.focus({ preventScroll: true })
    const layer = teamLayer
    requestAnimationFrame(() => void Promise.allSettled(layer?.getAnimations().map((animation) => animation.finished) ?? []).then(() => { if (!teamOpen()) setTeamVisible(false) }))
  }
  const [dockScreen, setDockScreen] = createSignal<DockScreen>()
  const [usageProject, setUsageProject] = createSignal<string>()
  const showTeam = (focusTab: boolean, dock?: DockScreen) => {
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
  const openTeam = () => showTeam(true)
  const openActivity = () => { setCompanionTab("activity"); openTeam() }
  const openReview = () => { setCompanionTab("activity"); setReviewRequest((value) => value + 1); showTeam(false); queueMicrotask(() => teamLayer?.querySelector<HTMLElement>('[role="tab"][data-tab="review"]')?.focus()) }
  const revealInteraction = (revealed: boolean) => {
    if (revealed && interactionDocked()) {
      setCompanionTab("activity")
      showTeam(false)
    }
    remote.store.revealInteraction(revealed)
  }
  const openCompanion = (event: Event) => {
    if (event instanceof CustomEvent && event.detail === "review") return openReview()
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
    closeTeam()
  }
  document.addEventListener("keydown", dismissTeam)
  onCleanup(() => document.removeEventListener("keydown", dismissTeam))
  const openFromAlert = (value: unknown) => {
    const sessionID = Reflect.get(Object(value), "sessionID")
    const deviceID = Reflect.get(Object(value), "deviceID")
    const noticeID = Reflect.get(Object(value), "noticeID")
    if (typeof sessionID !== "string" || !isSessionID(sessionID)) return
    setActivation((count) => count + 1)
    void navigate({ to: "/remote/session", search: sessionSearch(sessionID, isAlertDeviceID(deviceID) ? deviceID : undefined, typeof noticeID === "string" && noticeSequence(noticeID) !== undefined ? noticeID : undefined) })
  }
  const openUsage = (deviceID: string) => {
    setActivation((count) => count + 1)
    void navigate({ to: "/remote/usage", search: { device_id: deviceID } })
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
  const prefillComposer = (text: string) => {
    const sessionID = composerSessionID()
    if (sessionID === undefined) return
    const draft = state().drafts[sessionID] ?? ""
    remote.store.setDraft(sessionID, draft.startsWith(text) ? draft : `${text}${draft}`)
    window.dispatchEvent(new Event("ycoding:composer-expand"))
    if (office.presentation() === "office") office.present("conversation")
    if (view() !== "/remote/session") void navigate({ to: "/remote/session", search: sessionSearch(sessionID, state().activeDeviceID) })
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
  const [macCapabilities, setMacCapabilities] = createSignal<Readonly<Record<string, string>>>({})
  const [macMachine, setMacMachine] = createSignal<string>()
  const missingMacCapabilities = createMemo(() => missingCapabilityKeys(macCapabilities()))
  let macCapsAbort: AbortController | undefined
  const refreshMacCapabilities = () => {
    const scope = canCreateSession() ? remote.scope() : undefined
    const sessionID = state().activeSessionID
    macCapsAbort?.abort()
    if (!scope || !sessionID) {
      setMacCapabilities({})
      setMacMachine(undefined)
      return
    }
    const controller = new AbortController()
    macCapsAbort = controller
    void remote.store.link.request(scope, "session.interaction.capabilities", { sessionID, signal: controller.signal }).then((outcome) => {
      if (controller.signal.aborted || remote.scope()?.deviceID !== scope.deviceID || remote.scope()?.generation !== scope.generation || state().activeSessionID !== sessionID) return
      if (outcome.status !== "ok") return
      const parsed = readCapabilityMap(outcome.value)
      setMacCapabilities(parsed.capabilities)
      setMacMachine(parsed.machine)
    }, () => {})
  }
  onCleanup(() => macCapsAbort?.abort())
  createEffect(on(
    () => [state().activeDeviceID, state().generation, state().activeSessionID] as const,
    () => {
      macCapsAbort?.abort()
      setMacCapabilities({})
      setMacMachine(undefined)
    },
    { defer: true },
  ))
  createEffect(() => {
    if (!macSetupOpen() && !interactionControlVisible(state().interaction)) return
    if (!canCreateSession() || !state().activeSessionID) return
    untrack(refreshMacCapabilities)
  })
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
  const openProjectTeam = (projectID: string) => {
    const group = projects.groups().find((entry) => entry.detail.id === projectID)
    setOpsView("team")
    setOpsDetailTarget(undefined)
    closeTeam()
    if (group) {
      const current = state().activeSessionID
      const inProject = current === group.detail.master.sessionID || group.detail.members.some((member) => member.sessionID === current)
      if (!inProject || view() !== "/remote/session") openSession(group.detail.master.sessionID)
    } else if (!ensureActiveSessionRoute()) return
  }
  const stopProjectTasks = async (projectID: string): Promise<TeamActionOutcome> => {
    const team = state().team
    if (!team) return { status: "failed", message: "Team data is not loaded for this project yet." }
    const group = projects.groups().find((entry) => entry.detail.id === projectID)
    const sessionIDs = group ? [group.detail.master.sessionID, ...group.detail.members.map((member) => member.sessionID)] : []
    const targets = projectScopedTargets(projectID, sessionIDs, team.tasks, team.shells)
    const runningTaskIDs = new Set(team.tasks.filter(isTaskRunning).map((task) => task.sessionID))
    const runningShellIDs = new Set(team.shells.filter(isShellRunning).map((shell) => shell.id))
    const results = await Promise.all([
      ...targets.taskIDs.filter((id) => runningTaskIDs.has(id)).map(async (id) => ({ id, outcome: await remote.store.cancelSubagent(id) })),
      ...targets.shellIDs.filter((id) => runningShellIDs.has(id)).map(async (id) => ({ id, outcome: await remote.store.killTeamShell(id) })),
    ])
    return summarizeBatchOutcomes("Stop project tasks", results)
  }
  const restartProjectTasks = async (projectID: string): Promise<TeamActionOutcome> => {
    const team = state().team
    if (!team) return { status: "failed", message: "Team data is not loaded for this project yet." }
    const group = projects.groups().find((entry) => entry.detail.id === projectID)
    const sessionIDs = group ? [group.detail.master.sessionID, ...group.detail.members.map((member) => member.sessionID)] : []
    const targets = projectScopedTargets(projectID, sessionIDs, team.tasks, team.shells)
    const resumableTaskIDs = new Set(team.tasks.filter((task) => task.state === "failed" || task.state === "cancelled" || task.state === "lost").map((task) => task.sessionID))
    const shellsByID = new Map(team.shells.map((shell) => [shell.id, shell]))
    const results = await Promise.all([
      ...targets.taskIDs.filter((id) => resumableTaskIDs.has(id)).map(async (id) => ({ id, outcome: await remote.store.resumeSubagent(id) })),
      ...targets.shellIDs.map((id) => shellsByID.get(id)).filter((shell): shell is NonNullable<typeof shell> => shell !== undefined && !isShellRunning(shell)).map(async (shell) => ({ id: shell.id, outcome: await remote.store.restartTeamShell(shell.id, shell.pid) })),
    ])
    return summarizeBatchOutcomes("Restart project tasks", results)
  }
  const openWorkspaceNewProject = (workspaceID: string) => {
    remote.store.selectWorkspace(workspaceID)
    projects.setCreating(true)
    void navigate({ to: "/remote/projects" })
  }
  const teamView = () => <>
    <Show when={(state().view?.requests.length ?? 0) > 0}>
      <section aria-label="Pending decisions">
        <h3 class="companion__heading">Pending decisions</h3>
        <For each={state().view?.requests ?? []}>{(request) => <p class="companion__note">{request.kind === "form" ? "Question" : `${request.kind}: ${request.action}`}</p>}</For>
        <p class="companion__note">Respond in the conversation.</p>
      </section>
    </Show>
    <Show when={companionApp()?.scope === appScope() ? companionApp() : undefined}>{(app) => <section aria-label="MCP App in companion">
      <button type="button" class="companion__action" onClick={() => setCompanionApp(undefined)}>Close App</button>
      <McpApp view={app().view} handlers={app().handlers} fallback={<pre class="output"><code>{app().text}</code></pre>} />
    </section>}</Show>
    <Show when={interactionDocked() && teamOpen() && companionTab() === "activity" && state().interaction?.revealed ? state().interaction : undefined}>
      {(interaction) => <InteractionPreview view={interaction()} />}
    </Show>
    <TeamView
    connected={state().transport.kind === "open"}
    connectionKey={`${state().activeDeviceID}:${state().generation}`}
    reviewEnabled reviewRequest={reviewRequest()} reviewCount={() => reviewView()?.items.length ?? 0} reviewContent={<ReviewBox review={reviewView} onOpenSession={openFromTeam} />} reviewItems={reviewView()?.items} onDecideRecovery={(itemID, choice) => remote.store.decideReview(itemID, { kind: "recovery", choice })}
    data={() => state().team!} currentSessionID={state().activeSessionID ?? ""} now={Date.now} sheet={true}
    answerBlocked={childQuestionBlocked(state().view, state().activeSessionID)} onClose={closeTeam} onOpen={openFromTeam} onCancel={remote.store.cancelSubagent} onAnswer={remote.store.answerSubagent} onPin={remote.store.pinSubagent} onContinueRecovery={remote.store.continueRecovery}
    onLoadOlder={remote.store.loadMoreTeam} onViewShell={remote.store.teamShellOutput} onKillShell={remote.store.killTeamShell}
    projects={opsProjects()} machines={opsMachines()} activeMachineID={state().activeDeviceID} opsView={opsView()} openMachineMenu={openMachineMenu()}
    onOpenProject={(projectID) => openProjectHome(projectID || undefined)}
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
    <QuickDock screen={screen()} close={phoneLayout() ? closeTeam : undefined} choose={tab => {
      if (tab === "running") { setCompanionTab(tab); showTeam(true); return }
      jumpFromDock(tab === "activity" ? 5 : tab === "changes" ? 21 : 14)
    }}>
      <Show when={screen() === 4 && appScope()} keyed>{_scope =>
        <QuickSessions meetings={meeting} workspace={meetingWorkspaceID()} connected={canCreateSession()}
          create={() => { closeTeam(); const workspaceID = meetingWorkspaceID(); if (workspaceID) openWorkspaceNewSession(workspaceID); else openNewSession() }} library={() => jumpFromDock(71)}
          open={id => { closeTeam(); openSession(id) }} recap={() => jumpFromDock(27)} />
      }</Show>
      <Show when={screen() === 20 && appScope()} keyed>{_scope => <ArtifactDock />}</Show>
      <Show when={screen() === 5}>
        <QuickActivity reader={reader} sideChats={() => jumpFromDock(74)} open={openSession}>
          <RunningExecution data={() => state().team!} onOpen={openSession} />
        </QuickActivity>
      </Show>
      <Show when={screen() === 6}>
        <QuickAction icon="settings" label="All settings" run={() => jumpFromDock(49)} more />
        <h3>Session controls</h3>
        <QuickAction icon="shield" label={`Autonomy · ${approvalModeWord(state().view?.autonomy?.effective ?? state().view?.autonomy)}`}
          disabled={!canCreateSession() || !state().view?.autonomy || approvalPending() || !paletteApproval()}
          run={() => { const view = state().view; if (view?.autonomy) void paletteApproval()?.(nextApprovalMode(view.autonomy.effective ?? view.autonomy), view.id) }} />
        <QuickAction icon="monitor" label={`Sandbox · ${companionSummary()?.executionLabel ?? "Not received"}`}
          disabled={!canCreateSession() || !state().view?.autonomy || executionPending()}
          run={() => { const value = state().view?.autonomy; if (value) void remote.store.setExecution(nextExecutionMode(value.effective?.execution ?? value.execution)) }} />
        <QuickAction icon="target" label={`Goal · ${goalLabel()}`} run={() => jumpFromDock(76)} />
        <QuickAction icon="user" label={activeSession()?.agent ?? "Default agent"} run={() => {
          const agent = document.querySelector<HTMLButtonElement>('.composer-resident:not([inert]) .mini-picker__trigger[aria-label="Agent"]')
          if (!agent || !agent.getClientRects().length || agent.disabled) return jumpFromDock(55)
          closeTeam()
          agent.click()
        }} />
        <QuickAction icon="cpu" label={`Reasoning · ${activeSession()?.model?.variant ?? "Default"}`} run={() => jumpFromDock(35)} />
        <h3>Preferences</h3>
        <QuickAction icon="settings" label="Workspace defaults" run={() => jumpFromDock(50)} />
        <QuickAction icon="audio-lines" label="Voice & audio" run={() => jumpFromDock(56)} />
        <QuickAction icon="crosshair" label="Live Control" run={() => jumpFromDock(58)} />
        <h3>On this Mac</h3>
        <QuickAction icon="monitor" label={macMachine() ? `${macMachine()} · ${missingMacCapabilities().length} missing permissions` : "Prepare the Mac beta"} run={() => jumpFromDock(115)} />
      </Show>
      <Show when={screen() === 16 || screen() === 17}>
      <UsageDock initialRange={screen() === 17 ? "4w" : "7d"} initialMetric={screen() === 17 ? "cost" : "tokens"} initialOpenQuota={screen() === 17}
        onRefreshQuotas={() => {
          const scope = remote.scope()
          if (scope) void remote.queries.refreshUsage(scope)
        }}
        onOpenReports={() => handleScreenJump(117, reviewAt() !== undefined)}
        onOpenProject={key => { handleScreenJump(123, reviewAt() !== undefined); setUsageProject(key) }}
        onOpenContext={() => handleScreenJump(14, reviewAt() !== undefined)} />
      </Show>
    </QuickDock>
  }</Show>
  const companionContent = () => <Show when={!newSessionOpen()} fallback={<SharedCompanionSurface
    active={companionTab()} onSelect={setCompanionTab}
    policyActions={<Show when={phoneLayout()}><button type="button" class="companion__action companion__back" onClick={closeTeam}>Back to chat</button></Show>}
    activityContent={<button type="button" class="companion__action" onClick={() => { closeTeam(); void navigate({ to: "/remote/sessions" }) }}>Open a Session to see activity</button>}
    changesContent={<p class="companion__note">Open a Session to inspect its file changes.</p>}
    contextContent={<SharedContextBreakdownPanel fallbackText="Send a message to see context usage for this chat." onOpenUsage={openUsagePage} />}
  />}><SharedCompanionSurface
    runningContent={<RunningExecution data={() => state().team!} onOpen={openSession} />}
    active={companionTab()} onSelect={setCompanionTab}
    policyActions={<Show when={phoneLayout()}><button type="button" class="companion__action companion__back" onClick={closeTeam}><Icon name="arrow-left" size={16} /><span>Back to chat</span></button></Show>}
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
  const teamAvailable = () => connectedLanding() || (sessionStatusShown() && ownsSessionRoute() && state().team !== undefined)
  const teamShown = () => teamVisible() && teamAvailable()
  const teamClass = () => `team-control__panel${teamEntering() ? " team-control--entering" : ""}${!teamOpen() ? " team-control--exiting" : ""}`
  const teamPanel = () => <Show when={teamShown() && phoneLayout()}>
    <aside id="session-companion-panel" ref={teamLayer} class={teamClass()} aria-label="Session companion" aria-hidden={!teamOpen() ? "true" : undefined} inert={!teamOpen()}>
      {teamContent()}
    </aside>
  </Show>
  const teamWorkbench = () => <Show when={teamShown() && !phoneLayout()}>
    <CompanionPanel title={dockScreen() ? dockTitles[dockScreen()!] : undefined} room={reader} open={teamOpen()} class={teamClass()} ref={(element) => { teamLayer = element }} onClose={closeTeam} onDockSide={(side) => { if (workspaceDisplay().side !== side) updateWorkspaceDisplay({ side }) }}>{teamContent()}</CompanionPanel>
  </Show>

  const destinations = (): readonly SharedDestination[] => remoteActivityDestinations({
    view: view(),
    sessionID: state().activeSessionID,
    requests: state().view?.requests.length ?? 0,
    waiting: waitingSessionCount(state().sessionStatus),
  }).map((item) => ({ id: item.id, label: item.label, icon: item.icon, current: item.current, ariaLabel: item.ariaLabel, ...(item.badge ? { badge: { count: item.badge.count, label: item.badge.label } } : {}), href: router.buildLocation(item.route === "/remote/session" && state().activeSessionID !== undefined ? { to: item.route, search: sessionSearch(state().activeSessionID!, state().activeDeviceID) } : { to: item.route }).publicHref }))
  const navigationAttention = useNavigationAttention()
  const managementPage = () => view() !== "/remote/session" && view() !== "/remote"
  const switcherRepository = () => managementPage() ? undefined : activeSession()?.directory && view() === "/remote/session" ? sessionProjectLabel(activeSession() ?? {}) : activeDeviceName()
  const switcherTitle = () => view() === "/remote/session" ? activeSession()?.title ?? noSessionTitle : view() === "/remote" ? "New chat" : WORKSPACE_DESTINATIONS.find((item) => item.route === view())?.label ?? "Workspace"
  const activity = () => sessionStatusShown() ? sessionActivity(state().view) : undefined
  const sessionCost = () => {
    const usage = state().sessionUsage
    return sessionStatusShown() && usage !== undefined && usage.sessionID === state().view?.id ? sessionCostText(usage.total) : undefined
  }
  const footerSession = () => !newSessionOpen() && state().view !== undefined && state().activeSessionID !== undefined && ownsSessionDevice()
  const openUsagePage = () => { const deviceID = state().activeDeviceID; if (deviceID) openUsage(deviceID); else void navigate({ to: "/remote/usage" }) }
  const composerHostsFooter = () => view() === "/remote/session" && selected() && !managedChild() && !officeShown() && !selectedLoading() && ownsSessionRoute()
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
  const sessionStatusShown = () => view() === "/remote/session" && selected() && ownsSessionDevice()
  const reader = createReadingRoom(atelier, () => sessionStatusShown() && !conversationHidden(), phoneLayout)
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
    const phone = phoneLayout()
    if (!sessionShown || !hasTeam || officeVisible || startupPanelApplied) return
    startupPanelApplied = true
    if (!untrack(() => shouldAutoOpenCompanion({
      alreadyApplied: false,
      startup: workspaceDisplay().startup,
      sessionShown,
      hasTeam,
      officeShown: officeVisible,
      phoneLayout: phone,
      viewportWidth: window.innerWidth,
    }))) return
    setCompanionTab("context")
    setTeamVisible(true)
    setTeamOpen(true)
  })
  const review = createScreenReview(() => screenReviewKey(state().owner?.id, state().activeDeviceID))
  const [screenIndexOpen, setScreenIndexOpen] = createSignal(false)
  const [reviewAt, setReviewAt] = createSignal<number>()
  const [componentState, setComponentState] = createSignal<ComponentStateScreen>()
  const [componentOverlayClose, setComponentOverlayClose] = createSignal(0)
  const [opsView, setOpsView] = createSignal<Exclude<OpsView, "projects">>()
  const [opsDetailTarget, setOpsDetailTarget] = createSignal<TeamOpsDetailRef>()
  const fullOpsMode = () => {
    const current = opsView()
    return current === "team" || current === "subagents" || current === "shells" ? current : undefined
  }
  const fullOpsShown = () => view() === "/remote/session" && fullOpsMode() !== undefined && state().team !== undefined
  const [openMachineMenu, setOpenMachineMenu] = createSignal(0)
  let screensButton: HTMLButtonElement | undefined
  let screenIndexReturn: HTMLElement | undefined
  const closeScreenIndex = () => {
    setScreenIndexOpen(false)
    const target = screenIndexReturn ?? screensButton
    screenIndexReturn = undefined
    target?.focus({ preventScroll: true })
  }
  const openScreenIndex = () => {
    screenIndexReturn = document.activeElement instanceof HTMLElement && document.activeElement !== document.body ? document.activeElement : screensButton
    setScreenIndexOpen(true)
  }
  const ensureActiveSessionRoute = () => {
    const sessionID = state().activeSessionID
    if (sessionID !== undefined) {
      if (view() !== "/remote/session") void navigate({ to: "/remote/session", search: sessionSearch(sessionID, state().activeDeviceID) })
      return true
    }
    if (view() !== "/remote") void navigate({ to: "/remote" })
    return false
  }
  const requiresSessionForScreen = (screen: number): boolean => {
    if (screen === 5 || screen === 87 || screen === 116) return true
    if ((screen >= 8 && screen <= 15) || (screen >= 18 && screen <= 22) || (screen >= 31 && screen <= 41) || (screen >= 43 && screen <= 45)) return true
    if (screen === 48 || (screen >= 74 && screen <= 80) || (screen >= 88 && screen <= 100)) return true
    return screen >= 130 && screen <= 135
  }
  const expectedRouteForScreen = (screen: number, hasSession: boolean): RemoteView | undefined => {
    if (hasSession && (screen === 4 || screen === 6)) return "/remote/session"
    if (screen === 4 || screen === 71 || screen === 73) return "/remote/sessions"
    if (screen === 6 || settingsDestination(screen) !== undefined) return "/remote/settings"
    if (screen === 7 || (screen >= 82 && screen <= 86)) return "/remote/projects"
    if (screen === 16 || screen === 17) return hasSession ? "/remote/session" : "/remote/usage"
    if (isUsageReportScreenNumber(screen)) return "/remote/usage"
    if (screen === 81) return "/remote/workspaces"
    if (screen === 64 || screen === 65 || screen === 66 || screen === 72) return "/remote"
    if (isMeetingJumpScreen(screen) || screen === 69 || screen === 70 || screen === 112 || screen === 115) return undefined
    return hasSession ? "/remote/session" : undefined
  }
  const openNotificationsInbox = () => {
    const trigger = document.querySelector<HTMLButtonElement>(".yc-notification-center__trigger")
    if (trigger && trigger.getAttribute("aria-expanded") !== "true") trigger.click()
  }
  const closeTransientScreenModals = (nextScreen: number) => {
    if (nextScreen !== 112 && voicePanelOpen()) setVoicePanelOpen(false)
    if (nextScreen !== 115 && macSetupOpen()) setMacSetupOpen(false)
    if (nextScreen !== 70) {
      const trigger = document.querySelector<HTMLButtonElement>(".yc-notification-center__trigger")
      if (trigger && trigger.getAttribute("aria-expanded") === "true") trigger.click()
    }
  }
  const routeScreenTarget = (screen: number) => {
    setUsageProject(undefined)
    if (dockScreen() && screen !== 16 && screen !== 17) closeTeam()
    setUsageScreen(screen === 16 || screen === 17 || isUsageReportScreenNumber(screen) ? screen : undefined)
    closeTransientScreenModals(screen)
    if (!isMeetingJumpScreen(screen) && meetingScreen() !== undefined) setMeetingScreen(undefined)
    const transition = resolveComponentStateTransition(componentState(), screen)
    if (transition.closeOverlay) setComponentOverlayClose((value) => value + 1)
    if (transition.active === undefined && componentState() !== undefined) setComponentState(undefined)
    if (transition.active !== undefined) {
      if (!ensureActiveSessionRoute()) return
      atelier.set("focus", true)
      closeTeam()
      setOpsView(undefined)
      setComponentState(transition.active)
      if (transition.expandComposer) window.dispatchEvent(new Event("ycoding:composer-expand"))
      return
    }
    if (screen === 1) { closeTeam(); ensureActiveSessionRoute(); atelier.set("focus", true); setOpsView(undefined); return }
    if (screen === 2) { ensureActiveSessionRoute(); atelier.set("board", true); closeTeam(); setOpsView(undefined); return }
    if (screen === 3) { ensureActiveSessionRoute(); atelier.set("timeline", true); closeTeam(); setOpsView(undefined); return }
    if ((screen === 4 || screen === 5 || screen === 6 || screen === 20) && state().activeSessionID !== undefined) {
      ensureActiveSessionRoute()
      atelier.set("focus", true)
      setOpsView(undefined)
      showTeam(false, screen)
      return
    }
    if (screen === 4 || screen === 71 || screen === 73) { setOpsView(undefined); void navigate({ to: "/remote/sessions" }); return }
    if (screen === 6 || settingsDestination(screen) !== undefined) {
      applyVoiceScreenEvent(screen)
      setOpsView(undefined)
      if (view() !== "/remote/settings") void navigate({ to: "/remote/settings" })
      return
    }
    if (screen === 64 || screen === 65 || screen === 66 || screen === 72) { setOpsView(undefined); void navigate({ to: "/remote" }); return }
    if (screen === 69) { openCommandPalette(screensButton ?? document.body); return }
    if (screen === 70) { openNotificationsInbox(); return }
    if (screen === 81) { setOpsView(undefined); void navigate({ to: "/remote/workspaces" }); return }
    if (screen === 7 || (screen >= 82 && screen <= 86)) { setOpsView(undefined); void navigate({ to: "/remote/projects" }); return }
    if (screen === 87) {
      setOpsView(undefined)
      ensureActiveSessionRoute()
      if (!phoneLayout()) office.present("office")
      return
    }
    if (screen === 112) { openVoiceConversation(); return }
    if (screen === 115) { openMacSetup(); return }
    if (screen === 116) { ensureActiveSessionRoute(); revealInteraction(true); return }
    if (screen === 16 || screen === 17 || isUsageReportScreenNumber(screen)) {
      setOpsView(undefined)
      if ((screen === 16 || screen === 17) && state().activeSessionID !== undefined) {
        ensureActiveSessionRoute()
        showTeam(false, screen)
        return
      }
      openUsagePage()
      return
    }
    if (screen === 5) {
      void navigate({ to: "/remote/sessions" })
      return
    }
    const opsTarget = parseOpsScreenEvent(screen)
    if (opsTarget && opsTarget.opsView !== "projects") {
      if (!ensureActiveSessionRoute()) { void navigate({ to: "/remote/sessions" }); return }
      setOpsView(opsTarget.opsView)
      if (opsTarget.machineMenuOpen) setOpenMachineMenu((value) => value + 1)
      if (opsTarget.opsView === "running") {
        setOpsDetailTarget(undefined)
        setCompanionTab("activity")
        showTeam(false)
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
      ensureActiveSessionRoute()
      setOpsView(undefined)
      setContextTarget(screen)
      setCompanionTab("context")
      showTeam(false)
      return
    }
    if (screen === 18 || screen === 19 || screen === 45) {
      if (!ensureActiveSessionRoute()) return
      atelier.set("focus", true)
      closeTeam()
      setOpsView(undefined)
      return
    }
    if (screen === 21 || screen === 96 || screen === 97 || screen === 98) {
      if (!ensureActiveSessionRoute()) return
      setOpsView(undefined)
      setCompanionTab("changes")
      showTeam(false)
      return
    }
    if (screen === 99) {
      if (!ensureActiveSessionRoute()) return
      atelier.set("board", true)
      closeTeam()
      setOpsView(undefined)
      return
    }
    if (screen === 22 || (screen >= 88 && screen <= 95)) {
      if (!ensureActiveSessionRoute()) return
      setOpsView(undefined)
      openReview()
      return
    }
    if (isMeetingJumpScreen(screen)) {
      const target = readMeetingScreen(screen)
      if (!target) return
      setOpsView(undefined)
      closeTeam()
      setMeetingScreen(target)
      return
    }
    if ((screen >= 31 && screen <= 33) || screen === 43 || screen === 48) {
      ensureActiveSessionRoute()
      return
    }
    if ((screen >= 34 && screen <= 38) || screen === 44 || screen === 77) {
      ensureActiveSessionRoute()
      window.dispatchEvent(new Event("ycoding:composer-expand"))
      return
    }
    if (screen === 74) {
      if (!ensureActiveSessionRoute()) return
      setOpsView(undefined)
      setCompanionTab("activity")
      showTeam(false)
      return
    }
    if (isFilesScreenNumber(screen) || (screen >= 75 && screen <= 80)) {
      if (!ensureActiveSessionRoute()) return
      atelier.set("focus", true)
      closeTeam()
      setOpsView(undefined)
    }
  }
  let dispatchToken = 0
  let dispatchFrame: number | undefined
  let pendingHashScreen: number | undefined
  onCleanup(() => {
    dispatchToken += 1
    if (dispatchFrame !== undefined) cancelAnimationFrame(dispatchFrame)
  })
  const scheduleScreenDispatch = (screen: number, preserveHash: boolean) => {
    const token = ++dispatchToken
    if (dispatchFrame !== undefined) {
      cancelAnimationFrame(dispatchFrame)
      dispatchFrame = undefined
    }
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
    pendingHashScreen = undefined
    setScreenIndexOpen(false)
    if (trackReview && isValidScreenNumber(screen)) {
      setReviewAt(screen)
      if (updateHash && location.hash !== formatScreenHash(screen)) {
        history.replaceState(history.state, "", formatScreenHash(screen))
      }
    }
    routeScreenTarget(screen)
    scheduleScreenDispatch(screen, trackReview && isValidScreenNumber(screen))
  }
  const applyScreenHash = () => {
    const screen = parseScreenHash(location.hash)
    if (screen === undefined) return
    if (requiresSessionForScreen(screen) && state().activeSessionID === undefined) {
      pendingHashScreen = screen
      setReviewAt(screen)
      return
    }
    pendingHashScreen = undefined
    handleScreenJump(screen, true, false)
  }
  createEffect(() => {
    if (pendingHashScreen === undefined || state().activeSessionID === undefined) return
    const screen = pendingHashScreen
    pendingHashScreen = undefined
    handleScreenJump(screen, true, false)
  })
  window.addEventListener("hashchange", applyScreenHash)
  onCleanup(() => window.removeEventListener("hashchange", applyScreenHash))
  onMount(() => {
    applyScreenHash()
  })
  const onWorkspaceNavigate = (event: Event) => {
    if (event instanceof CustomEvent && isRoutableScreenNumber(event.detail)) handleScreenJump(event.detail, false)
  }
  window.addEventListener("ycoding-navigate", onWorkspaceNavigate)
  onCleanup(() => window.removeEventListener("ycoding-navigate", onWorkspaceNavigate))
  const onShellScreen = (event: Event) => {
    if (!(event instanceof CustomEvent)) return
    if (typeof event.detail === "number" && Number.isInteger(event.detail) && isMeetingJumpScreen(event.detail)) {
      const target = readMeetingScreen(event.detail)
      if (target) {
        setOpsView(undefined)
        closeTeam()
        setMeetingScreen(target)
      }
      return
    }
    if (isValidScreenNumber(event.detail) && meetingScreen() !== undefined) setMeetingScreen(undefined)
    const opsTarget = parseOpsScreenEvent(event.detail)
    if (opsTarget) {
      if (opsTarget.opsView === "projects") {
        setOpsView(undefined)
        if (view() !== "/remote/projects") void navigate({ to: "/remote/projects" })
        return
      }
      setOpsView(opsTarget.opsView)
      if (opsTarget.machineMenuOpen) setOpenMachineMenu((value) => value + 1)
      if (opsTarget.opsView === "running") {
        setOpsDetailTarget(undefined)
        setCompanionTab("activity")
        showTeam(false)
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
        if (view() !== "/remote/workspaces") void navigate({ to: "/remote/workspaces" })
        return
      }
      if (projectTarget.surface === "office") {
        setOpsView(undefined)
        ensureActiveSessionRoute()
        if (!phoneLayout()) office.present("office")
        return
      }
      setOpsView(undefined)
      if (view() !== "/remote/projects") void navigate({ to: "/remote/projects" })
      return
    }
    if (event.detail === 112) openVoiceConversation()
    if (event.detail === 115) openMacSetup()
    if (event.detail === 69) openCommandPalette(screensButton ?? document.body)
    if (event.detail === 70) openNotificationsInbox()
    if (event.detail === 73) {
      queueMicrotask(() => {
        const activeID = state().activeSessionID
        const row = activeID
          ? document.querySelector<HTMLElement>(`.sessions-table__row[data-session-id="${CSS.escape(activeID)}"]`)
          : document.querySelector<HTMLElement>(".sessions-table__row")
        row?.querySelector<HTMLButtonElement>(".session-pin__button")?.focus({ preventScroll: true })
      })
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

  return (
    <Show when={entry() === "workspace"} fallback={<SignInScreen />}>
      <div ref={bindKeyboardChrome} class={`app app--${viewClass()}${meetingScreen() !== undefined ? " app--meetings" : ""}${view() === "/remote/session" && selected() && ownsSessionDevice() ? " app--selected" : view() === "/remote" ? " app--empty" : ""}${view() === "/remote/session" && managedChild() ? " app--managed-child" : ""}${view() === "/remote/session" && selectedLoading() ? " app--selected-loading" : ""}${officeShown() ? " app--office" : ""}${showNewSession() ? " app--new-session" : ""}${teamOpen() && teamAvailable() ? " app--team-open" : ""}`}>
        <a class="skip-link" href="#remote-main">Skip to content</a>
        <EvidenceContext.Provider value={reader.evidence}>
          <VoiceAudioDialog />
          <CommandPalette view={view()} canCreateSession={canCreateSession()} sessionSelected={paletteSessionSelected()} managedChild={managedChild()} workspaceID={newSessionWorkspaceID()} modelBinding={paletteModel()} hasTeam={sessionStatusShown()} atelierView={sessionStatusShown() && !officeShown() ? atelier.view() : undefined} handlers={{ ...paletteHandlers, openTeam }} />
        <SharedWorkspaceFrame topBar={<>
          <AtelierTopBar
            switcher={{ expanded: navOpen() && !navClosing(), attention: navigationAttention().sessions, repository: switcherRepository(), title: switcherTitle(), ref: (element) => { workspaceNavTrigger = element }, onOpen: openSessionsNavigation }}
            middle={<><Show when={workspaceTabsShown() && !officeShown()}><AtelierViewTabs value={atelier.view()} onChange={atelier.set} /></Show><Show when={sessionStatusShown()}><Show when={!phoneLayout() && office.presentation() === "office"}><PresentationSwitch value={office.presentation()} attention={(state().view?.requests.length ?? 0) > 0} onChange={office.present} /></Show><Show when={reviewView()?.items.length}>{(count) => <button type="button" class="top-bar__review" aria-label="Open Review" onClick={openReview}>review {count()}</button>}</Show></Show></>}
            actions={<Show when={settingsVisible()} fallback={<>
              <Show when={activity()}>{(current) => <span class="top-bar__activity" data-tone={current().tone} role="status"><span class="top-bar__activity-dot" aria-hidden="true" />{current().word}</span>}</Show>
              <Show when={sessionCost()}>{(cost) => <span class="top-bar__cost" aria-label={`Session cost ${cost()}`}>{cost()}</span>}</Show>
              <Show when={sessionStatusShown() ? companionSummary() : undefined}>{(summary) => <Show when={summary().executionLabel}>{(execution) => <button type="button" class="top-bar__mode" data-execution={summary().execution} aria-label={`${summary().autonomyLabel ?? "Approval: Unknown"} · Execution: ${execution()}`} data-tooltip={`${summary().autonomyLabel ?? "Approval: Unknown"} · Execution: ${execution()}`} aria-controls="session-companion-panel" aria-expanded={teamOpen() && companionTab() === "activity"} onClick={() => { setCompanionTab("activity"); openTeam() }}><Show when={reader.enabled() && phoneLayout()} fallback={execution().toLowerCase()}><Icon name="shield" size={18} /></Show></button>}</Show>}</Show>
              <Show when={projectContext()}>{(context) => <button ref={projectContextTrigger} type="button" class="button button--ghost button--icon project-context-toggle" aria-label="Project" data-tooltip="Project" aria-expanded={projectOpen()} aria-controls={projectDocked() && projectSheet() === undefined ? "project-context-panel" : undefined} aria-haspopup={projectDocked() && projectSheet() === undefined ? undefined : "dialog"} data-stale={projects.freshness().stale} aria-description={`${liveCounts(context().detail).waiting} waiting${projects.freshness().stale ? ` · ${projects.freshness().text}` : ""}`} onClick={openProjectContext} onKeyDown={dismissProjectContext}><Icon name="team" size={18} /></button>}</Show>
              <RemoteConnection />
              <button type="button" class="button button--ghost button--icon top-bar__utility" aria-label="Meetings" data-tooltip="Meetings" onClick={() => handleScreenJump(23, false)}><Icon name="audio-lines" size={18} /></button>
              <button type="button" class="button button--ghost button--icon top-bar__utility" aria-label="Live Control" data-tooltip="Live Control" onClick={openMacSetup}><Icon name="crosshair" size={18} /></button>
              <button type="button" class="button button--ghost button--icon top-bar__utility" aria-label="Voice & audio" data-tooltip="Voice & audio" onClick={() => handleScreenJump(56, false)}><Icon name="settings" size={18} /></button>
              <button type="button" class="button button--ghost button--icon top-bar__utility" aria-label="Quick settings" data-tooltip="Quick settings" onClick={() => handleScreenJump(6, false)}><Icon name="settings" size={18} /></button>
              <NotificationCenter onOpenSession={openSession} onOpenUsage={openUsage} />
              <Show when={reader.enabled()}><ReaderSwitch room={reader} /></Show>
            </>}>
                <span class="top-bar__settings-note">{activeDeviceName() ?? "This browser"}</span>
                <button type="button" class="top-bar__settings-close" aria-label="Close settings" data-tooltip="Close settings" onClick={closeSettings}><Icon name="close" size={18} /></button>
            </Show>}
          />
          <Show when={sessionStatusShown() && meeting.room()?.sessionID === state().activeSessionID && meeting.room()?.scope.deviceID === state().activeDeviceID}>
            <MeetingBar managedByHost meeting={meeting} activity={state().view?.id === meeting.room()?.sessionID ? activity()?.word : undefined} connected={canCreateSession()} generation={state().generation} />
          </Show>
        </>} opsNav={<Show when={!settingsVisible()}>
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
          <ScreenReviewBar
            reviewAt={reviewAt()}
            checked={reviewAt() !== undefined && review.checked().has(reviewAt()!)}
            onOpenIndex={openScreenIndex}
            saveError={review.saveError()} onToggleCheck={review.toggle}
            onStep={(screen) => handleScreenJump(screen, true)}
            onExit={() => {
              pendingHashScreen = undefined
              setComponentState(undefined)
              setMeetingScreen(undefined)
              setReviewAt(undefined)
              if (parseScreenHash(location.hash) !== undefined) {
                history.replaceState(history.state, "", `${location.pathname}${location.search}`)
              }
            }}
          />
        } workspaceClass={projectContext() ? "workspace workspace--project" : "workspace"} workspaceAside={<Show when={meetingScreen() === undefined && projectContext() && projectDocked() ? projectContext() : undefined}>{(context) => <aside ref={projectContextPanel} id="project-context-panel" class="project-desktop" tabindex="-1" hidden={projectCollapsed()} inert={projectCollapsed()} aria-label="Project context" onKeyDown={dismissProjectContext}>
          <div class="project-topbar"><For each={[state().activeSessionID]}>{() => {
                  const [identityOpen, setIdentityOpen] = createSignal(true)
                  const master = () => context().role === "master"
                  const role = () => master() ? "Master" : "Member"
                  return <>
                    <div class="project-heading">
                      <div class="project-heading__identity">
                        <h1>{master() ? context().detail.name : activeSession()?.title}</h1>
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
        </aside>}</Show>} companion={<Show when={meetingScreen() === undefined}>{teamPanel()}</Show>}>
            {teamWorkbench()}
            <Show when={reader.enabled()}><ReaderPanels room={reader}
              sessions={() => <SessionPanel project={sessionProject} onSelectSession={openSession} onNavigate={() => { if (phoneLayout()) reader.close("sessions") }} />}
              newChat={() => <NewSessionButton disabled={!canCreateSession()} onClick={() => openNewSession()} />} /></Show>
            <Show when={!conversationHidden() && interactionControlVisible(state().interaction) ? state().interaction : undefined}>{(interaction) =>
              <InteractionControl view={interaction()} inlinePreview={!interactionDocked()} machine={macMachine() ?? activeDeviceName()} missingCapabilities={missingMacCapabilities()} onOpenSettings={openSettingsUrl} onReveal={revealInteraction} onStop={remote.store.stopInteraction} onResume={remote.store.resumeInteraction} onRefresh={remote.store.refreshInteraction} onSteer={remote.store.steerInteraction} onPause={remote.store.pauseInteraction} onStopAction={remote.store.stopInteractionAction} />
            }</Show>
            <Show when={sessionStatusShown() && componentState() ? componentState() : undefined}>{(active) =>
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
                onOpenReview={openReview}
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
                  screensButton?.focus({ preventScroll: true })
                }}
              />
            }</Show>
            <div class="workspace__scroll" ref={scrollHost} onScroll={() => {
              if (!scrollHost || conversationHidden()) return
              const top = scrollHost.scrollTop
              if (scrollHost.scrollHeight - scrollHost.clientHeight - top <= 1) {
                lastPosition = undefined
                return
              }
              const bounds = scrollHost.getBoundingClientRect()
              const row = [...scrollHost.querySelectorAll<HTMLElement>(".transcript [data-message-id]")].find((candidate) => {
                const y = candidate.getBoundingClientRect().top
                return y >= bounds.top && y < bounds.bottom
              })
              lastPosition = { top, ...(row ? { key: row.dataset.messageId, offset: row.getBoundingClientRect().top - bounds.top } : {}) }
            }}>
              <Notices />
              <Show when={fullOpsShown()} fallback={
              <Show when={state().activeSessionID === undefined && !selected() && state().sessions.length === 0 &&
                (state().connection.kind === "loading" || state().connection.kind === "connecting")}
                fallback={<>
                  <RoutePanel active={!conversationHidden()} class="remote-conversation-view">
                    <Show when={!selectedLoading()} fallback={<LoadingPlaceholder kind="screen" label="Loading session…" />}>
                      <ConversationView reader={reader} active={!conversationHidden()} canCreateSession={canCreateSession()} onNewSession={openNewSession} onOpenSession={openSession} atelier={atelier} />
                    </Show>
                  </RoutePanel>
                  <Show when={view() === "/remote" && state().activeDeviceID === undefined}><DeviceNotice /></Show>
                  <RoutePanel active={meetingScreen() === undefined && view() === "/remote" && firstInventoryLoading()}><LoadingPlaceholder kind="screen" label="Gathering your Sessions…" /></RoutePanel>
                  <RoutePanel active={meetingScreen() === undefined && showNewSession()} landingView={atelier.view()} preserve={newSessionVisited()} onInteract={() => setNewSessionVisited(true)}><For each={showNewSession() || newSessionVisited() ? [state().activeDeviceID] : []}>{() => <NewSessionComposer view={atelier.view()} registerPaletteModel={registerPaletteModel} onOpenSession={openSession} workspaceID={originWorkspaceID()} repositoryRequired={remote.store.repositoryRequired} onCreated={openCreatedSession} onWorkspaceChange={setNewSessionWorkspaceID} />}</For></RoutePanel>
                  <RoutePanel active={meetingScreen() === undefined && view() === "/remote/session" && routeError() !== undefined}><p class="notice-strip" role="alert">{routeError()}</p></RoutePanel>
                  <RoutePanel active={meetingScreen() === undefined && view() === "/remote/session" && officeShown() && selected()}><OfficePresentation office={office} onSelectSession={openSession} /></RoutePanel>
                  <RoutePanel active={meetingScreen() === undefined && view() === "/remote/sessions"}>
                    <SessionsPage
                      project={sessionProject}
                      canCreateSession={canCreateSession()}
                      onNewSession={() => openNewSession()}
                      onNewWorkspaceSession={() => openNewSession("sessions")}
                      onSelectSession={openSession}
                    />
                  </RoutePanel>
                  <RoutePanel active={meetingScreen() === undefined && view() === "/remote/projects" && !projectsActive()}><Show when={routeError()} fallback={<LoadingPlaceholder kind="screen" label="Finding the Project’s machine…" />}><p class="notice-strip" role="alert">{routeError()} <Link to="/remote/projects">Back to Projects</Link></p></Show></RoutePanel>
                  <RoutePanel active={meetingScreen() === undefined && projectsActive()}><ProjectsPage data={projects} phoneLayout={phoneLayout()} active={projectsActive()} projectID={projectID()} onSelectProject={openProjectHome} team={() => state().team} onOpenTeam={openProjectTeam} onStopProjectTasks={stopProjectTasks} onRestartProjectTasks={restartProjectTasks} /></RoutePanel>
                  <RoutePanel active={meetingScreen() === undefined && view() === "/remote/workspaces"}><WorkspacesPage phoneLayout={phoneLayout()} onNewChat={openWorkspaceNewSession} onNewProject={openWorkspaceNewProject} /></RoutePanel>
                  <RoutePanel active={meetingScreen() === undefined && view() === "/remote/usage" && routeError() !== undefined}><p class="notice-strip" role="alert">{routeError()}</p></RoutePanel>
                  <RoutePanel active={meetingScreen() === undefined && usageActive()}><UsagePage active={usageActive()} screen={usageScreen()} projectKey={usageProject()} /></RoutePanel>
                  <RoutePanel active={meetingScreen() === undefined && view() === "/remote/settings"}><SettingsPage office={office} phoneLayout={phoneLayout()} target={settingsTarget()} binding={settingsBinding()} connect={paletteHandlers.connectProvider} dots={paletteHandlers.dotsConnection} onOpenSession={openSession} /></RoutePanel>
                  <RoutePanel active={meetingScreen() !== undefined}>
                    <MeetingScreenHost
                      variant="inline"
                      openScreen={meetingScreen()}
                      listenScreenEvents={false}
                      meeting={meeting}
                      connected={canCreateSession()}
                      generation={state().generation}
                      deviceID={state().activeDeviceID}
                      workspaceID={meetingWorkspaceID()}
                      onOpenSession={openSession}
                      onScreenChange={setMeetingScreen}
                      onClose={() => { setMeetingScreen(undefined); screensButton?.focus({ preventScroll: true }) }}
                    />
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
                  initialDetail={opsDetailTarget()}
                  workspaceLabel={atelier.view() === "board" ? "Board" : atelier.view() === "timeline" ? "Timeline" : "Focus"}
                  onBackToWorkspace={() => { setOpsView(undefined); setOpsDetailTarget(undefined) }}
                  data={() => state().team!}
                  currentSessionID={state().activeSessionID ?? ""}
                  now={Date.now}
                  connected={state().transport.kind === "open"}
                  connectionKey={`${state().activeDeviceID}:${state().generation}`}
                  projects={opsProjects()}
                  machines={opsMachines()}
                  activeMachineID={state().activeDeviceID}
                  openMachineMenu={openMachineMenu()}
                  onOpen={openFromTeam}
                  onOpenProject={(projectID) => { setOpsView(undefined); setOpsDetailTarget(undefined); openProjectHome(projectID || undefined) }}
                  onCancel={remote.store.cancelSubagent}
                  onViewShell={remote.store.teamShellOutput}
                  onKillShell={remote.store.killTeamShell}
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
            <Show when={view() === "/remote/sessions" && jumpSlot}>{(slot) => <SessionsTopAnchor slot={slot()} scroll={() => scrollHost} />}</Show>
            <Show when={meetingScreen() === undefined && !fullOpsShown() && composition().showComposer && !officeShown() && !newSessionOpen()}>
              <TodoPanel todos={state().todos} />
            </Show>
            <Show when={selected()}>
                <RoutePanel active={meetingScreen() === undefined && !managedChild() && !fullOpsShown() && view() !== "/remote/projects" && (view() !== "/remote/session" || ownsSessionRoute())} preserve class="composer-resident"><Composer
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
                <RoutePanel active={meetingScreen() === undefined && !fullOpsShown() && managedChild()} class="subagent-resident">
                  <SubagentBar
                    sessionID={state().activeSessionID ?? ""}
                    parentTitle={state().sessions.find((item) => item.id === childParentID())?.title ?? "Main session"}
                    agent={activeSession()?.agent ?? currentTask()?.agent} description={currentTask()?.description ?? activeSession()?.title}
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
            <Show when={!composerHostsFooter()}><StatusFooter session={footerSession()} onUsage={openUsagePage} onTeam={sessionStatusShown() ? openActivity : undefined} teamExpanded={teamOpen() && !teamClosing()} /></Show>
        </SharedWorkspaceFrame>
        </EvidenceContext.Provider>
        <ScreenIndexDialog
          open={screenIndexOpen()}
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
              sessionID={composerSessionID()}
              start={remote.store.startVoice}
              onChooseVoice={() => { setVoicePanelOpen(false); handleScreenJump(56, false) }}
              onUseText={() => { setVoicePanelOpen(false); focusComposerField() }}
            />
          </Modal>
        </Show>
        <Show when={macSetupOpen()}>
          <Modal label="Set up Live Control" returnFocus={macSetupReturn ?? document.body} onClose={() => setMacSetupOpen(false)}>
            <MacSetupPanel
              capabilities={macCapabilities()}
              features={{
                macControl: macCapabilities().accessibility !== undefined || macCapabilities().screenRecording !== undefined || interactionControlVisible(state().interaction),
                voice: voiceReadiness()?.enabled === true,
                chrome: macCapabilities().extensionAttended !== undefined,
              }}
              machine={macMachine() ?? activeDeviceName()}
              onRefresh={refreshMacCapabilities}
              onOpenSettings={openSettingsUrl}
              onOpenLiveControl={() => { setMacSetupOpen(false); ensureActiveSessionRoute(); revealInteraction(true) }}
            />
          </Modal>
        </Show>

        <ToastLayer sessionID={state().activeSessionID ?? composerSessionID()} onOpenSession={openSession} />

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
            }}><SessionPanel project={sessionProject} onSelectSession={openSession} onNavigate={closeNav} /></div>
            <aside class="sessions-drawer__rail" aria-label="Remote navigation">
              <SharedDestinations label="Workspace" items={destinations()} onNavigate={(item) => { closeNav(); void navigate({ href: item.href }) }} />
              <div class="sessions-drawer__host"><Icon name="server" size={16} /><span>Remote host</span><strong>{activeDeviceName()}</strong></div>
            </aside>
          </Modal>}
        </Show>

      </div>
    </Show>
  )
}

function VoiceConversationHost(props: {
  readonly sessionID: string | undefined
  readonly start: Parameters<typeof openRemoteVoice>[0]
  readonly onChooseVoice: () => void
  readonly onUseText: () => void
}): JSX.Element {
  const [voiceState, setVoiceState] = createSignal<VoiceSessionState>({ kind: "idle" })
  const voice = createVoiceSession({
    onState: setVoiceState,
    openAudio: (events, signal) => openVoiceAudio(events.frame, events.lost, events.playback, signal),
    openStream: (input, receive, signal) => openRemoteVoice(props.start, input, receive, signal),
    streamError: remoteVoiceError,
    refuse: async (provider, selection, sessionID, signal) => {
      const gateIssue = voiceGate(voiceReadiness())
      if (gateIssue) return gateIssue
      const connection = voiceConnection()
      if (!connection) return "This browser is not connected to a machine. Reconnect, then press Start again."
      const expectedProfile = selection.profile
      if (expectedProfile !== undefined && voiceReadiness()?.profile !== expectedProfile) return "The active voice profile changed before the microphone opened. Try again to confirm the new account."
      const verdict = await checkRemoteVoice(props.start, { sessionID, provider, clientEpoch: crypto.randomUUID(), ...selection, signal })
      if (voiceConnection()?.key !== connection.key) return "The connection changed while the voice route was being checked. Try again."
      if (expectedProfile !== undefined && voiceReadiness()?.profile !== expectedProfile) return "The active voice profile changed while the voice route was being checked. Try again to confirm the new account."
      return verdict
    },
  })
  createEffect(on(() => voiceConnection()?.key, () => voice.stop(), { defer: true }))
  onCleanup(() => voice.stop())
  const activeProvider = () => voicePreferences().provider
  const providerLabel = () => activeProvider() === "geminiLive" ? "Gemini Live" : "OpenAI Realtime"
  const voiceName = () => voicePreferences().voices[activeProvider()]
  const handleStart = () => {
    if (!props.sessionID) {
      setVoiceState({ kind: "error", message: "Open a session before starting voice conversation." })
      return
    }
    const plan = voiceChatPlan(voicePreferences(), voiceConnection()?.machine, voiceReadiness())
    if (plan.kind === "disabled") {
      setVoiceState({ kind: "error", message: plan.message })
      return
    }
    if (plan.kind === "local") {
      setVoiceState({ kind: "error", message: plan.message })
      props.onChooseVoice()
      return
    }
    const selection = voiceSelection(voicePreferences(), plan.provider)
    void voice.start(props.sessionID, plan.provider, plan.profile ? { ...selection, profile: plan.profile } : selection)
  }
  return (
    <VoiceConversationPanel
      provider={providerLabel()}
      voice={voiceName()}
      state={voiceState()}
      onMute={() => {
        const current = voiceState()
        if (current.kind === "live") voice.mute(!current.muted)
      }}
      onInterrupt={() => voice.interrupt()}
      onStart={handleStart}
      onEnd={() => voice.stop()}
      onChooseVoice={() => { voice.stop(); props.onChooseVoice() }}
      onUseText={() => { voice.stop(); props.onUseText() }}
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

/**
 * What the workspace has to say beyond the connection row: the last read or reconnect
 * notice, and the standing warning for a command whose outcome never settled. Both are
 * content of the working column, so neither changes the height of a declared app row.
 */
function Notices(): JSX.Element {
  const remote = useRemote()
  const state = () => remote.state()
  const unsettled = () => state().mutations.filter((mutation) =>
    mutation.state === "unknown" &&
    mutation.kind !== "prompt" && mutation.kind !== "command" && mutation.kind !== "skill" &&
    mutation.sessionID === state().activeSessionID).length
  return (
    <>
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
      <AnswerLinkNotice />
      <Show when={state().telemetryConsent.error}>
        {(error) => <p class="notice-strip notice-strip--warning" role="alert"><Icon name="alert" size={16} /><span class="notice-strip__body">{error()}</span></p>}
      </Show>
      <Show when={state().notice}>
        {(notice) => (
          <p class="notice-strip" role="status">
            <Icon name="alert" size={16} />
            <span class="notice-strip__body">{notice()}</span>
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
  return <span class="remote-connection" role="status" aria-label={status()?.body ?? label()} data-tooltip={status()?.body ?? label()}>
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
  return (
    <div ref={body} class="sessions-table__body" role="rowgroup" style={{ "block-size": `${rows.virtualizer.getTotalSize()}px` }}>
      <For each={rows.rendered()}>
        {(id) => {
          const row = rows.row(id)
          return <SessionSummaryRow project={props.project} session={byID().get(id)!} readOnly={props.readOnly} onSelectSession={props.onSelectSession} rowIndex={row.index() + 2} top={row.top()} measure={row.measure} />
        }}
      </For>
    </div>
  )
}

function SessionPin(props: { readonly session: SessionInfoView; readonly disabled?: boolean }): JSX.Element {
  const remote = useRemote()
  const [pending, setPending] = createSignal(false)
  const [error, setError] = createSignal("")
  const pinned = () => props.session.pinnedAt !== undefined
  const label = () => `${pinned() ? "Unpin" : "Pin"} ${props.session.title}`
  return <span class="session-pin">
    <button type="button" class="session-pin__button" aria-label={label()} data-tooltip={label()} aria-pressed={pinned()} disabled={props.disabled || pending()} onClick={async () => {
      setPending(true)
      setError("")
      const result = await remote.store.pinSession(props.session.id, !pinned())
      if (result.status !== "ok") setError(result.message)
      setPending(false)
    }}><Icon name="pin" size={16} /></button>
    <Show when={error()}>{(message) => <span role="alert" class="session-pin__error">{message()}</span>}</Show>
  </span>
}

function SessionDelete(props: { readonly session: SessionInfoView }): JSX.Element {
  const remote = useRemote()
  const [confirmOpen, setConfirmOpen] = createSignal(false)
  const [error, setError] = createSignal("")
  let trigger: HTMLButtonElement | undefined
  let closeDialog: (() => void) | undefined
  const offline = () => remote.state().transport.kind !== "open" || remote.state().connection.kind === "offline"
  const pending = () => remote.state().mutations.some((entry) => entry.kind === "remove" && entry.sessionID === props.session.id && entry.state === "sending")
  const label = () => pending() ? `Deleting ${props.session.title}…` : `Delete ${props.session.title}`
  const confirmDelete = async () => {
    if (pending() || offline()) return
    setError("")
    const result = await remote.store.deleteSession(props.session.id)
    if (result.status === "ok") {
      closeDialog?.()
      return
    }
    setError(result.message)
  }
  return <span class="session-delete">
    <button
      ref={trigger}
      type="button"
      class="session-pin__button"
      aria-label={label()}
      aria-busy={pending() || undefined}
      data-tooltip={pending() ? "Deleting…" : "Delete session"}
      disabled={offline() || pending()}
      onClick={() => { setError(""); setConfirmOpen(true) }}
    >
      <Icon name="trash" size={16} />
    </button>
    <Show when={confirmOpen()}>
      <Modal
        class="overlay--confirm"
        label="Delete Session"
        returnFocus={trigger!}
        onClose={() => setConfirmOpen(false)}
        requestClose={(close) => { closeDialog = close }}
      >
        <p>Delete <strong>{props.session.title}</strong> permanently? This stops any running turn and deletes the Session and its history. It cannot be undone.</p>
        <Show when={error()}>{(message) => <p role="alert" class="session-pin__error">{message()}</p>}</Show>
        <div class="device-cleanup-actions">
          <button type="button" class="button button--secondary" onClick={() => closeDialog?.()}>Cancel</button>
          <button type="button" class="button button--danger" aria-busy={pending() || undefined} disabled={offline() || pending()} onClick={() => void confirmDelete()}>{pending() ? "Deleting…" : "Delete Session"}</button>
        </div>
      </Modal>
    </Show>
  </span>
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
      <span class="session-row__identity"><span class="session-row__name">{props.session.title}</span><Show when={props.session.directory}><span class="session-row__workspace">{sessionProjectLabel(props.session)}</span></Show></span>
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
  readonly rowIndex: number
  readonly top: number
  readonly measure: (element: HTMLElement) => void
}): JSX.Element {
  const remote = useRemote()
  const summary = () => summarizeSession(props.session, remote.state().view, props.project(props.session.id))
  const chips = () => sessionChips(props.session, remote.state().view, props.project(props.session.id))
  const statusChips = () => chips().filter((chip) => chip.origin === undefined)
  const originChips = () => chips().filter((chip) => chip.origin !== undefined)
  return (
    <div class="sessions-table__row" role="row" aria-rowindex={props.rowIndex} data-session-id={props.session.id} data-index={props.rowIndex - 2} style={{ "inset-block-start": `${props.top}px` }} ref={props.measure}>
      <span class="sessions-table__title" role="cell">
        <button
          type="button"
          class="sessions-table__select"
          disabled={props.readOnly}
          onClick={() => props.onSelectSession(props.session.id)}
        >
          <Show when={props.session.running === true}>
            <span class="live-dot" aria-hidden="true" />
          </Show>
          <span class="sessions-table__name">{props.session.title}</span>
          <AttentionMark show={sessionNeedsAttention(props.session, remote.state().view)} />
        </button>
      </span>
      <span class="sessions-table__status" role="cell">
        <For each={statusChips().filter((chip, index) => index === 0 || chip.label.startsWith("review ") || chip.label.startsWith("Master · ") || chip.label.startsWith("Member · "))}>{(chip) => <Chip label={chip.label} tone={chip.tone} />}</For>
        <Show when={statusChips().length === 0}><Chip label="Idle" tone="neutral" /></Show>
        <For each={originChips()}>{(chip) => <span class="chip" data-origin={chip.origin}>{chip.label}</span>}</For>
      </span>
      <span class="sessions-table__updated" role="cell">
        {summary().updatedAt === undefined ? "No update time" : new Date(props.session.updatedAt).toLocaleDateString(undefined, { month: "short", day: "numeric" })}
      </span>
      <span class="sessions-table__pin" role="cell">
        <SessionPin session={props.session} disabled={props.readOnly} />
        <SessionDelete session={props.session} />
        <SessionManageActions session={props.session} disabled={props.readOnly} manageOnly />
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

function NoSessionsState(): JSX.Element {
  const remote = useRemote()
  const state = () => remote.state()
  const availability = () => sessionAvailabilityView(state().connection, state().sessions.length, state().sessionListStatus, {
    filtered: state().sessionQuery !== "" || state().sessionFilter !== "all",
    inventoryFailed: state().sessionGroups.length === 0 && state().carouselStatus === "error",
    hasUnlistedSessions: visibleCarouselSessions(state().carouselSessions, state().sessions).length > 0,
  })
  return (
    <div class="empty" role="status">
      <p class="empty__title">{availability()?.title ?? (state().sessionQuery || state().sessionFilter !== "all" ? "Nothing matches that filter." : "No Sessions yet")}</p>
      <p>{availability()?.body ?? (state().sessionQuery || state().sessionFilter !== "all" ? "Try fewer words or another status." : "Start YCoding in a project folder on this machine and it shows up here.")}</p>
      <Show when={availability()?.note}>{(note) => <p class="panel__note">{note()}</p>}</Show>
      <Show when={availability()?.retryable}><button type="button" class="button button--secondary" disabled={state().transport.kind !== "open"} onClick={() => remote.store.refreshSessions()}>Refresh sessions</button></Show>
    </div>
  )
}

function selectedTranscript(state: RemoteStoreState) {
  return transcriptPresentation({
    sessionID: state.activeSessionID,
    live: state.live,
    transport: state.transport.kind,
    connection: state.connection.kind,
    messages: state.view?.id === state.activeSessionID ? state.view?.messages.length ?? 0 : 0,
  })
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
    const result = routeIntelligentScreen(screen, conversation as unknown as JumpElement)
    if (!result.matched) setAnswerNotice(result.fallback)
  }))
  const sessionID = () => state().activeSessionID ?? ""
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
  createEffect(on(decisionScope, () => setCollapsedKey(undefined)))
  createEffect(() => {
    setCollapsedKey((value) => nextCollapsedKey(value, decisions()))
  })
  const collapseDock = () => {
    const current = decisions()[0]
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
    window.addEventListener("keydown", onKeyDown)
    window.addEventListener("ycoding:collapse-decision-dock", onCollapse)
    window.addEventListener("ycoding:reopen-decision-dock", onReopen)
    onCleanup(() => {
      window.removeEventListener("keydown", onKeyDown)
      window.removeEventListener("ycoding:collapse-decision-dock", onCollapse)
      window.removeEventListener("ycoding:reopen-decision-dock", onReopen)
    })
  })
  const docked = createMemo(() => {
    const first = decisions()[0]
    if (first === undefined || sessionView() !== "focus" || collapsedKey() === first.key) return []
    return [first]
  })
  const collapsed = () => {
    const first = decisions()[0]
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
        <Show when={messages().length > 0} fallback={
          <Show when={selectedTranscript(state()).state === "empty"} fallback={<TranscriptState presentation={selectedTranscript(state())} />}>
            <section class="landing landing__body session-overview" data-transcript-state="empty" aria-label="No messages yet">
              <WorkspaceOverview selected view={sessionView()} onOpenSession={props.onOpenSession} />
            </section>
          </Show>
        }>
          <Show when={sessionView() === "focus"} fallback={
            <SessionBoard reader={props.reader} mode={sessionView() === "timeline" ? "timeline" : "board"} sessionID={sessionID()} zoom={memory().zoom} onZoom={(zoom) => remember({ zoom })}
              scrollTop={(mode) => memory().scroll[mode]} decisions={decisions()} renderDecision={decisionCard}
              onOpenUnit={openUnit} onOpenSession={props.onOpenSession} onOpenTeam={() => window.dispatchEvent(new CustomEvent("ycoding:open-companion", { detail: "running" }))} returned={returned()} onReturned={() => setReturned(undefined)} />
          }>
            <TranscriptNavigation messages={messages} decisions={view()?.guardrailDecisions} active={props.active} waiting={decisions().length > 0} position={memory().anchor} onPositioned={() => remember({ anchor: undefined })} />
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

function OfficePresentation(props: { readonly office: OfficeSettingsStore; readonly onSelectSession: (sessionID: string) => void }): JSX.Element {
  const remote = useRemote()
  onMount(() => remote.store.watchFamilyActivity(true))
  onCleanup(() => remote.store.watchFamilyActivity(false))
  const snapshot = createMemo(() => projectOffice(officeInputFromRemote(remote.state()), props.office.preferences()))
  const requestCount = () => {
    const state = remote.state()
    return state.view?.id === state.activeSessionID ? state.view?.requests.length ?? 0 : 0
  }
  const showRequests = () => {
    props.office.present("conversation")
    requestAnimationFrame(() => {
      const target = document.getElementById("pending-requests")
      target?.scrollIntoView({ block: "start" })
      target?.focus()
    })
  }
  return (
    <OfficeWorkspace
      snapshot={snapshot()}
      preferences={props.office.preferences()}
      renderKey={`${props.office.preferences().quality}:${props.office.generation()}`}
      requestCount={requestCount()}
      onSelectSession={props.onSelectSession}
      onNormalView={() => props.office.present("conversation")}
      onShowRequests={showRequests}
      onLoadMoreTeam={() => void remote.store.loadMoreTeam()}
    />
  )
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
  const cached = () => cachedSessionsView(remote.state().connection, remote.state().sessions.length)
  const workspaceTitle = () => {
    const selected = remote.state().selectedWorkspaceID
    return selected === undefined ? "Sessions" : workspaceLabels(remote.state().sessionGroups).get(selected) ?? "Sessions"
  }
  return (
    <div class="sessions-page" ref={feed}>
      <div class="page-head"><div><h1 class="page-head__title">Sessions</h1><p class="page-head__support">Pick up where you left off.</p></div><NewSessionButton labeled disabled={!props.canCreateSession} onClick={props.onNewSession} /></div>
      <RunningSessions sessions={visibleCarouselSessions(remote.state().carouselSessions, sessions())} loading={remote.state().carouselStatus === "loading"} onSelectSession={props.onSelectSession} />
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
            <div class="sessions-page__toolbar">
              <div class="sessions-page__heading">
                <h2 id="sessions-page-title" class="sessions-page__title">{workspaceTitle()}</h2>
                <span class="chip sessions-page__count">{advertisedCount(sessions().length)} loaded</span>
              </div>
              <NewSessionButton secondary workspace={remote.state().selectedWorkspaceID === undefined ? undefined : workspaceTitle()} disabled={!props.canCreateSession} onClick={props.onNewWorkspaceSession} />
            </div>
            <div class="sessions-page__find">
              <div class="sessions-page__workspace-select">
                <WorkspaceSelector />
              </div>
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
            <div class="session-filters" role="group" aria-label="Session status">
              <For each={["all", "waiting", "running", "idle"] as const}>
                {(value) => (
                  <button
                    type="button"
                    class={`session-filters__option${remote.state().sessionFilter === value ? " session-filters__option--active" : ""}`}
                    aria-pressed={remote.state().sessionFilter === value}
                    disabled={remote.state().transport.kind !== "open" || cached() !== undefined}
                    onClick={() => remote.store.searchSessions(remote.state().sessionQuery, value)}
                  >
                    {value[0]?.toUpperCase()}{value.slice(1)} ({value === "all" ? sessions().length : sessions().filter((session) => value === "waiting" ? sessionNeedsAttention(session, remote.state().view) : value === "running" ? !sessionNeedsAttention(session, remote.state().view) && session.running === true : !sessionNeedsAttention(session, remote.state().view) && session.running !== true).length})
                  </button>
                )}
              </For>
            </div>
            <p class="panel__note">Showing {sessions().length} loaded · {sessions().filter((session) => session.pinnedAt !== undefined).length} pinned</p>
            <Show when={remote.state().sessionHasNext}><button type="button" class="button button--secondary button--small" disabled={remote.state().sessionPaginationLoading || remote.state().sessionListStatus !== "ready"} onClick={() => void remote.store.nextSessionsPage()}>Load older Sessions</button></Show>
            <Show when={remote.state().sessionListNotice}>{(notice) => <p class="panel__note" role="status" aria-label="Session list status">{notice()}</p>}</Show>
            <Show when={sessions().length > 0} fallback={
              <Show when={remote.state().sessionListStatus === "loading"} fallback={<NoSessionsState />}>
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
                <div class="sessions-table" role="table" aria-label="Sessions" aria-rowcount={sessions().length + 1}>
                  <div class="sessions-table__head" role="row" aria-rowindex={1}>
                    <span role="columnheader">Title</span>
                    <span role="columnheader">Status</span>
                    <span role="columnheader">Updated</span>
                    <span role="columnheader" class="visually-hidden">Pin</span>
                  </div>
                  <SessionTableRows
                    project={props.project}
                    onVirtualizer={(rows) => { feedRows = rows }}
                    sessions={sessions()}
                    readOnly={cached() !== undefined || remote.state().sessionRowsStale === true}
                    onSelectSession={props.onSelectSession}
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
