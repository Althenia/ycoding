import { For, Show, createMemo, createSignal, onCleanup, onMount, type JSX } from "solid-js"
import { Icon, type IconName } from "../../ui/icon"
import { BrandMark } from "../../ui/site"
import { GridGlyph } from "../ui/screen-index"
import { SCREEN_GROUPS, filterScreenGroups } from "../ui/screen-index-model"
import { createDocumentVisibility } from "../ui/visibility"
import { officeInputsSettled } from "./model"
import type { OfficeActor, OfficePreferences, OfficeSnapshot } from "./types"
import "./floor.css"

const pages = SCREEN_GROUPS.filter(group => group.items.every(item => item.number >= 64 && item.number < 130))
const icons: Readonly<Record<number, IconName>> = {
  64: "panel-left", 65: "user", 66: "team", 67: "monitor", 68: "refresh", 69: "key", 70: "bell", 71: "sessions",
  72: "folder", 73: "edit", 74: "message-square", 75: "send", 76: "target", 77: "usage", 78: "list", 79: "terminal",
  80: "history", 81: "git-branch", 82: "folder-plus", 83: "folder", 84: "team", 85: "settings", 86: "columns", 87: "office",
}

export function OfficeBar(props: { readonly onIndex: () => void; readonly onClose: () => void; readonly onSettings: () => void; readonly onMenu: (trigger: HTMLButtonElement) => void }) {
  return <header class="office-bar">
    <button type="button" class="brand" onClick={event => props.onMenu(event.currentTarget)} aria-label="YCoding menu" aria-haspopup="dialog"><BrandMark compact /></button><span class="office-bar__trail">Project coordination</span>
    <button type="button" aria-label="Open screen index" aria-haspopup="dialog" onClick={props.onIndex}><GridGlyph /></button>
    <button type="button" aria-label="Settings" onClick={props.onSettings}><Icon name="settings" size={19} /></button>
    <button type="button" aria-label="Close Office floor" onClick={props.onClose}><Icon name="close" size={18} /></button>
  </header>
}

function OfficeAvatar(props: { readonly index: number; readonly actor: OfficeActor }) {
  const shapes = [
    "M5 1h2v2h3v2h1v5H9v1H3v-1H1V5h1V3h3zM5 8h2v1H5z",
    "M3 1h2v2h2V1h2v2h1v1h1v5H9v2H7V9H5v2H3V9H1V4h1V3h1z",
    "M1 1h2v2h6V1h2v4h1v4h-2v1H8v1H4v-1H2V9H0V5h1z",
  ]
  return <span class="office-floor__avatar" data-tone={props.index % shapes.length} data-state={props.actor.status} aria-hidden="true">
    <svg viewBox="0 0 12 12" width="23" height="23" shape-rendering="crispEdges">
      <path d={shapes[props.index % shapes.length]} fill="currentColor" fill-rule="evenodd" />
      <path d="M3 5h2v2H3zm4 0h2v2H7z" fill="var(--yc-plane-sheet)" />
    </svg>
    <i />
  </span>
}

