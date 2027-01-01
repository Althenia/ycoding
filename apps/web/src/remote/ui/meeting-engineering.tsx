import { For, Show, batch, createEffect, createMemo, createSignal, on, onCleanup, onMount } from "solid-js"
import { isSessionID } from "@ycoding-ai/remote"
import { appUpdate } from "../../pwa/update"
import { formatSegmentStamp, passiveHelp, passiveRecording, reviewIssue, textOf, type MeetingWorkspace, type ReviewEdit } from "../meeting"
import type { QueryScope } from "../queries"
import type { MeetingCitation, MeetingConclusion, MeetingMoment, MeetingReview } from "../../../../shared/src/protocol/generated/v5/ycoding/v5/meeting_pb"

type Project = { desk: MeetingWorkspace; scope: QueryScope; workspaceID: string; sessionID?: string; connected: boolean; device: string; project: string }
const stamp = (time?: bigint) => time === undefined ? "Time unavailable" : `${formatSegmentStamp(time)}.${String(time % 1000n).padStart(3, "0")}`
const problem = (cause: unknown) => cause instanceof Error ? cause.message : "Meeting unavailable. Reconnect and refresh."

export function RecordingImport(props: { owner: Project; onOpen?: (id: string) => Promise<boolean> }) {
  const owner = props.owner
  const [open, setOpen] = createSignal(false)
  const [location, setLocation] = createSignal("")
  const [provider, setProvider] = createSignal("")
  const [title, setTitle] = createSignal("")
  const [busy, setBusy] = createSignal(false)
  const [error, setError] = createSignal("")
  const [imported, setImported] = createSignal<string>()
  const handle = () => location().trim().startsWith("yminutes://")
  const input = (): ReviewEdit => ({
    action: "import", session_id: owner.sessionID,
    ...(handle() ? { package: location().trim() } : { path: location().trim(), provider: provider() }),
    ...(title().trim() ? { text: title().trim() } : {}),
  })
  let closed = false
  let trigger: HTMLButtonElement | undefined
  let pathField: HTMLInputElement | undefined
  onCleanup(() => { closed = true })
  onCleanup(appUpdate.holdWhile(() => busy() || !!location() || !!title()))
  const toggle = () => {
    if (busy()) return
    setOpen(!open())
    queueMicrotask(() => (open() ? pathField : trigger)?.focus())
  }
  const blocked = () => busy() || !owner.connected || !!owner.desk.revoked() || !imported() && !!reviewIssue(input())
  const submit = async () => {
    if (blocked()) return
    setBusy(true)
    setError("")
    const scope = owner.scope
    const session = owner.sessionID
    const current = () => !closed && owner.connected && owner.scope.generation === scope.generation && session === owner.sessionID
    const id = imported() ?? await owner.desk.revise(scope, owner.workspaceID, input()).then(result => textOf(result.meetingId), cause => {
      if (current()) setError(problem(cause))
      return undefined
    })
    if (id && current()) {
      setImported(id)
      const opened = await props.onOpen?.(id)
      if (!opened && current()) setError("Imported. Reopen the saved meeting without sending the recording again.")
    }
    if (!closed && !current()) setError("Connection or Session changed. Check meeting history before trying again.")
    setBusy(false)
  }
  return <div class="engineering-import">
    <div class="meeting-controls"><span class="meeting-meta">{owner.project} · {owner.device}</span>
      <button ref={trigger} type="button" class="button button--secondary" aria-expanded={open()} disabled={busy()} onClick={toggle}>Import recording</button>
    </div>
    <Show when={open()}>
      <form class="engineering-form" onSubmit={event => { event.preventDefault(); void submit() }} onKeyDown={event => {
        if (event.key !== "Escape") return
        event.preventDefault()
        event.stopPropagation()
        toggle()
      }}>
        <strong>Private · files on the connected computer</strong>
        <span>{passiveHelp}</span>
        <label class="field">Project recording or YMinutes package<input ref={pathField} class="input" required maxLength={4096} autocomplete="off" spellcheck={false} readOnly={busy() || !!imported()} value={location()} placeholder="recordings/review.mp4 or yminutes://…" onInput={event => {
          setError("")
          setLocation(event.currentTarget.value)
          if (handle()) setProvider("")
        }} /></label>
        <Show when={!handle()} fallback={<span>Reuse saved evidence without transcribing again.</span>}>
          <label class="field">Send this recording to<select class="select" required disabled={busy() || !!imported()} value={provider()} onChange={event => { setError(""); setProvider(event.currentTarget.value) }}><option value="">Choose provider</option><option value="google">Google</option><option value="openai">OpenAI</option></select></label>
        </Show>
        <label class="field">Title<input class="input" maxLength={256} readOnly={busy() || !!imported()} value={title()} placeholder="Recording" onInput={event => setTitle(event.currentTarget.value)} /></label>
        <Show when={!owner.sessionID || location().trim()}><span class="field__hint">{reviewIssue(input())}</span></Show>
        <Show when={error()}><div class="meeting-alert meeting-alert--row" role="alert">{error()}
          <Show when={!imported()}><button type="button" class="button button--secondary" disabled={!owner.connected || owner.desk.recentLoading()} onClick={() => void owner.desk.listRecent(owner.scope, owner.workspaceID)}>Refresh meetings</button></Show>
        </div></Show>
        <button type="submit" class="button button--primary" disabled={blocked()}>{busy() ? imported() ? "Opening meeting…" : "Importing…" : imported() ? "Open imported meeting" : handle() ? "Open package" : "Import with YMinutes"}</button>
      </form>
    </Show>
  </div>
}

