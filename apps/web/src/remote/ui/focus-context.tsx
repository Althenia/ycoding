import { For, Show, createEffect, createMemo, createSignal, createUniqueId, on, onCleanup, onMount, type JSX } from "solid-js"
import { Collapsible } from "../../ui/collapsible"
import { Icon } from "../../ui/icon"
import { RemoteLimits } from "@ycoding-ai/remote"
import { usageURL } from "../alert"
import { approvalWord, executionModeWord } from "../autonomy"
import { useRemote } from "../context"
import { createRemoteQuery } from "../query"
import { contextBreakdownCategories, contextWindowDisplay, createSessionView, modelLabel, type ContextPoint } from "../projection"
import { GuardrailDecisionRows } from "./decision-grades"
import { arcDashLength, buildContextCategories, buildContextTurns, buildEmptyContextCategories, buildMeasuredSegments, buildRingArcs, compactTokens, formatDeltaTokens, originalHistory, parseScreenNumber, resolveContextSource, childContextNotice } from "./focus-context-model"
import { transcriptContextMessages } from "./shell-model"
import { sessionCostText } from "./status-footer-model"
import { costCoverage, inclusiveCostText } from "./usage-accounting"
import { zonedTime } from "./usage-model"
import { readableSessionTitle } from "./team-model"
import "./focus-context.css"

const count = (value: number) => value.toLocaleString("en-US")
const taskLabels = { pending: "○ Pending", in_progress: "● In progress", completed: "✓ Done", cancelled: "× Cancelled" }
const colors = ["info", "tool", "accent", "warning", "note", "danger", "ink"]

function Detail(props: { readonly label: string; readonly children: JSX.Element }): JSX.Element {
  const [open, setOpen] = createSignal(false)
  const id = createUniqueId()
  return <section class="focus-row">
    <button type="button" class="focus-disclosure" aria-expanded={open()} aria-controls={id} onClick={() => setOpen(!open())}>
      <span>{props.label}</span><Icon name={open() ? "chevron-down" : "chevron-right"} size={14} />
    </button>
    <Collapsible open={open()} id={id}>{props.children}</Collapsible>
  </section>
}

function contextHistoryChart(points: readonly ContextPoint[], timeZone = "UTC") {
  const measured = points.filter(point => point.used !== undefined && point.limit !== undefined)
  const ceiling = Math.max(1, ...measured.map(point => Math.max(point.limit!, point.used!)))
  const start = points[0]?.at ?? 0
  const span = Math.max(1, (points.at(-1)?.at ?? 0) - start)
  const x = (at: number) => points.length === 1 ? 50 : (at - start) / span * 100
  const y = (value: number) => 40 - value / ceiling * 40
  const segments = points.reduce<ContextPoint[][]>((runs, point) => {
    if (point.used === undefined || point.compaction) return [...runs, []]
    const last = runs.at(-1)
    return last === undefined ? [[point]] : [...runs.slice(0, -1), [...last, point]]
  }, []).filter(run => run.length > 1)
  const label = (point: ContextPoint) => {
    const time = zonedTime(point.at, timeZone)
    if (point.compaction) return `Compaction at ${time}`
    return point.used === undefined ? `Step at ${time}: no measurement` : `Step at ${time}: ${count(point.used)} of ${count(point.limit!)} tokens`
  }
  return {
    lines: segments.map(run => run.map(point => `${x(point.at).toFixed(2)},${y(point.used!).toFixed(2)}`).join(" ")),
    marks: points.map(point => ({ point, label: label(point), x: x(point.at), y: point.used === undefined ? undefined : y(point.used), limit: point.limit === undefined ? undefined : y(point.limit) })),
  }
}

