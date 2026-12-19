import { isSessionID, noticeSequence } from "@ycoding-ai/remote"
import { VoiceAudioDialog } from "./voice-audio-settings"
import { setVoiceConnection, setVoiceReadiness, voiceUnreadable } from "../voice-preference"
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
import { BrandMark, ThemeToggle } from "../../ui/site"
import { isAlertDeviceID, readSessionSearch, sessionSearch } from "../alert"
import { AnswerLinkNotice, connectAnswers } from "./intelligent/answer-link"
import { useRemote } from "../context"
import { voiceScope } from "../voice-session"
import { createMeetingWorkspace, meetingUnreadable, readMeetingReadiness, readVoiceReadiness, setMeetingReadiness } from "../meeting"
import { MeetingBar } from "./meeting"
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
import type { RemoteStoreState, SessionInfoView } from "../store"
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
import { NewSessionButton, NewSessionComposer } from "./new-session"
import { ProviderConnect } from "./provider-connect"
import { DotsConnection } from "./dots-connection"
import type { CatalogTarget } from "../catalog"
import { ProjectsPage, ProjectPanel, ProjectsDialogs, ProjectStatus, ProjectFreshness, createProjectsData } from "./projects"
import { WorkspacesPage } from "./workspaces"
import { liveCounts, projectOf } from "../coordination"
import { UsagePage } from "./usage"
import {
  AccountSettings,
  AppSettings,
  LatencySettings,
  AppearanceSettings,
  DeviceSettings,
  ExternalNotificationSettings,
  MachineSettings,
  NotificationSettings,
  VoiceSettings,
  PermissionSettings,
  OfficeSettings,
  moveRadio,
} from "./settings"
import { RequestCard } from "./conversation"
import { FileChangeCard } from "./file-change-card"
import { ReviewBox, ReviewItemCard } from "./review-box"
import { PresenceList } from "./presence-list"
import { TranscriptNavigation, type TranscriptPosition } from "./transcript-nav"
import { ATELIER_PANEL_ID, ATELIER_VIEWS, atelierTabID, createAtelierView, plainShortcutBlocked, runAtelierShortcut, runComposerShortcut, type AtelierView, type AtelierViewStore } from "./atelier-view"
import { AtelierViewTabs } from "./board"
import { SessionBoard } from "./session-board"
import { EvidenceContext } from "./evidence-context"
import { CompanionPanel, createReadingRoom, ReaderPanels, ReaderSwitch, type ReadingRoom } from "./reading-room"
import { JumpControls, jumpBehavior } from "./transcript-rail"
import { NotificationCenter, ToastLayer } from "./notifications"
import { TodoPanel } from "./todo-panel"
import { RunningSessions } from "./running-sessions"
import { LoadingPlaceholder } from "./loading"
import { SubagentBar, TeamAnswerForm } from "./subagent-bar"
import { createRowVirtualizer, sameKeys, scrollParent } from "./virtual-rows"
import { RunningExecution, TeamView } from "./team-view"
import { isDeferredQuestion } from "./team-model"
import { createSwarmExecution } from "./team-children"
import { interactionControlVisible } from "../interaction-control"
import { InteractionControl, InteractionPreview } from "./interaction-control"
import { ManagementIndex, SharedCompanionSurface, SharedContextBreakdownPanel, SharedDestinations, SharedWorkspaceFrame, WORKSPACE_DESTINATIONS, type SharedDestination } from "./shared-workspace"
import { McpApp } from "./mcp-app"
import "./top-bar.css"
import "./management-pages.css"
import type { OpenMcpApp } from "./mcp-app-result"
import { SessionStatusDetails } from "./status-bar"
import { StatusFooter, StatusFooterTail } from "./status-footer"
import { sessionActivity, sessionCostText } from "./status-footer-model"
import { isManagedSubagent, siblingTargets } from "./team-model"
import {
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
  type RemoteView,
} from "./shell-model"