const momentKey = (moment: MeetingMoment) => JSON.stringify([textOf(moment.segment?.id), textOf(moment.sourceId), textOf(moment.evidenceId), String(moment.evidenceRevision), String(moment.revision)])
const findingID = (item?: MeetingConclusion) => textOf(item?.finding?.id)
const workID = (item?: MeetingConclusion) => {
  const id = textOf(item?.workSession)
  return isSessionID(id) && textOf(item?.workState) !== "unavailable" ? id : undefined
}
const previousWork = (item: MeetingConclusion) => textOf(item.workState) === "previous"
const changed = "The finding or evidence changed. Select the current finding to continue."

function SavedSources(props: { label: string; sources: readonly MeetingCitation[] }) {
  return <Show when={props.sources.length > 0}>
    <div class="engineering-sources" role="group" aria-label={props.label}>
      <strong>{props.label}</strong>
      <For each={props.sources}>{source => <div class="engineering-source">
        <strong>{textOf(source.path)}{source.firstLine > 0 ? `:${source.firstLine}–${source.lastLine}` : ""}</strong>
        <div class="meeting-meta">Saved revision · {textOf(source.revision)}</div>
        <Show when={textOf(source.issue)}>{issue => <p class="meeting-alert">{issue()}</p>}</Show>
        <Show when={textOf(source.excerpt)}>{excerpt => <pre>{excerpt()}</pre>}</Show>
      </div>}</For>
    </div>
  </Show>
}

function mediaKind(moment: MeetingMoment): "clip" | "frame" | undefined {
  if (!moment.finalised || !moment.revision || !textOf(moment.sourceId) || !textOf(moment.evidenceId) || !moment.evidenceRevision) return undefined
  const source = textOf(moment.segment?.source)
  if (source === "ocr" || source === "visual") return /^[\w-]{1,128}$/.test(textOf(moment.frameId) ?? "") ? "frame" : undefined
  const track = textOf(moment.track)
  const start = moment.segment?.startMs
  const end = moment.segment?.endMs
  if ((source === "remote" || source === "microphone") && track?.trim() && track !== "mixed" && track.length <= 80 &&
    start !== undefined && end !== undefined && end > start && end - start <= 300_000n) return "clip"
  return undefined
}

type MediaSelection = {
  moment: MeetingMoment
  action: "frame" | "clip"
  sessionID: string
  scope: QueryScope
  trigger: HTMLButtonElement
  error: ReturnType<typeof createSignal<string>>
}