export function FocusContext(props: { readonly initialScreen?: number; readonly parentDetails?: JSX.Element } = {}): JSX.Element {
  const remote = useRemote()
  const state = remote.state
  const [selectedSourceID, setSelectedSourceID] = createSignal<string>()
  const [expandedGroup, setExpandedGroup] = createSignal<string>()
  const [selectedTurn, pickTurn] = createSignal<ContextPoint>()
  const [pendingScreen, setPendingScreen] = createSignal<number>()
  const [busy, setBusy] = createSignal(false)

  const parentView = () => state().view
  const parentID = () => parentView()?.id ?? state().activeSessionID ?? ""
  const tasks = () => state().team?.tasks ?? []
  let previousIdentity: {
    readonly deviceID: ReturnType<typeof state>["activeDeviceID"]
    readonly parentID: string
    readonly sourceEpoch: NonNullable<ReturnType<typeof parentView>>["sourceEpoch"] | undefined
  } | undefined
  createEffect(() => {
    const current = { deviceID: state().activeDeviceID, parentID: parentID(), sourceEpoch: parentView()?.sourceEpoch }
    const previous = previousIdentity
    previousIdentity = current
    if (!previous) return
    if (previous.deviceID === current.deviceID && previous.parentID === current.parentID && previous.sourceEpoch === current.sourceEpoch) return
    setSelectedSourceID(undefined)
    if (!previous.parentID || previous.sourceEpoch === undefined) return
    setExpandedGroup(undefined)
    pickTurn(undefined)
  })
  const sourceResolution = createMemo(() => resolveContextSource(selectedSourceID(), parentID(), tasks()))

  const childQuery = createRemoteQuery(remote.store.queryClient, () => {
    const current = sourceResolution()
    const enabled = current.kind === "child" && state().connection.kind === "connected"
    const sessionID = current.kind === "child" ? current.id : ""
    return remote.queries.childSnapshot(remote.scope(), enabled, sessionID, state().generation)
  })

  createEffect(() => {
    const current = sourceResolution()
    if (current.kind === "missing") {
      setSelectedSourceID(undefined)
      setExpandedGroup(undefined)
      setSelectedTurn(undefined)
    }
  })

  createEffect(() => { if (state().activeSessionID !== undefined && parentView()?.watermark !== undefined) void remote.store.loadCompactions() })

  const activeChild = () => {
    const current = sourceResolution()
    if (current.kind !== "child") return undefined
    return childQuery().data?.sessionID === current.id ? childQuery().data : undefined
  }

  const activeView = () => {
    const child = activeChild()
    if (sourceResolution().kind === "child") {
      return child
        ? { ...createSessionView(child.sessionID ?? ""), messages: child.messages, contextWindow: child.contextWindow, contextHistory: child.contextHistory, model: child.contextWindow?.model }
        : undefined
    }
    return parentView()
  }
  const isChildSource = () => sourceResolution().kind === "child"
  const childUnavailable = () => isChildSource() && !activeChild()

  const model = () => isChildSource()
    ? activeChild()?.contextWindow?.model
    : parentView()?.model ?? state().selectedSessionInfo?.model ?? state().sessions.find(item => item.id === state().activeSessionID)?.model
  const contextWindow = () => activeView()?.contextWindow
  const display = createMemo(() => contextWindowDisplay(activeView(), model()))
  const unlimited = () => {
    const current = model()
    const last = activeView()?.contextHistory?.findLast(point => !point.compaction)
    return !!current && !!last?.unlimited && last.model === `${current.providerID}/${current.id}`
  }
  const stale = () => !!contextWindow() && !!model() && !display() && !unlimited()
  const diagnostics = () => display() ? contextWindow()?.stepDiagnostics : undefined
  const breakdown = () => display() ? contextWindow()?.breakdown : undefined
  const total = createMemo(() => contextBreakdownCategories.reduce((sum, [key]) => sum + (breakdown()?.[key] ?? 0), 0))
  const categories = createMemo(() => contextBreakdownCategories.map(([key, label], index) => {
    const value = breakdown()?.[key] ?? 0
    const share = total() ? value / total() * 100 : 0
    return { label, value, share, color: index === 6 ? "var(--yc-ink-secondary)" : `var(--yc-${colors[index]}-graphic)` }
  }))
  const activeMessages = () => activeView()?.messages ?? []
  const goalText = () => isChildSource() ? undefined : parentView()?.autonomy?.goal?.text
  const goalStatus = () => isChildSource() ? undefined : parentView()?.autonomy?.goal?.status
  const recallState = () => isChildSource() ? undefined : parentView()?.recall
  const v2Breakdown = createMemo(() => {
    const current = breakdown()
    return current ? buildContextCategories(current, activeMessages(), goalText(), recallState(), goalStatus()) : undefined
  })
  const ringArcs = createMemo(() => {
    const current = v2Breakdown()
    const window = contextWindow()
    if (!current || !window) return []
    return buildRingArcs(current.categories, current.total, window.used, window.limit)
  })

  const selectedSourceValue = () => {
    const current = sourceResolution()
    return current.kind === "child" ? current.id : ""
  }
  const history = createMemo(() => activeView()?.contextHistory ?? [])
  const chart = createMemo(() => contextHistoryChart(history()))
  const compactionHistory = () => isChildSource() ? undefined : parentView()?.compactionHistory
  const compactionBrowse = () => isChildSource() ? undefined : parentView()?.compactionBrowse
  const turnChart = createMemo(() => buildContextTurns(history(), compactionHistory()))
  const setSelectedTurn = (index: number | undefined) => pickTurn(index === undefined ? undefined : history()[index])
  const activeTurnIndex = createMemo(() => {
    const current = turnChart().turns
    if (current.length === 0) return undefined
    const picked = selectedTurn()
    if (picked) {
      const index = history().findIndex(point => picked.jobID !== undefined ? point.jobID === picked.jobID
        : point.at === picked.at && point.model === picked.model && point.compaction === picked.compaction && point.used === picked.used)
      if (index >= 0) return index
    }
    return current.length - 1
  })
  const activeTurn = () => {
    const index = activeTurnIndex()
    return index === undefined ? undefined : turnChart().turns[index]
  }
  const compactionTurn = () => {
    if (activeTurn()?.isCompaction) return activeTurn()
    const index = turnChart().compactionIndexes[0]
    return index === undefined ? undefined : turnChart().turns[index]
  }
  const plotPoints = createMemo(() => {
    const current = turnChart()
    const len = current.turns.length
    if (len === 0) return []
    return current.turns.map((turn, index) => {
      const x = len === 1 ? 142.5 : 5 + index / (len - 1) * 275
      const y = turn.used === undefined ? undefined : Math.max(8, Math.min(69, 69 - turn.used / current.ceiling * 61))
      return { turn, x, y }
    })
  })
  const measuredSegments = createMemo(() =>
    buildMeasuredSegments(plotPoints().map(item => ({ turn: item.turn, x: item.x, y: item.y, used: item.turn.used }))),
  )
  const linePaths = createMemo(() =>
    measuredSegments()
      .filter(segment => segment.length > 1)
      .map(segment => `M${segment.map(item => `${item.x.toFixed(1)} ${item.y!.toFixed(1)}`).join(" L")}`),
  )
  const areaPaths = createMemo(() =>
    measuredSegments()
      .filter(segment => segment.length > 1)
      .map(segment => {
        const first = segment[0]!
        const last = segment.at(-1)!
        return `M${first.x.toFixed(1)} 74 L${segment.map(item => `${item.x.toFixed(1)} ${item.y!.toFixed(1)}`).join(" L")} L${last.x.toFixed(1)} 74 Z`
      }),
  )
  const unmeasuredPoints = createMemo(() => plotPoints().filter(item => item.y === undefined))
  const measuredPoints = createMemo(() => plotPoints().filter(item => item.y !== undefined))
  const breakdownGap = () => breakdown() ? "The latest response estimated no input tokens." : "No context measurements yet."
  const displayedBreakdown = createMemo(() => {
    const current = v2Breakdown()
    if (current && total() > 0) return current
    return buildEmptyContextCategories(breakdownGap())
  })

  const usage = () => !isChildSource() && state().sessionUsage?.sessionID === parentView()?.id ? state().sessionUsage : undefined
  const usageFailed = () => usage()?.unavailable && !usage()?.recovering
  const reportedTokens = () => {
    const totalValue = usage()?.total
    if (totalValue?.tokens === undefined) return undefined
    const partial = totalValue.usageReportedRequests !== undefined && totalValue.logical !== undefined && totalValue.usageReportedRequests < totalValue.logical
    return { text: `${partial ? "at least " : ""}${count(totalValue.tokens)}`, detail: partial ? `${count(totalValue.usageReportedRequests)} of ${count(totalValue.logical)} requests included token counts` : undefined }
  }
  const todos = () => state().todos
  const policy = () => parentView()?.autonomy
  const gradId = createUniqueId()
  let plotWrapEl: HTMLDivElement | undefined

  const focusTurn = (index: number) => {
    const buttons = plotWrapEl?.querySelectorAll<HTMLButtonElement>(".focus-context__plot-hit")
    buttons?.item(index)?.focus()
  }

  const handleTurnKeyDown = (index: number, event: KeyboardEvent) => {
    const count = plotPoints().length
    if (count === 0) return
    const next = event.key === "ArrowLeft"
      ? Math.max(0, index - 1)
      : event.key === "ArrowRight"
        ? Math.min(count - 1, index + 1)
        : event.key === "Home"
          ? 0
          : event.key === "End"
            ? count - 1
            : undefined
    if (next === undefined) return
    event.preventDefault()
    setSelectedTurn(next)
    focusTurn(next)
  }

  const cycleCompaction = () => {
    const indexes = turnChart().compactionIndexes
    if (indexes.length === 0) return
    const current = activeTurnIndex()
    const pos = current === undefined ? -1 : indexes.indexOf(current)
    const next = indexes[(pos + 1) % indexes.length]!
    setSelectedTurn(next)
    focusTurn(next)
  }

  const applyScreen = (screen: number | undefined) => {
    if (screen !== 14 && screen !== 15 && screen !== 40 && screen !== 41) return
    setPendingScreen(screen === 40 || screen === 41 ? screen : undefined)
    if (screen !== 40) {
      setSelectedSourceID(undefined)
      setExpandedGroup(undefined)
      setSelectedTurn(undefined)
    }
    if (screen === 15) {
      setExpandedGroup("tools")
      if (typeof document !== "undefined" && typeof requestAnimationFrame === "function") {
        requestAnimationFrame(() => document.getElementById("focus-context-group-tools")?.scrollIntoView?.({ block: "nearest" }))
      }
    }
  }

  createEffect(on(() => props.initialScreen, applyScreen))
  createEffect(() => {
    const pending = pendingScreen()
    if (pending === 40) {
      const firstChild = tasks()[0]
      if (!firstChild) return
      setSelectedSourceID(firstChild.sessionID)
      setExpandedGroup(undefined)
      setSelectedTurn(undefined)
      setPendingScreen(undefined)
    }
    if (pending === 41) {
      const index = turnChart().compactionIndexes[0]
      if (index === undefined) return
      setSelectedTurn(index)
      setPendingScreen(undefined)
    }
  })

  onMount(() => {
    if (typeof window === "undefined" || typeof window.addEventListener !== "function") return
    const onScreen = (event: Event) => {
      const detail = event instanceof CustomEvent ? event.detail : Reflect.get(event, "detail")
      applyScreen(parseScreenNumber(detail))
    }
    window.addEventListener("ycoding-screen", onScreen)
    onCleanup(() => window.removeEventListener("ycoding-screen", onScreen))
  })

  const openTeam = () => {
    if (typeof window === "undefined" || typeof window.dispatchEvent !== "function") return
    window.dispatchEvent(new CustomEvent("ycoding-navigate", { detail: 8 }))
  }

  const activeChildTask = () => {
    const current = sourceResolution()
    return current.kind === "child" ? tasks().find(item => item.sessionID === current.id) : undefined
  }

  const cacheHitMetric = () => {
    const ratio = diagnostics()?.hitRatio ?? (stale() ? undefined : activeChildTask()?.cacheHitRatio)
    return ratio === undefined ? undefined : `${(ratio * 100).toFixed(1)}%`
  }

  const costMetric = () => {
    if (isChildSource()) {
      const task = activeChildTask()
      return task?.accounting ? inclusiveCostText(task.accounting, task.accountingUnavailable) : undefined
    }
    const totalValue = usage()?.total
    return totalValue ? sessionCostText(totalValue) : undefined
  }

  const ringEmptyLabel = () => {
    if (unlimited()) return "This model has no known context limit, so its window is unknown. Set limit.context to measure it."
    if (stale()) return "The model changed after the last measurement. The next response measures the new model."
    if (state().live?.status === "loading") return "Reading the latest context measurement"
    return "No context measurements yet."
  }

  const refresh = async () => {
    if (busy()) return
    if (isChildSource()) {
      setBusy(true)
      await childQuery().refetch().finally(() => setBusy(false))
      return
    }
    setBusy(true)
    await remote.store.reloadMessages().finally(() => setBusy(false))
  }

  return <div class="focus-context">
    <Show when={parentView()}>
      <section class="focus-row" aria-label="Context source">
        <div class="focus-context__scope">
          <label class="visually-hidden" for="focus-context-source">Context source</label>
          <select
            id="focus-context-source"
            class="focus-context__source-select"
            value={selectedSourceValue()}
            onChange={event => {
              setPendingScreen(undefined)
              const value = event.currentTarget.value
              setSelectedSourceID(value === "" ? undefined : value)
              setExpandedGroup(undefined)
              setSelectedTurn(undefined)
            }}
          >
            <option value="">{parentView()?.title ? readableSessionTitle(parentView()?.title) : "Current session"}</option>
            <For each={tasks()}>{task => <option value={task.sessionID}>{readableSessionTitle(task.description)}</option>}</For>
          </select>
          <Show when={isChildSource()}>
            <span class="focus-meta">Agent</span>
            <button
              type="button"
              class="focus-context__turn-back"
              onClick={() => {
                setSelectedSourceID(undefined)
                setExpandedGroup(undefined)
                setSelectedTurn(undefined)
              }}
            >Back to session</button>
          </Show>
        </div>
      </section>
    </Show>

    <section class="focus-row" aria-labelledby="focus-context-current">
      <div class="focus-heading"><h3 id="focus-context-current">Current context</h3><button type="button" disabled={busy() || state().connection.kind !== "connected"} onClick={() => void refresh()}>{busy() ? "Refreshing context" : "Refresh context"}</button></div>
      <Show when={childUnavailable()}>
        <p class="focus-meta" role="status">{childContextNotice({ connected: state().connection.kind === "connected", fetching: childQuery().isFetching, error: childQuery().error })}</p>
      </Show>
      <Show when={!childUnavailable() && display()} fallback={!childUnavailable() ? <>
        <div class="focus-context__ring-row">
          <div class="focus-context__ring-wrap">
            <svg class="focus-context__ring-svg focus-context__ring-svg--empty" data-state={stale() ? "stale" : "empty"} viewBox="0 0 124 124" width="112" height="112" fill="none" stroke-width="9" aria-hidden="true">
              <circle class="focus-context__ring-track" cx="62" cy="62" r="53" />
              <circle class="focus-context__ring-ticks" cx="62" cy="62" r="42" pathLength="100" stroke-width="3" stroke-dasharray=".31 1.69" />
            </svg>
            <span class="focus-context__ring-center focus-context__ring-center--empty"><strong>—</strong>used</span>
          </div>
          <div class="focus-context__ring-meta">
            <small>Context window</small>
            <div class="focus-context__token-count">— <span>/ —</span></div>
            <p class="focus-meta" data-state={stale() ? "waiting" : undefined}>{ringEmptyLabel()}</p>
          </div>
        </div>
      </> : undefined}>
        {report => <>
          <div class="focus-context__ring-row">
            <div class="focus-context__ring-wrap">
              <svg class="focus-context__ring-svg focus-ring" viewBox="0 0 124 124" width="112" height="112" fill="none" stroke-width="9" aria-hidden="true">
                <circle class="focus-context__ring-track" cx="62" cy="62" r="53" />
                <circle class="focus-context__ring-ticks" cx="62" cy="62" r="42" pathLength="100" stroke-width="3" stroke-dasharray=".31 1.69" />
                <For each={ringArcs()}>{arc =>
                  <circle
                    class="focus-context__ring-arc"
                    cx="62"
                    cy="62"
                    r="53"
                    pathLength="100"
                    stroke={arc.toneVar}
                    stroke-dasharray={`${arcDashLength(arc.len)} 100`}
                    stroke-dashoffset={`-${arc.offset}`}
                    opacity={!expandedGroup() || expandedGroup() === arc.id ? 1 : 0.36}
                  />
                }</For>
              </svg>
              <span class="focus-context__ring-center"><strong>{report().usedPercent}%</strong>used</span>
            </div>
            <div class="focus-context__ring-meta">
              <small>Context window</small>
              <div class="focus-context__token-count" title={`${count(contextWindow()!.used)} of ${count(contextWindow()!.limit)} tokens`}>{compactTokens(contextWindow()!.used)} <span>/ {compactTokens(contextWindow()!.limit)}</span></div>
              <div class="focus-context__remaining" title={`${count(Math.max(0, contextWindow()!.limit - contextWindow()!.used))} tokens left`}>{compactTokens(Math.max(0, contextWindow()!.limit - contextWindow()!.used))} tokens left</div>
            </div>
          </div>
          <p class="focus-context__figure"><strong>{contextWindow()?.estimated ? "about " : ""}{count(contextWindow()!.used)} of {count(contextWindow()!.limit)} tokens used</strong></p>
          <div class="focus-meter" role="progressbar" aria-label="Context window used" aria-valuemin={0} aria-valuemax={100} aria-valuenow={Math.min(100, report().usedPercent)}><span style={{ width: `${Math.min(100, report().fraction * 100)}%` }} /></div>
          <p class="focus-meta">{count(Math.max(0, contextWindow()!.limit - contextWindow()!.used))} remaining · {report().usedPercent}% used</p>
          <p class="focus-meta">{report().provenance ?? (contextWindow()?.estimated ? "Estimated from the provider's cache report" : "Measured")} · latest response · {modelLabel(contextWindow()?.model)}</p>
        </>}
      </Show>
    </section>

    <section class="focus-row focus-context__plot-block" aria-labelledby="focus-context-history">
      <div class="focus-context__plot-head">
        <h3 id="focus-context-history">Context history</h3>
        <Show when={activeTurn()} fallback={<output class="focus-context__plot-output">—</output>}>{turn =>
          <output class="focus-context__plot-output">
            {turn().used !== undefined ? `${compactTokens(turn().used!)} · ` : ""}Turn {turn().index + 1}
          </output>
        }</Show>
      </div>
      <Show when={turnChart().turns.some(turn => turn.used !== undefined || turn.isCompaction)} fallback={<>
        <div class="focus-context__plot-wrap focus-context__plot-wrap--empty" aria-hidden="true">
          <svg class="focus-context__plot-svg" viewBox="0 0 285 78" preserveAspectRatio="none">
            <path class="focus-context__plot-grid" d="M0 10H285M0 40H285M0 70H285" />
          </svg>
        </div>
        <p class="focus-meta">No context measurements yet.</p>
      </>}>
        <div class="focus-context__plot-wrap" ref={plotWrapEl}>
          <svg class="focus-context__plot-svg" viewBox="0 0 285 78" preserveAspectRatio="none" aria-hidden="true">
            <defs>
              <linearGradient id={gradId} x2="0" y2="1">
                <stop stop-color="var(--yc-accent-graphic)" stop-opacity="0.26" />
                <stop offset="1" stop-color="var(--yc-accent-graphic)" stop-opacity="0" />
              </linearGradient>
            </defs>
            <path class="focus-context__plot-grid" d="M0 10H285M0 40H285M0 70H285" />
            <For each={areaPaths()}>{path =>
              <path class="focus-context__plot-area" d={path} fill={`url(#${gradId})`} />
            }</For>
            <For each={linePaths()}>{path =>
              <path class="focus-context__plot-line" pathLength="1" d={path} />
            }</For>
            <For each={unmeasuredPoints()}>{item =>
              <line class="focus-context__plot-unmeasured" x1={item.x} x2={item.x} y1="14" y2="70" />
            }</For>
            <For each={measuredPoints()}>{item =>
              <circle class="focus-context__plot-dot" cx={item.x} cy={item.y} r="2.5" />
            }</For>
            <For each={plotPoints().filter(item => item.turn.isCompaction)}>{item =>
              <g>
                <line class="focus-context__plot-compaction" x1={item.x} x2={item.x} y1="8" y2="71" />
                <Show when={item.y !== undefined}>
                  <circle class="focus-context__plot-compaction-dot" cx={item.x} cy={item.y} r="3" />
                </Show>
              </g>
            }</For>
            <Show when={plotPoints()[activeTurnIndex() ?? -1]}>{item =>
              <Show when={item().y !== undefined}>
                <circle class="focus-context__plot-active" cx={item().x} cy={item().y} r="5" />
              </Show>
            }</Show>
          </svg>
          <For each={plotPoints()}>{item =>
            <button
              type="button"
              class="focus-context__plot-hit"
              style={{ left: `${item.x / 285 * 100}%` }}
              aria-pressed={activeTurnIndex() === item.turn.index}
              aria-label={`Turn ${item.turn.index + 1}${item.turn.used !== undefined ? ` · ${count(item.turn.used)} tokens` : ""}${item.turn.isCompaction ? " · compaction" : ""}`}
              onKeyDown={event => handleTurnKeyDown(item.turn.index, event)}
              onClick={() => setSelectedTurn(item.turn.index)}
            />
          }</For>
        </div>
        <div class="focus-context__chart-key">
          <span>1</span>
          <Show when={compactionTurn()}>{mark =>
            <button type="button" class="focus-context__compaction-jump" onClick={cycleCompaction}>
              Compacted at turn {mark().index + 1}{mark().compaction?.deltaTokens !== undefined ? ` · ${formatDeltaTokens(mark().compaction!.deltaTokens!)}` : ""}
              {turnChart().compactionIndexes.length > 1 ? ` (${turnChart().compactionIndexes.length})` : ""}
            </button>
          }</Show>
          <span>{turnChart().turns.length}</span>
        </div>
        <Show when={turnChart().turns.length > 1}>
          <div class="focus-context__turn-nav" role="group" aria-label="Turn navigation">
            <button
              type="button"
              disabled={(activeTurnIndex() ?? 0) <= 0}
              onClick={() => {
                const next = Math.max(0, (activeTurnIndex() ?? 0) - 1)
                setSelectedTurn(next)
                focusTurn(next)
              }}
            >Previous turn</button>
            <button
              type="button"
              disabled={(activeTurnIndex() ?? 0) >= turnChart().turns.length - 1}
              onClick={() => {
                const next = Math.min(turnChart().turns.length - 1, (activeTurnIndex() ?? 0) + 1)
                setSelectedTurn(next)
                focusTurn(next)
              }}
            >Next turn</button>
          </div>
        </Show>
        <Show when={activeTurn()?.isCompaction && activeTurn()?.compaction}>{detail =>
          <div class="focus-context__compaction-detail" role="status">
            <strong>Compaction</strong>
            {detail().beforeTokens !== undefined && detail().afterTokens !== undefined
              ? `${compactTokens(detail().beforeTokens!)} → ${compactTokens(detail().afterTokens!)} (${formatDeltaTokens(detail().deltaTokens ?? 0)})`
              : "Token counts unavailable"}
            {detail().source === "adjacent" ? " · from adjacent turns" : ""}
          </div>
        }</Show>
        <ul class="visually-hidden">
          <For each={chart().marks}>{mark => <li>{mark.label}</li>}</For>
        </ul>
      </Show>
    </section>

    <section class="focus-row" aria-labelledby="focus-context-categories">
      <div class="focus-context__plot-head">
        <h3 id="focus-context-categories">Estimated input by category</h3>
        <small class="focus-meta">Tokens</small>
      </div>
      <Show when={v2Breakdown() && total() > 0} fallback={<p class="focus-meta">{breakdown() ? "The latest response estimated no input tokens." : "The latest response did not include an input estimate by category."}</p>}>
        <p class="focus-context__figure"><strong>{count(total())} estimated input tokens</strong></p>
      </Show>
      <div role="list" aria-label="Context breakdown">
          <For each={displayedBreakdown().categories}>{category => {
            const expanded = () => expandedGroup() === category.id
            const detailID = `focus-context-group-${category.id}`
            const width = () => category.tokens !== undefined ? Math.min(100, category.tokens / displayedBreakdown().maxTokens * 100) : 0
            return <div role="listitem">
              <button
                type="button"
                class="focus-context__breakdown-row"
                style={{ "--focus-row-tone": category.toneVar }}
                aria-expanded={expanded()}
                aria-controls={detailID}
                onClick={() => setExpandedGroup(expanded() ? undefined : category.id)}
              >
                <span class="focus-context__breakdown-swatch" aria-hidden="true" style={{ background: category.toneVar }} />
                <span>{category.label}</span>
                <span class="focus-context__breakdown-track" aria-hidden="true">
                  <span class="focus-context__breakdown-fill" style={{ width: `${width()}%`, background: category.toneVar }} />
                </span>
                <span class="focus-context__breakdown-count" title={category.tokens !== undefined ? `${count(category.tokens)} tokens` : undefined}>{category.tokens !== undefined ? compactTokens(category.tokens) : "—"}</span>
                <Icon name={expanded() ? "chevron-down" : "chevron-right"} size={14} />
              </button>
              <Show when={expanded()}>
                <div id={detailID} class="focus-context__breakdown-parts">
                  <Show when={category.gapNote}>
                    <span class="focus-context__gap-note">{category.gapNote}</span>
                  </Show>
                  <For each={category.children}>{child =>
                    <div class="focus-context__breakdown-part">
                      <span>{child.label}</span>
                      <code title={child.tokens !== undefined ? `${count(child.tokens)} tokens` : undefined}>{child.tokens !== undefined ? `${child.estimated ? "~" : ""}${compactTokens(child.tokens)}` : "—"}</code>
                      <Show when={child.gapNote}>
                        <span class="focus-context__gap-note">{child.gapNote}</span>
                      </Show>
                    </div>
                  }</For>
                </div>
              </Show>
            </div>
          }}</For>
      </div>
      <Show when={v2Breakdown() && total() > 0}>
        <div class="focus-context__categories">
          <table class="focus-context__legend"><caption class="visually-hidden">Estimated input tokens by category</caption>
            <thead class="visually-hidden"><tr><th scope="col">Category</th><th scope="col">Tokens</th><th scope="col">Share of estimated input</th></tr></thead>
            <tbody><For each={categories()}>{category => <tr>
              <th scope="row"><span class="focus-swatch" aria-hidden="true" style={{ background: category.color }} />{category.label}</th><td>{count(category.value)}</td><td>{category.share.toFixed(1)}%</td>
            </tr>}</For></tbody>
          </table>
        </div>
      </Show>
      <div class="focus-context__metrics" aria-label="Context metrics">
        <span>Cache hit<b title={cacheHitMetric() ? undefined : "No cache hit ratio in this response"}>{cacheHitMetric() ?? "not reported"}</b></span>
        <span>Session cost<b title={costMetric() ? undefined : usageFailed() ? "Session usage read failed" : usage()?.recovering ? "Reading Session usage…" : "No recorded cost yet"}>{costMetric() ?? "—"}</b></span>
        <a class="focus-context__metrics-link" href={state().activeDeviceID ? usageURL(state().activeDeviceID!) : "/remote/usage"}>
          Usage<Icon name="arrow-up-right" size={14} />
        </a>
      </div>
      <button type="button" class="focus-context__compare" onClick={openTeam}>
        <Icon name="team" size={16} />
        <span>Compare subagents</span>
        <Icon name="chevron-right" size={15} />
      </button>
    </section>

    <section class="focus-row" aria-labelledby="focus-context-cache">
      <h3 id="focus-context-cache">Latest response cache</h3>
      <Show when={diagnostics()?.cacheRead !== undefined || diagnostics()?.cacheWrite !== undefined} fallback={<p class="focus-meta">This response did not include cache counts.</p>}>
        <dl><div><dt>Cache read</dt><dd>{diagnostics()?.cacheRead === undefined ? "not reported" : `${count(diagnostics()!.cacheRead!)} tokens`}</dd></div>
          <div><dt>Cache write</dt><dd>{diagnostics()?.cacheWrite === undefined ? "not reported" : `${count(diagnostics()!.cacheWrite!)} tokens`}</dd></div>
          <div><dt>Hit ratio</dt><dd>{diagnostics()?.hitRatio === undefined ? "not reported" : `${(diagnostics()!.hitRatio! * 100).toFixed(1)}%`}</dd></div>
          <div><dt>Uncached input</dt><dd>{count(diagnostics()!.uncachedInput)} tokens</dd></div>
        </dl>
      </Show>
    </section>

    <section class="focus-row" aria-labelledby="focus-context-usage" aria-busy={usage()?.recovering}>
      <div class="focus-heading"><h3 id="focus-context-usage">Session usage</h3><a href={state().activeDeviceID ? usageURL(state().activeDeviceID!) : "/remote/usage"}>Open Usage</a></div>
      <Show when={usage()?.recovering}><p class="focus-meta" role="status">Reading Session usage…</p></Show>
      <Show when={usageFailed()}><p class="focus-context__usage-alert" role="alert" data-failure-code={usage()?.failure?.code}>The latest Session usage read failed{usage()?.failure?.message ? `: ${usage()!.failure!.message.replace(/\.$/, "")}` : ""}.{usage()?.total ? " Showing the last confirmed values." : " Refresh context to try again."}</p></Show>
      <Show when={usage()?.total} fallback={<Show when={isChildSource() || !usage()?.unavailable}><p class="focus-meta">{isChildSource() ? costMetric() ? `Recorded child cost: ${costMetric()}` : "No child cost reported." : state().connection.kind === "connected" ? "Reading Session usage" : "Connect this machine to read Session usage."}</p></Show>}>{totalValue => <dl>
        <Show when={reportedTokens()}>{tokens => <div><dt>Reported tokens</dt><dd title={tokens().detail}>{tokens().text}</dd></div>}</Show>
        <Show when={sessionCostText(totalValue())}>{cost => <div><dt>Recorded cost</dt><dd>{cost()}</dd></div>}</Show>
        <Show when={totalValue().costCoverage}>{coverage => <div><dt>Pricing</dt><dd>{costCoverage(coverage())}</dd></div>}</Show>
      </dl>}</Show>
    </section>

    <section class="focus-row" aria-labelledby="focus-context-children">
      <h3 id="focus-context-children">Child task costs</h3>
      <Show when={!isChildSource()} fallback={<p class="focus-meta">Viewing subagent context. Switch back to the parent session to compare child task costs.</p>}>
      <Show when={tasks().length} fallback={<p class="focus-meta">No child tasks in this Session.</p>}>
        <table class="focus-context__children"><thead><tr><th scope="col">Task</th><th scope="col">Cost</th><th scope="col">Status</th></tr></thead>
          <tbody><For each={tasks()}>{task => <tr><th scope="row">{task.description}</th>
            <td>{task.accounting ? inclusiveCostText(task.accounting, task.accountingUnavailable) : task.accountingUnavailable ? "Could not load cost" : "Reading cost"}</td><td>{task.state ?? "Status not received"}</td></tr>}</For></tbody>
        </table>
      </Show>
      </Show>
    </section>

    <Show when={!isChildSource()}>
    {props.parentDetails}
    <h3 class="focus-row">Session tasks<Show when={todos()?.length}> · {todos()?.filter(task => task.status === "completed").length} of {todos()?.length} done</Show></h3>
    <For each={todos()} fallback={<p class="focus-row">{todos() ? "No session tasks." : "This Session has not shared a task list."}</p>}>{task => <div class="focus-row focus-todo"><span data-state={task.status}>{taskLabels[task.status]}</span><span>{task.content}</span></div>}</For>
    </Show>
    <Detail label="Diagnostics">
      <p>{modelLabel(contextWindow()?.model) ?? "No measured model yet"}</p><Show when={!isChildSource() && state().live?.cause}>{cause => <p role="alert">{cause().message}</p>}</Show>
      <Show when={diagnostics()}>{step => <dl><div><dt>Output</dt><dd>{count(step().output)} tokens</dd></div><div><dt>Reasoning</dt><dd>{count(step().reasoning)} tokens</dd></div></dl>}</Show>
    </Detail>
    <Detail label="Compaction history">
      <Show when={compactionHistory()?.original}>{original => <p>{originalHistory(original())}</p>}</Show>
      <Show when={compactionBrowse()?.page}>{page => <p class="focus-meta">Page {compactionBrowse()!.places.length + 1} · {count(page().completedBefore)} of {count(page().completedCount)} completed are on other pages</p>}</Show>
      <Show when={compactionBrowse()?.read === "failed"}><p role="alert">These compactions could not be read.</p></Show>
      <Show when={compactionBrowse()?.read !== undefined || compactionBrowse()?.page !== undefined || compactionHistory()?.older !== undefined || compactionHistory()?.moved}>
        <p aria-busy={compactionBrowse()?.read === "loading"}>
          <Show when={compactionBrowse()?.read === "failed"}><button type="button" class="button button--secondary button--small" onClick={() => void remote.store.stepCompactions(compactionBrowse()?.retry ?? "older")}>Try again</button></Show>
          <Show when={compactionBrowse()?.read !== "failed" && (compactionBrowse()?.page === undefined || compactionBrowse()?.page?.older !== undefined)}><button type="button" class="button button--secondary button--small" disabled={compactionBrowse()?.read === "loading"} onClick={() => void remote.store.stepCompactions("older")}>{compactionBrowse()?.read === "loading" ? "Loading compactions" : "Show older compactions"}</button></Show>
          <Show when={compactionBrowse()?.page}><button type="button" class="button button--secondary button--small" disabled={compactionBrowse()?.read === "loading"} onClick={() => void remote.store.stepCompactions("newer")}>Show newer compactions</button></Show>
        </p>
      </Show>
      <For each={(compactionBrowse()?.page ?? compactionHistory())?.data} fallback={<p>{compactionHistory() ? "No compactions." : isChildSource() ? "Compaction history is read from the parent session view." : "Compaction history has not been read yet."}</p>}>{job => <p>{job.trigger} · {job.status}{job.code ? ` · ${job.code}` : ""}{job.metrics ? ` · ${compactTokens(job.metrics.inputTokens)} → ${compactTokens(job.metrics.retainedTokens)}` : ""}</p>}</For></Detail>
    <Show when={!isChildSource()}><Detail label="Guardrail decisions"><Show when={parentView()?.guardrailDecisions?.length} fallback={<p>{parentView()?.guardrailDecisions ? "No decisions." : "Guardrail decisions have not been read yet."}</p>}><GuardrailDecisionRows decisions={parentView()?.guardrailDecisions ?? []} /></Show></Detail></Show>
    <Detail label="Retained transcript messages"><For each={transcriptContextMessages(activeView()?.messages ?? [])} fallback={<p>No messages loaded.</p>}>{message => <p>{message.role} · {message.summary}</p>}</For></Detail>
    <Show when={!isChildSource()}><Detail label="Session policy"><Show when={policy()} fallback={<p>Session policy has not been read yet.</p>}>{autonomy => {
      const modes = () => autonomy().effective ?? autonomy()
      return <dl>
        <div><dt>Goal</dt><dd>{autonomy().goal?.status ?? "Off"}</dd></div>
        <div><dt>Permissions</dt><dd>{approvalWord(modes().permissions)}</dd></div>
        <div><dt>Guardrails</dt><dd>{approvalWord(modes().guardrails)}</dd></div>
        <div><dt>Answers</dt><dd>{approvalWord(modes().answers)}</dd></div>
        <div><dt>Execution</dt><dd>{executionModeWord(modes().execution)}</dd></div>
        <div><dt>Defer</dt><dd>{(autonomy().effective?.deferred ?? !!autonomy().defer) ? "On" : "Off"}</dd></div>
      </dl>
    }}</Show></Detail></Show>
  </div>
}
