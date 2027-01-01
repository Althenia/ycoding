import { For, Show, createComputed, createEffect, createMemo, createSignal, on, onCleanup, onMount, useContext, type JSX } from "solid-js"
import { validSessionForkMessageID } from "@ycoding-ai/remote"
import { Icon } from "../../ui/icon"
import { copyText } from "./clipboard"
import { CONVERSATION_FIND_EVENT, ConversationFind } from "./conversation-find"
import { EvidenceContext } from "./evidence-context"
import { Portal } from "solid-js/web"
import { TranscriptActivityRow } from "./conversation"
import { createDebouncer, createThrottler } from "@tanstack/solid-pacer"
import { useRemote } from "../context"
import { messageReader } from "../history-window"
import { dotSteerDisplay, toolTone, type RemoteMessageView } from "../projection"
import type { GuardrailDecisionView } from "../decision-grades"
import { previewBlocked } from "../artifact"
import { ArtifactPreview, type PreviewTarget } from "./artifact-preview"
import { MessageRow } from "./conversation"
import { GuardrailDecisionRows } from "./decision-grades"
import { sessionWorking, transcriptRows, type TranscriptRow } from "./transcript-rows"
import { LoadingPlaceholder } from "./loading"
import { createRowVirtualizer, sameKeys } from "./virtual-rows"
import { transcriptSelectionText } from "./transcript-copy"
import { JumpControls, PromptRail, followState, shouldHoldScrollExit, type FollowIntent, type FolioDot, jumpBehavior, navigationTargets, pillClearance, pillObstacles, promptTicks, type PromptTick, promptsInView, sameSet } from "./transcript-rail"
import { spineLive, spineMark } from "./focus-spine"
import { SpineNode } from "./spine-node"
import { createDocumentVisibility } from "./visibility"
import { onScreenEvent } from "./intelligent/screen-events"
import { claimSessionToolJump, hasTranscriptTool, resolveTranscriptScreenTarget, sessionToolPrerequisite } from "./session-tool-nav"
import "./transcript-nav.css"

export function estimateRowHeight(message: RemoteMessageView | undefined): number {
  if (message === undefined) return 136
  if (message.kind === "user" || dotSteerDisplay(message) !== undefined) return 144
  return 192
}

export function nextRestoreSettle(input: {
  readonly drift: number
  readonly stable: number
  readonly frames: number
}): { readonly write: boolean; readonly stable: number; readonly done: boolean } {
  const settled = Math.abs(input.drift) <= 1
  const stable = settled ? input.stable + 1 : 0
  const done = stable >= 2 || input.frames <= 1
  return { write: !settled, stable, done }
}

export function isProgrammaticScrollEcho(scrollTop: number, expectedTop: number | undefined): boolean {
  return expectedTop !== undefined && Math.abs(scrollTop - expectedTop) < 1
}

/** Stands where messages are not loaded and loads them as soon as it comes near the view. */
function TranscriptGapRow(props: { readonly failed: boolean }): JSX.Element {
  const remote = useRemote()
  createEffect(() => {
    const history = remote.state().history
    if (history?.gap !== undefined && !props.failed && history.status !== "loading") void remote.store.loadNewerMessages()
  })
  return <Show when={props.failed} fallback={<div class="transcript-navigation__history-loading"><LoadingPlaceholder kind="history" label="Loading messages…" /></div>}>
    <p class="transcript-navigation__history-error" role="alert">The next messages could not be loaded. <button type="button" onClick={() => void remote.store.loadNewerMessages()}>Try again</button></p>
  </Show>
}

export type TranscriptPosition = { readonly top: number; readonly key?: string; readonly offset?: number; readonly callID?: string; readonly back?: TranscriptPosition }