export function OfficeFloor(props: {
  readonly snapshot: OfficeSnapshot
  readonly preferences: OfficePreferences
  readonly selectedID?: string
  readonly requestCount: number
  readonly onSelect: (sessionID: string) => void
  readonly onOpenTask: (actor: OfficeActor) => void
  readonly onNavigate: (screen: number) => void
  readonly onIndex: () => void
  readonly onMap: () => void
  readonly onClose: () => void
  readonly onShowRequests: () => void
  readonly onLoadMoreTeam: () => void
}): JSX.Element {
  const [query, setQuery] = createSignal("")
  const [showList, setShowList] = createSignal(false)
  const visible = createDocumentVisibility()
  const groups = createMemo(() => filterScreenGroups(pages, query()).groups)
  const actors = createMemo(() => new Map(props.snapshot.actors.map(actor => [actor.sessionID, actor])))
  const ids = createMemo(() => [...actors().keys()])
  const selected = createMemo(() => props.selectedID ? actors().get(props.selectedID) : props.snapshot.actors.find(actor => actor.selected))
  const ready = () => props.snapshot.connection === "ready" && props.snapshot.team.status === "ready"
  const notice = () => {
    const snapshot = props.snapshot
    if (snapshot.connection !== "ready") return snapshot.connection === "reconnecting" ? "Reconnecting to the machine…" : "Connect to the machine to inspect tasks."
    if (!officeInputsSettled(snapshot)) return "Loading the office…"
    if (snapshot.team.status === "unsupported" || snapshot.activityStatus === "unsupported") return "Update YCoding on this machine to show agent activity."
    if (snapshot.team.status === "error") return "Subagents could not be loaded."
    if (snapshot.activityStatus === "error") return "Live activity is unavailable."
    if (!ids().length) return "No agents reported for this session."
    if (props.selectedID && !selected()) return "The selected agent is no longer on this floor. Choose another desk."
    return undefined
  }
  let heading: HTMLHeadingElement | undefined
  let search: HTMLInputElement | undefined
  let rail: HTMLElement | undefined
  let desks: HTMLDivElement | undefined
  const openList = () => { setShowList(window.matchMedia("(max-width: 760px)").matches); search?.focus() }
  const closeList = () => { setShowList(false); setQuery(""); heading?.focus({ preventScroll: true }) }
  const navigate = (number: number) => {
    if (number === 87) return closeList()
    props.onNavigate(number)
  }
  onMount(() => {
    const observer = new ResizeObserver(() => {
      const chosen = rail?.querySelector<HTMLElement>("[aria-current=page]")
      if (chosen && rail?.clientHeight && !query()) rail.scrollTop = chosen.offsetTop + (chosen.offsetHeight - rail.clientHeight) / 2
    })
    if (rail) observer.observe(rail)
    onCleanup(() => observer.disconnect())
    const retained = props.selectedID ? desks?.querySelector<HTMLButtonElement>('[aria-pressed="true"]') : undefined
    const target = retained ?? heading
    target?.focus({ preventScroll: true })
    const key = (event: KeyboardEvent) => {
      if (!heading?.isConnected || heading.closest("[inert]") || event.defaultPrevented || event.isComposing || event.ctrlKey || event.altKey || event.metaKey || document.querySelector("dialog[open]")) return
      if (event.key === "/" && !(event.target instanceof HTMLInputElement)) { event.preventDefault(); openList() }
      if (event.key !== "Escape") return
      event.preventDefault()
      if (showList() || query() || document.activeElement === search) return closeList()
      props.onClose()
    }
    document.addEventListener("keydown", key)
    onCleanup(() => document.removeEventListener("keydown", key))
  })
  return <div class="office-workspace office-floor preferences" data-reduced={props.preferences.motion === "reduced"} classList={{ "preferences--list": showList() }}>
    <aside class="preferences__rail">
      <label><Icon name="search" size={17} /><input ref={search} type="search" placeholder="Find a page" aria-label="Find a page" value={query()}
        onInput={event => setQuery(event.currentTarget.value)} onKeyDown={event => {
          const first = groups()[0]?.items[0]
          if (first && event.key === "Enter" && !event.isComposing) navigate(first.number)
        }} /><kbd>/</kbd></label>
      <nav ref={rail} aria-label="Workspace pages">
        <For each={groups()} fallback={<p>No matching pages.</p>}>{group => <>
          <h3>{group.title}</h3>
          <For each={group.items}>{item => <button type="button" aria-current={item.number === 87 ? "page" : undefined} onClick={() => navigate(item.number)}><Icon name={icons[item.number] ?? group.icon} size={17} />{item.name}</button>}</For>
        </>}</For>
      </nav>
      <button type="button" aria-haspopup="dialog" onClick={props.onIndex}><GridGlyph />Screen index<Icon name="chevron-right" size={16} /></button>
    </aside>
    <section class="preferences__body" aria-label="Office floor">
      <div class="preferences__inner">
        <button type="button" class="preferences__back" onClick={openList}><Icon name="arrow-left" size={16} />All pages</button>
        <div class="preferences__heading"><div><span>Project coordination</span><h1 ref={heading} tabindex="-1">Office floor</h1></div>
          <button type="button" onClick={() => navigate(69)} aria-label="Commands"><svg width="19" height="19" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.85" aria-hidden="true"><path d="M9 9H6a3 3 0 1 1 3-3v12a3 3 0 1 1-3-3h12a3 3 0 1 1-3 3V6a3 3 0 1 1 3 3z" /></svg></button>
        </div>
        <div class="office-floor__stack">
          <Show when={props.requestCount}><button type="button" class="office-attention" onClick={props.onShowRequests}>{props.requestCount === 1 ? "1 request needs your reply" : `${props.requestCount} requests need your reply`}</button></Show>
          <div ref={desks} class="office-floor__desks" role="group" aria-label="Agent desks" data-motion={visible() && props.preferences.motion !== "reduced" && props.preferences.quality === "standard" && !showList()}>
            <For each={ids()}>{(id, index) => {
              const actor = () => actors().get(id)!
              const label = () => `${actor().role} · ${actor().title} · ${actor().unknownOutcome ? "Outcome unknown" : actor().statusText || actor().taskState || actor().status}`
              return <button type="button" class="office-floor__desk" data-session-id={id} aria-label={label()} aria-description={actor().sessionID} title={label()} aria-pressed={selected()?.sessionID === id} onClick={() => props.onSelect(id)}>
                <OfficeAvatar actor={actor()} index={index()} />
                <span class="office-floor__table" aria-hidden="true" />
                <span class="office-floor__label">{props.preferences.labels ? actor().role : ""}</span>
              </button>
            }}</For>
          </div>
          <Show when={notice()}>{text => <p role="status">{text()}</p>}</Show>
          <Show when={selected()}>{actor => <div class="office-floor__card">
            <button class="office-floor__task" type="button" data-session-id={actor().sessionID} disabled={actor().kind === "task" && !ready()} onClick={() => props.onOpenTask(actor())}>
              <svg width="19" height="19" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M12 8V4H8"/><rect width="16" height="12" x="4" y="8" rx="2"/><path d="M2 14h2m16 0h2m-7-1v2m-6-2v2"/></svg>
              <span><b>{actor().role}</b><small>{actor().title}</small><Show when={actor().unknownOutcome || actor().bubble}><small>{actor().unknownOutcome ? "Outcome unknown" : actor().bubble}</small></Show></span>
              <Icon name="chevron-right" size={16} />
            </button>
          </div>}</Show>
          <div class="office-floor__actions">
            <button type="button" class="office-floor__settings" onClick={() => navigate(53)}>Office settings</button>
            <button type="button" class="office-floor__team" onClick={() => navigate(8)}>Team tree</button>
            <details class="office-floor__more"><summary>More</summary><button type="button" class="office-floor__map" onClick={props.onMap}><Icon name="office" size={16} />Map &amp; rooms</button></details>
            <Show when={props.snapshot.team.more}><button type="button" onClick={props.onLoadMoreTeam}>Load more subagents</button></Show>
          </div>
          <Show when={props.snapshot.overflow > 0}><p>{props.snapshot.overflow} more subagents in the Team tree.</p></Show>
        </div>
      </div>
    </section>
  </div>
}
