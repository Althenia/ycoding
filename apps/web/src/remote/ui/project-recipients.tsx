import { For, Show, createEffect, createSignal, on } from "solid-js"
import type { QueryScope } from "../queries"
import type { RemoteContextValue } from "../context"

export type ProjectRecipientsValue = {
  readonly scope: "all" | "master"
  readonly categories: readonly string[]
  readonly machine: boolean
  readonly master: boolean
  readonly excludedSubscriptionIDs: readonly string[]
}

export type NotifyBrowser = { readonly id: string; readonly name: string; readonly lastUsedAt: number; readonly current: boolean }

export function readBrowsers(value: unknown): readonly NotifyBrowser[] {
  if (typeof value !== "object" || value === null || !("subscriptions" in value) || !Array.isArray(value.subscriptions)) return []
  return value.subscriptions.filter((item): item is NotifyBrowser => typeof item === "object" && item !== null &&
    typeof item.id === "string" && typeof item.name === "string" && typeof item.lastUsedAt === "number" && typeof item.current === "boolean")
}

const browserLabel = (browser: NotifyBrowser) =>
  `${browser.name}${browser.current ? " (this one)" : ""} · last used ${new Date(browser.lastUsedAt).toLocaleDateString(undefined, { day: "numeric", month: "short" })}`

const categories = [["question", "Questions"], ["permission", "Permissions"], ["completion", "Completions"], ["failure", "Failures"]] as const

export function readRecipients(value: unknown): ProjectRecipientsValue | undefined {
  const data = typeof value === "object" && value !== null && "data" in value ? value.data : undefined
  if (typeof data !== "object" || data === null) return undefined
  if (!("scope" in data) || (data.scope !== "all" && data.scope !== "master")) return undefined
  if (!("categories" in data) || !Array.isArray(data.categories)) return undefined
  if (!("machine" in data) || typeof data.machine !== "boolean" || !("master" in data) || typeof data.master !== "boolean") return undefined
  const excluded = "excludedSubscriptionIDs" in data ? data.excludedSubscriptionIDs : []
  if (!Array.isArray(excluded)) return undefined
  return { scope: data.scope, categories: data.categories.filter((item) => typeof item === "string"), machine: data.machine, master: data.master,
    excludedSubscriptionIDs: excluded.filter((item) => typeof item === "string") }
}

const toggled = (values: readonly string[], value: string, present: boolean) =>
  present ? [...new Set([...values, value])] : values.filter((item) => item !== value)

export function ProjectRecipientsView(props: {
  readonly value: ProjectRecipientsValue
  readonly browsers: readonly NotifyBrowser[]
  readonly busy: boolean
  readonly onChange: (value: ProjectRecipientsValue) => void
}) {
  const change = (part: Partial<ProjectRecipientsValue>) => props.onChange({ ...props.value, ...part })
  const toggle = (label: string, checked: boolean, apply: (checked: boolean) => void) =>
    <label class="switch"><input type="checkbox" checked={checked} disabled={props.busy} onChange={(event) => apply(event.currentTarget.checked)} /><span>{label}</span></label>
  return <>
    <label class="field"><span class="field__label">Delivery scope</span><select class="input" disabled={props.busy} onChange={(event) => change({ scope: event.currentTarget.value === "master" ? "master" : "all" })}><option value="all" selected={props.value.scope === "all"}>All sessions</option><option value="master" selected={props.value.scope === "master"}>Master only</option></select></label>
    <div class="project-switches" role="group" aria-label="Recipients">
      <For each={props.browsers}>{(browser) => toggle(browserLabel(browser), !props.value.excludedSubscriptionIDs.includes(browser.id), (on) => change({ excludedSubscriptionIDs: toggled(props.value.excludedSubscriptionIDs, browser.id, !on) }))}</For>
      {toggle("Terminal on this machine", props.value.machine, (machine) => change({ machine }))}
      {toggle("Master", props.value.master, (master) => change({ master }))}
    </div>
    <div class="project-switches" role="group" aria-label="Project alert types"><For each={categories}>{([kind, label]) => toggle(label, props.value.categories.includes(kind), (on) => change({ categories: toggled(props.value.categories, kind, on) }))}</For></div>
    <p class="field__hint">A decision waiting for you still reaches your browsers when nothing here would, and always shows in the terminal.</p>
  </>
}

async function ownedBrowsers() {
  const response = await fetch("/api/push/subscriptions", { credentials: "same-origin" })
  return response.ok ? readBrowsers(await response.json()) : []
}

export function ProjectRecipientsPanel(props: { readonly link: RemoteContextValue["store"]["link"]; readonly scope: () => QueryScope | undefined; readonly groupID: string }) {
  const [value, setValue] = createSignal<ProjectRecipientsValue>()
  const [browsers, setBrowsers] = createSignal<readonly NotifyBrowser[]>([])
  const [error, setError] = createSignal("")
  const [busy, setBusy] = createSignal(false)
  const load = async () => {
    const scope = props.scope()
    if (!scope) return setError("Connect a machine to read notification recipients.")
    const groupID = props.groupID
    const outcome = await props.link.request(scope, "coordination.recipients.get", { input: { groupID }, timeoutMs: 10_000 })
    if (groupID !== props.groupID) return
    const next = outcome.status === "ok" ? readRecipients(outcome.value) : undefined
    setValue(next)
    setError(next ? "" : "Notification recipients are unavailable on this machine.")
  }
  const save = async (next: ProjectRecipientsValue) => {
    const scope = props.scope()
    if (!scope || busy()) return
    setBusy(true)
    const outcome = await props.link.request(scope, "coordination.recipients.set", { input: { groupID: props.groupID, ...next }, timeoutMs: 10_000 })
    setBusy(false)
    if (outcome.status !== "ok") return setError("Could not save. The previous recipients still apply.")
    setError("")
    setValue(next)
  }
  createEffect(on(() => [props.groupID, props.scope()?.deviceID], () => { setValue(undefined); void load() }))
  void ownedBrowsers().then(setBrowsers, () => undefined)
  return <section class="project-setting"><h3>Notify</h3>
    <Show when={value()} fallback={<p class="field__hint" role="status">{error() || "Loading recipients…"}</p>}>
      {(current) => <><ProjectRecipientsView value={current()} browsers={browsers()} busy={busy()} onChange={(next) => void save(next)} /><Show when={error()}><p class="projects__notice" data-tone="danger" role="alert">{error()}</p></Show></>}
    </Show>
    <Show when={error() && !value()}><button type="button" class="button button--secondary button--small" onClick={() => void load()}>Try again</button></Show>
  </section>
}
