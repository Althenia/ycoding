import { useComposerMemory, type ComposerContext } from "./composer-memory"
import { PhoneEditor, type PhoneComposerOptions } from "./phone/editor"
import { agentsSkillsScopeKey, readAgentsSkillsScope } from "./agents-skills-prefs"
import { For, Show, createComputed, createEffect, createMemo, createSignal, onCleanup, onMount, untrack, useContext, type JSX } from "solid-js"
import { Portal } from "solid-js/web"
import { createDebouncer, createThrottler } from "@tanstack/solid-pacer"
import { Icon } from "../../ui/icon"
import { Modal } from "../../ui/modal"
import { catalogKey, type CatalogTarget, type CatalogView, type FileOption } from "../catalog"
import { autonomyCategories, nextApprovalMode, nextExecutionMode, type AutonomyMode } from "../autonomy"
import { useRemote } from "../context"
import { forgetPreferredModel, preferredComposerModel, readPreferredModel, readRecentModels, rememberRecentModel, writePreferredModel } from "../preferences"
import { contextWindowDisplay, generationSpeedDisplay } from "../projection"
import { processingGlowActive } from "./status-footer-model"
import { nextMessagePrediction, acceptNextMessagePrediction, heldModelSwitch, heldSend, recordedPrompt } from "../view-model"
import type { ModelRefView, SessionView } from "../projection"
import { nextMessageModel, applyMention, autocompleteBound, autocompleteGap, effortLabel, autoModelLabel, footerModelName, modelSelection, modelSelectionKey, modelSpeeds, needsCatalogRead, optionsForTrigger, promptGenerateModes, queuedDraftDelivery, queuedPromptIndicator, reconcileMentions, sameModel, submission, suggestionTrigger, tokenKey, triggerAt, type MentionPart, type PromptGenerateMode } from "./composer-logic"
import { ComposerPicker } from "./composer-picker"
import { attachmentCapacitySummary, attachmentIsImage, attachmentLimit, imageDraftScope, type ComposerAttachment } from "./composer-attachment"
import { ModelControl } from "./model-control"
import { ComposerStatus } from "./status-bar"
import { ComposerShortcuts, navigateWorkspace } from "./composer-shortcuts"
import { ComposerToolbar } from "./composer-toolbar"
import { VoiceControl, type VoiceStatus } from "./voice-control"
import { composerDockCollapsed, composerReserve, type ComposerDockEvent } from "./composer-dock"
import { SharedComposerSurface } from "./shared-workspace"
import { PendingTray } from "./pending-tray"
import { EvidenceContext } from "./evidence-context"
import { EvidenceTray } from "./evidence-desk"
import { captureReplySources, dropReplySources, holdReplySources } from "./intelligent/reply-source"
import { AnswerContextTray, answerChips, answerContextBlocked, answerPrompt, answerTargetsCurrent, clearAnswerChips } from "./intelligent/answer-context"
import { RemotePathPicker, type PathSelection } from "./path-picker"
import type { PaletteModelBinding } from "./command-palette-model"
import { countPasteLines, formatPasteLabel, formatPastePreview, mergeCollapsedPastes, normalizePasteText, shouldCollapsePaste, type CollapsedPaste } from "./paste-collapse"
import { workspaceDisplay } from "./workspace-display"
import "./composer.css"
import "./processing-glow.css"

const composerDockStorageKey = "ycoding.remote.composer-collapsed"

function readComposerDockCollapsed() {
  try { return localStorage.getItem(composerDockStorageKey) === "true" } catch { return false }
}

export type ComposerSubmission = ReturnType<typeof submission>

function attachmentPreview(item: ComposerAttachment) {
  if (!item.generated) return item.uri
  const url = URL.createObjectURL(item.generated.preview)
  onCleanup(() => URL.revokeObjectURL(url))
  return url
}

export function composerEscapeLayer() {
  return document.querySelector('dialog[open], :is(:popover-open), [role="menu"]:not([popover], [hidden]), .owned-tooltip, .mini-picker__surface, .session-status__popover, .message-action-overlay, .custom-select__surface')
}