export function TranscriptNavigation(props: { readonly messages: () => readonly RemoteMessageView[]; readonly decisions?: readonly GuardrailDecisionView[]; readonly active?: boolean; readonly waiting?: boolean; readonly position?: TranscriptPosition; readonly onPositioned?: () => void }): JSX.Element {
  const remote = useRemote()
  const [preview, setPreview] = createSignal<PreviewTarget>()
  createEffect(() => {
    const target = preview()
    if (!target) return
    const state = remote.state()
    if (props.active === false || state.activeDeviceID !== target.deviceID || state.activeSessionID !== target.sessionID ||
      state.generation !== target.generation || previewBlocked(state)) setPreview(undefined)
  })
  const [intent, setIntent] = createSignal<FollowIntent>("following")
  const following = () => intent() === "following"
  const setFollowing = (value: boolean) => setIntent(value ? "following" : "reading")
  const away = () => !following()
  const [scrollTop, setScrollTop] = createSignal(0)
  const [visible, setVisible] = createSignal<ReadonlySet<string>>(new Set())
  const [jumpSlot, setJumpSlot] = createSignal<HTMLElement>()
  const [clearance, setClearance] = createSignal(0)
  const [heldActivityHeight, setHeldActivityHeight] = createSignal<number>()
  const targets = () => navigationTargets(scrollTop(), !away())
  const hasReader = createMemo(() => props.messages().some(message => messageReader(message) !== undefined))
  const [match, setMatch] = createSignal<TranscriptPosition>()
  const placed = createMemo(() => match() ?? props.position)
  const positioned = () => {
    if (match() !== undefined) setMatch(undefined)
    else props.onPositioned?.()
  }
  const activeSession = createMemo(() => remote.state().activeSessionID)
  const status = createMemo(() => remote.state().view?.status)
  const messages = createMemo(() => props.messages())
  const turnKey = createMemo(() => {
    const current = messages()
    let prompt = ""
    for (let index = current.length - 1; index >= 0; index -= 1) {
      if (current[index]!.kind === "user") { prompt = current[index]!.id; break }
    }
    return `${activeSession() ?? ""}\0${prompt}`
  })
  let lastTurnKey: string | undefined
  createEffect(() => {
    const key = turnKey()
    if (key === lastTurnKey) return
    lastTurnKey = key
    setHeldActivityHeight(undefined)
  })
  const decisions = createMemo(() => props.decisions)
  const working = createMemo(() => {
    const state = remote.state()
    return sessionWorking(state.view?.status, state.team?.tasks ?? [], state.team?.shells ?? [])
  })
  const gap = createMemo(() => remote.state().history?.gap)
  const rows = createMemo<readonly TranscriptRow[]>((previous) => transcriptRows(messages(), decisions() ?? [], previous, working(), gap()), [])
  const visibleDocument = createDocumentVisibility()
  const live = () => spineLive({ active: props.active !== false, visible: visibleDocument(), running: status() === "running", waiting: props.waiting === true })
  const ids = createMemo(() => rows().map((row) => row.id), [], { equals: sameKeys })
  const ticks = createMemo<readonly PromptTick[]>((previous) => promptTicks(rows(), (row) => {
    if (row.kind !== "message") return undefined
    if (row.message.kind === "user") return { id: row.id, text: row.message.text }
    const steer = dotSteerDisplay(row.message)
    return steer === undefined ? undefined : { id: row.id, text: steer.text }
  }, (row): readonly FolioDot[] => {
    if (row.kind === "decision") return ["failed"]
    if (row.kind !== "message" || row.message.kind !== "assistant") return []
    return row.message.parts.flatMap((part): readonly FolioDot[] => {
      if (part.kind !== "tool") return []
      const tone = toolTone(part)
      return [tone === "success" ? "done" : tone === "running" ? "running" : "failed"]
    })
  }, previous), [])
  let wrapper: HTMLDivElement | undefined
  let activitySlot: HTMLDivElement | undefined
  let list: HTMLOListElement | undefined
  let scrollRoot: HTMLElement | undefined
  let jumping = false
  let jumpingTop = false
  let selecting = false
  let searchRevision = 0
  let searching = false
  let draggingSelection = false
  let dragOrigin: { readonly x: number; readonly y: number } | undefined
  let dragPointerY: number | undefined
  let dragScrollFrame: number | undefined
  let touchY: number | undefined
  let contentUpdate = false
  const [loadingOlder, setLoadingOlder] = createSignal(false)
  const [returnAnchor, setReturnAnchor] = createSignal<TranscriptPosition>()
  const [screenNotice, setScreenNotice] = createSignal<string>()
  let noticeTimer: ReturnType<typeof setTimeout> | undefined
  onCleanup(() => clearTimeout(noticeTimer))
  let sessionID: string | undefined
  let pendingFocus: string | undefined
  let sought: TranscriptPosition | undefined
  let seeking = false
  let mounted = false
  let pinnedTop: number | undefined
  let entered = new Set<string>()
  let enteredSession: string | undefined
  let arrivals = new Set<string>()
  let settling: number | undefined
  const active = createMemo(() => props.active !== false)

  const distance = () => scrollRoot ? Math.max(0, scrollRoot.scrollHeight - scrollRoot.clientHeight - scrollRoot.scrollTop) : 0
  /** Tells the store which rows to keep loaded: those around the first message in view, or the newest ones. */
  const reportReader = (viewport: DOMRect) => {
    if (placed() !== undefined || jumping || jumpingTop || selecting || searching) return
    if (following()) return remote.store.readAt(undefined)
    for (const element of list?.querySelectorAll<HTMLElement>(":scope > [data-message-id]") ?? []) {
      const bounds = element.getBoundingClientRect()
      if (bounds.bottom <= viewport.top) continue
      if (bounds.top >= viewport.bottom) return
      const row = rows()[virtual.indexByKey().get(element.dataset.messageId ?? "") ?? -1]
      if (row?.kind === "message") return remote.store.readAt(row.message.id)
    }
  }
  const showPromptsInView = () => {
    if (!active() || !wrapper || !scrollRoot) return
    const viewport = scrollRoot.getBoundingClientRect()
    const next = promptsInView(viewport, [...wrapper.querySelectorAll<HTMLElement>("[data-prompt-id]")].map((row) => {
      const bounds = row.getBoundingClientRect()
      return { id: row.dataset.promptId!, top: bounds.top, bottom: bounds.bottom }
    }))
    setVisible((previous) => sameSet(previous, next) ? previous : next)
    reportReader(viewport)
    const slot = jumpSlot()
    const controls = slot?.querySelector<HTMLElement>(".transcript-navigation__controls")
    if (!slot || !controls) return
    const bounds = slot.getBoundingClientRect()
    const style = getComputedStyle(scrollRoot)
    const reserve = style.clipPath === "none" ? 0 : Number.parseFloat(style.getPropertyValue("--yc-composer-reserve")) || 0
    const bottom = bounds.top + controls.offsetTop + controls.offsetHeight + clearance()
    if (bounds.height > 0 && bottom - controls.offsetHeight >= viewport.bottom - reserve) { setClearance(0); return }
    const left = bounds.left + controls.offsetLeft
    const gap = Number.parseFloat(getComputedStyle(controls).bottom)
    setClearance(pillClearance({ left, width: controls.offsetWidth, bottom, height: controls.offsetHeight, gap }, [...scrollRoot.querySelectorAll<HTMLElement>(pillObstacles)].map((row) => row.getBoundingClientRect())))
  }
  const visibility = createThrottler(showPromptsInView, { wait: 100 })
  const settle = createDebouncer(() => {
    if (jumpingTop && remote.state().history?.status === "loading" || !jumping && !jumpingTop && !selecting) return
    const landed = selecting
    jumping = false
    jumpingTop = false
    selecting = false
    if (landed && scrollRoot) setFollowing(followState(following(), { kind: "scroll", distance: distance() }))
    pin()
  }, { wait: 120 })
  const endContentUpdate = createDebouncer(() => { contentUpdate = false }, { wait: 0 })
  const hasActiveSelection = () => {
    if (!wrapper || typeof window === "undefined") return false
    const selection = window.getSelection()
    if (!selection) return false
    const inside = (selection.anchorNode !== null && wrapper.contains(selection.anchorNode))
      || (selection.focusNode !== null && wrapper.contains(selection.focusNode))
    return inside && !selection.isCollapsed
  }
  const selectionLocked = () => draggingSelection || hasActiveSelection()
  const stopDragScroll = () => {
    if (dragScrollFrame !== undefined) {
      cancelAnimationFrame(dragScrollFrame)
      dragScrollFrame = undefined
    }
  }
  const stepDragScroll = () => {
    dragScrollFrame = undefined
    if (!draggingSelection || !scrollRoot || dragPointerY === undefined) return
    const rect = scrollRoot.getBoundingClientRect()
    const bottom = rect.bottom - (Number.parseFloat(getComputedStyle(scrollRoot).paddingBottom) || 0)
    const edge = 48
    const delta = dragPointerY < rect.top + edge
      ? -Math.max(2, Math.ceil(((rect.top + edge - dragPointerY) / edge) * 14))
      : dragPointerY > bottom - edge
        ? Math.max(2, Math.ceil(((dragPointerY - (bottom - edge)) / edge) * 14))
        : 0
    if (delta !== 0) {
      scrollRoot.scrollTop += delta
      setScrollTop(scrollRoot.scrollTop)
      dragScrollFrame = requestAnimationFrame(stepDragScroll)
    }
  }
  const pin = () => {
    if (!active() || !scrollRoot || !following() || selectionLocked()) return
    virtual.write(scrollRoot, scrollRoot.scrollHeight - scrollRoot.clientHeight)
    pinnedTop = scrollRoot.scrollTop
    setScrollTop(scrollRoot.scrollTop)
    visibility.maybeExecute()
  }
  const historyHeader = createMemo(() => {
    const history = remote.state().history
    if (history?.status === "loading" && (loadingOlder() || messages().length === 0)) return "loading"
    if (history?.status === "error") return "error"
    return !history?.before && messages().length > 0 ? "beginning" : "none"
  })
  const virtual = createRowVirtualizer({
    list: () => list,
    scroller: () => scrollRoot ??= wrapper?.closest<HTMLElement>(".workspace__scroll") ?? undefined,
    keys: ids,
    estimate: (index) => { const row = rows()[index]; return row?.kind === "decision" || row?.kind === "gap" ? 56 : estimateRowHeight(row?.message) },
    overscan: 8,
    scrollPaddingStart: 12,
    scrollEndThreshold: 48,
    layout: () => [historyHeader(), finding() && active(), screenNotice()],
    compensate: () => !following(),
    retainWindow: () => !active(),
    pinnedKey: () => placed()?.key,
    onChange: () => { if (mounted && following() && !jumping && !jumpingTop) pin() },
  })
  const restorePosition = () => {
    const position = placed()
    if (!position || !mounted || !active() || !scrollRoot) return
    if (position.key && !virtual.indexByKey().has(position.key)) {
      if (sought === position && seeking) return
      const wanted = position.key.startsWith("msg_") ? position.key.split(":")[0] : undefined
      if (wanted !== undefined && sought !== position) {
        sought = position
        seeking = true
        void remote.store.openHistoryAt(wanted).finally(() => {
          if (sought !== position) return
          seeking = false
          queueMicrotask(restorePosition)
        })
        return
      }
      setFollowing(true)
      pin()
      positioned()
      return
    }
    virtual.measureLayout()
    const row = position.key ? list?.querySelector<HTMLElement>(`[data-message-id="${CSS.escape(position.key)}"]`) : undefined
    if (position.key && !row) { virtual.reveal(position.key); return }
    setFollowing(false)
    jumpingTop = false
    sessionID = activeSession()
    contentUpdate = false
    if (position.back) setReturnAnchor(position.back)
    const root = scrollRoot
    const target = position.callID ? row?.querySelector<HTMLElement>(`[data-call-id="${CSS.escape(position.callID)}"]`) ?? row
      : position === match() ? row?.querySelector<HTMLElement>(".message-parts__text mark") ?? row : row
    const drift = () => target ? target.getBoundingClientRect().top - root.getBoundingClientRect().top - (position.offset ?? 0) : position.top - root.scrollTop
    measureRows()
    virtual.write(root, root.scrollTop + drift())
    pinnedTop = root.scrollTop
    setScrollTop(root.scrollTop)
    if (settling !== undefined) cancelAnimationFrame(settling)
    const settle = (frames: number, stable: number) => {
      settling = requestAnimationFrame(() => {
        settling = undefined
        if (placed() !== position || !mounted || !active() || (target && !target.isConnected)) return
        virtual.measureLayout()
        measureRows()
        const step = nextRestoreSettle({ drift: drift(), stable, frames })
        if (step.write) {
          virtual.write(root, root.scrollTop + drift())
          pinnedTop = root.scrollTop
          setScrollTop(root.scrollTop)
        }
        if (step.done) {
          pinnedTop = root.scrollTop
          if (position.back && position.key) openMapAt(position.key)
          positioned()
          return
        }
        settle(frames - 1, step.stable)
      })
    }
    settle(12, 0)
  }
  const openMapAt = (id: string) => {
    if (!wrapper || !window.matchMedia("(max-width: 1023px)").matches) return
    wrapper.setAttribute("data-prompt-map", "")
    wrapper.querySelector<HTMLElement>(`[data-prompt-tick="${CSS.escape(id)}"]`)?.focus({ preventScroll: true })
  }
  createEffect(() => {
    placed()
    virtual.rendered()
    queueMicrotask(restorePosition)
  })
  const olderCheck = createThrottler(() => {
    if (scrollRoot && scrollRoot.scrollTop < 120 && remote.state().history?.status === "idle") void loadOlder()
  }, { wait: 100, leading: false })
  const loadOlder = async () => {
    if (!active() || loadingOlder() || remote.state().history?.status === "loading" || !remote.state().history?.before) return
    setLoadingOlder(true)
    try { await remote.store.loadOlderMessages() } finally { setLoadingOlder(false) }
  }
  const onScroll = () => {
    if (!active() || !scrollRoot || virtual.writing()) return
    if (placed() !== undefined) {
      setScrollTop(scrollRoot.scrollTop)
      visibility.maybeExecute()
      return
    }
    if (shouldHoldScrollExit({ intent: intent(), distance: distance(), readingComponent: Boolean(document.activeElement?.closest(".native-card")) })) {
      setScrollTop(scrollRoot.scrollTop)
      visibility.maybeExecute()
      return
    }
    if (contentUpdate && following()) {
      pin()
      return
    }
    settle.maybeExecute()
    if (isProgrammaticScrollEcho(scrollRoot.scrollTop, pinnedTop)) return
    pinnedTop = undefined
    if (selecting) {
      setScrollTop(scrollRoot.scrollTop)
      visibility.maybeExecute()
      return
    }
    if (jumpingTop) {
      setScrollTop(scrollRoot.scrollTop)
      if (scrollRoot.scrollTop <= 8 && remote.state().history?.status !== "loading") jumpingTop = false
      visibility.maybeExecute()
      return
    }
    if (jumping && distance() > 48) return
    if (distance() <= 48) jumping = false
    setFollowing(followState(following(), { kind: "scroll", distance: distance() }))
    setScrollTop(scrollRoot.scrollTop)
    visibility.maybeExecute()
    olderCheck.maybeExecute()
  }
  const onUserScroll = (event: Event) => {
    if (!active()) return
    jumping = false
    jumpingTop = false
    selecting = false
    pinnedTop = undefined
    if (settling !== undefined || placed() !== undefined) {
      if (settling !== undefined) {
        cancelAnimationFrame(settling)
        settling = undefined
      }
      positioned()
    }
    if (event instanceof WheelEvent && event.deltaY < 0 && !event.ctrlKey && !event.metaKey) setIntent("leaving")
    if (event.type === "touchstart" && event instanceof TouchEvent) touchY = event.touches.length === 1 ? event.touches[0]?.clientY : undefined
    if (event instanceof KeyboardEvent && ["ArrowUp", "PageUp", "Home"].includes(event.key) && event.target instanceof HTMLElement && !event.target.closest("input, textarea, select, [contenteditable='true'], [role='slider'], [role='combobox'], [role='listbox'], [role='menu']")) setIntent("leaving")
  }
  const onTouchMove = (event: TouchEvent) => {
    if (!active() || touchY === undefined || event.touches.length !== 1) return
    const next = event.touches[0]?.clientY
    if (next === undefined) return
    if (next > touchY) setIntent("leaving")
    touchY = next
  }
  const jumpToBottom = () => {
    if (!scrollRoot) return
    const separated = gap() !== undefined
    setMatch(undefined)
    setFinding(false)
    selecting = false
    setFollowing(followState(following(), { kind: "jump", distance: distance() }))
    jumpingTop = false
    remote.store.followLatest()
    if (separated) {
      jumping = false
      queueMicrotask(pin)
      return
    }
    jumping = true
    scrollRoot.scrollTo({ top: scrollRoot.scrollHeight, behavior: jumpBehavior() })
  }
  const evidence = useContext(EvidenceContext)
  if (evidence) createEffect(on(evidence.follow, () => {
    jumping = false
    jumpingTop = false
    selecting = false
    setFollowing(true)
    queueMicrotask(() => {
      if (!mounted || !active() || !following()) return
      measureRows()
      pin()
    })
  }, { defer: true }))
  const openBeginning = async () => {
    if (await remote.store.openHistoryAt()) return
    for (let before = remote.state().history?.before, previous: string | undefined; before !== undefined && before !== previous;) {
      if (!mounted || !active() || !jumpingTop) return
      remote.store.readAt(messages()[0]?.id)
      await remote.store.loadOlderMessages()
      previous = before
      before = remote.state().history?.before
    }
  }
  const jumpToTop = () => {
    if (!scrollRoot || jumpingTop && remote.state().history?.status === "loading") return
    setMatch(undefined)
    setFinding(false)
    selecting = false
    setFollowing(followState(following(), { kind: "top", distance: distance() }))
    jumping = false
    jumpingTop = true
    if (remote.state().history?.before === undefined) {
      virtual.virtualizer.scrollToOffset(0, { behavior: jumpBehavior() })
      return
    }
    setLoadingOlder(true)
    void openBeginning().finally(() => {
      setLoadingOlder(false)
      if (!mounted || !active() || !jumpingTop) return
      queueMicrotask(() => { if (jumpingTop) virtual.virtualizer.scrollToOffset(0) })
    })
  }
  const promptSource = createMemo(() => JSON.stringify([remote.state().activeDeviceID, activeSession(), remote.state().view?.sourceEpoch]))
  const [forking, setForking] = createSignal<string>()
  const promptActions = (id: string) => {
    const source = promptSource()
    const message = () => {
      const index = virtual.indexByKey().get(id)
      const entry = index === undefined ? undefined : rows()[index]
      return entry?.kind === "message" && source === promptSource() ? entry.message : undefined
    }
    const prompt = () => {
      const item = message()
      return item?.kind === "user" ? item.text : item && dotSteerDisplay(item)?.text
    }
    const canFork = () => {
      const item = message()
      const state = remote.state()
      return item?.kind === "user" && item.state === "consumed" && validSessionForkMessageID(item.id) && state.view?.id === activeSession() &&
        state.connection.kind === "connected" && state.transport.kind === "open" && !forking()
    }
    const report = (text: string) => {
      if (!mounted || !active() || source !== promptSource()) return
      clearTimeout(noticeTimer)
      setScreenNotice(text)
      noticeTimer = setTimeout(() => setScreenNotice(undefined), 6_000)
    }
    const fork = async () => {
      const session = activeSession()
      if (!session || !canFork()) return
      setForking(id)
      const result = await remote.store.forkSession(session, id)
      if (source !== promptSource()) return
      setForking(undefined)
      report(result.message)
    }
    const copy = async () => {
      const text = prompt()
      if (text) report(await copyText(text) ? "Prompt copied." : "Could not copy the prompt.")
    }
    return <div class="transcript-navigation__map-actions">
      <button type="button" class="button button--ghost button--icon" aria-label="Copy prompt" data-tooltip="Copy prompt" disabled={!prompt()} onClick={() => void copy()}><Icon name="copy" size={16} /></button>
      <button type="button" class="button button--ghost button--icon" aria-label="Fork at prompt" data-tooltip={canFork() ? "Fork at prompt" : "Choose a delivered prompt on a connected Session"} disabled={!canFork()} onClick={() => void fork()}><Icon name="git-fork" size={16} /></button>
    </div>
  }
  createEffect(on(promptSource, () => {
    setForking(undefined)
    setReturnAnchor(undefined)
    setScreenNotice(undefined)
    pendingFocus = undefined
    setMatch(undefined)
  }, { defer: true }))
  const selectPrompt = (id: string) => {
    const index = virtual.indexByKey().get(id)
    if (!scrollRoot || index === undefined) return
    if (returnAnchor() === undefined) {
      const top = scrollRoot.scrollTop
      const anchor = virtual.virtualizer.getVirtualItems().find(item => item.end > top)
      setReturnAnchor(anchor ? { top, key: String(anchor.key), offset: anchor.start - top } : { top })
    }
    jumping = false
    jumpingTop = false
    selecting = true
    setFollowing(false)
    const row = list?.querySelector<HTMLElement>(`[data-message-id="${CSS.escape(id)}"]`)
    pendingFocus = row ? undefined : id
    if (!row) virtual.reveal(id)
    row?.focus({ preventScroll: true })
    virtual.virtualizer.scrollToIndex(index, { align: "start", behavior: jumpBehavior() })
  }
  const [finding, setFinding] = createSignal(false)
  let findOrigin: HTMLElement | undefined
  const openFind = () => {
    if (!active() || activeSession() === undefined) return
    if (finding()) return wrapper?.querySelector<HTMLInputElement>(".conversation-find__field")?.focus({ preventScroll: true })
    findOrigin = document.activeElement instanceof HTMLElement ? document.activeElement : undefined
    setFinding(true)
  }
  const closeFind = () => {
    setFinding(false)
    if (findOrigin?.isConnected && !findOrigin.closest("[inert]")) findOrigin.focus({ preventScroll: true })
    findOrigin = undefined
  }
  const cancelFind = () => {
    searchRevision += 1
    searching = false
    remote.store.cancelHistoryJump()
  }
  const find = async (query: string, before?: string) => {
    const revision = ++searchRevision
    jumpingTop = false
    searching = true
    const result = await remote.store.findInHistory(query, before)
    if (revision !== searchRevision) return undefined
    if (result?.status !== "found") searching = false
    return result
  }
  const showFound = (messageID: string) => {
    const row = rows().find(item => item.kind === "message" && item.message.id === messageID && (!item.continued || !messageReader(item.message)?.part?.match))
    searching = false
    if (row === undefined || !scrollRoot) return
    jumping = false
    jumpingTop = false
    selecting = false
    pendingFocus = undefined
    setFollowing(false)
    const bar = wrapper?.querySelector<HTMLElement>(".conversation-find")
    setMatch({ key: row.id, top: scrollRoot.scrollTop, offset: (bar?.offsetHeight ?? 0) + 12 })
    bar?.querySelector<HTMLInputElement>(".conversation-find__field")?.focus({ preventScroll: true })
  }
  onMount(() => {
    window.addEventListener(CONVERSATION_FIND_EVENT, openFind)
    onCleanup(() => window.removeEventListener(CONVERSATION_FIND_EVENT, openFind))
  })
  createEffect(on(activeSession, () => setFinding(false), { defer: true }))
  const returnToAnchor = () => {
    const anchor = returnAnchor()
    setReturnAnchor(undefined)
    pendingFocus = undefined
    if (!scrollRoot || !anchor) return
    const index = anchor.key ? virtual.indexByKey().get(anchor.key) : undefined
    const item = index === undefined ? undefined : virtual.virtualizer.measurementsCache[index]
    const top = item && item.key === anchor.key ? item.start - (anchor.offset ?? 0) : anchor.top
    jumping = false
    jumpingTop = false
    selecting = true
    setFollowing(false)
    scrollRoot.scrollTo({ top, behavior: jumpBehavior() })
  }
  const measureRows = () => {
    if (!list) return
    const sizes = [...list.querySelectorAll<HTMLElement>(":scope > [data-index]")]
      .filter(row => row.offsetParent !== null && row.offsetHeight > 0)
      .map(row => ({ index: Number(row.dataset.index), height: row.offsetHeight }))
    for (const row of sizes) virtual.virtualizer.resizeItem(row.index, row.height)
  }
  onMount(() => {
    mounted = true
    const root = scrollRoot ??= wrapper?.closest<HTMLElement>(".workspace__scroll") ?? undefined
    const container = wrapper?.closest<HTMLElement>(".workspace__main")
    if (!root || !container || !wrapper) return
    const content = wrapper
    setJumpSlot(container.querySelector<HTMLElement>(".conversation-jump-slot") ?? undefined)
    let contentHeight = 0
    const observer = new ResizeObserver((entries) => {
      if (!active()) return
      let shouldPin = false
      for (const entry of entries) {
        if (activitySlot && entry.target === activitySlot) {
          if (activitySlot.querySelector(".transcript-activity__live")) {
            const height = entry.contentRect.height
            setHeldActivityHeight((previous) => (height > (previous ?? 0) ? height : previous))
          }
          continue
        }
        if (entry.target === content) {
          const height = entry.contentRect.height
          if (height > contentHeight) shouldPin = true
          contentHeight = height
        } else {
          shouldPin = true
        }
      }
      if (shouldPin && following() && !jumping) pin()
      visibility.maybeExecute()
    })
    const layout = new MutationObserver((changes) => {
      if (changes.some(change => change.target === root)) virtual.measureLayout()
      if (!following() || jumping || !list) return
      if (changes.some(change => change.target === list)) measureRows()
      pin()
    })
    let observing = false
    const onReserve = () => {
      if (following() && !jumping) pin()
      visibility.maybeExecute()
    }
    const onSelectionPointerDown = (event: PointerEvent) => {
      if (!active() || event.button !== 0) return
      const target = event.target instanceof HTMLElement ? event.target : undefined
      if (!target || !content.contains(target) || target.closest("button, a, input, textarea, select, summary")) return
      dragOrigin = { x: event.clientX, y: event.clientY }
      dragPointerY = event.clientY
    }
    const onSelectionPointerMove = (event: PointerEvent) => {
      if (!dragOrigin) return
      if ((event.buttons & 1) === 0) {
        dragOrigin = undefined
        draggingSelection = false
        dragPointerY = undefined
        stopDragScroll()
        return
      }
      dragPointerY = event.clientY
      if (!draggingSelection && Math.hypot(event.clientX - dragOrigin.x, event.clientY - dragOrigin.y) > 4) {
        draggingSelection = true
        setIntent("reading")
      }
      if (draggingSelection && dragScrollFrame === undefined) dragScrollFrame = requestAnimationFrame(stepDragScroll)
    }
    const onSelectionPointerUp = () => {
      dragOrigin = undefined
      draggingSelection = false
      dragPointerY = undefined
      stopDragScroll()
    }
    const onCopy = (event: ClipboardEvent) => {
      const selection = window.getSelection()
      if (event.defaultPrevented || !selection || selection.isCollapsed || selection.rangeCount === 0 || !event.clipboardData) return
      const range = selection.getRangeAt(0)
      if (!content.contains(range.commonAncestorContainer)) return
      const text = transcriptSelectionText(range, content)
      if (text === undefined) return
      event.preventDefault()
      event.clipboardData.setData("text/plain", text)
    }
    let holding: number | undefined
    const release = () => {
      if (holding !== undefined) cancelAnimationFrame(holding)
      holding = undefined
    }
    const holdReading = () => {
      if (!scrollRoot) return
      const edge = scrollRoot.getBoundingClientRect().top
      const row = [...content.querySelectorAll<HTMLElement>(".transcript-navigation__item")].find((item) => item.getBoundingClientRect().top > edge + 8)
      if (!row) return
      const top = row.getBoundingClientRect().top
      const until = performance.now() + 700
      const step = () => {
        holding = undefined
        if (!scrollRoot || !row.isConnected) return
        const drift = row.getBoundingClientRect().top - top
        if (drift) {
          virtual.write(scrollRoot, scrollRoot.scrollTop + drift)
          pinnedTop = scrollRoot.scrollTop
          setScrollTop(scrollRoot.scrollTop)
        }
        if (performance.now() < until) holding = requestAnimationFrame(step)
      }
      holding = requestAnimationFrame(step)
    }
    const onDisclosureClick = (event: MouseEvent) => {
      if (!active()) return
      const target = event.target instanceof HTMLElement ? event.target : undefined
      const toggle = target?.closest<HTMLElement>("button[aria-expanded]")
      if (!toggle || !content.contains(toggle)) return
      release()
      if (scrollRoot && toggle.getBoundingClientRect().bottom <= scrollRoot.getBoundingClientRect().top) holdReading()
      if (!following() || toggle.getAttribute("aria-expanded") !== "false") return
      jumping = false
      jumpingTop = false
      selecting = false
      pinnedTop = undefined
      setIntent("reading")
    }
    const onSelectionChange = () => {
      if (hasActiveSelection() && following()) setIntent("reading")
    }
    const stop = () => {
      if (settling !== undefined) {
        cancelAnimationFrame(settling)
        settling = undefined
      }
      if (!observing) return
      observing = false
      touchY = undefined
      dragOrigin = undefined
      draggingSelection = false
      dragPointerY = undefined
      stopDragScroll()
      observer.disconnect()
      layout.disconnect()
      release()
      root.removeEventListener("scroll", onScroll, { capture: true })
      root.removeEventListener("click", onDisclosureClick, { capture: true })
      root.removeEventListener("wheel", onUserScroll)
      root.removeEventListener("wheel", release)
      root.removeEventListener("touchstart", release)
      root.removeEventListener("touchstart", onUserScroll)
      root.removeEventListener("touchmove", onTouchMove)
      root.removeEventListener("pointerdown", onUserScroll)
      root.removeEventListener("pointerdown", onSelectionPointerDown)
      window.removeEventListener("pointermove", onSelectionPointerMove)
      window.removeEventListener("pointerup", onSelectionPointerUp)
      window.removeEventListener("pointercancel", onSelectionPointerUp)
      document.removeEventListener("selectionchange", onSelectionChange)
      document.removeEventListener("copy", onCopy)
      root.removeEventListener("keydown", onUserScroll)
      window.removeEventListener("ycoding:composer-reserve", onReserve)
      visibility.cancel()
      settle.cancel()
    }
    const start = () => {
      if (!active() || observing) return
      observing = true
      layout.observe(root, { childList: true })
      if (list) layout.observe(list, { childList: true })
      observer.observe(content)
      if (activitySlot) observer.observe(activitySlot)
      observer.observe(root)
      observer.observe(container)
      root.addEventListener("scroll", onScroll, { passive: true, capture: true })
      root.addEventListener("click", onDisclosureClick, { capture: true })
      root.addEventListener("wheel", onUserScroll, { passive: true })
      root.addEventListener("wheel", release, { passive: true })
      root.addEventListener("touchstart", release, { passive: true })
      root.addEventListener("touchstart", onUserScroll, { passive: true })
      root.addEventListener("touchmove", onTouchMove, { passive: true })
      root.addEventListener("pointerdown", onUserScroll, { passive: true })
      root.addEventListener("pointerdown", onSelectionPointerDown, { passive: true })
      window.addEventListener("pointermove", onSelectionPointerMove, { passive: true })
      window.addEventListener("pointerup", onSelectionPointerUp, { passive: true })
      window.addEventListener("pointercancel", onSelectionPointerUp, { passive: true })
      document.addEventListener("selectionchange", onSelectionChange)
      document.addEventListener("copy", onCopy)
      root.addEventListener("keydown", onUserScroll)
      window.addEventListener("ycoding:composer-reserve", onReserve)
      setFollowing(placed() === undefined)
      jumping = false
      jumpingTop = false
      setScrollTop(root.scrollTop)
      const anchor = placed()
      if (anchor) {
        virtual.write(root, anchor.top)
        pinnedTop = root.scrollTop
      }
      if (!anchor) pin()
      restorePosition()
      visibility.maybeExecute()
    }
    start()
    createEffect(() => { if (active()) start(); else stop() })
    let jumpRevision = 0
    let revealedTool: string | undefined
    const releaseTool = () => {
      if (revealedTool !== undefined) virtual.release(revealedTool)
      revealedTool = undefined
    }
    let promptOrigin: HTMLElement | undefined
    const closeMap = () => {
      wrapper?.removeAttribute("data-prompt-map")
      promptOrigin = undefined
    }
    createEffect(on(promptSource, () => {
      jumpRevision++
      releaseTool()
      closeMap()
    }, { defer: true }))
    const leaveMap = (event: FocusEvent) => {
      if (event.target instanceof Element && event.target.closest(".transcript-navigation__rail") &&
        !(event.relatedTarget instanceof Element && event.relatedTarget.closest(".transcript-navigation__rail"))) closeMap()
    }
    const dismissMap = (event: KeyboardEvent) => {
      if (event.key !== "Escape" || event.isComposing || !wrapper?.hasAttribute("data-prompt-map")) return
      event.stopPropagation()
      event.preventDefault()
      const origin = promptOrigin
      closeMap()
      if (origin?.isConnected && origin !== document.body && !origin.closest("[inert]")) origin.focus({ preventScroll: true })
      if (document.activeElement instanceof HTMLElement && document.activeElement.closest(".transcript-navigation__rail")) document.activeElement.blur()
    }
    wrapper?.addEventListener("focusout", leaveMap)
    wrapper?.addEventListener("keydown", dismissMap)
    const stopScreen = onScreenEvent((screen, event) => {
      const revision = ++jumpRevision
      releaseTool()
      if (screen !== 78) closeMap()
      if (!active() || (screen !== 78 && screen !== 79 && screen !== 80)) return
      if (!claimSessionToolJump(event)) return
      clearTimeout(noticeTimer)
      if (!wrapper) return
      const rendered = resolveTranscriptScreenTarget<HTMLElement>(wrapper, screen)
      if (!rendered && screen !== 78) {
        const source = rows().findLast(row => row.kind === "message" && (screen === 80
          ? row.message.kind === "recall"
          : hasTranscriptTool(row.message)))
        if (source) {
          revealedTool = source.id
          virtual.reveal(source.id)
        }
      }
      const row = revealedTool && list?.querySelector<HTMLElement>(`[data-message-id="${CSS.escape(revealedTool)}"]`)
      const target = rendered ?? (row ? resolveTranscriptScreenTarget<HTMLElement>(row, screen) : undefined)
      if (!target) {
        releaseTool()
        setScreenNotice(sessionToolPrerequisite(screen, remote.state().view?.recall))
        noticeTimer = setTimeout(() => setScreenNotice(undefined), 6_000)
        return
      }
      setScreenNotice(undefined)
      const owner = remote.state()
      if (screen === 78 && wrapper) {
        if (document.activeElement instanceof HTMLElement && !document.activeElement.closest(".transcript-navigation__rail")) promptOrigin = document.activeElement
        wrapper.setAttribute("data-prompt-map", "")
      }
      if (screen !== 78) setFollowing(false)
      if (target.shouldClick) target.element.click()
      queueMicrotask(() => {
        const current = remote.state()
        if (jumpRevision !== revision || !active() || !mounted || !wrapper?.contains(target.element) ||
          current.activeDeviceID !== owner.activeDeviceID || current.activeSessionID !== owner.activeSessionID || current.generation !== owner.generation || current.view?.sourceEpoch !== owner.view?.sourceEpoch) return
        if (screen !== 78) {
          if (scrollRoot && row) virtual.write(scrollRoot, scrollRoot.scrollTop + target.element.getBoundingClientRect().top - scrollRoot.getBoundingClientRect().top)
          target.element.scrollIntoView({ block: "nearest" })
          target.element.focus({ preventScroll: true })
          return
        }
        target.element.focus({ preventScroll: true })
        const ticks = target.element.closest(".transcript-navigation__ticks")
        if (!ticks) return
        const bounds = ticks.getBoundingClientRect()
        const tick = target.element.getBoundingClientRect()
        if (tick.top < bounds.top) ticks.scrollTop += tick.top - bounds.top
        if (tick.bottom > bounds.bottom) ticks.scrollTop += tick.bottom - bounds.bottom
      })
    })
    onCleanup(() => {
      releaseTool()
      wrapper?.removeEventListener("focusout", leaveMap)
      wrapper?.removeEventListener("keydown", dismissMap)
    })
    onCleanup(() => { stopScreen(); mounted = false; remote.store.readAt(undefined); stop(); if (settling !== undefined) cancelAnimationFrame(settling) })
  })

  createComputed(() => {
    const current = ids()
    const session = activeSession()
    if (session !== enteredSession) {
      enteredSession = session
      entered = new Set(current)
      arrivals.clear()
      return
    }
    const arrived = new Set(current.filter((id) => !entered.has(id)))
    for (const id of arrived) entered.add(id)
    arrivals = arrived
    queueMicrotask(() => { if (arrivals === arrived) arrivals = new Set() })
  })

  createEffect(() => {
    const activeNow = active()
    const current = activeSession()
    if (current !== sessionID) {
      sessionID = current
      setFollowing(placed() === undefined)
      jumping = false
      jumpingTop = false
    }
    contentUpdate = activeNow && following()
    if (!contentUpdate) return
    rows()
    endContentUpdate.maybeExecute()
    pin()
  })

  const readComponent = (event: Event) => {
    if (!(event.target instanceof Element)) return
    if (!event.target.closest(".native-card") && !(event.target.closest(".transcript-image, .video-result__poster") && distance() > 1)) return
    jumping = false
    setFollowing(false)
  }
  return <div class="transcript-navigation" classList={{ "transcript-navigation--empty": ids().length === 0 && !screenNotice() }} ref={wrapper} data-running={status() === "running" ? "" : undefined} data-waiting={props.waiting ? "" : undefined} data-live={live() ? "" : undefined} onFocusIn={readComponent} onPointerDown={readComponent}>
    <PromptRail prompts={ticks()} visible={visible()} onSelect={selectPrompt} actions={promptActions} />
    <Show when={finding() && active()}><ConversationFind find={find} cancel={cancelFind} show={showFound} close={closeFind} /></Show>
    <Show when={screenNotice()}>{(message) => <p class="transcript-navigation__history-error" role="status">{message()}</p>}</Show>
    <Show when={historyHeader() === "loading"}><div class="transcript-navigation__history-loading"><LoadingPlaceholder kind="history" label="Loading older messages…" /></div></Show>
    <Show when={historyHeader() === "beginning"}><p class="transcript-navigation__beginning">Beginning of conversation</p></Show>
    <Show when={historyHeader() === "error"}><p class="transcript-navigation__history-error" role="alert">{remote.state().history?.error} <button type="button" onClick={() => void loadOlder()}>Retry older history</button></p></Show>
    <ol class="transcript" ref={list} style={{ "block-size": `${virtual.virtualizer.getTotalSize()}px` }}>
      <For each={virtual.rendered()}>{(id) => {
        const row = virtual.row(id)
        const settled = !arrivals.has(id)
        const step = settled ? 0 : Math.min(6, Math.max(0, virtual.rendered().filter((key) => arrivals.has(key)).indexOf(id)))
        const item = createMemo<TranscriptRow>((previous) => {
          const current = rows()[row.index()]
          return current?.id === id ? current : previous
        }, rows()[row.index()]!)
        const spine = createMemo(() => spineMark(item()))
        const message = () => { const current = item(); return current.kind === "message" ? current.message : undefined }
        const decision = () => { const current = item(); return current.kind === "decision" ? current.decision : undefined }
        const continued = () => { const current = item(); return current.kind === "message" && current.continued }
        const first = () => { const current = message(); return current !== undefined && current.id === id }
        const prompt = () => { const current = message(); return current !== undefined && (current.kind === "user" || dotSteerDisplay(current) !== undefined) }
        return <li class="transcript-navigation__item" classList={{ "motion-enter": !settled }} data-message-id={id} data-index={row.index()} data-settled={settled ? "" : undefined} data-prompt-id={prompt() ? id : undefined} data-spine={spine()?.kind} data-last={row.index() === ids().length - 1 ? "" : undefined} tabindex={prompt() ? -1 : undefined} style={{ "inset-block-start": `${row.top()}px`, "--yc-enter-step": String(step) }}
          onFocusOut={(event) => { if (!(event.relatedTarget instanceof Node) || !event.currentTarget.contains(event.relatedTarget)) virtual.release(id) }}
          ref={(element) => {
            row.measure(element)
            const hasComposition = createMemo(() => {
              const value = message()
              return value?.kind === "assistant" && !value.shortened && value.parts.some(part => part.kind === "text" && part.text.includes("```ycoding-ui"))
            })
            createEffect(() => {
              if (!hasComposition()) return
              const measure = () => {
                if (active() && element.offsetParent && row.index() >= 0) virtual.virtualizer.resizeItem(row.index(), element.offsetHeight)
              }
              const observer = new MutationObserver(measure)
              observer.observe(element, { childList: true, subtree: true })
              queueMicrotask(measure)
              onCleanup(() => observer.disconnect())
            })
            onMount(() => {
              if (pendingFocus !== id) return
              pendingFocus = undefined
              element.focus({ preventScroll: true })
            })
          }}><Show when={spine()}>{(mark) => <SpineNode mark={mark()} />}</Show><Show when={row.index() === ids().length - 1}><span class="spine-tail" aria-hidden="true" /></Show><Show when={decision()}>{(value) => <GuardrailDecisionRows decisions={[value()]} />}</Show><Show when={item().kind === "gap"}><TranscriptGapRow failed={(() => { const current = item(); return current.kind === "gap" && current.failed })()} /></Show><Show when={message()}><MessageRow preview={setPreview} message={() => message()!} continued={continued()} head={first()} /></Show></li>
      }}</For>
    </ol>
    <Show when={preview()} keyed>{target => <ArtifactPreview target={target} close={() => setPreview(undefined)} />}</Show>
    <div class="transcript-navigation__activity" ref={activitySlot} style={{ "--activity-reserve": heldActivityHeight() !== undefined ? `${heldActivityHeight()}px` : undefined }}><TranscriptActivityRow visible={props.active !== false && visibleDocument()} /></div>
    <Show when={jumpSlot()}>{(slot) => <Portal mount={slot()}><JumpControls hidden={!active()} clearance={clearance()} onReturn={returnAnchor() !== undefined ? returnToAnchor : undefined} onFind={targets().top || targets().bottom || hasReader() ? openFind : undefined} onTop={targets().top ? jumpToTop : undefined} onBottom={targets().bottom ? jumpToBottom : undefined} /></Portal>}</Show>
  </div>
}
