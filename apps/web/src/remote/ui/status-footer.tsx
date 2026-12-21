import { For, Show, createMemo, createUniqueId, onCleanup, onMount, type JSX } from "solid-js"
import { catalogKey } from "../catalog"
import { effortLabel, footerModelName, modelSpeeds } from "./composer-logic"
import { useRemote } from "../context"
import { footerIdentity, footerReadiness, footerStatus, type FooterItem } from "./status-footer-model"
import { Icon } from "../../ui/icon"
import { activityCounts } from "./team-model"
import "./status-footer.css"

export const COMMAND_PALETTE_EVENT = "ycoding:command-palette"

export type CommandPaletteInvocation = HTMLElement | { readonly opener: HTMLElement; readonly catalog?: boolean }

/** Opens the one mounted command palette; the invoking control receives focus back when it closes. */
export function openCommandPalette(opener: HTMLElement, options?: { readonly catalog?: boolean }) {
  const detail: CommandPaletteInvocation = options?.catalog ? { opener, catalog: true } : opener
  window.dispatchEvent(new CustomEvent<CommandPaletteInvocation>(COMMAND_PALETTE_EVENT, { detail }))
}

export type StatusFooterActions = {
  readonly onUsage: () => void
  readonly onTeam?: () => void
  readonly teamExpanded?: boolean
}

function Item(props: { readonly item: FooterItem }): JSX.Element {
  return <span class="status-footer__item" data-key={props.item.key} data-tone={props.item.tone} title={props.item.text}>{props.item.text}</span>
}

export function fitFooter(row: HTMLElement, fitControls?: () => void) {
  let commands: Element | null = null
  const observeCommands = () => {
    const next = row.querySelector('[data-key="commands"]')
    if (next === commands) return
    if (commands) resize.unobserve(commands)
    commands = next
    if (commands) resize.observe(commands)
  }
  const fit = () => {
    observeCommands()
    if (!row.clientWidth) return
    delete row.dataset.fit
    fitControls?.()
    for (const tier of ["counts", "meters", "compact", "icons"]) {
      if (row.scrollWidth <= row.clientWidth) break
      row.dataset.fit = row.dataset.fit ? `${row.dataset.fit} ${tier}` : tier
    }
  }
  const resize = new ResizeObserver(fit)
  resize.observe(row)
  const changes = new MutationObserver(fit)
  changes.observe(row, { childList: true, subtree: true, characterData: true })
  onCleanup(() => {
    resize.disconnect()
    changes.disconnect()
  })
  fit()
}

/**
 * The shared tail of the status footer: defer and running work at the left, then the meters,
 * Usage and Shortcuts (the command palette) at the right. `context` is false where the composer owns the ctx trigger.
 */
export function StatusFooterTail(props: StatusFooterActions & { readonly context: boolean; readonly session?: boolean }): JSX.Element {
  const remote = useRemote()
  const commandsID = createUniqueId()
  const status = createMemo<ReturnType<typeof footerStatus>>((previous) => props.session === false ? footerStatus(undefined, undefined) : footerStatus(remote.state().view, remote.state().team, remote.state().selectedSessionInfo?.model, previous))
  const running = () => status().tail.filter((item) => item.key === "subagents" || item.key === "shells")
  const activity = createMemo(() => {
    const team = remote.state().team
    const counts = team && activityCounts(team)
    const say = (n?: number, partial?: boolean) => n === undefined || partial && !n ? "not received" : `${partial ? "at least " : ""}${n}`
    return `Activity · Active direct subagents: ${say(counts?.subagents, counts?.partialTasks)} · Running shells: ${say(counts?.shells, counts?.partialShells)}`
  })
  return <>
    <Show when={props.session === false ? undefined : footerReadiness(remote.state().view)}>{(item) => <Item item={item()} />}</Show>
    <For each={status().tail.filter((item) => item.key === "defer")}>{(item) => <Item item={item} />}</For>
    <Show when={props.onTeam} fallback={<For each={running()}>{(item) => <Item item={item} />}</For>}>{(open) =>
      <button type="button" class="status-footer__item status-footer__action app-header__team" data-key="team" aria-label="Open Team"
        aria-description={activity()} data-tooltip={activity()}
        aria-controls="session-companion-panel" aria-expanded={props.teamExpanded === true} onClick={() => open()()}>
        <Icon name="team" size={16} class="status-footer__icon" />
        <span class="status-footer__team-label">Activity</span><Show when={running().length > 0}><For each={running()}>{(item) => <span data-key={item.key}>{item.text}</span>}</For></Show>
      </button>}</Show>
    <span class="status-footer__spacer" aria-hidden="true" />
    <For each={status().meters.filter((item) => props.context || item.key !== "context")}>{(item) => <Item item={item} />}</For>
    <button type="button" class="status-footer__item status-footer__action" data-key="usage" aria-label="Usage" onClick={() => props.onUsage()}><Icon name="usage" size={16} class="status-footer__icon" /><span>Usage</span></button>
    <button type="button" class="status-footer__item status-footer__action app-header__palette" data-key="commands" id={commandsID} aria-labelledby={`${commandsID}-label ${commandsID}`} aria-label="Open command palette"
      data-tooltip="Command palette (Ctrl+K)" aria-haspopup="dialog" aria-keyshortcuts="Control+K Meta+K Control+P" onClick={(event) => openCommandPalette(event.currentTarget)}><Icon name="terminal" size={16} class="status-footer__icon" /><span id={`${commandsID}-label`}>Shortcuts</span></button>
  </>
}

/** The status footer for routes where no Session composer hosts it (landing, management pages, Office). */
export function StatusFooter(props: StatusFooterActions & { readonly session: boolean }): JSX.Element {
  const remote = useRemote()
  const model = () => remote.state().selectedSessionInfo?.model ?? remote.state().view?.model
  const speeds = createMemo(() => {
    const sessionID = remote.state().activeSessionID
    if (!sessionID || !props.session) return undefined
    return modelSpeeds(remote.state().catalogs[catalogKey({ sessionID })]?.models ?? [], model())
  })
  const modelLabel = () => {
    const selected = model()
    if (!selected) return remote.state().selectedSessionInfo?.modelLabel
    return [footerModelName(selected, speeds()?.base), selected.profile, selected.variant && effortLabel(selected.variant).toLowerCase()].filter(Boolean).join(" ")
  }
  const identity = createMemo<readonly FooterItem[]>((previous) => props.session ? footerIdentity(remote.state().view, {
    agent: remote.state().view?.agent ?? remote.state().selectedSessionInfo?.agent,
    model: modelLabel(),
  }, previous) : [])
  let footer!: HTMLElement
  onMount(() => fitFooter(footer))
  return <footer ref={footer} class="status-footer status-footer--standalone" aria-label="Session status">
    <For each={identity()}>{(item) => <Show when={item.key === "model"} fallback={<Item item={item} />}><span class="status-footer__item" data-key="model" data-tone="label" title={item.text}><span class="status-footer__bolt" data-tier={speeds()?.active ?? "standard"} aria-hidden="true">ϟ</span> {item.text}</span></Show>}</For>
    <StatusFooterTail context session={props.session} onUsage={props.onUsage} onTeam={props.session ? props.onTeam : undefined} teamExpanded={props.teamExpanded} />
  </footer>
}