export function MiniComposer(props: {
  readonly target?: CatalogTarget
  readonly modelPreviewWorkspaceID?: string
  readonly text: string
  readonly onText: (text: string) => void
  readonly disabled?: boolean
  readonly sendDisabled?: boolean
  readonly sendDescription?: string
  readonly running?: boolean
  readonly allowEmpty?: boolean
  readonly draftKey?: string
  readonly onSubmit: (value: ComposerSubmission) => void | boolean | Promise<void | boolean>
  readonly interruptPending?: boolean
  readonly onInterrupt?: () => void
  readonly justSent?: boolean
  readonly stopping?: boolean
  readonly onStopJustSent?: () => void
  readonly onCycleApproval?: () => void
  readonly phone?: PhoneComposerOptions
  readonly metadataMount?: HTMLElement
  readonly companionContextOpen?: boolean
  readonly onOpenContext?: () => void
  readonly registerPaletteModel?: (binding: PaletteModelBinding) => () => void
  readonly footer?: JSX.Element
  readonly glow?: boolean
  readonly activeWorkspaceTool?: number; readonly meetingActive?: boolean; readonly voiceScope?: string
}): JSX.Element {
  const remote = useRemote()
  const evidence = useContext(EvidenceContext)
  const context = () => !props.allowEmpty && props.target && "sessionID" in props.target && props.target.sessionID === remote.state().activeSessionID && evidence?.attached().length ? evidence : undefined
  const answerView = () => !props.allowEmpty && props.target && "sessionID" in props.target && props.target.sessionID === remote.state().view?.id ? remote.state().view : undefined
  const memory = useComposerMemory()
  const [drafts, setDrafts] = memory.contexts
  const emptyAttachments: readonly ComposerAttachment[] = []
  const emptyParts: readonly MentionPart[] = []
  const targetKey = createMemo(() => props.target ? catalogKey(props.target) : undefined)
  const draftKey = createMemo(() => props.draftKey ?? (props.allowEmpty || props.target ? memory.scope(props.target) : undefined))
  const draft = () => drafts()[draftKey() ?? ""]
  const updateDraft = (update: (current: ComposerContext) => ComposerContext) => {
    const key = draftKey()
    if (key) setDrafts((current) => ({ ...current, [key]: update(current[key] ?? { attachments: emptyAttachments, parts: emptyParts }) }))
  }
  const agent = () => draft()?.agent
  const setAgent = (value: string | undefined) => updateDraft((current) => ({ ...current, agent: value }))
  const [modelsByTarget, setModelsByTarget] = memory.models
  const [forcedModelSwitches, setForcedModelSwitches] = memory.forced
  const [recentModels, setRecentModels] = createSignal(readRecentModels())
  const rememberedVariants = new Map<string, string>()
  const rememberedVariantLimit = 64
  const rememberVariant = (key: string, variant: string) => {
    rememberedVariants.delete(key)
    rememberedVariants.set(key, variant)
    for (const oldest of rememberedVariants.keys()) {
      if (rememberedVariants.size <= rememberedVariantLimit) break
      rememberedVariants.delete(oldest)
    }
  }
  const delivery = () => draft()?.delivery ?? "steer"
  const setDelivery = (value: "steer" | "queue") => updateDraft(item => ({ ...item, delivery: value }))
  const [voiceStatus, setVoiceStatus] = createSignal<VoiceStatus>()
  const attachments = () => draft()?.attachments ?? emptyAttachments
  const setAttachments = (value: readonly ComposerAttachment[] | ((current: readonly ComposerAttachment[]) => readonly ComposerAttachment[])) => updateDraft((current) => ({ ...current, attachments: typeof value === "function" ? value(current.attachments) : value }))
  const [attachmentError, setAttachmentError] = createSignal<string>()
  const reading = () => memory.reading(draftKey() ?? "")
  const clearAttachmentError = () => {
    setAttachmentError(undefined)
    memory.report(draftKey() ?? "")
  }
  const [collapsedPastesByDraft, setCollapsedPastesByDraft] = memory.pastes
  const emptyPastes: readonly CollapsedPaste[] = []
  const pasteDraftKey = () => draftKey() ?? ""
  const collapsedPastes = () => collapsedPastesByDraft()[pasteDraftKey()] ?? emptyPastes
  const setCollapsedPastes = (update: (current: readonly CollapsedPaste[]) => readonly CollapsedPaste[]) => {
    const key = pasteDraftKey()
    setCollapsedPastesByDraft((current) => ({ ...current, [key]: update(current[key] ?? emptyPastes) }))
  }
  const addCollapsedPaste = (raw: string) => {
    const normalized = normalizePasteText(raw)
    const entry: CollapsedPaste = {
      id: crypto.randomUUID(),
      text: normalized,
      lineCount: countPasteLines(normalized),
      expanded: false,
    }
    setCollapsedPastes((current) => [...current, entry])
    clearAttachmentError()
  }
  const hasSubmission = () => props.allowEmpty === true || props.text.trim() !== "" || attachments().length > 0 || collapsedPastes().length > 0
  const interruptAction = () => props.running && props.onInterrupt && !hasSubmission()
  const sendUnavailable = () => {
    const desk = context()
    return props.sendDisabled || reading() || !hasSubmission() || props.allowEmpty && !!props.target && !!model() && targetCatalog()?.status !== "ready" || answerContextBlocked(answerView()) || !!desk && (desk.preparing() || desk.attached().some(item => !desk.current(item)))
  }
  const [dragging, setDragging] = createSignal(false)
  const parts = () => draft()?.parts ?? emptyParts
  const setParts = (value: readonly MentionPart[]) => updateDraft((current) => ({ ...current, parts: value }))
  const [cursor, setCursor] = createSignal(0)
  const selectionSlots = memory.slots
  const openSession = draftKey
  let shownSession = openSession()
  createComputed(() => {
    const next = openSession()
    if (next === shownSession) return
    const previous = shownSession
    shownSession = next
    if (!previous || !next || !input) return
    selectionSlots.park(previous, input.selectionStart, input.selectionEnd, input.selectionDirection)
    queueMicrotask(() => {
      const slot = openSession() === next ? selectionSlots.recall(next, props.text) : undefined
      if (!slot || !input) return
      input.setSelectionRange(slot.start, slot.end, slot.direction)
      setCursor(slot.start)
    })
  })
  const [fileResult, setFileResult] = createSignal<readonly FileOption[]>([])
  const [fileError, setFileError] = createSignal<string>()
  const [fileSearching, setFileSearching] = createSignal(false)
  const [highlighted, setHighlighted] = createSignal<{ kind: string; value: string }>()
  const [unresolved, setUnresolved] = createSignal<string>()
  const [bound, setBound] = createSignal<number>()
  const [gap, setGap] = createSignal<number>()
  const [contextOpen, setContextOpen] = createSignal(false)
  const [contextPinned, setContextPinned] = createSignal(false)
  const [contextLeaving, setContextLeaving] = createSignal(false)
  const [dockCollapsed, setDockCollapsed] = createSignal(readComposerDockCollapsed())
  const [promptGenerate, setPromptGenerate] = createSignal<{ readonly intent: string; readonly returnFocus: HTMLElement }>()
  const [pathPickerOpen, setPathPickerOpen] = createSignal(false)
  let input: HTMLTextAreaElement | undefined
  let dockToggle: HTMLButtonElement | undefined
  let inputWrap: HTMLDivElement | undefined
  let autocomplete: HTMLDivElement | undefined
  let fileInput: HTMLInputElement | undefined
  let folderInput: HTMLInputElement | undefined
  let pathPickerTrigger: HTMLButtonElement | undefined
  let contextTrigger: HTMLButtonElement | undefined
  onMount(() => {
    const field = input
    if (!field) return
    const key = draftKey()
    const slot = key ? selectionSlots.recall(key, props.text) : undefined
    if (slot) {
      field.setSelectionRange(slot.start, slot.end, slot.direction)
      setCursor(slot.start)
    }
    onCleanup(() => {
      const current = shownSession
      if (current) selectionSlots.park(current, field.selectionStart, field.selectionEnd, field.selectionDirection)
    })
  })
  const contextClose = createDebouncer(() => { if (!contextPinned()) closeContext() }, { wait: 100 })
  let request = 0
  let attachmentGeneration = 0
  const pickerGeneration = new WeakMap<HTMLInputElement, number>()
  const rememberPicker: JSX.EventHandler<HTMLInputElement, MouseEvent> = event => {
    pickerGeneration.set(event.currentTarget, attachmentGeneration)
  }
  const takeFiles: JSX.EventHandler<HTMLInputElement, Event> = event => {
    const field = event.currentTarget
    const generation = pickerGeneration.get(field)
    pickerGeneration.delete(field)
    if (generation === undefined || generation === attachmentGeneration) addFiles(Array.from(field.files ?? []))
    field.value = ""
  }

  const catalogTarget = () => props.target ?? (props.modelPreviewWorkspaceID ? { workspaceID: props.modelPreviewWorkspaceID } : undefined)
  const modelKey = createMemo(() => modelSelectionKey(catalogTarget(), remote.state().activeDeviceID, remote.state().generation))
  const draftModelKey = () => props.allowEmpty ? draftKey() : modelKey()
  const model = () => draftModelKey() ? modelsByTarget()[draftModelKey()!] : undefined
  const setModel = (selected: ModelRefView | undefined) => {
    const key = draftModelKey()
    if (key && selected === undefined) setForcedModelSwitches((forced) => { const copy = { ...forced }; delete copy[key]; return copy })
    if (key) setModelsByTarget((current) => {
      if (selected === undefined) {
        const next = { ...current }
        delete next[key]
        return next
      }
      return { ...current, [key]: selected }
    })
  }
  const catalog = createMemo<CatalogView | undefined>(() => catalogTarget() ? remote.state().catalogs[catalogKey(catalogTarget()!)] : undefined)
  const targetCatalog = () => props.target ? catalog() : undefined
  const current = () => props.target && "sessionID" in props.target && remote.state().selectedSessionInfo?.id === props.target.sessionID ? remote.state().selectedSessionInfo : undefined
  const sessionTarget = () => props.target !== undefined && "sessionID" in props.target
  const sessionIDForTarget = () => props.target && "sessionID" in props.target ? props.target.sessionID : undefined
  const voiceOwner = () => {
    const state = remote.state()
    return state.connection.kind === "connected" && state.transport.kind === "open" && state.activeSessionID === sessionIDForTarget()
      ? `${state.activeDeviceID}:${state.generation}:${props.voiceScope}` : undefined
  }
  const queuedDraft = () => {
    const target = props.target
    if (!target || !("sessionID" in target)) return undefined
    return remote.state().queuedPromptDrafts?.[target.sessionID]
  }
  const heldSends = createMemo(() => {
    const target = props.target
    if (!target || !("sessionID" in target)) return []
    return remote.state().mutations.filter(item => item.sessionID === target.sessionID && (item.kind === "prompt" || item.kind === "command") && (heldSend(item) || item.phase === "evidence" && item.state !== "sending"))
  })
  const collapsed = () => !props.phone && dockCollapsed() && sessionTarget()
  const currentSessionID = () => props.target && "sessionID" in props.target ? props.target.sessionID : undefined
  const latestReplyID = (view: SessionView | undefined) => view?.messages.findLast((message) => message.kind === "assistant" && message.completed !== undefined)?.id
  const predictionView = () => props.target && "sessionID" in props.target && remote.state().view?.id === props.target.sessionID ? remote.state().view : undefined
  const predictionSource = () => predictionView()?.prediction?.sourceMessageID ?? latestReplyID(predictionView())
  const dismissedSource = () => remote.state().dismissedPredictions.find((item) => item.sessionID === currentSessionID() && item.scope === modelKey())?.source
  const [offlinePrediction, setOfflinePrediction] = createSignal<SessionView["prediction"]>()
  createEffect(() => {
    if (remote.state().transport.kind !== "open") setOfflinePrediction(predictionView()?.prediction)
  })
  const [acceptedPrediction, setAcceptedPrediction] = createSignal<{ readonly sessionID: string; readonly text: string; readonly applied: boolean }>()
  createEffect(() => {
    const accepted = acceptedPrediction()
    if (!accepted) return
    if (accepted.sessionID !== currentSessionID()) {
      setAcceptedPrediction(undefined)
      return
    }
    if (props.text === accepted.text) {
      if (!accepted.applied) setAcceptedPrediction({ sessionID: accepted.sessionID, text: accepted.text, applied: true })
      return
    }
    if (accepted.applied) setAcceptedPrediction(undefined)
  })
  const prediction = createMemo(() => {
    const current = predictionView()
    if (props.disabled || props.running || collapsed() || remote.state().transport.kind !== "open" || !current || current.status !== "idle") return undefined
    const candidate = nextMessagePrediction(current, props.text, dismissedSource())
    if (!candidate || candidate === offlinePrediction()) return undefined
    const latest = latestReplyID(current)
    if (!latest || candidate.sourceMessageID !== latest) return undefined
    return candidate
  })
  const dismissPrediction = () => {
    const scope = modelKey()
    const source = predictionSource()
    const sessionID = currentSessionID()
    if (scope === undefined || source === undefined || sessionID === undefined) return
    remote.store.dismissPrediction(sessionID, scope, source)
  }
  const usePrediction = () => {
    const text = acceptNextMessagePrediction(predictionView(), props.text, dismissedSource())
    if (!prediction() || text === props.text) return
    const sessionID = currentSessionID()
    dismissPrediction()
    if (!text.includes("\n") && sessionID !== undefined) setAcceptedPrediction({ sessionID, text, applied: props.text === text })
    props.onText(text)
    setCursor(text.length)
    queueMicrotask(() => { input?.focus({ preventScroll: true }); input?.setSelectionRange(text.length, text.length) })
  }
  createEffect(() => { if (props.text !== "") dismissPrediction() })
  const promptDraftFocus = remote.select((current) => current.promptDraftFocus, (left, right) => left?.sessionID === right?.sessionID && left?.revision === right?.revision)
  createEffect(() => {
    const focus = promptDraftFocus()
    const target = props.target
    const sessionID = target && "sessionID" in target ? target.sessionID : undefined
    if (!focus || sessionID !== focus.sessionID) return
    const revision = focus.revision
    const length = untrack(() => props.text.length)
    queueMicrotask(() => {
      if (promptDraftFocus()?.revision !== revision) return
      input?.focus({ preventScroll: true })
      input?.setSelectionRange(length, length)
      setCursor(length)
    })
  })
  const upload = () => props.target && "sessionID" in props.target && remote.state().upload?.sessionID === props.target.sessionID ? remote.state().upload : undefined
  const currentModel = () => {
    const session = current()
    return session === undefined ? undefined : nextMessageModel(session, catalog())
  }
  const observedDeviceID = () => remote.state().activeDeviceID
  createEffect(() => {
    const key = modelKey()
    const sessionID = props.target && "sessionID" in props.target ? props.target.sessionID : undefined
    const forced = key === undefined ? undefined : forcedModelSwitches()[key]
    const confirmed = sessionID === undefined ? undefined : remote.state().confirmedModelSwitches?.[sessionID]
    if (key !== undefined && forced !== undefined && confirmed !== undefined && confirmed.revision > forced.revision && sameModel(confirmed.model, model()))
      setForcedModelSwitches((values) => { const next = { ...values }; delete next[key]; return next })
  })
  const selectedAgent = () => {
    if (agent() || !props.allowEmpty || !props.target || !("workspaceID" in props.target)) return agent() ?? current()?.agent
    const state = remote.state()
    if (!state.owner || !state.activeDeviceID || targetCatalog()?.status !== "ready") return undefined
    const scope = agentsSkillsScopeKey(state.activeDeviceID, props.target.workspaceID, state.owner.id)
    const preferred = readAgentsSkillsScope(scope).defaultAgent
    return primaryAgents().find(item => item.id === preferred)?.id
  }
  const [preference, setPreference] = createSignal(0)
  const requestedModel = () => {
    preference()
    return model() ?? (sessionTarget() ? currentModel() : preferredComposerModel(catalog(), readPreferredModel()))
  }
  const modelChoice = createMemo<ReturnType<typeof modelSelection>>(() => {
    if (sessionTarget() && (!current() || requestedModel() === undefined)) return { model: model() }
    return catalog()?.status === "ready" ? modelSelection(catalog()!.models, requestedModel()) : { model: requestedModel() }
  })
  const [blockedSend, setBlockedSend] = createSignal(false)
  createEffect(() => {
    if (!modelChoice().blocked) setBlockedSend(false)
  })
  const selectedModel = () => modelChoice().model
  const variantKey = (chosen: { readonly providerID: string; readonly id: string }, profile?: string) => JSON.stringify([chosen.providerID, chosen.id, profile])
  const rememberedVariant = (chosen: { readonly providerID: string; readonly id: string }, profile?: string) => {
    const key = variantKey(chosen, profile)
    const value = rememberedVariants.get(key)
    if (value === undefined) return undefined
    rememberedVariants.delete(key)
    rememberedVariants.set(key, value)
    return value
  }
  const chooseModel = (chosen: ModelRefView) => {
    if (chosen.variant !== undefined) rememberVariant(variantKey(chosen, chosen.profile), chosen.variant)
    if (chosen.variant === undefined) rememberedVariants.delete(variantKey(chosen, chosen.profile))
    const key = modelKey()
    if (key) setForcedModelSwitches((values) => {
      if (!sessionTarget() || current() === undefined || chosen.profile === undefined || !sameModel(chosen, currentModel())) {
        const next = { ...values }
        delete next[key]
        return next
      }
      const sessionID = current()!.id
      return { ...values, [key]: { revision: remote.state().confirmedModelSwitches?.[sessionID]?.revision ?? 0 } }
    })
    setModel(chosen)
    writePreferredModel(undefined, chosen)
    setRecentModels(rememberRecentModel(undefined, chosen))
  }
  const useCustomModel = async (model: ModelRefView) => {
    const sessionID = currentSessionID()
    if (await remote.store.switchModel(model)) return undefined
    return remote.state().mutations.findLast((item) => item.kind === "model" && item.sessionID === sessionID)?.detail ?? "The runtime did not accept this model."
  }
  const autoControl = () => {
    if (!sessionTarget()) return {
      active: selectedModel() === undefined,
      using: targetCatalog()?.agents.find((item) => item.id === selectedAgent())?.model ?? catalog()?.defaultModel,
      choose: () => {
        setModel(undefined)
        forgetPreferredModel()
        setPreference((value) => value + 1)
      },
    }
    const session = current()
    if (session === undefined) return undefined
    return {
      active: session.model === undefined && model() === undefined,
      using: nextMessageModel({ agent: session.agent }, catalog()) ?? activeView()?.contextWindow?.model,
      choose: () => {
        setModel(undefined)
        void remote.store.switchModel(undefined)
      },
    }
  }
  const activeView = () => {
    const sessionID = props.target && "sessionID" in props.target ? props.target.sessionID : undefined
    const view = remote.state().view
    return sessionID && remote.state().activeSessionID === sessionID && view?.id === sessionID ? view : undefined
  }
  createEffect(() => {
    const key = modelKey()
    if (!key || targetCatalog()?.status !== "ready" || !props.registerPaletteModel) return
    const ready = () => key === modelKey() && catalog()?.status === "ready" && !props.disabled && remote.state().transport.kind === "open" && remote.state().connection.kind === "connected"
    const release = props.registerPaletteModel({
      key,
      selected: selectedModel,
      recent: recentModels,
      rememberedVariant,
      ...(sessionTarget() ? {
        auto: () => ready() ? autoControl() : undefined,
        custom: async (model: ModelRefView) => ready() && current() ? useCustomModel(model) : "Reconnect to this Session before switching models.",
      } : {}),
      choose: (chosen) => {
        if (!ready()) return
        if (!catalog()!.models.some(item => item.providerID === chosen.providerID && item.id === chosen.id)) return
        chooseModel(chosen)
      },
    })
    onCleanup(release)
  })
  const setDock = (event: ComposerDockEvent) => {
    if (props.phone) return
    const next = composerDockCollapsed(dockCollapsed(), event)
    setDockCollapsed(next)
    try { localStorage.setItem(composerDockStorageKey, String(next)) } catch {}
  }
  onMount(() => {
    if (props.allowEmpty || !evidence) return
    const attached = (uri: string) => attachments().some(item => item.generated && item.uri === uri && item.generated.scope === imageDraftScope(remote.state()))
    evidence.setImageDraft({ attached, add: image => {
      if (props.disabled || !image.generated || attached(image.uri) || image.generated.scope !== imageDraftScope(remote.state()) ||
        currentSessionID() !== remote.state().activeSessionID || !input?.isConnected || input.closest("[inert]")) return
      setDock("palette-draft")
      const combined = [...attachments(), image]
      const issue = attachmentLimit(combined)
      setAttachmentError(issue)
      if (issue) return
      setAttachments(combined)
      input.focus({ preventScroll: true })
    } })
    evidence.setVideoDraft({ add: (scope, line) => {
      if (props.disabled || scope !== imageDraftScope(remote.state()) || currentSessionID() !== remote.state().activeSessionID ||
        !input?.isConnected || input.closest("[inert]")) return
      const field = input
      const start = field.selectionStart, end = field.selectionEnd, direction = field.selectionDirection
      const text = props.text
      setDock("palette-draft")
      if (!text.split("\n").includes(line)) edit(text + (text && !text.endsWith("\n") ? "\n" : "") + line, text ? start : line.length)
      field.focus({ preventScroll: true })
      if (text) field.setSelectionRange(start, end, direction)
    } })
    onCleanup(() => { evidence.setImageDraft(undefined); evidence.setVideoDraft(undefined) })
  })
  const speed = () => generationSpeedDisplay(activeView(), diagnosticsModel())
  const contextWindow = () => contextWindowDisplay(activeView(), diagnosticsModel())
  const primaryAgents = () => (targetCatalog()?.agents ?? []).filter((item) => item.mode !== "subagent" && !item.hidden)
  const agentPending = () => !!current() && selectedAgent() !== current()?.agent
  const pendingSend = createMemo(() => remote.state().mutations.findLast(item => item.sessionID === sessionIDForTarget() && item.state === "sending" && (item.kind === "command" || item.kind === "prompt" && (item.phase === "preparing" && item.requestedModel !== undefined || !activeView()?.messages.some(message => message.kind === "user" && message.id === item.id)))))
  const changingModel = createMemo(() => remote.state().mutations.some(item => item.sessionID === sessionIDForTarget() && item.state === "sending" && item.phase === "preparing" && item.requestedModel && !sameModel(item.requestedModel, selectedModel())))
  const modelPending = () => !modelChoice().blocked && current() !== undefined && selectedModel() !== undefined && model() !== undefined &&
    (forcedModelSwitches()[modelKey() ?? ""] !== undefined || changingModel() || !sameModel(selectedModel(), currentModel()))
  const diagnosticsModel = () => modelPending() ? selectedModel() : current()?.model ?? selectedModel()
  const speeds = createMemo(() => modelSpeeds(catalog()?.models ?? [], selectedModel()))
  const modelName = () => {
    const auto = autoControl()
    return auto?.active ? autoModelLabel(catalog()?.models ?? [], auto.using) : footerModelName(selectedModel(), speeds()?.base)
  }
  const contextLabel = () => {
    const value = contextWindow()
    return value ? `${value.usedPercent}% used · ${value.leftPercent}% left` : ""
  }
  const contextAccessible = () => {
    const value = contextWindow()
    return value ? `Context window: ${[contextLabel(), value.tokens, value.provenance].filter(Boolean).join(", ")}` : ""
  }
  const modelText = () => `${modelName()}${selectedModel()?.variant ? ` ${effortLabel(selectedModel()!.variant!).toLowerCase()}` : ""}`
  const glowWanted = () => props.glow === true && !collapsed() && processingGlowActive(activeView())
  const closeContext = () => {
    contextClose.cancel()
    setContextPinned(false)
    if (window.matchMedia("(prefers-reduced-motion: reduce)").matches) { setContextLeaving(false); setContextOpen(false) }
    else if (contextOpen()) setContextLeaving(true)
  }
  const showContext = () => { contextClose.cancel(); setContextLeaving(false); setContextOpen(true) }
  const finishContext = (event: AnimationEvent) => {
    if (event.target !== event.currentTarget || event.animationName !== "composer-context-out" || !contextLeaving()) return
    setContextOpen(false)
    setContextLeaving(false)
  }
  const queueContextClose = () => contextClose.maybeExecute()
  const trigger = createMemo(() => suggestionTrigger(props.text, cursor(), draft()?.dismissedHint), undefined, {
    equals: (previous, next) => previous === next || !!previous && !!next && tokenKey(previous) === tokenKey(next),
  })
  const options = createMemo(() => trigger() && !(trigger()!.trigger === "@" && fileError()) ? optionsForTrigger(trigger()!.trigger, trigger()!.query, targetCatalog(), fileResult(), !!props.target && "sessionID" in props.target) : [])
  const active = createMemo(() => {
    const choice = highlighted()
    return choice ? Math.max(0, options().findIndex(option => option.kind === choice.kind && option.value === choice.value)) : 0
  })
  const searchingFiles = () => trigger()?.trigger === "@" && !!trigger()?.query.trim()
  const suggesting = () => options().length > 0 || searchingFiles()
  const dismissSuggestions = (returnFocus = true) => {
    const match = trigger()
    if (!match) return
    updateDraft(current => ({ ...current, dismissedHint: tokenKey(match) }))
    if (returnFocus) queueMicrotask(() => input?.focus())
  }
  const measureBound = () => {
    if (!inputWrap) return
    const viewport = window.visualViewport
    const region = inputWrap.closest<HTMLElement>(".workspace__scroll") ?? inputWrap.closest(".workspace__main, .phone")?.querySelector<HTMLElement>(":scope > .workspace__scroll, :scope > .phone__scroll")
    const top = Math.max(viewport?.offsetTop ?? 0, region?.getBoundingClientRect().top ?? 0)
    const card = inputWrap.closest(".composer__body") ?? inputWrap
    const available = card.getBoundingClientRect().top - top
    setBound(autocompleteBound(available, viewport?.height ?? window.innerHeight, window.matchMedia("(max-width: 767px)").matches))
    setGap(autocompleteGap(available))
  }
  const pacedBound = createThrottler(measureBound, { wait: 50 })
  createEffect(() => {
    void props.text
    if (suggesting()) pacedBound.maybeExecute()
  })
  let previousDockSession = props.target && "sessionID" in props.target ? props.target.sessionID : undefined
  createEffect(() => {
    const sessionID = props.target && "sessionID" in props.target ? props.target.sessionID : undefined
    if (sessionID !== previousDockSession) {
      previousDockSession = sessionID
      setDock("new-session")
    }
  })
  // Expand once when a request arrives, not on every render while it stays pending, so the
  // reader can collapse the dock again while a review waits.
  let previousRequestCount = activeView()?.requests.length ?? 0
  createEffect(() => {
    const count = activeView()?.requests.length ?? 0
    const arrived = count > previousRequestCount
    previousRequestCount = count
    if (arrived) setDock("pending-request")
  })
  createEffect(() => {
    if (!suggesting()) return
    measureBound()
    const card = inputWrap?.closest(".composer__body, .phone-compose")
    const resize = new ResizeObserver(measureBound)
    if (card) resize.observe(card)
    const viewport = window.visualViewport
    viewport?.addEventListener("resize", pacedBound.maybeExecute)
    viewport?.addEventListener("scroll", pacedBound.maybeExecute)
    window.addEventListener("resize", pacedBound.maybeExecute)
    onCleanup(() => {
      resize.disconnect()
      viewport?.removeEventListener("resize", pacedBound.maybeExecute)
      viewport?.removeEventListener("scroll", pacedBound.maybeExecute)
      window.removeEventListener("resize", pacedBound.maybeExecute)
      pacedBound.cancel()
    })
  })
  createEffect(() => {
    draftKey()
    attachmentGeneration++
    onCleanup(() => { attachmentGeneration++ })
  })
  createEffect(() => {
    const key = modelKey()
    if (key) untrack(() => void remote.store.loadCatalog(catalogTarget()!))
    setUnresolved(undefined)
    setBlockedSend(false)
    rememberedVariants.clear()
    setFileResult([])
    setAttachmentError(undefined)
    untrack(() => closeContext())
  })
  createEffect(() => {
    const target = catalogTarget()
    if (needsCatalogRead(target, catalog(), remote.state().transport.kind === "open")) untrack(() => void remote.store.loadCatalog(target!))
  })
  createEffect(() => {
    const chosen = selectedModel()
    if (catalog()?.status === "ready" && !modelChoice().blocked && chosen?.variant !== undefined && rememberedVariant(chosen, chosen.profile) === undefined)
      rememberVariant(variantKey(chosen, chosen.profile), chosen.variant)
    if (model() !== undefined && !modelChoice().blocked && forcedModelSwitches()[modelKey() ?? ""] === undefined && !changingModel() && sameModel(chosen, currentModel())) setModel(undefined)
  })
  onMount(() => {
    const resident = inputWrap?.closest<HTMLElement>(".composer-resident")
    const main = resident?.parentElement
    if (!resident || !main?.classList.contains("workspace__main")) return
    let reserve = -1
    const stack = () => main.querySelectorAll(":scope > .workspace__scroll ~ *")
    const measure = () => {
      const tops = [...stack()].filter((child) => child.getClientRects().length > 0).map((child) => child.getBoundingClientRect().top)
      const next = resident.getClientRects().length === 0 || resident.classList.contains("route-panel--idle") || tops.length === 0 ? 0 : composerReserve(Math.min(...tops), main.getBoundingClientRect().bottom)
      if (next === reserve) return
      reserve = next
      main.style.setProperty("--yc-composer-reserve", `${next}px`)
      window.dispatchEvent(new CustomEvent("ycoding:composer-reserve"))
    }
    const field = input
    field?.addEventListener("input", measure)
    const resize = new ResizeObserver(measure)
    const observeRows = () => {
      resize.disconnect()
      resize.observe(main)
      for (const child of stack()) resize.observe(child)
      measure()
    }
    const rows = new MutationObserver(observeRows)
    rows.observe(main, { childList: true })
    const idle = new MutationObserver(measure)
    idle.observe(resident, { attributes: true, attributeFilter: ["class"] })
    observeRows()
    onCleanup(() => {
      field?.removeEventListener("input", measure)
      resize.disconnect()
      rows.disconnect()
      idle.disconnect()
      main.style.removeProperty("--yc-composer-reserve")
    })
  })
  onMount(() => {
    if (props.phone) return
    const expand = () => setDock("palette-draft")
    window.addEventListener("ycoding:composer-expand", expand)
    onCleanup(() => window.removeEventListener("ycoding:composer-expand", expand))
  })
  onMount(() => {
    const outside = (event: PointerEvent) => {
      if (!(event.target instanceof Node)) return
      if (contextOpen() && !contextTrigger?.parentElement?.contains(event.target)) closeContext()
      if (suggesting() && !inputWrap?.contains(event.target)) dismissSuggestions(false)
    }
    document.addEventListener("pointerdown", outside)
    onCleanup(() => { document.removeEventListener("pointerdown", outside) })
  })
  createEffect(() => { if (!contextWindow() && contextOpen()) closeContext() })
  const findFiles = createDebouncer((query: string, id: number) => {
    void remote.store.findFiles(props.target!, query, 50).then((result) => {
      if (id !== request) return
      setFileSearching(false)
      if (result.status === "ok") setFileResult(result.files)
      else setFileError(result.message)
    }, () => {
      if (id === request) { setFileSearching(false); setFileError("File search failed") }
    })
  }, { wait: 220 })
  onCleanup(() => { request++; findFiles.cancel() })
  createEffect(() => {
    const match = trigger()
    const key = targetKey()
    const id = ++request
    findFiles.cancel()
    setHighlighted(undefined)
    setFileResult([])
    setFileError(undefined)
    setFileSearching(false)
    if (!key || match?.trigger !== "@" || !match.query.trim()) return
    setFileSearching(true)
    findFiles.maybeExecute(match.query, id)
  })
  const retryFiles = () => {
    const match = trigger()
    if (match?.trigger !== "@" || !match.query.trim() || !targetKey()) return
    findFiles.cancel()
    setFileError(undefined)
    setFileResult([])
    setFileSearching(true)
    findFiles.maybeExecute(match.query, ++request)
  }
  const edit = (text: string, position: number) => {
    dismissPrediction()
    setUnresolved(undefined)
    setParts(reconcileMentions(props.text, text, parts()))
    props.onText(text)
    clearAttachmentError()
    setCursor(position)
    if (autocomplete) autocomplete.scrollTop = 0
    const next = triggerAt(text, position)
    if (draft()?.dismissedHint && (!next || tokenKey(next) !== draft()?.dismissedHint)) updateDraft(current => ({ ...current, dismissedHint: undefined }))
  }
  const select = (index: number) => {
    const option = options()[index]
    const match = trigger()
    if (!option || !match) return
    const result = applyMention(props.text, match.start, cursor(), option, parts())
    props.onText(result.text)
    setParts(result.parts)
    setCursor(result.cursor)
    queueMicrotask(() => { input?.focus(); input?.setSelectionRange(result.cursor, result.cursor) })
  }
  const insertSelectedPath = (selection: PathSelection) => {
    const formatted = /\s/.test(selection.path) ? `"${selection.path}"` : selection.path
    const pos = Math.min(Math.max(input?.selectionStart ?? cursor(), 0), props.text.length)
    const before = props.text.slice(0, pos)
    const after = props.text.slice(pos)
    const prefix = before.length > 0 && !/\s$/.test(before) ? " " : ""
    const suffix = after.length > 0 && /^\s/.test(after) ? "" : " "
    const nextText = `${before}${prefix}${formatted}${suffix}${after}`
    const nextCursor = before.length + prefix.length + formatted.length + suffix.length
    edit(nextText, nextCursor)
    queueMicrotask(() => { input?.focus(); input?.setSelectionRange(nextCursor, nextCursor) })
  }
  onMount(() => {
    if (folderInput) {
      folderInput.setAttribute("webkitdirectory", "")
      folderInput.setAttribute("directory", "")
    }
  })
  const addFiles = (files: readonly File[]) => {
    const key = draftKey()
    if (!key || props.disabled || !files.length) return
    setAttachmentError(undefined)
    void memory.addFiles(key, files)
  }
  const receiveFiles = (data: DataTransfer, event: ClipboardEvent | DragEvent) => {
    const items = Array.from(data.items).filter((item) => item.kind === "file")
    const files = data.files.length ? Array.from(data.files) : items.flatMap((item) => item.getAsFile() ?? [])
    if (!files.length && !items.length && !data.types.includes("Files")) return false
    event.preventDefault()
    if (!input || input.disabled || collapsed() || input.closest("[inert]") || !input.getClientRects().length) return true
    if (!files.length || files.length < items.length) {
      setAttachmentError(`Could not read the ${event.type === "paste" ? "clipboard" : "dropped"} files. Try Attach files instead.`)
      return true
    }
    input.focus({ preventScroll: true })
    addFiles(files)
    return true
  }
  onMount(() => {
    const field = input
    const form = field?.form
    if (!field || !form) return
    const focus = (event: MouseEvent) => {
      if (event.target instanceof Element && event.target.matches(".composer__body, .composer__body-inner, .mini-composer__input-wrap, .phone-compose__row")) field.focus({ preventScroll: true })
    }
    const paste = (event: ClipboardEvent) => {
      const data = event.clipboardData
      const target = event.target
      if (!data || event.defaultPrevented || field.disabled || collapsed()) return
      const pageTarget = target === document || target === document.body || target === document.documentElement
      const origin = pageTarget ? document.activeElement : target
      if (!(origin instanceof Element) || !form.contains(origin) || field.closest("[inert]") || !field.getClientRects().length) return
      if (origin !== field && origin.closest("input, textarea, select, [contenteditable], [role=textbox]")) return
      if (receiveFiles(data, event)) return
      if (target === field) return
      const text = data.getData("text/plain")
      if (!text) return
      event.preventDefault()
      field.focus({ preventScroll: true })
      if (shouldCollapsePaste(text, workspaceDisplay().collapsePastes)) {
        addCollapsedPaste(text)
        return
      }
      field.setRangeText(normalizePasteText(text), field.selectionStart, field.selectionEnd, "end")
      edit(field.value, field.selectionStart)
    }
    const drag = (event: DragEvent) => {
      if (event.dataTransfer?.types.includes("Files")) event.preventDefault()
    }
    const drop = (event: DragEvent) => {
      if (!event.defaultPrevented && event.dataTransfer) receiveFiles(event.dataTransfer, event)
    }
    if (props.phone) {
      form.addEventListener("dragover", drag)
      form.addEventListener("drop", drop)
    }
    form.addEventListener("click", focus)
    document.addEventListener("paste", paste)
    onCleanup(() => {
      form.removeEventListener("click", focus)
      form.removeEventListener("dragover", drag)
      form.removeEventListener("drop", drop)
      document.removeEventListener("paste", paste)
    })
  })
  const send = async () => {
    if (props.disabled || sendUnavailable() || props.phone && !props.text.trim() && !attachments().length && !collapsedPastes().length) return
    const chosenAgent = selectedAgent()
    const chosenModel = selectedModel()
    const pendingAgent = current()?.agent === chosenAgent ? undefined : chosenAgent
    const pendingModel = current() === undefined || modelPending() ? chosenModel : undefined
    const submittedParts = parts()
    const submittedAttachments = attachments()
    const submittedPastes = collapsedPastes()
    const submittedPasteKey = pasteDraftKey()
    const submittedAgent = agent()
    const submittedKey = draftKey()
    const submittedDeviceID = observedDeviceID()
    const effectiveText = mergeCollapsedPastes(submittedPastes, props.text)
    const requested = submission(effectiveText, submittedParts, targetCatalog(), queuedDraftDelivery(props.text, queuedDraft(), delivery()), pendingAgent, pendingModel, modelPending() && forcedModelSwitches()[modelKey() ?? ""] !== undefined)
    if (submittedAttachments.some(item => item.generated && (requested.kind !== "prompt" || item.generated.scope !== imageDraftScope(remote.state())))) {
      setAttachmentError("Use this image in a message to its original Session, or remove it and attach it again.")
      return
    }
    if (requested.kind === "invalid") {
      if ("unresolved" in requested) setUnresolved(props.text)
      else setAttachmentError(requested.message)
      return
    }
    setUnresolved(undefined)
    if (context() && (requested.kind !== "prompt" || !requested.input.text.trim())) {
      setAttachmentError("Write a question or remove the recorded context before using a command.")
      return
    }
    if (props.phone && (requested.kind === "promptGenerate" || requested.kind === "suggest")) {
      props.phone.nav.go(requested.kind === "promptGenerate" ? "prompt" : "suggest", { sessionID: sessionIDForTarget() })
      return
    }
    if (requested.kind === "promptGenerate") {
      const intent = requested.input.intent
      if (!intent) {
        void remote.store.requestPromptGenerate({ mode: "start", intent: "", memory: [] })
        return
      }
      const active = document.activeElement
      const returnFocus = active instanceof HTMLElement && active !== document.body ? active : input
      if (!returnFocus) return
      setPromptGenerate({ intent, returnFocus })
      props.onText("")
      setParts([])
      setCursor(0)
      return
    }
    if ((requested.kind === "prompt" || requested.kind === "command") && modelChoice().blocked) { setBlockedSend(true); return }
    if (requested.kind !== "prompt" && requested.kind !== "command" && (!props.target || !("sessionID" in props.target))) {
      setAttachmentError("Open a session to use this slash action.")
      return
    }
    if (requested.kind !== "prompt" && requested.kind !== "command" && (attachments().length || parts().length)) {
      setAttachmentError("Remove attachments and mentions before running this slash action.")
      return
    }
    const files = [...("input" in requested && requested.input && "files" in requested.input ? requested.input.files ?? [] : []), ...attachments().map((item) => ({ uri: item.uri, name: item.name }))]
    if (files.length > 64) { setAttachmentError("A message can contain at most 64 files. Remove an attachment before sending."); return }
    const generation = attachmentGeneration
    const owner = sessionIDForTarget()
    const submitted = owner ? memory.snapshot(props.target) : undefined
    const previous = new Set(remote.state().mutations.map(item => item.id))
    const release = memory.reserve(submittedKey ?? "")
    if (!release) return
    try {
      const accepted = requested.kind === "command"
        ? await props.onSubmit({ kind: "command", input: { ...requested.input, ...(files.length ? { files } : {}) } })
        : requested.kind === "prompt"
          ? await props.onSubmit({ kind: "prompt", input: { ...requested.input, ...(files.length ? { files } : {}) } })
          : await props.onSubmit(requested)
      if (accepted === false) {
        if (generation === attachmentGeneration && files.length && remote.state().transport.kind === "open" && remote.state().uploadError) setAttachmentError(remote.state().uploadError)
        return
      }
      if (submitted && submittedDeviceID === observedDeviceID() && (requested.kind === "command" || requested.kind === "prompt")) {
        const pending = remote.state().mutations.filter(item => item.sessionID === owner && item.kind === requested.kind && !previous.has(item.id))
        if (pending.length === 1) memory.receipts.set(pending[0]!.id, { ...submitted, context: { ...submitted.context, delivery: requested.input.delivery } })
      }
      if (submittedKey && submittedDeviceID === observedDeviceID()) setDrafts((current) => {
        const draft = current[submittedKey]
        if (!draft) return current
        return { ...current, [submittedKey]: { ...draft, delivery: props.phone && draft.delivery === submitted?.context.delivery ? undefined : draft.delivery, parts: draft.parts === submittedParts ? emptyParts : draft.parts, attachments: draft.attachments === submittedAttachments ? emptyAttachments : draft.attachments, agent: draft.agent === submittedAgent ? undefined : draft.agent } }
      })
      if (submittedPastes.length > 0 && submittedDeviceID === observedDeviceID()) setCollapsedPastesByDraft((current) => {
        if (current[submittedPasteKey] !== submittedPastes) return current
        const next = { ...current }
        delete next[submittedPasteKey]
        return next
      })
      if (generation === attachmentGeneration) clearAttachmentError()
    } catch (cause) {
      if (generation === attachmentGeneration) setAttachmentError(cause instanceof Error ? cause.message : "The attachment could not be sent.")
    } finally { release() }
  }
  const keyDown: JSX.EventHandler<HTMLTextAreaElement, KeyboardEvent> = (event) => {
    if (event.defaultPrevented || event.isComposing || event.keyCode === 229) return
    if (props.phone && event.key === "Escape") {
      if (props.phone.nav.sheet() || composerEscapeLayer()) return
      if (event.repeat || event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) {
        event.preventDefault()
        return
      }
    }
    if (options().length && (event.key === "ArrowDown" || event.key === "ArrowUp")) {
      event.preventDefault()
      setHighlighted(options()[(active() + (event.key === "ArrowDown" ? 1 : -1) + options().length) % options().length])
      queueMicrotask(() => autocomplete?.querySelector('[aria-selected="true"]')?.scrollIntoView({ block: "nearest" }))
      return
    }
    if (options().length && !event.shiftKey && (event.key === "Enter" || event.key === "Tab")) {
      event.preventDefault()
      select(active())
      return
    }
    if (event.key === "Escape" && suggesting()) {
      event.preventDefault()
      dismissSuggestions()
      return
    }
    if (prediction() && (event.key === "Tab" || event.key === "ArrowRight") && !event.altKey && !event.ctrlKey && !event.metaKey && !event.shiftKey) {
      event.preventDefault()
      usePrediction()
      return
    }
    if (props.phone && event.key === "Enter" && !event.ctrlKey && !event.metaKey) return
    if (event.key === "Escape") {
      if (prediction()) {
        event.preventDefault()
        dismissPrediction()
        return
      }
      if (props.phone) return
      if (!props.running && predictionSource()) dismissPrediction()
      if (!props.running && props.justSent && !event.repeat && props.onStopJustSent) {
        event.preventDefault()
        if (props.stopping || props.interruptPending || props.disabled || !activeView()) return
        if (window.dispatchEvent(new CustomEvent("ycoding:collapse-decision-dock", { cancelable: true }))) props.onStopJustSent()
        return
      }
      if (props.running && !props.interruptPending && props.onInterrupt) {
        event.preventDefault()
        if (window.dispatchEvent(new CustomEvent("ycoding:collapse-decision-dock", { cancelable: true }))) props.onInterrupt()
      }
      return
    }
    if (event.key === "Enter" && !event.shiftKey) {
      event.preventDefault()
      if (!props.allowEmpty && !props.text.trim() && !attachments().length) {
        window.dispatchEvent(new CustomEvent("ycoding:reopen-decision-dock"))
        return
      }
      void send()
    }
  }
  const modelPicker = () => <ModelControl models={catalog()?.models ?? []} selected={selectedModel()} selectionKey={modelKey()} custom={sessionTarget() ? useCustomModel : undefined} auto={autoControl()} recent={recentModels()} pending={modelPending()} disabled={props.disabled || catalog()?.status !== "ready" || sessionTarget() && current() === undefined} rememberedVariant={rememberedVariant} onChange={chooseModel} />
  const tray = () => <Show when={attachments().length || collapsedPastes().length || context() || answerChips(answerView()).length}><div class="composer__attachments" aria-label="Attachments">
        <Show when={context()}>{desk => <EvidenceTray desk={desk()} />}</Show>
        <AnswerContextTray view={answerView()} />
        <For each={collapsedPastes()}>{(paste) => <div class="composer__paste">
          <div class="composer__paste-head">
            <span class="composer__paste-title">{formatPasteLabel(paste.lineCount)}</span>
            <span class="composer__paste-preview">{formatPastePreview(paste.text)}</span>
            <span class="composer__paste-actions">
              <button type="button" aria-expanded={paste.expanded} aria-label={`${paste.expanded ? "Collapse" : "Expand"} pasted text (${paste.lineCount} lines)`} onClick={() => setCollapsedPastes((items) => items.map((entry) => entry.id === paste.id ? { ...entry, expanded: !entry.expanded } : entry))}>{paste.expanded ? "Collapse" : "Expand"}</button>
              <button type="button" aria-label={`Remove pasted text (${paste.lineCount} lines)`} onClick={() => setCollapsedPastes((items) => items.filter((entry) => entry.id !== paste.id))}><Icon name="close" /></button>
            </span>
          </div>
          <Show when={paste.expanded}>
            <textarea
              class="composer__paste-editor"
              aria-label={`Edit pasted text (${paste.lineCount} lines)`}
              value={paste.text}
              onInput={(event) => {
                const value = normalizePasteText(event.currentTarget.value)
                setCollapsedPastes((items) => items.map((entry) => entry.id === paste.id ? { ...entry, text: value, lineCount: countPasteLines(value) } : entry))
              }}
            />
          </Show>
        </div>}</For>
        <For each={attachments()}>{(item) => <div class="composer__attachment" classList={{ "composer__attachment--image": attachmentIsImage(item) }}><Show when={attachmentIsImage(item)}><img src={attachmentPreview(item)} alt={`${item.name} preview`} draggable={false} /></Show><span class="composer__attachment-name">{item.name}</span><span class="composer__attachment-size">{item.size < 1024 ? `${item.size} B` : `${(item.size / 1024).toFixed(1)} KiB`}</span><button type="button" aria-label={`Remove ${item.name}`} onClick={() => { setAttachments((items) => items.filter((entry) => entry.id !== item.id)); clearAttachmentError() }}><Icon name="close" /></button></div>}</For><Show when={attachments().length}><span class="composer__attachments-summary">{attachmentCapacitySummary(attachments())}</span></Show></div></Show>
  const field = () => <>
        <Show when={glowWanted()}><span class="composer-glow" aria-hidden="true" /></Show>
        <input ref={fileInput} class="composer__file-input" hidden={!!props.phone} type="file" multiple aria-label="Choose files" onClick={rememberPicker} onChange={takeFiles} />
        <input ref={folderInput} class="composer__file-input" hidden={!!props.phone} type="file" multiple aria-label="Choose local folder" onClick={rememberPicker} onChange={takeFiles} />
        <textarea ref={input} class="composer__input" rows={1} wrap="soft" data-single-line-prediction={prediction() || (acceptedPrediction()?.sessionID === currentSessionID() && props.text === acceptedPrediction()?.text) ? "" : undefined} aria-label={props.phone ? "Message YCoding" : "Message your agent"} role="combobox" aria-autocomplete="list" aria-haspopup="listbox" aria-expanded={suggesting()} aria-controls={suggesting() ? "composer-autocomplete" : undefined} aria-activedescendant={options().length ? `composer-option-${active()}` : undefined}
          placeholder={prediction()?.text ?? (props.phone ? "Message YCoding" : props.allowEmpty ? "Describe a task, paste a stack trace, or reference @files…" : props.running ? "Steer or add a message…" : "Message YCoding…")} disabled={props.disabled} value={props.text}
          onInput={(event) => edit(event.currentTarget.value, event.currentTarget.selectionStart)}
          onSelect={event => {
            const key = draftKey()
            const field = event.currentTarget
            if (key) selectionSlots.park(key, field.selectionStart, field.selectionEnd, field.selectionDirection)
          }}
          onPaste={(event) => {
            const data = event.clipboardData
            if (!data || event.defaultPrevented || props.disabled || collapsed()) return
            if (Array.from(data.items).some((item) => item.kind === "file") || data.files.length > 0) return
            const pasted = data.getData("text/plain")
            if (!pasted || !shouldCollapsePaste(pasted, workspaceDisplay().collapsePastes)) return
            event.preventDefault()
            addCollapsedPaste(pasted)
          }}
          onClick={(event) => setCursor(event.currentTarget.selectionStart)}
          onKeyUp={(event) => { if (["ArrowLeft", "ArrowRight", "Home", "End"].includes(event.key)) setCursor(event.currentTarget.selectionStart) }} onKeyDown={keyDown} />
        <Show when={queuedPromptIndicator(props.text, queuedDraft())}>{(label) => <p class="composer__queue-indicator" role="status">{label()}</p>}</Show>
        <Show when={suggesting()}><div class="mini-composer__suggestions" style={{ "--composer-suggest-max": bound() === undefined ? undefined : `${bound()}px`, "--composer-suggest-gap": gap() === undefined ? undefined : `${gap()}px` }}>
          <div class="mini-composer__suggestions-head"><strong>Suggestions</strong><button type="button" aria-label="Close suggestions" onPointerDown={(event) => event.preventDefault()} onClick={() => dismissSuggestions()}><Icon name="close" size={16} />Close</button></div>
          <div ref={autocomplete} class="mini-composer__autocomplete" id="composer-autocomplete" role="listbox" aria-label="Suggestions" style={{ "--composer-name-width": `${Math.min(20, Math.max(9, ...options().map((item) => item.label.length)))}ch` }}>
            <For each={options()}>{(option, index) => <button id={`composer-option-${index()}`} type="button" role="option" aria-selected={index() === active()} classList={{ "mini-composer__option--active": index() === active(), "mini-composer__option--label-only": !option.description }} onPointerDown={(event) => event.preventDefault()} onClick={() => select(index())}>
              <span>{option.label}</span><Show when={option.description}><small>{option.description}</small></Show>
            </button>}</For>
          </div>
          <Show when={fileSearching()}><p class="mini-composer__suggestions-status" role="status">Searching project files…</p></Show>
          <Show when={searchingFiles() && !fileSearching() && !fileError() && fileResult().length === 0}><p class="mini-composer__suggestions-status" role="status">No matching files in this workspace.</p></Show>
          <Show when={fileError()}><p class="mini-composer__suggestions-status" role="status">{fileError()}</p><button type="button" class="mini-composer__suggestions-retry" aria-label="Retry file search" onPointerDown={(event) => event.preventDefault()} onClick={retryFiles}>Retry</button></Show>
        </div></Show>
  </>
  const retryCatalog = () => <Show when={catalog()?.commandStatus === "error" || catalog()?.status === "error" || catalog()?.status === "unsupported"}>
    <button type="button" class="composer__catalog-retry" aria-label="Retry agent and model catalog" data-tooltip={catalog()?.message ?? "The command catalog could not be loaded."}
      disabled={props.disabled || remote.state().transport.kind !== "open"} onClick={() => {
        const target = catalogTarget()
        if (target) void remote.store.loadCatalog(target, { refresh: true })
      }}><Icon name="refresh" size={16} />Retry models</button>
  </Show>
  const predictionAction = () => <Show when={prediction()}>
    <button type="button" class="button button--ghost composer__use-prediction" onClick={usePrediction}>Use suggestion</button>
  </Show>
  const feedback = () => <>
      <p class="composer__attachment-disclosure visually-hidden">Device files only · browser cannot read host paths</p>
      <Show when={voiceStatus()}>{status => <p class="field__hint composer__voice-status" data-state={status().error ? "error" : undefined} role="status">{status().text}</p>}</Show>
      <Show when={props.interruptPending}><p class="field__hint" role="status">Interrupting…</p></Show>
      <Show when={props.stopping}><p class="field__hint" role="status">Stopping the prompt you just sent…</p></Show>
      <Show when={pendingSend()}>{item => <p class="field__hint" role="status">{item().requestedModel && item().phase === "preparing" ? `Preparing ${footerModelName(item().requestedModel, undefined)}${item().requestedModel?.variant ? ` · ${item().requestedModel?.variant}` : ""} · ` : ""}Sending {item().label}…</p>}</Show>
      <Show when={!pendingSend() && modelPending()}><p class="field__hint composer__next-send" role="status">Next send: {modelText()}</p></Show>
      <Show when={unresolved() === props.text}><p class="field__hint" role="status">{targetCatalog()?.status === "ready" || targetCatalog()?.commandStatus === "ready" && targetCatalog()?.commands.some(item => props.text.trim().split(/\s/, 1)[0] === `/${item.name}`) ? "Catalog updated. Send again to continue." : catalog()?.status === "loading" && catalog()?.commandStatus !== "error" ? "Checking slash commands… Draft not sent." : "Command not verified. Draft not sent."}</p></Show>
      <Show when={!props.phone && heldSends().length > 0}><div class="composer__held-switches">
        <For each={heldSends()}>{(item) => <div class="composer__held-switch">
          <p class="field__hint" role="status">{item.state === "unknown" && item.phase !== "preparing" ? "Outcome unknown. Check the Session before retrying." : `${item.label} not sent.`} {item.detail}</p>
          <span class="composer__held-preview">{typeof item.input.text === "string" && recordedPrompt(item.input.text).text || (typeof item.input.arguments === "string" ? item.input.arguments : item.label)}</span>
          <button type="button" class="button button--secondary button--small" disabled={props.disabled || remote.state().transport.kind !== "open" || remote.state().connection.kind !== "connected"} onClick={() => void remote.store.retryMutation(item.id)}>{item.phase === "evidence" ? "Recheck and retry prompt" : heldModelSwitch(item) ? "Retry model switch and send" : `Retry ${item.label.toLowerCase()}`}</button>
          <button type="button" class="button button--ghost button--small" onClick={() => remote.store.dismissMutation(item.id)}>{item.phase === "evidence" ? "Dismiss prompt" : `Discard unsent ${item.label}`}</button>
        </div>}</For>
      </div></Show>
      <Show when={(blockedSend() ? modelChoice().warning : undefined) ?? attachmentError() ?? memory.issue(draftKey() ?? "")}>{error => <p class="composer__attachment-error" role="alert">{error()}</p>}</Show>
      <Show when={catalog()?.status === "unsupported"}><p class="field__hint composer__catalog-status" role="status">Update YCoding on the connected machine to load agents and models.</p></Show>
      <Show when={modelChoice().warning}>{(warning) => <p class="field__hint composer__model-warning" role="status">{warning()}</p>}</Show>
      <Show when={upload()}>{(value) => <div class="composer__upload" role="status"><span>Uploading {value().name} · {value().percent}%</span><progress aria-label={`Uploading ${value().name}`} value={value().percent} max="100" /><button type="button" onClick={() => remote.store.cancelUpload()}>Cancel upload</button></div>}</Show>
  </>
  const pathPicker = () => <Show when={props.phone ? props.phone.nav.machineFiles() && props.phone.nav.sheet()?.target.sessionID === sessionIDForTarget() : pathPickerOpen()}><Portal>
    <RemotePathPicker
      open
      mode="any"
      confirmLabel="Insert path"
      returnFocus={props.phone?.nav.opener() ?? pathPickerTrigger}
      onPickLocalFolder={() => folderInput?.click()}
      onClose={() => props.phone ? props.phone.nav.back() : setPathPickerOpen(false)}
      onSelect={selection => {
        if (!props.phone) setPathPickerOpen(false)
        insertSelectedPath(selection)
      }}
    />
  </Portal></Show>
  if (props.phone) return <>{pathPicker()}<PhoneEditor options={props.phone} tray={tray()} field={field()} feedback={<>
    {feedback()}{retryCatalog()}{predictionAction()}
    <Show when={activeView()}><PendingTray /></Show>
  </>}
    bind={node => { inputWrap = node }} filled={!!props.text.trim() || !!attachments().length || !!collapsedPastes().length}
    blocked={sendUnavailable()} pending={memory.submitting().has(draftKey() ?? "")} disabled={props.disabled}
    submit={() => void send()} delivery={delivery()} adjust={() => setDelivery("steer")} /></>
  return <>
    {pathPicker()}
    <SharedComposerSurface classList={{ "composer--collapsed": collapsed(), "composer--metadata-in-transcript": props.metadataMount !== undefined, "composer--footer": props.footer !== undefined }} collapsed={collapsed()} dragging={dragging()} onSubmit={(event) => event.preventDefault()}
      onDragOver={(event) => {
        if (!event.dataTransfer?.types.includes("Files")) return
        event.preventDefault()
        setDragging(!props.disabled && !collapsed())
      }}
      onDragLeave={(event) => { if (!(event.relatedTarget instanceof Node) || !event.currentTarget.contains(event.relatedTarget)) setDragging(false) }}
      onDrop={(event) => {
        setDragging(false)
        if (!event.defaultPrevented && event.dataTransfer) receiveFiles(event.dataTransfer, event)
      }}
      tray={tray()}
      fieldRef={(element) => { inputWrap = element }} accessories={<Show when={!props.allowEmpty}><PendingTray /></Show>} field={field()} landing={props.allowEmpty} actions={
        <div class="composer__actions">
          <Show when={sessionTarget()} fallback={<><button type="button" class="composer__attach" aria-label="Attach files" aria-description="Attaches files chosen in this browser (up to 20 MiB per file, 40 MiB total). Host filesystem paths are not read by the browser." disabled={props.disabled || reading()} onClick={() => fileInput?.click()} data-tooltip="Attach files"><Icon name="paperclip" size={16} /></button>
          <button ref={pathPickerTrigger} type="button" class="composer__browse-path" aria-label="Browse machine files or folders" disabled={props.disabled || remote.state().transport.kind !== "open" || remote.state().connection.kind !== "connected"} onClick={() => setPathPickerOpen(true)} data-tooltip="Browse files & folders"><Icon name="folder" size={16} /></button></>}>
            <ComposerShortcuts screen={34} disabled={props.disabled || reading()} attach={() => fileInput?.click()} />
            {modelPicker()}
            <button type="button" class="composer__sessions" aria-label="Open sessions" data-tooltip="Open sessions" onClick={() => navigateWorkspace(4)}><Icon name="sessions" size={18} /></button>
            <ComposerShortcuts screen={37} meetingActive={props.meetingActive} />
            <ComposerShortcuts screen={36} meetingActive={props.meetingActive} />
          </Show>
          <Show when={props.voiceScope && sessionIDForTarget()}><VoiceControl sessionID={sessionIDForTarget()} owner={voiceOwner()} suspended={collapsed() || props.disabled} start={remote.store.startVoice} onStatus={setVoiceStatus} /></Show>
          <ComposerSubmit kind={interruptAction() ? "interrupt" : props.allowEmpty ? "new" : "send"} busy={interruptAction() ? props.interruptPending : undefined} description={!interruptAction() && props.sendDisabled ? props.sendDescription : undefined} disabled={props.disabled || (interruptAction() ? props.interruptPending : sendUnavailable())} onClick={() => { if (interruptAction()) props.onInterrupt?.(); else void send() }} />
        </div>
      } feedback={feedback()} controls={<ComposerToolbar secondary={<Show when={!collapsed() && props.onCycleApproval}>{(cycle) => <ComposerStatus onCycleApproval={cycle()} />}</Show>}>
        <Show when={sessionTarget()}><ComposerShortcuts screen={38} active={props.activeWorkspaceTool} browseDisabled={props.disabled || remote.state().transport.kind !== "open" || remote.state().connection.kind !== "connected"} browse={trigger => { pathPickerTrigger = trigger; setPathPickerOpen(true) }} /></Show>
        {retryCatalog()}
        <div class="composer__control-set">
          <Show when={!props.allowEmpty}><button type="button" class="composer__delivery-toggle" aria-label={delivery() === "steer" ? "Steer mode; switch to Queue" : "Queue mode; switch to Steer"} aria-pressed={delivery() === "queue"} onClick={() => setDelivery(delivery() === "steer" ? "queue" : "steer")}>{delivery()}</button></Show>
        <ComposerPicker label="Agent" icon="user" placeholder="Default agent" value={selectedAgent()} pending={agentPending()} options={primaryAgents().map((item) => ({ value: item.id, label: item.name, detail: item.description }))} disabled={props.disabled || targetCatalog()?.status !== "ready"} onChange={setAgent} />
        <Show when={!sessionTarget()}>{modelPicker()}</Show>
        <Show when={contextWindow()}><div class="composer__context"><button ref={contextTrigger} type="button" class="composer__context-trigger" classList={{ "companion-context-trigger": props.onOpenContext !== undefined }} aria-label={contextAccessible()} aria-controls="session-companion-panel" aria-expanded={props.companionContextOpen === true} onMouseEnter={() => { if (window.matchMedia("(hover: hover)").matches) showContext() }} onMouseLeave={queueContextClose} onFocus={showContext} onBlur={() => { if (!contextPinned()) queueContextClose() }} onClick={() => { closeContext(); props.onOpenContext?.() }} onKeyDown={(event) => { if (event.key === "Escape" && contextOpen() && !contextLeaving()) { event.preventDefault(); event.stopPropagation(); closeContext() } }}><span>ctx </span>{contextWindow()?.usedPercent}%</button><Show when={contextOpen()}><div class="composer__context-popover" classList={{ "composer__context-popover--leaving": contextLeaving() }} role="tooltip" aria-hidden={contextLeaving()} inert={contextLeaving()} onMouseEnter={contextClose.cancel} onMouseLeave={queueContextClose} onAnimationEnd={finishContext} onAnimationCancel={finishContext}><strong>Context window</strong><span>{contextLabel()}</span><span>{contextWindow()?.tokens}</span></div></Show></div></Show>
        <Show when={speed()}>{(value) => <span class="composer__speed" aria-label={`Generation speed ${value().label}: ${value().description}`}>{value().label}<Show when={value().trend}><span class="composer__speed-trend" aria-hidden="true"> {value().trend}</span></Show></span>}</Show>
        </div>
        <Show when={props.footer}><div class="composer__footer-tail">{props.footer}</div></Show>
      </ComposerToolbar>} status={<Show when={sessionTarget()}><div class="composer__dock" aria-label="Composer dock">
      <span class="composer__prediction-slot">{predictionAction()}</span>
      <Show when={collapsed() && props.onCycleApproval}>{(cycle) => <ComposerStatus onCycleApproval={cycle()} />}</Show>
      <button ref={dockToggle} type="button" class="button button--ghost composer__dock-toggle" aria-label={collapsed() ? "Show composer" : "Hide composer"} aria-expanded={!collapsed()} onClick={() => {
      const next = !collapsed()
      setDock("toggle")
      queueMicrotask(() => (next ? dockToggle : input)?.focus({ preventScroll: true }))
    }}><Icon name="chevron-down" size={16} /><span>{collapsed() ? "Show composer" : "Hide composer"}</span></button>
    </div></Show>} />
    <Show when={promptGenerate()} keyed>{(request) => <PromptGenerateDialog sessionSelected={sessionTarget()} returnFocus={request.returnFocus} onClose={() => setPromptGenerate(undefined)} onConfirm={(mode, memory) => {
      if (sessionTarget()) {
        void remote.store.requestPromptGenerate({ mode, intent: request.intent, memory })
        return
      }
      const chosenAgent = selectedAgent()
      const chosenModel = selectedModel()
      const pendingAgent = current()?.agent === chosenAgent ? undefined : chosenAgent
      const pendingModel = current() === undefined || modelPending() ? chosenModel : undefined
      void props.onSubmit({ kind: "promptGenerate", input: { intent: request.intent, mode, memory, ...(pendingAgent ? { agent: pendingAgent } : {}), ...(pendingModel ? { model: pendingModel } : {}) } })
    }} />}</Show>
  </>
}

