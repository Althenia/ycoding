import { createSignal, createUniqueId, For, onCleanup, onMount, Show, type JSX } from "solid-js"
import { Icon, type IconName } from "../../ui/icon"
import { voicePreferences, voiceSummaries } from "../voice-preference"

const triggers = {
  34: ["plus", "Add to conversation"],
  36: ["microphone", "Voice commands"],
  37: ["audio-lines", "Meeting or Live Control"],
  38: ["more", "More workspace tools"],
} as const

type Destination = readonly [number, IconName, string]
const tools: readonly Destination[] = [
  [4, "sessions", "Sessions"], [7, "folder", "Projects"], [5, "history", "Activity"],
  [13, "terminal", "Running"], [22, "check-all", "Review"], [21, "diff", "Changes"],
  [14, "target", "Context"], [16, "usage", "Usage"], [6, "settings", "Settings"], [20, "file", "Artifacts"],
]

export function navigateWorkspace(screen: number) {
  window.dispatchEvent(new CustomEvent("ycoding-navigate", { detail: screen }))
}

export function ComposerShortcuts(props: {
  readonly screen: keyof typeof triggers
  readonly active?: number
  readonly meetingActive?: boolean
  readonly attach?: () => void
  readonly browse?: (button: HTMLButtonElement) => void
  readonly disabled?: boolean
  readonly browseDisabled?: boolean
}) {
  const id = createUniqueId()
  const [expanded, setExpanded] = createSignal(false)
  const trigger = triggers[props.screen]
  const destinations = (): readonly Destination[] => {
    if (props.screen === 38) return tools
    if (props.screen === 34) return [[20, "file", "Artifacts"], [19, "usage", "Rollout scenarios"], [18, "package", "3D assembly"], [7, "folder", "Projects"]]
    if (props.screen === 36) return [[18, "microphone", "Explore an assembly"], [31, "microphone", "Open Live Control"], props.meetingActive ? [26, "microphone", "Ask about meeting"] : [23, "microphone", "Start a meeting"], [28, "audio-lines", "Voice & audio"]]
    return [props.meetingActive ? [24, "audio-lines", "Open live meeting"] : [23, "audio-lines", "Start a meeting"], [31, "crosshair", "Live Control"], [28, "settings", "Voice & audio"]]
  }
  let button!: HTMLButtonElement
  let menu!: HTMLDivElement
  const place = () => {
    if (!menu.matches(":popover-open")) return
    const box = button.getBoundingClientRect()
    const viewport = window.visualViewport
    const left = viewport?.offsetLeft ?? 0
    const top = viewport?.offsetTop ?? 0
    const width = viewport?.width ?? window.innerWidth
    const height = viewport?.height ?? window.innerHeight
    const above = box.top - top - 18
    const below = height + top - box.bottom - 18
    menu.style.maxHeight = `${Math.max(0, above, below)}px`
    menu.style.left = `${Math.max(left + 9, Math.min(box.left, left + width - menu.offsetWidth - 9))}px`
    menu.style.top = `${above >= menu.offsetHeight || above >= below ? box.top - menu.offsetHeight - 6 : box.bottom + 6}px`
  }
  const items = () => Array.from(menu.querySelectorAll("button:not(:disabled)")) as HTMLButtonElement[]
  const open = () => {
    menu.showPopover()
    place()
    items()[0]?.focus({ preventScroll: true })
  }
  const close = () => {
    menu.hidePopover()
    button.focus({ preventScroll: true })
  }
  const keyboard: JSX.EventHandler<HTMLDivElement, KeyboardEvent> = event => {
    if (event.isComposing || event.metaKey || event.ctrlKey || event.altKey) return
    const list = items()
    const current = list.findIndex(item => item === document.activeElement)
    const move = event.key === "ArrowUp" ? -1 : event.key === "ArrowDown" ? 1 : 0
    const match = event.key.length === 1 && event.key !== " " ? list.slice(current + 1).concat(list.slice(0, current + 1)).find(item => item.innerText.trim().toLowerCase().startsWith(event.key.toLowerCase())) : undefined
    const next = move ? list[(current + move + list.length) % list.length] : event.key === "Home" ? list[0] : event.key === "End" ? list.at(-1) : match
    if (event.key === "Tab") return close()
    if (event.key !== "Escape" && !next) return
    event.stopPropagation()
    event.preventDefault()
    if (next) next.focus()
    else close()
  }
  onMount(() => {
    const screen = (event: Event) => {
      if (!(event instanceof CustomEvent) || !button.getClientRects().length || button.closest("[inert]")) return
      if (event.detail === props.screen) open()
      else menu.hidePopover()
    }
    const toggle = () => {
      const visible = menu.matches(":popover-open")
      setExpanded(visible)
      if (visible) {
        window.addEventListener("resize", place)
        window.addEventListener("scroll", place, true)
        window.visualViewport?.addEventListener("resize", place)
      } else detach()
    }
    const detach = () => {
      window.removeEventListener("resize", place)
      window.removeEventListener("scroll", place, true)
      window.visualViewport?.removeEventListener("resize", place)
    }
    menu.addEventListener("toggle", toggle)
    window.addEventListener("ycoding-screen", screen)
    onCleanup(() => {
      detach()
      menu.removeEventListener("toggle", toggle)
      window.removeEventListener("ycoding-screen", screen)
    })
  })
  return <>
    <button ref={button} type="button" class="composer-shortcut" data-tooltip={trigger[1]} aria-label={trigger[1]} aria-controls={id} aria-haspopup="menu" aria-expanded={expanded()} onClick={() => menu.matches(":popover-open") ? close() : open()} onKeyDown={event => {
      if (event.key !== "ArrowDown" && event.key !== "ArrowUp") return
      event.preventDefault()
      open()
      if (event.key === "ArrowUp") items().at(-1)?.focus()
    }}><Icon name={trigger[0]} size={18} /></button>
    <div ref={menu} id={id} popover="auto" role="menu" aria-label={trigger[1]} class="composer-shortcuts" onKeyDown={keyboard}>
      <Show when={props.screen === 36}><div class="composer-shortcuts__note">{voiceSummaries(voicePreferences()).chat} · {voicePreferences().persona}</div></Show>
      <Show when={props.screen === 34}>
        <button type="button" tabindex="-1" role="menuitem" disabled={props.disabled} onClick={() => { close(); props.attach?.() }}><Icon name="paperclip" />Attach a file</button>
      </Show>
      <For each={destinations()}>{item => <button type="button" tabindex="-1" role={props.screen === 38 ? "menuitemcheckbox" : "menuitem"} aria-checked={props.screen === 38 ? props.active === item[0] : undefined} onClick={() => { close(); navigateWorkspace(item[0]) }}>
        <Icon name={item[1]} />{item[2]}<Show when={props.screen === 38 && props.active === item[0]}><Icon name="check" /></Show>
      </button>}</For>
      <Show when={props.browse}>{browse => <button type="button" tabindex="-1" role="menuitem" disabled={props.browseDisabled} onClick={() => { close(); browse()(button) }}><Icon name="folder" />Browse machine files or folders</button>}</Show>
    </div>
  </>
}
