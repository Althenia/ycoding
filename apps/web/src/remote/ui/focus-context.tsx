import { For, Show, createMemo, createSignal, createUniqueId, type JSX } from "solid-js"
import { Collapsible } from "../../ui/collapsible"
import { Icon } from "../../ui/icon"
import { usageURL } from "../alert"
import { approvalWord, executionModeWord } from "../autonomy"
import { useRemote } from "../context"
import { contextBreakdownCategories, contextWindowDisplay, modelLabel } from "../projection"
import { GuardrailDecisionRows } from "./decision-grades"
import { transcriptContextMessages } from "./shell-model"
import { sessionCostText } from "./status-footer-model"
import { inclusiveCostText } from "./usage-accounting"

const count = (value?: number) => value === undefined ? "Not reported" : value.toLocaleString("en-US")
const cacheCount = (value?: number) => value === 0 ? "0 (reported)" : count(value)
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
  const usage = () => state().sessionUsage?.sessionID === view()?.id ? state().sessionUsage : undefined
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
    <section class="focus-row">
      <div class="focus-heading"><h3>Active window</h3><button type="button" disabled={busy() || state().connection.kind !== "connected"} onClick={() => void refresh()}>{busy() ? "Refreshing…" : usage()?.unavailable ? "Refresh context" : "Refresh insights"}</button></div>
      <Show when={display()} fallback={<p class="focus-meta" data-state={stale() ? "waiting" : undefined}>{stale() ? "Stale · Model changed after last report" : state().live?.status === "loading" ? "Reading context usage…" : "Not reported"}</p>}>
        {report => <>
          <p class="focus-meta">{window()?.estimated ? "≈" : ""}{report().usedPercent}% used</p>
          <div class="focus-meter" role="progressbar" aria-label="Context window used" aria-valuemin={0} aria-valuemax={100} aria-valuenow={Math.min(100, report().usedPercent)}><span style={{ width: `${Math.min(100, report().fraction * 100)}%` }} /></div>
          <p class="focus-meta">{count(window()!.used)} of {count(window()!.limit)} tokens · {count(Math.max(0, window()!.limit - window()!.used))} left</p>
          <p>{report().provenance ?? (window()?.estimated ? "Estimated" : "Reported")} · Latest response</p>
        </>}
      </Show>
    </section>
    <Show when={breakdown() && total() > 0} fallback={<p class="focus-row">Estimated input · {breakdown() ? "0 tokens" : "Not reported"}</p>}>
      <Detail label={`Estimated input · ≈${count(total())} tokens`}>
        <div class="focus-ring" aria-hidden="true" style={{ background: `conic-gradient(${ring()})` }} />
        <dl aria-label="Estimated input by category"><For each={categories()}>{category => <div>
          <dt><span class="focus-swatch" style={{ background: category.color }} />{category.label}</dt><dd>{count(category.value)}</dd><dd>{category.share.toFixed(1)}%</dd>
        </div>}</For></dl>
      </Detail>
    </Show>
    <section class="focus-row">
      <div class="focus-heading"><h3>Session usage</h3><a href={state().activeDeviceID ? usageURL(state().activeDeviceID!) : "/remote/usage"}>Open usage</a></div>
      <Show when={usage()?.unavailable}><p role="alert">Session usage unavailable{usage()?.total ? " · Last confirmed" : ""}</p></Show>
      <dl><div><dt>Reported tokens</dt><dd>Not reported</dd></div><div><dt>Cost</dt><dd>{sessionCostText(usage()?.total, usage()?.unavailable) ?? "Not reported"}</dd></div></dl>
    </section>
    <Detail label="Latest response cache">
      <dl><div><dt>Uncached input</dt><dd>{count(diagnostics()?.uncachedInput)}</dd></div>
        <div><dt>Cache read</dt><dd>{cacheCount(diagnostics()?.cacheRead)}</dd></div>
        <div><dt>Cache write</dt><dd>{cacheCount(diagnostics()?.cacheWrite)}</dd></div>
        <div><dt>Hit ratio</dt><dd>{diagnostics()?.hitRatio === undefined ? "Unavailable" : `${(diagnostics()!.hitRatio! * 100).toFixed(1)}%`}</dd></div>
        <div><dt>Output</dt><dd>{count(diagnostics()?.output)}</dd></div>
        <div><dt>Reasoning</dt><dd>{count(diagnostics()?.reasoning)}</dd></div>
      </dl>
    </Detail>
    <h3 class="focus-row">Session tasks<Show when={todos()?.length}> · {todos()?.filter(task => task.status === "completed").length} of {todos()?.length} done</Show></h3>
    <For each={todos()} fallback={<p class="focus-row">{todos() ? "No session tasks." : "Session tasks not reported."}</p>}>{task => <div class="focus-row focus-todo"><span data-state={task.status}>{taskLabels[task.status]}</span><span>{task.content}</span></div>}</For>
    <Detail label="Diagnostics"><p>{modelLabel(window()?.model) ?? "Model not reported"}</p><Show when={state().live?.cause}>{cause => <p role="alert">{cause().message}</p>}</Show></Detail>
    <Detail label="Loaded child task costs"><dl><For each={tasks()} fallback={<p>No child tasks loaded.</p>}>{task => <div><dt>{task.description}</dt><dd>{task.accounting ? inclusiveCostText(task.accounting, task.accountingUnavailable) : "Not reported"}</dd></div>}</For></dl></Detail>
    <Detail label="Compaction history"><For each={view()?.compactionHistory?.data} fallback={<p>{view()?.compactionHistory ? "No compactions." : "Not reported"}</p>}>{job => <p>{job.trigger} · {job.status}{job.code ? ` · ${job.code}` : ""}</p>}</For></Detail>
    <Detail label="Guardrail decisions"><Show when={view()?.guardrailDecisions?.length} fallback={<p>{view()?.guardrailDecisions ? "No decisions." : "Not reported"}</p>}><GuardrailDecisionRows decisions={view()?.guardrailDecisions ?? []} /></Show></Detail>
    <Detail label="Retained transcript messages"><For each={transcriptContextMessages(view()?.messages ?? [])} fallback={<p>No messages loaded.</p>}>{message => <p>{message.role} · {message.summary}</p>}</For></Detail>
    <Detail label="Session policy"><Show when={policy()} fallback={<p>Not reported</p>}>{autonomy => {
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
