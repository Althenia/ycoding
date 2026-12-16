import { For, Show, createMemo, createSignal, createUniqueId, type JSX } from "solid-js"
import { Collapsible } from "../../ui/collapsible"
import { Icon } from "../../ui/icon"
import { usageURL } from "../alert"
import { approvalWord, executionModeWord } from "../autonomy"
import { useRemote } from "../context"
import { contextBreakdownCategories, contextWindowDisplay, modelLabel, type ContextPoint } from "../projection"
import { GuardrailDecisionRows } from "./decision-grades"
import { transcriptContextMessages } from "./shell-model"
import { sessionCostText } from "./status-footer-model"
import { costCoverage, inclusiveCostText } from "./usage-accounting"
import { zonedTime } from "./usage-model"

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

export function FocusContext(): JSX.Element {
  const remote = useRemote()
  const state = remote.state
  const view = () => state().view
  const model = () => view()?.model ?? state().selectedSessionInfo?.model ?? state().sessions.find(item => item.id === state().activeSessionID)?.model
  const window = () => view()?.contextWindow
  const display = createMemo(() => contextWindowDisplay(view(), model()))
  const stale = () => !!window() && !!model() && !display()
  const diagnostics = () => window()?.stepDiagnostics
  const breakdown = () => display() ? window()?.breakdown : undefined
  const total = createMemo(() => contextBreakdownCategories.reduce((sum, [key]) => sum + (breakdown()?.[key] ?? 0), 0))
  const categories = createMemo(() => contextBreakdownCategories.map(([key, label], index) => {
    const value = breakdown()?.[key] ?? 0
    const share = total() ? value / total() * 100 : 0
    return { label, value, share, color: index === 6 ? "var(--yc-ink-secondary)" : `var(--yc-${colors[index]}-graphic)` }
  }))
  const ring = createMemo(() => categories().map((category, index, items) => {
    const start = items.slice(0, index).reduce((sum, item) => sum + item.share, 0)
    return `${category.color} ${start}% ${start + category.share}%`
  }).join(", "))
  const history = createMemo(() => view()?.contextHistory ?? [])
  const chart = createMemo(() => contextHistoryChart(history()))
  const usage = () => state().sessionUsage?.sessionID === view()?.id ? state().sessionUsage : undefined
  const reportedTokens = () => {
    const total = usage()?.total
    if (total?.tokens === undefined) return undefined
    const partial = total.usageReportedRequests !== undefined && total.logical !== undefined && total.usageReportedRequests < total.logical
    return { text: `${partial ? "at least " : ""}${count(total.tokens)}`, detail: partial ? `${count(total.usageReportedRequests)} of ${count(total.logical)} requests included token counts` : undefined }
  }
  const todos = () => state().todos
  const tasks = () => state().team?.tasks ?? []
  const policy = () => view()?.autonomy
  const [busy, setBusy] = createSignal(false)
  const refresh = async () => {
    if (busy()) return
    setBusy(true)
    await remote.store.reloadMessages().finally(() => setBusy(false))
  }
  return <div class="focus-context">
    <section class="focus-row" aria-labelledby="focus-context-current">
      <div class="focus-heading"><h3 id="focus-context-current">Current context</h3><button type="button" disabled={busy() || state().connection.kind !== "connected"} onClick={() => void refresh()}>{busy() ? "Refreshing context" : "Refresh context"}</button></div>
      <Show when={display()} fallback={<p class="focus-meta" data-state={stale() ? "waiting" : undefined}>{stale() ? "The model changed after the last measurement. The next response measures the new model." : state().live?.status === "loading" ? "Reading the latest context measurement" : "No context measurements yet."}</p>}>
        {report => <>
          <p class="focus-context__figure"><strong>{window()?.estimated ? "about " : ""}{count(window()!.used)} of {count(window()!.limit)} tokens used</strong></p>
          <div class="focus-meter" role="progressbar" aria-label="Context window used" aria-valuemin={0} aria-valuemax={100} aria-valuenow={Math.min(100, report().usedPercent)}><span style={{ width: `${Math.min(100, report().fraction * 100)}%` }} /></div>
          <p class="focus-meta">{count(Math.max(0, window()!.limit - window()!.used))} remaining · {report().usedPercent}% used</p>
          <p class="focus-meta">{report().provenance ?? (window()?.estimated ? "Estimated from the provider's cache report" : "Measured")} · latest response · {modelLabel(window()?.model)}</p>
        </>}
      </Show>
    </section>
    <section class="focus-row" aria-labelledby="focus-context-categories">
      <h3 id="focus-context-categories">Estimated input by category</h3>
      <Show when={breakdown() && total() > 0} fallback={<p class="focus-meta">{breakdown() ? "The latest response estimated no input tokens." : "The latest response did not include an input estimate by category."}</p>}>
        <p class="focus-context__figure"><strong>{count(total())} estimated input tokens</strong></p>
        <div class="focus-context__categories">
          <div class="focus-ring" aria-hidden="true" style={{ background: `conic-gradient(${ring()})` }} />
          <table class="focus-context__legend"><caption class="visually-hidden">Estimated input tokens by category</caption>
            <thead class="visually-hidden"><tr><th scope="col">Category</th><th scope="col">Tokens</th><th scope="col">Share of estimated input</th></tr></thead>
            <tbody><For each={categories()}>{category => <tr>
              <th scope="row"><span class="focus-swatch" aria-hidden="true" style={{ background: category.color }} />{category.label}</th><td>{count(category.value)}</td><td>{category.share.toFixed(1)}%</td>
            </tr>}</For></tbody>
          </table>
        </div>
      </Show>
    </section>
    <section class="focus-row" aria-labelledby="focus-context-history">
      <h3 id="focus-context-history">Context history</h3>
      <Show when={history().some(point => point.used !== undefined)} fallback={<p class="focus-meta">No context measurements yet.</p>}>
        <svg class="focus-context__history" viewBox="-2 -2 104 44" preserveAspectRatio="none" role="group" aria-label="Context used by completed step">
          <For each={chart().lines}>{line => <polyline points={line} />}</For>
          <For each={chart().marks}>{mark => <Show when={mark.point.compaction || mark.y === undefined} fallback={
            <circle cx={mark.x} cy={mark.y} r="1.6" tabindex="0" role="img" aria-label={mark.label}><title>{mark.label}</title></circle>}>
            <line x1={mark.x} x2={mark.x} y1="0" y2="40" data-mark={mark.point.compaction ? "compaction" : "gap"} tabindex="0" role="img" aria-label={mark.label}><title>{mark.label}</title></line>
          </Show>}</For>
        </svg>
        <Show when={history().filter(point => point.used !== undefined).length === 1}><p class="focus-meta">{chart().marks.find(mark => mark.point.used !== undefined)?.label}</p></Show>
      </Show>
    </section>
    <section class="focus-row" aria-labelledby="focus-context-usage">
      <div class="focus-heading"><h3 id="focus-context-usage">Session usage</h3><a href={state().activeDeviceID ? usageURL(state().activeDeviceID!) : "/remote/usage"}>Open Usage</a></div>
      <Show when={usage()?.unavailable}><p role="alert">The latest Session usage read failed.{usage()?.total ? " Showing the last confirmed values." : " Refresh context to try again."}</p></Show>
      <Show when={usage()?.total} fallback={<p class="focus-meta">{state().connection.kind === "connected" ? "Reading Session usage" : "Connect this machine to read Session usage."}</p>}>{total => <dl>
        <Show when={reportedTokens()}>{tokens => <div><dt>Reported tokens</dt><dd title={tokens().detail}>{tokens().text}</dd></div>}</Show>
        <Show when={sessionCostText(total(), usage()?.unavailable)}>{cost => <div><dt>Recorded cost</dt><dd>{cost()}</dd></div>}</Show>
        <Show when={total().costCoverage}>{coverage => <div><dt>Pricing</dt><dd>{costCoverage(coverage())}</dd></div>}</Show>
      </dl>}</Show>
    </section>
    <section class="focus-row" aria-labelledby="focus-context-cache">
      <h3 id="focus-context-cache">Latest response cache</h3>
      <Show when={diagnostics()?.cacheRead !== undefined || diagnostics()?.cacheWrite !== undefined} fallback={<p class="focus-meta">This response did not include cache counts.</p>}>
        <dl><Show when={diagnostics()?.cacheRead !== undefined}><div><dt>Cache read</dt><dd>{count(diagnostics()!.cacheRead!)} tokens</dd></div></Show>
          <Show when={diagnostics()?.cacheWrite !== undefined}><div><dt>Cache write</dt><dd>{count(diagnostics()!.cacheWrite!)} tokens</dd></div></Show>
          <Show when={diagnostics()?.hitRatio !== undefined}><div><dt>Hit ratio</dt><dd>{(diagnostics()!.hitRatio! * 100).toFixed(1)}%</dd></div></Show>
          <div><dt>Uncached input</dt><dd>{count(diagnostics()!.uncachedInput)} tokens</dd></div>
        </dl>
      </Show>
    </section>
    <section class="focus-row" aria-labelledby="focus-context-children">
      <h3 id="focus-context-children">Child task costs</h3>
      <Show when={tasks().length} fallback={<p class="focus-meta">No child tasks in this Session.</p>}>
        <table class="focus-context__children"><thead><tr><th scope="col">Task</th><th scope="col">Cost</th><th scope="col">Status</th></tr></thead>
          <tbody><For each={tasks()}>{task => <tr><th scope="row">{task.description}</th>
            <td>{task.accounting ? inclusiveCostText(task.accounting, task.accountingUnavailable) : task.accountingUnavailable ? "Could not load cost" : "Reading cost"}</td><td>{task.state ?? "Status not received"}</td></tr>}</For></tbody>
        </table>
      </Show>
    </section>
    <h3 class="focus-row">Session tasks<Show when={todos()?.length}> · {todos()?.filter(task => task.status === "completed").length} of {todos()?.length} done</Show></h3>
    <For each={todos()} fallback={<p class="focus-row">{todos() ? "No session tasks." : "This Session has not shared a task list."}</p>}>{task => <div class="focus-row focus-todo"><span data-state={task.status}>{taskLabels[task.status]}</span><span>{task.content}</span></div>}</For>
    <Detail label="Diagnostics">
      <p>{modelLabel(window()?.model) ?? "No measured model yet"}</p><Show when={state().live?.cause}>{cause => <p role="alert">{cause().message}</p>}</Show>
      <Show when={diagnostics()}>{step => <dl><div><dt>Output</dt><dd>{count(step().output)} tokens</dd></div><div><dt>Reasoning</dt><dd>{count(step().reasoning)} tokens</dd></div></dl>}</Show>
    </Detail>
    <Detail label="Compaction history"><For each={view()?.compactionHistory?.data} fallback={<p>{view()?.compactionHistory ? "No compactions." : "Compaction history has not been read yet."}</p>}>{job => <p>{job.trigger} · {job.status}{job.code ? ` · ${job.code}` : ""}</p>}</For></Detail>
    <Detail label="Guardrail decisions"><Show when={view()?.guardrailDecisions?.length} fallback={<p>{view()?.guardrailDecisions ? "No decisions." : "Guardrail decisions have not been read yet."}</p>}><GuardrailDecisionRows decisions={view()?.guardrailDecisions ?? []} /></Show></Detail>
    <Detail label="Retained transcript messages"><For each={transcriptContextMessages(view()?.messages ?? [])} fallback={<p>No messages loaded.</p>}>{message => <p>{message.role} · {message.summary}</p>}</For></Detail>
    <Detail label="Session policy"><Show when={policy()} fallback={<p>Session policy has not been read yet.</p>}>{autonomy => {
      const modes = () => autonomy().effective ?? autonomy()
      return <dl>
        <div><dt>Goal</dt><dd>{autonomy().goal?.status ?? "Off"}</dd></div>
        <div><dt>Permissions</dt><dd>{approvalWord(modes().permissions)}</dd></div>
        <div><dt>Guardrails</dt><dd>{approvalWord(modes().guardrails)}</dd></div>
        <div><dt>Answers</dt><dd>{approvalWord(modes().answers)}</dd></div>
        <div><dt>Execution</dt><dd>{executionModeWord(modes().execution)}</dd></div>
        <div><dt>Defer</dt><dd>{(autonomy().effective?.deferred ?? !!autonomy().defer) ? "On" : "Off"}</dd></div>
      </dl>
    }}</Show></Detail>
  </div>
}