export function RemoteShell(props: { readonly path: () => string }): JSX.Element {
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
  const viewClass = () => view() === "/remote" || view() === "/remote/session" ? "conversation" : view().slice("/remote/".length)
  const entry = () => remoteEntryView(accountReadState({ connection: state().connection, owner: state().owner }))
  const canCreateSession = () => state().connection.kind === "connected" && state().transport.kind === "open"
  const meeting = createMeetingWorkspace(remote.store.link, () => canCreateSession() ? remote.scope() : undefined)
  createEffect(on(remote.select(current => current.activeDeviceID), meeting.clear, { defer: true }))
  const readinessTarget = createMemo(() => {
    const scope = canCreateSession() ? remote.scope() : undefined
    const workspaceID = state().selectedSessionInfo?.workspaceID ?? state().selectedWorkspaceID ?? newSessionWorkspaceID()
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
  const conversationHidden = () => view() !== "/remote/session" || !ownsSessionRoute() || routeError() !== undefined || (officeShown() && selected())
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
  const newChatShortcut = (event: KeyboardEvent) => {
    if (!(event.metaKey || event.ctrlKey) || event.altKey || event.shiftKey || event.isComposing) return
    if (event.key.toLowerCase() !== "n") return
    if (!canCreateSession()) return
    event.preventDefault()
    openNewSession()
  }
  document.addEventListener("keydown", newChatShortcut)
  onCleanup(() => document.removeEventListener("keydown", newChatShortcut))
  const viewShortcut = (event: KeyboardEvent) => {
    if (!sessionStatusShown() || officeShown() || document.querySelector("dialog[open]")) return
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
    if (!teamOpen() || team?.status !== "ready") { loadedControlsRoot = undefined; return }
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
  const showTeam = (focusTab: boolean) => {
    if (!teamOpen()) companionTrigger = document.activeElement instanceof HTMLElement && document.activeElement !== document.body ? document.activeElement : document.querySelector<HTMLElement>(".app-header__team") ?? undefined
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
    onOpenSideChat={openFromTeam} onCreateSideChat={remote.store.createSideChat} onLoadOlderSideChats={remote.store.loadMoreSideChats} swarm={swarm.execution} swarmReadStatus={swarm.status} />
  </>
  const contextWindow = () => state().view?.contextWindow
  const companionSummary = () => sessionCompanionSummary(state().view, activeSession()?.model)
  const approvalPending = () => state().mutations.some((entry) => entry.sessionID === state().view?.id && entry.kind === "autonomy" && entry.state === "sending" && entry.input.permissions !== undefined)
  const executionPending = () => state().mutations.some((entry) => entry.sessionID === state().view?.id && entry.kind === "autonomy" && entry.state === "sending" && entry.input.execution !== undefined)
  const goalLabel = () => state().view?.autonomy === undefined ? "Not received" : state().view?.autonomy?.goal?.status === "active" ? "Active" : state().view?.autonomy?.goal ? "Stopped" : "Off"
  const teamContent = () => <SharedCompanionSurface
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
    changesContent={<>
      <h2 class="companion__heading">Changes</h2>
      <Show when={state().view?.capturedChanges?.length} fallback={<p class="companion__note">No captured changes reported for this Session.</p>}><FileChangeCard inCompanion files={() => state().view?.capturedChanges ?? []} /></Show>
      <p class="companion__note">Machine-local Git changes are managed on the enrolled machine.</p>
    </>}
    contextContent={<SharedContextBreakdownPanel used={companionSummary()?.contextUsed} capacity={companionSummary()?.contextCapacity} label={companionSummary()?.contextLabel} staleReason={companionSummary()?.contextProvenance} fraction={companionSummary()?.contextFraction} remaining={contextWindow() ? Math.max(0, contextWindow()!.limit - contextWindow()!.used) : undefined} stepDiagnostics={contextWindow()?.stepDiagnostics} modelLabel={contextWindow() ? `${contextWindow()!.model.providerID} · ${contextWindow()!.model.id}` : undefined} nearLimit={contextWindow() ? contextWindow()!.used / contextWindow()!.limit >= 0.88 : false} breakdown={contextWindow()?.breakdown} contextMessagesLabel="Loaded transcript messages" contextMessages={state().view === undefined ? undefined : transcriptContextMessages(state().view!.messages)} onOpenUsage={() => { const deviceID = state().activeDeviceID; if (deviceID) openUsage(deviceID); else void navigate({ to: "/remote/usage" }) }} onCompact={() => void remote.store.compactSession()} compactDisabled={!canCreateSession() || managedChild()} />} />

  const teamShown = () => teamVisible() && view() === "/remote/session" && state().team !== undefined && selected() && ownsSessionDevice() && ownsSessionRoute()
  const teamClass = () => `team-control__panel${teamEntering() ? " team-control--entering" : ""}${!teamOpen() ? " team-control--exiting" : ""}`
  const teamPanel = () => <Show when={teamShown() && phoneLayout()}>
    <aside id="session-companion-panel" ref={teamLayer} class={teamClass()} aria-label="Session companion" aria-hidden={!teamOpen() ? "true" : undefined} inert={!teamOpen()}>
      {teamContent()}
    </aside>
  </Show>
  const teamWorkbench = () => <Show when={teamShown() && !phoneLayout()}>
    <CompanionPanel room={reader} open={teamOpen()} class={teamClass()} ref={(element) => { teamLayer = element }} onClose={closeTeam}>{teamContent()}</CompanionPanel>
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

  return (
    <Show when={entry() === "workspace"} fallback={<SignInScreen />}>
      <div ref={bindKeyboardChrome} class={`app app--${viewClass()}${view() === "/remote/session" && selected() && ownsSessionDevice() ? " app--selected" : view() === "/remote" ? " app--empty" : ""}${view() === "/remote/session" && managedChild() ? " app--managed-child" : ""}${view() === "/remote/session" && selectedLoading() ? " app--selected-loading" : ""}${officeShown() ? " app--office" : ""}${showNewSession() ? " app--new-session" : ""}${teamOpen() && view() === "/remote/session" && selected() ? " app--team-open" : ""}`}>
        <a class="skip-link" href="#remote-main">Skip to content</a>
        <EvidenceContext.Provider value={reader.evidence}>
        <SharedWorkspaceFrame topBar={<>
          <AtelierTopBar
            switcher={{ expanded: navOpen() && !navClosing(), attention: navigationAttention().sessions, repository: switcherRepository(), title: switcherTitle(), ref: (element) => { workspaceNavTrigger = element }, onOpen: openSessionsNavigation }}
            middle={<Show when={sessionStatusShown()}><Show when={!officeShown()}><AtelierViewTabs value={atelier.view()} onChange={atelier.set} /></Show><Show when={!phoneLayout() && office.presentation() === "office"}><PresentationSwitch value={office.presentation()} attention={(state().view?.requests.length ?? 0) > 0} onChange={office.present} /></Show><Show when={reviewView()?.items.length}>{(count) => <button type="button" class="top-bar__review" aria-label="Open Review" onClick={openReview}>review {count()}</button>}</Show></Show>}
            actions={<>
              <Show when={activity()}>{(current) => <span class="top-bar__activity" data-tone={current().tone} role="status"><span class="top-bar__activity-dot" aria-hidden="true" />{current().word}</span>}</Show>
              <Show when={sessionCost()}>{(cost) => <span class="top-bar__cost" aria-label={`Session cost ${cost()}`}>{cost()}</span>}</Show>
              <Show when={sessionStatusShown() ? companionSummary() : undefined}>{(summary) => <Show when={summary().executionLabel}>{(execution) => <button type="button" class="top-bar__mode" data-execution={summary().execution} aria-label={`${summary().autonomyLabel ?? "Approval: Unknown"} · Execution: ${execution()}`} data-tooltip={`${summary().autonomyLabel ?? "Approval: Unknown"} · Execution: ${execution()}`} aria-controls="session-companion-panel" aria-expanded={teamOpen() && companionTab() === "activity"} onClick={() => { setCompanionTab("activity"); openTeam() }}><Show when={reader.enabled() && phoneLayout()} fallback={execution().toLowerCase()}><Icon name="shield" size={18} /></Show></button>}</Show>}</Show>
              <Show when={projectContext()}>{(context) => <button ref={projectContextTrigger} type="button" class="button button--ghost button--icon project-context-toggle" aria-label="Project" data-tooltip="Project" aria-expanded={projectOpen()} aria-controls={projectDocked() && projectSheet() === undefined ? "project-context-panel" : undefined} aria-haspopup={projectDocked() && projectSheet() === undefined ? undefined : "dialog"} data-stale={projects.freshness().stale} aria-description={`${liveCounts(context().detail).waiting} waiting${projects.freshness().stale ? ` · ${projects.freshness().text}` : ""}`} onClick={openProjectContext} onKeyDown={dismissProjectContext}><Icon name="team" size={18} /></button>}</Show>
              <RemoteConnection />
              <VoiceAudioDialog />
              <CommandPalette view={view()} canCreateSession={canCreateSession()} sessionSelected={paletteSessionSelected()} managedChild={managedChild()} workspaceID={newSessionWorkspaceID()} modelBinding={paletteModel()} hasTeam={sessionStatusShown()} atelierView={sessionStatusShown() && !officeShown() ? atelier.view() : undefined} handlers={{ ...paletteHandlers, openTeam }} />
              <NotificationCenter onOpenSession={openSession} onOpenUsage={openUsage} />
              <Show when={reader.enabled()}><ReaderSwitch room={reader} /></Show>
            </>}
          />
          <Show when={sessionStatusShown() && meeting.room()?.sessionID === state().activeSessionID && meeting.room()?.scope.deviceID === state().activeDeviceID}>
            <MeetingBar meeting={meeting} activity={state().view?.id === meeting.room()?.sessionID ? activity()?.word : undefined} connected={canCreateSession()} generation={state().generation} />
          </Show>
        </>} workspaceClass={projectContext() ? "workspace workspace--project" : "workspace"} workspaceAside={<Show when={projectContext() && projectDocked() ? projectContext() : undefined}>{(context) => <aside ref={projectContextPanel} id="project-context-panel" class="project-desktop" tabindex="-1" hidden={projectCollapsed()} inert={projectCollapsed()} aria-label="Project context" onKeyDown={dismissProjectContext}>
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
        </aside>}</Show>} companion={teamPanel()}>
            {teamWorkbench()}
            <Show when={reader.enabled()}><ReaderPanels room={reader}
              sessions={() => <SessionPanel project={sessionProject} onSelectSession={openSession} onNavigate={() => { if (phoneLayout()) reader.close("sessions") }} />}
              newChat={() => <NewSessionButton disabled={!canCreateSession()} onClick={() => openNewSession()} />} /></Show>
            <Show when={!conversationHidden() && interactionControlVisible(state().interaction) ? state().interaction : undefined}>{(interaction) =>
              <InteractionControl view={interaction()} inlinePreview={!interactionDocked()} machine={activeDeviceName()} onReveal={revealInteraction} onStop={remote.store.stopInteraction} onResume={remote.store.resumeInteraction} onRefresh={remote.store.refreshInteraction} onSteer={remote.store.steerInteraction} onPause={remote.store.pauseInteraction} onStopAction={remote.store.stopInteractionAction} />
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
              <Show when={state().activeSessionID === undefined && !selected() && state().sessions.length === 0 &&
                (state().connection.kind === "loading" || state().connection.kind === "connecting")}
                fallback={<>
                  <RoutePanel active={!conversationHidden()} class="remote-conversation-view">
                    <Show when={!selectedLoading()} fallback={<LoadingPlaceholder kind="screen" label="Loading session…" />}>
                      <ConversationView reader={reader} active={!conversationHidden()} canCreateSession={canCreateSession()} onNewSession={openNewSession} onOpenSession={openSession} atelier={atelier} />
                    </Show>
                  </RoutePanel>
                  <Show when={view() === "/remote" && state().activeDeviceID === undefined}><DeviceNotice /></Show>
                  <RoutePanel active={view() === "/remote" && firstInventoryLoading()}><LoadingPlaceholder kind="screen" label="Gathering your Sessions…" /></RoutePanel>
                  <RoutePanel active={view() === "/remote" && showNewSession()} preserve={newSessionVisited()} onInteract={() => setNewSessionVisited(true)}><For each={showNewSession() || newSessionVisited() ? [state().activeDeviceID] : []}>{() => <NewSessionComposer registerPaletteModel={registerPaletteModel} onOpenSession={openSession} workspaceID={originWorkspaceID()} repositoryRequired={remote.store.repositoryRequired} onCreated={openCreatedSession} onWorkspaceChange={setNewSessionWorkspaceID} />}</For></RoutePanel>
                  <RoutePanel active={view() === "/remote/session" && routeError() !== undefined}><p class="notice-strip" role="alert">{routeError()}</p></RoutePanel>
                  <RoutePanel active={view() === "/remote/session" && officeShown() && selected()}><OfficePresentation office={office} onSelectSession={openSession} /></RoutePanel>
                  <RoutePanel active={view() === "/remote/sessions"}>
                    <SessionsPage
                      project={sessionProject}
                      canCreateSession={canCreateSession()}
                      onNewSession={() => openNewSession()}
                      onNewWorkspaceSession={() => openNewSession("sessions")}
                      onSelectSession={openSession}
                    />
                  </RoutePanel>
                  <RoutePanel active={view() === "/remote/projects" && !projectsActive()}><Show when={routeError()} fallback={<LoadingPlaceholder kind="screen" label="Finding the Project’s machine…" />}><p class="notice-strip" role="alert">{routeError()} <Link to="/remote/projects">Back to Projects</Link></p></Show></RoutePanel>
                  <RoutePanel active={projectsActive()}><ProjectsPage data={projects} phoneLayout={phoneLayout()} active={projectsActive()} projectID={projectID()} onSelectProject={openProjectHome} /></RoutePanel>
                  <RoutePanel active={view() === "/remote/workspaces"}><WorkspacesPage phoneLayout={phoneLayout()} onNewChat={openWorkspaceNewSession} /></RoutePanel>
                  <RoutePanel active={view() === "/remote/usage" && routeError() !== undefined}><p class="notice-strip" role="alert">{routeError()}</p></RoutePanel>
                  <RoutePanel active={usageActive()}><UsagePage active={usageActive()} /></RoutePanel>
                  <RoutePanel active={view() === "/remote/settings"}><SettingsPage office={office} phoneLayout={phoneLayout()} /></RoutePanel>
                </>}>
                <LoadingPlaceholder kind="screen" label="Checking account and connecting to machine…" />
                <Show when={view() === "/remote/settings"}>
                  <div class="pane settings"><AccountSettings /></div>
                </Show>
              </Show>
              <div class="conversation-metadata" ref={setComposerMetadataMount} />
            </div>
            <div class="conversation-jump-slot" ref={jumpSlot} />
            <Show when={view() === "/remote/sessions" && jumpSlot}>{(slot) => <SessionsTopAnchor slot={slot()} scroll={() => scrollHost} />}</Show>
            <Show when={composition().showComposer && !officeShown() && !newSessionOpen()}>
              <TodoPanel todos={state().todos} />
            </Show>
            <Show when={selected()}>
                <RoutePanel active={!managedChild() && view() !== "/remote/projects" && (view() !== "/remote/session" || ownsSessionRoute())} preserve class="composer-resident"><Composer
                  footer={composerHostsFooter() ? <StatusFooterTail context={false} onUsage={openUsagePage} onTeam={openActivity} teamExpanded={teamOpen() && !teamClosing()} /> : undefined}
                  glow={composerHostsFooter() && !conversationHidden()}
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
                <RoutePanel active={managedChild()} class="subagent-resident">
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

function RoutePanel(props: { readonly active: boolean; readonly preserve?: boolean; readonly class?: string; readonly onInteract?: () => void; readonly children: JSX.Element }): JSX.Element {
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
  return <Show when={mounted()}><div ref={host} onFocusIn={props.onInteract} onPointerDown={props.onInteract} onInput={props.onInteract} onDrop={props.onInteract} class={`route-panel route-panel--${phase()}${props.class ? ` ${props.class}` : ""}`} aria-hidden={props.active ? undefined : "true"} inert={!props.active}>{props.children}</div></Show>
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
      <header class="sign-in__bar">
        <Link to="/" reloadDocument class="brand" data-tooltip="YCoding home">
          <BrandMark compact />
        </Link>
        <ThemeToggle />
      </header>
      <div class="sign-in__workspace">
      <div class="sign-in__panel">
        <div class="sign-in__head">
          <p class="sign-in__kicker">Remote access</p>
          <h1 class="sign-in__title">Sign in to your workspace</h1>
          <p class="sign-in__lede">
            Continue the sessions running on your machines. The workspace reaches only the machines enrolled to
            the account you sign in with.
          </p>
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
        <div class="sign-in__or" aria-hidden="true"><span>or</span></div>
        <form class="field" onSubmit={(event) => void signInWithKey(event)}>
          <label class="field__label" for="remote-access-key">Access key</label>
          <input id="remote-access-key" class="input" value={accessKey()} onInput={(event) => setAccessKey(event.currentTarget.value)}
            autocomplete="off" spellcheck={false} autocapitalize="characters" aria-invalid={keyError() ? "true" : undefined} />
          <Show when={keyError()}><p class="sign-in__error" role="alert"><Icon name="alert" size={16} /><span>{keyError()}</span></p></Show>
          <button type="submit" class="button button--secondary sign-in__provider" disabled={keyBusy()}>{keyBusy() ? "Signing in…" : "Sign in"}</button>
        </form>
      </div>
      <aside class="sign-in__trust" aria-label="Remote access details">
        <h2><Icon name="shield" size={16} />Remote access</h2>
        <div><strong>Enrolled machines</strong><p>Sign in with the account that owns the machine you want to reach.</p></div>
        <div><strong>Where work runs</strong><p>The connected machine runs tools and keeps your Sessions. This browser displays their progress.</p></div>
        <Link to="/docs/usage/remote" reloadDocument class="text-link">How remote access works</Link>
      </aside>
      </div>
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
    : sessionAvailabilityView(state().connection, state().sessions.length, state().sessionListStatus)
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
      <div class="pane conversation-pane" id={ATELIER_PANEL_ID} role="tabpanel" aria-labelledby={atelierTabID(sessionView())} data-session-view={sessionView()} style={{ "--view-shift": String(viewShift()) }}>
        <Show when={messages().length > 0} fallback={<TranscriptState presentation={selectedTranscript(state())} />}>
          <Show when={sessionView() === "focus"} fallback={
            <SessionBoard reader={props.reader} mode={sessionView() === "timeline" ? "timeline" : "board"} sessionID={sessionID()} zoom={memory().zoom} onZoom={(zoom) => remember({ zoom })}
              scrollTop={(mode) => memory().scroll[mode]} decisions={decisions()} renderDecision={decisionCard}
              onOpenUnit={openUnit} onOpenSession={props.onOpenSession} onOpenTeam={() => window.dispatchEvent(new CustomEvent("ycoding:open-companion", { detail: "running" }))} returned={returned()} onReturned={() => setReturned(undefined)} />
          }>
            <TranscriptNavigation messages={messages} decisions={view()?.guardrailDecisions} active={props.active} waiting={decisions().length > 0} position={memory().anchor} onPositioned={() => remember({ anchor: undefined })} />
          </Show>
        </Show>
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
      <RunningSessions sessions={remote.state().carouselSessions ?? []} loading={remote.state().carouselStatus === "loading"} onSelectSession={props.onSelectSession} />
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

function SettingsPage(props: { readonly office: OfficeSettingsStore; readonly phoneLayout: boolean }): JSX.Element {
  return (
    <>
      <div class="page-head">
        <h1 class="page-head__title">Settings</h1>
      </div>
      <div class="management-layout">
        <ManagementIndex label="Settings" sections={[
          ["machine-settings", "Machine", "monitor"], ["appearance-settings", "Appearance", "sparkles"],
          ["notification-settings", "Notifications", "bell"], ["permission-settings", "Permissions", "shield"],
          ["app-settings", "App", "package"], ["latency-settings", "Web latency", "zap"],
          ["account-settings", "Account", "user"], ["device-settings", "Devices", "devices"],
          ...props.phoneLayout ? [] : [["office-settings", "Office", "office"] as const],
          ["external-notification-settings", "External notifications", "bell"],
        ]} />
        <div class="pane">
        <div class="settings st-ledger-settings">
          <MachineSettings phoneLayout={props.phoneLayout} />
          <AppearanceSettings />
          <NotificationSettings />
          <VoiceSettings />
          <PermissionSettings />
          <AppSettings />
          <LatencySettings />
          <AccountSettings />
          <DeviceSettings />
          <Show when={!props.phoneLayout}><OfficeSettings office={props.office} /></Show>
          <ExternalNotificationSettings />
        </div>
        </div>
      </div>
    </>
  )
}

function advertisedCount(count: number): string {
  return `${count} ${count === 1 ? "session" : "sessions"}`
}