function PromptGenerateDialog(props: {
  readonly sessionSelected: boolean
  readonly returnFocus: HTMLElement
  readonly onClose: () => void
  readonly onConfirm: (mode: PromptGenerateMode, memory: readonly ("repository" | "knowledge")[]) => void
}) {
  const [mode, setMode] = createSignal<PromptGenerateMode>("start")
  const [repository, setRepository] = createSignal(false)
  const [knowledge, setKnowledge] = createSignal(false)
  let close: (() => void) | undefined
  return <Modal class="overlay--confirm" label="Generate prompt" returnFocus={props.returnFocus} onClose={props.onClose} requestClose={(handoff) => { close = handoff }}>
    <div role="radiogroup" aria-label="Prompt mode">
      <For each={promptGenerateModes(props.sessionSelected)}>{(option) => <label class="check"><input type="radio" name="prompt-generate-mode" value={option.id} checked={mode() === option.id} autofocus={option.id === "start"} onChange={() => setMode(option.id)} /><span class="check__body"><span class="check__title">{option.label}</span></span></label>}</For>
    </div>
    <label class="check"><input type="checkbox" checked={repository()} onChange={(event) => setRepository(event.currentTarget.checked)} /><span class="check__body"><span class="check__title">Project memory (this repository)</span></span></label>
    <label class="check"><input type="checkbox" checked={knowledge()} onChange={(event) => setKnowledge(event.currentTarget.checked)} /><span class="check__body"><span class="check__title">Global memory (shared knowledge)</span></span></label>
    <div class="device-cleanup-actions">
      <button type="button" class="button button--secondary" onClick={() => close?.()}>Cancel</button>
      <button type="button" class="button button--primary" onClick={() => { props.onConfirm(mode(), [...(repository() ? ["repository" as const] : []), ...(knowledge() ? ["knowledge" as const] : [])]); close?.() }}>Generate</button>
    </div>
  </Modal>
}