function MomentPreview(props: { owner: Project; meetingID: string; selected: MediaSelection; close: () => void; retry: () => void }) {
  const item = props.selected
  const controller = new AbortController()
  const [url, setURL] = createSignal<string>()
  const [error, setError] = item.error
  const at = stamp(item.moment.segment?.startMs)
  const frame = item.action === "frame"
  let player: HTMLAudioElement | undefined
  const release = () => {
    if (player) {
      player.pause()
      player.removeAttribute("src")
      player.load()
      player = undefined
    }
    const source = url()
    if (source) URL.revokeObjectURL(source)
    setURL(undefined)
  }
  const failed = () => {
    if (controller.signal.aborted || !url()) return
    release()
    setError("This browser could not open the preview. The saved text is still available.")
  }
  onMount(() => {
    void props.owner.desk.revise(item.scope, props.owner.workspaceID, {
      action: item.action, session_id: item.sessionID, meeting_id: props.meetingID,
      segment_id: textOf(item.moment.segment?.id), revision: String(item.moment.revision),
    }, controller.signal).then(result => {
      if (controller.signal.aborted) return
      const media = result.preview
      if (!media) throw new Error("No preview is available for this moment.")
      setURL(URL.createObjectURL(new Blob([media.data.slice()], { type: textOf(media.mime) })))
    }).catch(cause => {
      if (!controller.signal.aborted) setError(problem(cause))
    })
    const hide = () => { if (document.hidden) props.close() }
    document.addEventListener("visibilitychange", hide)
    window.addEventListener("pagehide", props.close)
    onCleanup(() => {
      document.removeEventListener("visibilitychange", hide)
      window.removeEventListener("pagehide", props.close)
    })
  })
  onCleanup(() => { controller.abort(); release() })
  const waiting = () => !url() && !error()
  return <div class="engineering-preview" role="region" aria-label={`${frame ? "Frame" : "Clip"} at ${at}`}>
    <div class="meeting-controls">
      <span class="meeting-meta" role="status">{waiting() ? "Loading preview…" : `${frame ? "Frame" : "Clip"} · ${at}`}</span>
      <button type="button" class="button button--ghost" onClick={() => { props.close(); item.trigger.focus({ preventScroll: true }) }}>{waiting() ? "Cancel preview" : "Close preview"}</button>
    </div>
    <Show when={error()}>{reason => <>
      <p class="meeting-alert" role="alert">{reason()}</p>
      <button type="button" class="button button--secondary" onClick={props.retry}>Retry preview</button>
    </>}</Show>
    <Show when={url()} keyed>{source => frame
      ? <img src={source} alt={`Frame at ${at}: ${textOf(item.moment.segment?.text) ?? ""}`} draggable={false} onError={failed} />
      : <audio ref={player} controls controlslist="nodownload noremoteplayback" disableremoteplayback preload="metadata" aria-label={`Clip at ${at}`} src={source} onError={failed} />
    }</Show>
  </div>
}