function SuggestDialog(props: {
  readonly returnFocus: HTMLElement
  readonly onClose: () => void
  readonly onConfirm: (memory: readonly ("repository" | "knowledge")[]) => void
}) {
  const [repository, setRepository] = createSignal(false)
  const [knowledge, setKnowledge] = createSignal(false)
  let close: (() => void) | undefined
  return <Modal class="overlay--confirm" label="Suggest next message" returnFocus={props.returnFocus} onClose={props.onClose} requestClose={(handoff) => { close = handoff }}>
    <label class="check"><input type="checkbox" checked={repository()} autofocus onChange={(event) => setRepository(event.currentTarget.checked)} /><span class="check__body"><span class="check__title">Project memory (this repository)</span></span></label>
    <label class="check"><input type="checkbox" checked={knowledge()} onChange={(event) => setKnowledge(event.currentTarget.checked)} /><span class="check__body"><span class="check__title">Global memory (shared knowledge)</span></span></label>
    <div class="device-cleanup-actions">
      <button type="button" class="button button--secondary" onClick={() => close?.()}>Cancel</button>
      <button type="button" class="button button--primary" onClick={() => { props.onConfirm([...(repository() ? ["repository" as const] : []), ...(knowledge() ? ["knowledge" as const] : [])]); close?.() }}>Suggest</button>
    </div>
  </Modal>
}

export type ComposerApproval = (mode: AutonomyMode, sessionID: string) => Promise<boolean>

const submitLabels = { send: "Send prompt", new: "New chat", interrupt: "Interrupt the running step" } as const

export function ComposerSubmit(props: { readonly kind: keyof typeof submitLabels; readonly disabled?: boolean; readonly busy?: boolean; readonly description?: string; readonly onClick: () => void }): JSX.Element {
  const label = () => props.kind === "interrupt" && props.busy ? "Interrupting the running step…" : submitLabels[props.kind]
  return <button type="button" class={props.kind === "interrupt" ? "mini-composer__interrupt" : "mini-composer__send"} aria-label={label()} data-tooltip={props.kind === "interrupt" && props.busy ? "Interrupting…" : submitLabels[props.kind]} aria-busy={props.busy} aria-description={props.description} disabled={props.disabled}
    onPointerDown={event => {
      if (props.kind === "send" && event.isPrimary && event.button === 0 && event.currentTarget.form?.querySelector(".composer__input:focus")) event.preventDefault()
    }} onClick={() => props.onClick()}><Icon name={props.kind === "interrupt" ? "stop" : "arrow-up"} size={16} /></button>
}

export function Composer(props: { readonly phone?: PhoneComposerOptions; readonly footer?: JSX.Element; readonly glow?: boolean; readonly sessionID?: string; readonly activeWorkspaceTool?: number; readonly meetingActive?: boolean; readonly voiceScope?: string; readonly running: boolean; readonly canSend: boolean; readonly sendDisabled?: boolean; readonly metadataMount?: HTMLElement; readonly companionContextOpen?: boolean; readonly onOpenContext?: () => void; readonly registerPaletteModel?: (binding: PaletteModelBinding) => () => void; readonly registerPaletteApproval?: (approve: ComposerApproval) => () => void }): JSX.Element {
  const remote = useRemote()
  const [suggestion, setSuggestion] = createSignal<{ readonly hint?: string; readonly returnFocus: HTMLElement }>()
  const reachable = () => remote.state().transport.kind === "open" && remote.state().connection.kind === "connected"
  const approve = async (mode: AutonomyMode, sessionID: string) => {
    const current = remote.state().view
    if (!reachable() || props.sessionID !== sessionID || current?.id !== sessionID || !current.autonomy) return false
    if (autonomyCategories.every((category) => current.autonomy?.[category] === mode)) return true
    return remote.store.setAutonomous({ permissions: mode, guardrails: mode, answers: mode })
  }
  const evidence = useContext(EvidenceContext)
  let composerMount: HTMLDivElement | undefined
  const text = () => props.sessionID ? remote.state().drafts[props.sessionID] ?? "" : ""
  const draftRevisions = useComposerMemory().revisions
  const toggleKeepAwake = async () => {
    const scope = remote.scope()
    if (!scope) throw new Error("Connect to a machine to keep it awake.")
    const result = await remote.queries.toggleKeepAwake(scope)
    if (result.message) throw new Error(result.message)
    return result.reached
  }
  onMount(() => {
    const release = props.registerPaletteApproval?.(approve)
    if (release) onCleanup(release)
  })
  return <div class="mini-composer__mount" ref={composerMount}>
    <MiniComposer phone={props.phone} activeWorkspaceTool={props.activeWorkspaceTool} meetingActive={props.meetingActive} footer={props.footer} glow={props.glow} voiceScope={props.voiceScope} registerPaletteModel={props.registerPaletteModel} metadataMount={props.metadataMount} companionContextOpen={props.companionContextOpen} onOpenContext={props.onOpenContext} target={props.sessionID ? { sessionID: props.sessionID } : undefined} text={text()} onText={(value) => { if (props.sessionID) { draftRevisions.edit(props.sessionID); remote.store.setDraft(props.sessionID, value) } }} disabled={!props.canSend || !props.sessionID} sendDisabled={props.sendDisabled} running={props.running} onCycleApproval={() => { const sessionID = props.sessionID; const view = remote.state().view; if (sessionID && view?.autonomy) void approve(nextApprovalMode(view.autonomy.effective ?? view.autonomy), sessionID) }} interruptPending={remote.state().mutations.some((entry) => entry.kind === "interrupt" && entry.sessionID === props.sessionID && entry.state === "sending")} onInterrupt={() => { if (props.sessionID) void remote.store.interrupt(props.sessionID) }} justSent={!!props.sessionID && remote.state().justSent?.[props.sessionID] !== undefined} stopping={!!props.sessionID && remote.state().justSent?.[props.sessionID]?.stop === true} onStopJustSent={() => remote.store.stopJustSent()} onSubmit={async (value) => {
      const sessionID = props.sessionID
      const draft = text()
      if (!sessionID) return false
      const unchanged = draftRevisions.capture(sessionID)
      if (value.kind === "suggest") {
        const active = document.activeElement
        const returnFocus = active instanceof HTMLElement && active !== document.body ? active : composerMount?.querySelector("textarea") ?? composerMount
        if (!returnFocus) return false
        setSuggestion({ ...(value.input.hint ? { hint: value.input.hint } : {}), returnFocus })
        if (unchanged() && remote.state().drafts[sessionID] === draft) remote.store.setDraft(sessionID, "")
        return true
      }
      const submittedView = remote.state().view
      const sentChips = value.kind === "prompt" ? answerChips(submittedView) : []
      const promptID = sentChips.length > 0 ? `msg_${crypto.randomUUID().replaceAll("-", "")}` : undefined
      const submittedText = value.kind === "prompt" ? answerPrompt(submittedView, value.input.text) : ""
      const generated = value.kind === "prompt" && value.input.files?.some(file => file.uri.startsWith("ycoding-attachment://"))
      const imageScope = generated ? imageDraftScope(remote.state()) : undefined
      if (generated && !imageScope) return false
      const dispatchGuard = (evidenceCurrent?: () => boolean) => sentChips.length === 0 && !generated ? evidenceCurrent
        : () => (evidenceCurrent?.() ?? true) && (!generated || imageScope === imageDraftScope(remote.state())) && answerTargetsCurrent(remote.state().view, sentChips)
      if (promptID) holdReplySources(captureReplySources(promptID, submittedView, sentChips))
      const result = value.kind === "command" ? await remote.store.runCommand(value.input)
        : value.kind === "prompt" ? evidence?.attached().length
          ? await evidence.submit(sessionID, submittedText, (text, evidenceCurrent) => remote.store.sendPrompt({ ...value.input, text, evidenceCurrent: dispatchGuard(evidenceCurrent), id: promptID }))
          : await remote.store.sendPrompt({ ...value.input, text: submittedText, evidenceCurrent: dispatchGuard(), id: promptID })
          : value.kind === "compact" ? await remote.store.compactSession()
          : value.kind === "goal" ? await remote.store.setGoal(value.input.goal)
            : value.kind === "skill" ? await remote.store.activateSkill(value.input.skill)
              : value.kind === "approvalMode" ? await approve(value.mode, sessionID)
                : value.kind === "defer" ? remote.state().view?.autonomy === undefined ? false : await remote.store.setDefer(!(remote.state().view?.autonomy?.effective?.deferred ?? (remote.state().view?.autonomy?.defer !== undefined)))
                  : value.kind === "sandbox" ? remote.state().view?.autonomy === undefined ? false : await remote.store.setExecution(nextExecutionMode(remote.state().view?.autonomy?.effective?.execution ?? remote.state().view?.autonomy?.execution))
                  : value.kind === "keepAwake" ? await toggleKeepAwake()
                    : false
      if (result && unchanged() && remote.state().drafts[sessionID] === draft) remote.store.setDraft(sessionID, "")
      if (value.kind === "prompt" && promptID && !result) dropReplySources(promptID)
      if (result && value.kind === "prompt") clearAnswerChips(sentChips)
      return result
    }} />
    <Show when={suggestion()} keyed>{(request) => <SuggestDialog returnFocus={request.returnFocus} onClose={() => setSuggestion(undefined)} onConfirm={(memory) => { void remote.store.requestPrediction({ memory, ...(request.hint ? { hint: request.hint } : {}) }) }} />}</Show>
  </div>
}