export function EvidenceReview(props: { owner: Project; meetingID: string; openSession?: (id: string) => void; onDeleted: () => void }) {
  const owner = props.owner
  const saved = owner.desk.reader(owner.scope, owner.workspaceID, props.meetingID)
  const [page, setPage] = createSignal<MeetingReview>()
  const [focus, setFocus] = createSignal(saved.finding)
  const [detail, setDetail] = createSignal<MeetingReview>()
  const [question, setQuestion] = createSignal(saved.question)
  const [paths, setPaths] = createSignal(saved.paths)
  const [correction, setCorrection] = createSignal(saved.correction)
  const [deleting, setDeleting] = createSignal<string>()
  const [pending, setPending] = createSignal("")
  const [status, setStatus] = createSignal("")
  const [error, setError] = createSignal("")
  const [stale, setStale] = createSignal(true)
  const [share, setShare] = createSignal(saved.share)
  const [media, setMedia] = createSignal<MediaSelection>()
  const selected = createMemo(() => detail()?.conclusions[0])
  const card = () => page()?.cards[0]
  const revision = () => textOf(card()?.revision)
  const session = () => owner.sessionID
  const passive = () => passiveRecording(card())
  const review = () => focus() ? detail() : page()
  const evidence = () => review()?.moments ?? []
  const mediaAvailable = () => textOf(card()?.source) === "YMinutes" && textOf(card()?.meeting?.status) === "stopped"
  const inspected = createMemo(() => {
    const cited = new Set(selected()?.citations.map(source => textOf(source.id)))
    return review()?.sources.filter(source => !cited.has(textOf(source.id))) ?? []
  })
  const busy = () => !!pending()
  const running = () => pending() === "analyze" || textOf(page()?.state) === "running"
  const blocked = () => !owner.connected || busy() || stale() || !revision() || running()
  const closeMedia = () => setMedia(undefined)
  createEffect(() => {
    const item = media()
    if (item && (blocked() || !mediaAvailable() || owner.desk.revoked() || correction() || deleting() || item.sessionID !== session() ||
      item.scope.deviceID !== owner.scope.deviceID || item.scope.generation !== owner.scope.generation || !evidence().includes(item.moment))) closeMedia()
  })
  const showMedia = (moment: MeetingMoment, trigger: HTMLButtonElement) => {
    const sessionID = session()
    const action = mediaKind(moment)
    const previous = media()
    if (blocked() || owner.desk.revoked() || correction() || deleting() || !action || !isSessionID(sessionID) ||
      !evidence().includes(moment) || !mediaAvailable() || previous?.moment === moment && !previous.error[0]()) return
    const top = previous && trigger.getBoundingClientRect().top
    setMedia({ moment, action, trigger, sessionID, scope: owner.scope, error: createSignal("") })
    if (pane && top !== undefined) pane.scrollTop += trigger.getBoundingClientRect().top - top
    if (previous?.moment === moment) trigger.focus({ preventScroll: true })
  }
  const unverified = createMemo(() => {
    const item = selected()
    return !item || !!item.staleReason || !textOf(item.revision)?.trim() ||
      textOf(item.kind) === "impact" && !item.citations.some(source => source.firstLine > 0) ||
      item.citations.some(source => !!source.issue || !textOf(source.revision)?.trim() || !textOf(source.path)?.trim() || source.lastLine < source.firstLine ||
        detail()?.sources.some(saved => textOf(saved.id) === textOf(source.id) && (saved.issue || textOf(saved.revision) !== textOf(source.revision) ||
          textOf(saved.path) !== textOf(source.path) || saved.firstLine !== source.firstLine || saved.lastLine !== source.lastLine)))
  })
  const workAction = createMemo(() => {
    const item = selected()
    if (!item || unverified() || textOf(item.finding?.status) !== "confirmed" || !textOf(item.acceptance)?.trim()) return undefined
    if (!item.workSession && !item.workState) return "draft"
    if (!workID(item)) return undefined
    if (previousWork(item)) return "draft"
    return textOf(item.workState) === "draft" ? "implement" : undefined
  })
  const analysis = (): ReviewEdit => ({ action: "analyze", revision: revision(), meeting_id: props.meetingID, session_id: session(),
    paths: paths().split("\n").map(line => line.trim()).filter(Boolean), ...(question().trim() ? { text: question().trim() } : {}) })
  let root: HTMLElement | undefined
  let findings: HTMLElement | undefined
  let pane: HTMLElement | undefined
  let closed = false
  let ticket = 0
  let restoring = true
  let frame: number | undefined
  const scroller = () => root?.closest<HTMLElement>(".workspace__scroll, .phone__scroll, .meeting-page-host--standalone")
  const remember = () => {
    if (restoring || !owner.connected || !pane || !findings || !root?.isConnected) return
    const scroll = scroller()
    const top = pane.getBoundingClientRect().top
    const anchor = [...pane.querySelectorAll<HTMLElement>("[data-moment]")].find(row => row.getBoundingClientRect().bottom > top)
    const active = document.activeElement
    const field = active instanceof HTMLTextAreaElement || active instanceof HTMLInputElement ? active : undefined
    const previous = saved.position
    const inside = active instanceof HTMLElement && root.contains(active)
    saved.position = {
      outer: top - (scroll?.getBoundingClientRect().top ?? 0), findings: findings.scrollTop, evidence: pane.scrollTop,
      anchor: anchor?.dataset.moment, offset: anchor && anchor.getBoundingClientRect().top - top,
      focus: inside ? active.dataset.reader : previous?.focus,
      start: inside ? field?.selectionStart ?? undefined : previous?.start,
      end: inside ? field?.selectionEnd ?? undefined : previous?.end,
    }
  }
  const restore = (reset = false) => {
    if (frame !== undefined) cancelAnimationFrame(frame)
    const position = saved.position
    const active = document.activeElement
    frame = requestAnimationFrame(() => {
      frame = undefined
      if (closed || !pane || !findings || !root?.isConnected) return
      const scroll = scroller()
      if (position && !reset) {
        findings.scrollTop = position.findings
        pane.scrollTop = position.evidence
        const row = [...pane.querySelectorAll<HTMLElement>("[data-moment]")].find(element => element.dataset.moment === position.anchor)
        if (row && position.offset !== undefined) pane.scrollTop += row.getBoundingClientRect().top - pane.getBoundingClientRect().top - position.offset
        if (scroll) scroll.scrollTop += pane.getBoundingClientRect().top - scroll.getBoundingClientRect().top - position.outer
        const field = [...root.querySelectorAll<HTMLElement>("[data-reader]")].find(element => element.dataset.reader === position.focus)
        if (field && (active === document.activeElement || document.activeElement === document.body)) {
          field.focus({ preventScroll: true })
          if ((field instanceof HTMLInputElement || field instanceof HTMLTextAreaElement) && position.start !== undefined) field.setSelectionRange(position.start, position.end ?? position.start)
        }
      } else if (reset) {
        pane.scrollTop = 0
        if (matchMedia("(max-width: 767px)").matches && focus()) root.querySelector<HTMLElement>(".engineering-detail")?.scrollIntoView({ block: "nearest" })
      } else if (scroll) scroll.scrollTop = 0
      restoring = false
      remember()
    })
  }
  createEffect(() => {
    saved.question = question()
    saved.paths = paths()
    saved.correction = correction()
    saved.share = share()
    saved.finding = focus()
  })
  onCleanup(appUpdate.holdWhile(() => busy() || !!question().trim() || !!paths().trim() || !!correction()))
  onCleanup(() => {
    remember()
    closed = true
    ticket++
    if (frame !== undefined) cancelAnimationFrame(frame)
  })
  const fetchReview = (scope: QueryScope, query: { cursor?: string; finding_id?: string } = {}) => owner.desk.review(scope, owner.workspaceID, { meeting_id: props.meetingID, ...query })
  const load = async (epoch: number, mode: "refresh" | "choose" | "more" | "edited") => {
    const scope = owner.scope
    const prior = page()
    const current = () => !closed && epoch === ticket && owner.connected && scope.generation === owner.scope.generation
    const initial = prior && (mode === "choose" || mode === "more") ? prior : await fetchReview(scope)
    if (!current()) return
    const count = mode === "more" ? saved.pages + 1 : saved.pages
    const next = { ...initial, moments: [...initial.moments] }
    const visited = new Set<string>()
    const seen = new Set(next.moments.map(row => textOf(row.segment?.id)))
    let pages = initial === prior ? saved.pages : 1
    while (pages < count && next.cursor) {
      const cursor = textOf(next.cursor)
      if (!cursor || visited.has(cursor)) throw new Error("Evidence page changed. Refresh this meeting.")
      visited.add(cursor)
      const more = await fetchReview(scope, { cursor })
      if (!current()) return
      if (textOf(more.cards[0]?.revision) !== textOf(initial.cards[0]?.revision) || more.moments.some(row => seen.has(textOf(row.segment?.id))) || textOf(more.cursor) === cursor) throw new Error("Evidence page changed. Refresh this meeting.")
      for (const row of more.moments) seen.add(textOf(row.segment?.id))
      next.moments.push(...more.moments)
      next.cursor = more.cursor
      pages++
    }
    const id = focus()
    const finding = id && next.conclusions.find(item => findingID(item) === id)
    const cited = id && finding ? await fetchReview(scope, { finding_id: id }) : undefined
    if (!current()) return
    const different = id && (!finding || !cited || textOf(cited.cards[0]?.revision) !== textOf(next.cards[0]?.revision) || textOf(cited.conclusions[0]?.revision) !== textOf(finding.revision))
    const changedRevision = mode === "refresh" && finding && saved.revision && saved.revision !== textOf(finding.revision)
    const draft = correction()
    const draftRow = (cited ?? next).moments.find(row => textOf(row.segment?.id) === draft?.id)
    const changedDraft = draft && (!draftRow?.finalised || String(draftRow.revision) !== draft.revision)
    saved.pages = pages
    saved.revision = finding ? textOf(finding.revision) : undefined
    batch(() => {
      setPage(next)
      setDetail(different || changedRevision ? undefined : cited)
      setStale(!!different || !!changedRevision)
      if (different || changedRevision) setError(changed)
      if (changedDraft) setError("This moment changed. Compare the saved wording before making another correction.")
    })
    restore(mode === "choose")
  }
  const run = (name: string, work: (epoch: number) => Promise<void>) => {
    if (!owner.connected || closed || busy() && !(name === "cancel" && pending() === "analyze")) return
    const epoch = ++ticket
    remember()
    closeMedia()
    restoring = true
    setDeleting(undefined)
    setPending(name)
    setError("")
    setStatus("")
    void work(epoch).catch(cause => {
      if (closed || ticket !== epoch) return
      setError(problem(cause))
      setStale(true)
    }).finally(() => {
      if (closed || ticket !== epoch) return
      setPending("")
      if (frame === undefined) restoring = false
    })
  }
  const refresh = () => run("Refreshing", epoch => load(epoch, "refresh"))
  const connection = createMemo(() => owner.connected ? owner.scope.generation : undefined)
  createEffect(on(connection, generation => {
    ticket++
    restoring = true
    setStale(true)
    setDeleting(undefined)
    setPending("")
    if (generation !== undefined) refresh()
  }))
  createEffect(() => {
    const scroll = scroller()
    scroll?.addEventListener("scroll", remember, { passive: true })
    onCleanup(() => scroll?.removeEventListener("scroll", remember))
  })
  const choose = (id?: string) => {
    if (!owner.connected || busy() || correction()) return
    setFocus(id)
    setDetail(undefined)
    saved.position = undefined
    run("Reading evidence", epoch => load(epoch, "choose"))
  }
  const edit = (input: ReviewEdit) => {
    const action = input.action
    if (action === "cancel" ? !running() : blocked()) return
    run(action, async epoch => {
      const result = await owner.desk.revise(owner.scope, owner.workspaceID, { meeting_id: props.meetingID, ...input })
      if (action === "delete") return props.onDeleted()
      if (closed || ticket !== epoch) return
      if (action === "correct") setCorrection(undefined)
      setStatus(action === "cancel" ? "Cancellation requested" : textOf(result.state) ?? "Updated")
      await load(epoch, "edited")
    })
  }
  const act = (action: "confirm" | "reject-finding" | "draft" | "implement") => {
    const item = selected()
    if (!item || unverified() || correction()) return
    if ((action === "draft" || action === "implement") && action !== workAction()) return
    edit({ action, finding_id: findingID(item), revision: textOf(item.revision) })
  }
  const disabled = () => blocked() || !!correction()
  return <section ref={root} class="engineering" aria-label="Private engineering review" aria-busy={busy()} onFocusIn={remember} onKeyUp={remember} onKeyDown={event => {
    const item = media()
    if (!item || event.key !== "Escape" || event.defaultPrevented) return
    event.preventDefault()
    event.stopPropagation()
    closeMedia()
    item.trigger.focus({ preventScroll: true })
  }}>
    <header class="meeting-controls"><h2>Engineering review</h2>
      <button type="button" class="button button--ghost" disabled={busy() || !owner.connected} onClick={refresh}>Refresh</button>
      <button type="button" class="button button--ghost" disabled={disabled() || !!passive()} onClick={() => setDeleting(deleting() ? undefined : revision())}>Delete meeting</button>
    </header>
    <div class="meeting-meta">Private · {textOf(page()?.project) ?? owner.project} · {owner.device}<Show when={card()}> · {textOf(card()?.coverage)} · {card()?.unresolved} to review</Show></div>
    <Show when={deleting()}>{expected => <div class="meeting-controls"><span>Remove this meeting and its analysis? Source files and linked work remain.</span><button type="button" class="button button--danger" disabled={disabled() || revision() !== expected()} onClick={() => edit({ action: "delete", confirmed: true, revision: expected() })}>Delete permanently</button><button type="button" class="button button--ghost" onClick={() => setDeleting(undefined)}>Keep</button></div>}</Show>
    <div class="meeting-meta" role="status">{!owner.connected ? "Reconnect to check this review. Nothing will be resent." : pending() || [status(), textOf(page()?.state), textOf(page()?.issue), textOf(card()?.issue)].filter(Boolean).join(" · ")}</div>
    <Show when={error()}><p class="meeting-alert" role="alert">{error()}</p></Show>
    <Show when={passive()}>{sid => <div class="meeting-controls"><span>YMinutes · {textOf(card()?.meeting?.status)}</span><button type="button" class="button button--secondary" disabled={blocked()} onClick={() => edit({ action: "passive-stop", session_id: sid() })}>{textOf(card()?.meeting?.status) === "recording" ? "Stop passive capture" : "Recover passive capture"}</button></div>}</Show>
    <Show when={textOf(page()?.summary)}>{summary => <p>{summary()}</p>}</Show>
    <div class="engineering-pair" style={{ "--finding-share": `${share()}%` }}>
      <section ref={findings} aria-label="Findings" onScroll={remember}>
        <For each={page()?.conclusions} fallback={<Show when={page()}><p class="meeting-empty">No findings yet.{!passive() && page()?.moments.some(row => row.finalised) && !page()?.state ? " Analyze finalized evidence to start." : ""}</p></Show>}>{item => (
          <button type="button" class="engineering-finding" data-reader={`finding:${findingID(item)}`} disabled={!owner.connected || busy() || !!correction()} aria-pressed={focus() === findingID(item)} onClick={() => choose(findingID(item))}>
            <span class="meeting-meta">{textOf(item.kind)} · {textOf(item.staleReason) ? "Needs review" : textOf(item.finding?.status)}<Show when={textOf(item.workState)}> · {previousWork(item) ? "Previous work" : textOf(item.workState)}</Show></span>{textOf(item.finding?.text)}
          </button>
        )}</For>
        <Show when={selected()}>{item => <div class="engineering-form engineering-detail">
          <Show when={textOf(item().staleReason)}>{why => <p class="meeting-alert">{why()}</p>}</Show>
          <Show when={textOf(item().acceptance)}>{acceptance => <p><strong>Acceptance</strong><br />{acceptance()}</p>}</Show>
          <Show when={unverified() && !item().staleReason}><p class="meeting-alert">Source evidence is unavailable. Check the project revision before acting.</p></Show>
          <Show when={previousWork(item())}><p>The previous task used earlier evidence. It doesn’t cover this revision.</p></Show>
          <div class="meeting-controls">
            <Show when={!unverified() && textOf(item().finding?.status) !== "confirmed"}><button type="button" disabled={disabled()} class="button button--secondary" onClick={() => act("confirm")}>Confirm</button></Show>
            <Show when={!unverified() && textOf(item().finding?.status) !== "rejected"}><button type="button" disabled={disabled()} class="button button--ghost" onClick={() => act("reject-finding")}>Reject</button></Show>
            <Show when={workAction() === "draft"}><button type="button" disabled={disabled()} class="button button--secondary" onClick={() => act("draft")}>{previousWork(item()) ? "Draft new task" : "Draft task"}</button></Show>
            <Show when={workID(item())}>{id => <button type="button" data-reader="work" disabled={blocked() || !props.openSession} class="button button--secondary" onClick={() => { remember(); props.openSession?.(id()) }}>{previousWork(item()) ? "Open previous work" : `Open work · ${textOf(item().workState) ?? "Status unavailable"}`}</button>}</Show>
            <Show when={workAction() === "implement"}><button type="button" class="button button--primary" disabled={disabled()} onClick={() => act("implement")}>Start implementation</button></Show>
          </div>
          <Show when={textOf(item().workState) === "unavailable"}><p class="meeting-alert">Linked work is unavailable. Refresh to check access.</p></Show>
          <Show when={!previousWork(item()) && textOf(item().verification)}>{value => <p>Verification · {value()}</p>}</Show>
          <Show when={!previousWork(item()) && textOf(item().diff)}>{value => <div class="engineering-changes" role="region" aria-label="Linked work changes">
            <strong>Linked work changes</strong>
            <pre>{value()}</pre>
          </div>}</Show>
        </div>}</Show>
      </section>
      <div class="engineering-grip" role="separator" data-reader="grip" aria-label="Resize evidence" aria-orientation="vertical" aria-valuemin={28} aria-valuemax={62} aria-valuenow={share()} tabIndex={0}
        onKeyDown={event => { if (event.key === "ArrowLeft" || event.key === "ArrowRight") { event.preventDefault(); setShare(old => Math.min(62, Math.max(28, old + (event.key === "ArrowRight" ? 2 : -2)))) } }}
        onPointerDown={event => { if (event.button === 0) event.currentTarget.setPointerCapture(event.pointerId) }} onPointerMove={event => {
          if (!event.currentTarget.hasPointerCapture(event.pointerId)) return
          const box = event.currentTarget.parentElement?.getBoundingClientRect()
          if (box) setShare(Math.min(62, Math.max(28, Math.round((event.clientX - box.left) * 100 / box.width))))
        }} />
      <section ref={pane} aria-label="Supporting evidence" onScroll={remember}>
        <div class="meeting-controls"><strong>{focus() ? "Cited moments" : "Evidence"}</strong><Show when={focus()}><button class="button button--ghost" type="button" disabled={busy() || !owner.connected || !!correction()} onClick={() => choose()}>All moments</button></Show></div>
        <SavedSources label="Cited sources" sources={selected()?.citations ?? []} />
        <Show when={!focus()}><SavedSources label="Inspected sources" sources={inspected()} /></Show>
        <For each={evidence()} fallback={<Show when={page() && !busy() && !error() && !inspected().length && !selected()?.citations.length}><p class="meeting-empty">No evidence reported.</p></Show>}>{moment => {
          const id = textOf(moment.segment?.id)
          const body = textOf(moment.segment?.text) ?? ""
          const raw = textOf(moment.rawText) ?? textOf(moment.segment?.originalText)
          const key = momentKey(moment)
          const kind = mediaKind(moment)
          const opened = () => media()?.moment === moment ? media() : undefined
          return <article class="engineering-source" data-moment={key}>
            <div class="meeting-meta">{[stamp(moment.segment?.startMs) + (moment.segment?.endMs === undefined ? "" : `–${stamp(moment.segment.endMs)}`), textOf(moment.track) ?? textOf(moment.segment?.source), moment.finalised ? `r${moment.revision}` : "Provisional", textOf(moment.speaker), textOf(moment.precision), ...moment.flags.map(textOf)].filter(Boolean).join(" · ")}</div>
            <p>{body}</p><Show when={raw && raw !== body}><p class="meeting-meta">Original · {raw}</p></Show>
            <Show when={textOf(moment.segment?.translatedText)}>{translation => <p>Translation · {translation()}</p>}</Show>
            <span class="meeting-meta">{[textOf(moment.sourceId), textOf(moment.evidenceId), moment.evidenceRevision ? `r${moment.evidenceRevision}` : undefined, ...moment.languages.map(textOf)].filter(Boolean).join(" · ")}</span>
            <div class="meeting-controls">
              <Show when={moment.finalised && id}><button class="button button--ghost" data-reader={`correct:${id}`} type="button" disabled={disabled()} onClick={() => {
                setCorrection({ id: id ?? "", revision: String(moment.revision), text: body })
                queueMicrotask(() => root?.querySelector<HTMLTextAreaElement>("article textarea")?.focus())
              }}>Correct</button></Show>
              <Show when={kind && mediaAvailable()}>
                <button class="button button--ghost" type="button" data-reader={`preview:${id}`} aria-expanded={!!opened()} aria-disabled={!!opened() && !opened()?.error[0]()} disabled={disabled() || !!deleting() || !isSessionID(session())} onClick={event => showMedia(moment, event.currentTarget)}>Get {kind}</button>
              </Show>
            </div>
            <Show when={opened()} keyed>{item => <MomentPreview owner={owner} meetingID={props.meetingID} selected={item} close={closeMedia} retry={() => showMedia(moment, item.trigger)} />}</Show>
            <Show when={correction()?.id === id && correction()}>{draft => <form class="engineering-form" onSubmit={event => {
              event.preventDefault()
              if (moment.finalised && draft().revision === String(moment.revision)) edit({ action: "correct", revision: draft().revision, segment_id: draft().id, text: draft().text })
            }}>
              <label class="field">Correction<textarea data-reader="correction" maxLength={4096} class="textarea" value={draft().text} onSelect={remember} onInput={event => setCorrection({ ...draft(), text: event.currentTarget.value })} /></label>
              <div class="meeting-controls"><button class="button button--secondary" type="submit" disabled={blocked() || !moment.finalised || draft().revision !== String(moment.revision) || !draft().text.trim() || draft().text === body}>Save correction</button><button type="button" class="button button--ghost" disabled={busy()} onClick={() => setCorrection(undefined)}>Cancel</button></div>
            </form>}</Show>
          </article>
        }}</For>
        <Show when={focus()}><SavedSources label="Other inspected sources" sources={inspected()} /></Show>
        <Show when={!focus() && textOf(page()?.cursor)}><button type="button" class="button button--secondary" disabled={disabled()} onClick={() => run("Reading more", epoch => load(epoch, "more"))}>More evidence</button></Show>
      </section>
    </div>
    <form class="engineering-question" onSubmit={event => {
      event.preventDefault()
      if (!disabled() && !reviewIssue(analysis())) edit(analysis())
    }}>
      <label class="field">Ask privately<input class="input" data-reader="question" autocomplete="off" value={question()} maxLength={4096} placeholder="What changed?" onInput={event => setQuestion(event.currentTarget.value)} /></label>
      <label class="field">Project files · one per line<textarea class="textarea" data-reader="paths" rows={2} placeholder="src/api.ts#L1-L24" value={paths()} onInput={event => setPaths(event.currentTarget.value)} /></label>
      <Show when={running()} fallback={<button type="submit" disabled={disabled() || !!passive() || !page()?.moments.some(row => row.finalised) || !!reviewIssue(analysis())} class="button button--primary">Analyze</button>}><button type="button" class="button button--secondary" disabled={!owner.connected || pending() === "cancel"} onClick={() => edit({ action: "cancel" })}>Cancel analysis</button></Show>
    </form>
    <Show when={revision() && reviewIssue(analysis())}>{issue => <p class="field__error">{issue()}</p>}</Show>
  </section>
}
