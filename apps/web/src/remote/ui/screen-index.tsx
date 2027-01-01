import { For, Show, createRenderEffect, on, createEffect, createMemo, createSignal, onCleanup, onMount, type JSX } from "solid-js"
import { browserStorage } from "../../lib/storage"
import { Icon, type IconName } from "../../ui/icon"
import {
  GUIDE_SCENES,
  SCREEN_COUNT,
  SCREEN_GROUPS,
  checkedCount,
  readReviewedScreens,
  toggleReviewed,
  writeReviewedScreens,
  filterScreenGroups,
  primaryReviewAction,
  screenByNumber,
  stepScreen,
  type OpsNavCount,
  type OpsNavTarget,
} from "./screen-index-model"
import "./screen-index.css"

export function createScreenReview(scope: () => string | undefined) {
  const storage = browserStorage()
  const key = createMemo(scope)
  const [checked, setChecked] = createSignal<ReadonlySet<number>>(new Set())
  const [saveError, setSaveError] = createSignal(false)
  const load = (current: string | undefined) => {
    setChecked(readReviewedScreens(storage, current))
    setSaveError(false)
  }
  createRenderEffect(on(key, load))
  const sync = (event: StorageEvent) => {
    if (event.storageArea === storage && (event.key === key() || event.key === null)) load(key())
  }
  window.addEventListener("storage", sync)
  onCleanup(() => window.removeEventListener("storage", sync))
  const save = (next: ReadonlySet<number>) => {
    const saved = writeReviewedScreens(storage, key(), next)
    setSaveError(!saved)
    if (saved) setChecked(next)
    return saved
  }
  return {
    checked,
    scoped: () => Boolean(key()),
    saveError,
    toggle: (screen: number) => save(toggleReviewed(checked(), screen)),
    reset: () => save(new Set()),
  }
}

const FOCUSABLE_SELECTOR =
  'a[href], button:not([disabled]), input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])'

function CheckCircle(props: { readonly checked: boolean; readonly size?: number }): JSX.Element {
  const size = () => props.size ?? 16
  return (
    <svg width={size()} height={size()} viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
      <circle cx="12" cy="12" r="9.2" />
      <Show when={props.checked}>
        <path d="M8.5 12.2l2.3 2.3 4.8-4.9" />
      </Show>
    </svg>
  )
}

export function GridGlyph(): JSX.Element {
  return (
    <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
      <rect x="3" y="3" width="7" height="7" rx="1.5" />
      <rect x="14" y="3" width="7" height="7" rx="1.5" />
      <rect x="3" y="14" width="7" height="7" rx="1.5" />
      <rect x="14" y="14" width="7" height="7" rx="1.5" />
    </svg>
  )
}

function formatNavCount(value: OpsNavCount): string {
  return `${value.count}${value.partial ? "+" : ""}`
}

export function WorkspaceOpsNav(props: {
  readonly active?: OpsNavTarget
  readonly subagents?: OpsNavCount
  readonly shells?: OpsNavCount
  readonly contextPercent?: number
  readonly screensRef?: (element: HTMLButtonElement) => void
  readonly onNavigate: (target: OpsNavTarget) => void
  readonly onOpenScreens: () => void
}): JSX.Element {
  const liveClass = (target: OpsNavTarget) => props.active === target ? "nav-item live" : "nav-item"
  return (
    <nav id="opsNav" aria-label="Workspace navigation">
      <button type="button" class={liveClass("projects")} aria-pressed={props.active === "projects"} onClick={() => props.onNavigate("projects")}>
        <Icon name="folder" size={16} />
        <span>Projects</span>
      </button>
      <button type="button" class={liveClass("team")} aria-pressed={props.active === "team"} onClick={() => props.onNavigate("team")}>
        <Icon name="team" size={16} />
        <span>Team</span>
      </button>
      <button type="button" class={liveClass("subagents")} aria-pressed={props.active === "subagents"} onClick={() => props.onNavigate("subagents")}>
        <Icon name="sparkles" size={16} />
        <span>Subagents</span>
        <Show when={props.subagents}>{(item) => <small>{formatNavCount(item())}</small>}</Show>
      </button>
      <button type="button" class={liveClass("shells")} aria-pressed={props.active === "shells"} onClick={() => props.onNavigate("shells")}>
        <Icon name="terminal" size={16} />
        <span>Shells</span>
        <Show when={props.shells}>{(item) => <small>{formatNavCount(item())}</small>}</Show>
      </button>
      <button type="button" class={`${liveClass("context")} nav-sep`} aria-pressed={props.active === "context"} onClick={() => props.onNavigate("context")}>
        <Icon name="target" size={16} />
        <span>Context</span>
        <Show when={props.contextPercent !== undefined}>
          <small>{`${Math.round(props.contextPercent!)}%`}</small>
        </Show>
      </button>
      <button type="button" class={liveClass("usage")} aria-pressed={props.active === "usage"} onClick={() => props.onNavigate("usage")}>
        <Icon name="usage" size={16} />
        <span>Usage</span>
      </button>
      <button ref={props.screensRef} type="button" class="nav-item index-launch" aria-haspopup="dialog" aria-label="Review all screens" onClick={props.onOpenScreens}>
        <GridGlyph />
        <span>Screens</span>
      </button>
    </nav>
  )
}

export function createScreenGuide(scope: () => string) {
  const [current, setCurrent] = createSignal<{ index: number }>()
  const scene = () => GUIDE_SCENES[current()?.index ?? -1]
  let opener: HTMLElement | undefined
  const end = () => {
    if (!current()) return
    const restore = document.activeElement?.closest("#tourBar") || document.activeElement === document.body
    setCurrent(undefined)
    if (restore) {
      const element = opener?.isConnected ? opener : document.querySelector<HTMLElement>('#checkBar [data-action="screens"]')
      element?.focus({ preventScroll: true })
    }
    opener = undefined
  }
  const next = () => {
    const active = current()
    if (!active) return
    if (active.index + 1 === GUIDE_SCENES.length) return end()
    setCurrent({ index: active.index + 1 })
  }
  const start = () => {
    opener = document.activeElement instanceof HTMLElement ? document.activeElement : undefined
    setCurrent({ index: 0 })
    document.querySelector<HTMLButtonElement>('#tourBar [aria-label="Next scene"]')?.focus({ preventScroll: true })
  }
  createRenderEffect(on(createMemo(scope), () => end(), { defer: true }))
  createEffect(() => {
    const selected = current()
    if (!selected) return
    const motion = window.matchMedia("(prefers-reduced-motion: reduce)")
    const interrupt = (event: Event) => {
      if (event instanceof KeyboardEvent) {
        if (event.key === "Tab") return
        if (event.key === "Escape") {
          event.preventDefault()
          event.stopPropagation()
          end()
          return
        }
      }
      const inGuide = event.target instanceof Element && event.target.closest("#tourBar")
      if (inGuide && (event.type === "pointerdown" || event instanceof KeyboardEvent && (event.key === "Enter" || event.key === " "))) return
      end()
    }
    const events = ["pointerdown", "keydown", "wheel", "beforeinput", "popstate", "hashchange"]
    for (const name of events) window.addEventListener(name, interrupt, true)
    window.addEventListener("blur", end)
    document.addEventListener("visibilitychange", end)
    motion.addEventListener("change", end)
    const timer = motion.matches || document.documentElement.dataset.animations === "off" ? undefined : window.setTimeout(() => {
      if (current() === selected && !document.hidden && document.documentElement.dataset.animations !== "off") next()
    }, GUIDE_SCENES[selected.index]!.duration)
    onCleanup(() => {
      window.clearTimeout(timer)
      for (const name of events) window.removeEventListener(name, interrupt, true)
      window.removeEventListener("blur", end)
      document.removeEventListener("visibilitychange", end)
      motion.removeEventListener("change", end)
    })
  })
  return { current, scene, start, end, next }
}

export function ScreenGuide(props: {
  readonly guide: ReturnType<typeof createScreenGuide>
  readonly detail: (index: number) => string
  readonly onOpen: (screen: number) => void
}) {
  const scene = props.guide.scene
  const position = () => (props.guide.current()?.index ?? 0) + 1
  const total = GUIDE_SCENES.length
  return <Show when={props.guide.current()}>
    <section id="tourBar" aria-label="Guided tour">
      <div class="tour-scene" aria-live="polite" aria-atomic="true">
        <div class="tour-rail" role="progressbar" aria-label="Tour progress" aria-valuemin={1} aria-valuemax={total} aria-valuenow={position()}>
          <div style={{ width: `${position() * 100 / total}%` }} />
        </div>
        <strong>{scene()?.title}</strong>
        <small>{props.detail(position() - 1)}</small>
      </div>
      <button type="button" class="nav-item" aria-label={`Open ${screenByNumber(scene()?.screen ?? 0)?.name ?? "screen"}`} onClick={() => {
        const screen = scene()?.screen
        props.guide.end()
        if (screen !== undefined) props.onOpen(screen)
      }}>Open</button>
      <button type="button" class="nav-item" aria-label="Next scene" onClick={props.guide.next}><Icon name="arrow-right" size={16} /></button>
      <button type="button" class="nav-item" aria-label="Exit tour" onClick={props.guide.end}><Icon name="close" size={16} /></button>
    </section>
  </Show>
}

type DirectoryPosition = { query: string; top: number; focused?: string; start?: number; end?: number }
const rotating = new WeakMap<Document, DirectoryPosition>()

export function ScreenIndexDialog(props: {
  readonly onGuide: () => void
  readonly unscoped?: boolean
  readonly open: boolean
  readonly reviewAt?: number
  readonly reviewed: ReadonlySet<number>
  readonly onJump: (screen: number) => void
  readonly saveError?: boolean
  readonly onToggleCheck: (screen: number) => void
  readonly onRecheckAll: () => void
  readonly onClose: () => void
}): JSX.Element {
  let dialog: HTMLDialogElement | undefined
  let grid: HTMLDivElement | undefined
  let phone = false
  const [query, setQuery] = createSignal("")
  createRenderEffect(on(() => props.open, open => { if (!open) setQuery("") }))
  onCleanup(() => {
    if (!dialog?.open) return
    const doc = dialog.ownerDocument
    if (props.open && phone !== (getComputedStyle(doc.documentElement).getPropertyValue("--yc-phone-layout").trim() === "1")) {
      const active = doc.activeElement
      const input = dialog.querySelector<HTMLInputElement>("#idxQ")
      const button = active instanceof HTMLButtonElement && dialog.contains(active) ? active : undefined
      const focused = button?.dataset.screen ? `.${button.classList.contains("jump-to") ? "jump-to" : "screen-check"}[data-screen="${button.dataset.screen}"]`
        : button?.matches(".index-close") ? ".index-close" : button?.matches(".primary") ? ".primary" : button ? '[data-action="guide"]' : undefined
      const position = { query: query(), top: grid?.scrollTop ?? 0, focused, start: input?.selectionStart ?? undefined, end: input?.selectionEnd ?? undefined }
      rotating.set(doc, position)
      queueMicrotask(() => { if (rotating.get(doc) === position) rotating.delete(doc) })
    }
    dialog.close()
  })
  const filtered = createMemo(() => filterScreenGroups(SCREEN_GROUPS, query()))
  const visibleNumbers = createMemo(() => new Set(filtered().groups.flatMap((group) => group.items.map((item) => item.number))))
  const visibleGroupIDs = createMemo(() => new Set(filtered().groups.map((group) => group.id)))
  const searching = () => query().trim().length > 0
  const primary = () => primaryReviewAction(props.reviewed)
  const total = () => checkedCount(props.reviewed)
  const statusText = () => {
    if (!searching()) return `${total()} of ${SCREEN_COUNT} checked`
    const count = filtered().matchCount
    return `${count} ${count === 1 ? "match" : "matches"}`
  }
  const handleDialogKey = (event: KeyboardEvent & { currentTarget: HTMLDialogElement }) => {
    if (event.defaultPrevented || event.isComposing || event.keyCode === 229) return
    if (event.key === "Escape") {
      event.preventDefault()
      event.stopPropagation()
      props.onClose()
      return
    }
    if (event.key !== "Tab") return
    const controls = [...event.currentTarget.querySelectorAll<HTMLElement>(FOCUSABLE_SELECTOR)].filter(
      (control) => !control.closest("[hidden]") && control.getClientRects().length > 0,
    )
    const first = controls[0]
    const last = controls.at(-1)
    if (!first || !last) return
    const next = event.shiftKey && document.activeElement === first ? last
      : !event.shiftKey && document.activeElement === last ? first : undefined
    if (!next) return
    event.preventDefault()
    next.focus()
  }
  return (
    <Show when={props.open}>
      <dialog
        ref={(element) => {
          dialog = element
          if (element.open) return
          if (typeof element.showModal === "function") {
            const position = rotating.get(document)
            rotating.delete(document)
            if (position) setQuery(position.query)
            queueMicrotask(() => {
              if (!element.isConnected || !props.open) return
              phone = !!element.closest(".phone")
              if (!element.open) element.showModal()
              if (position) {
                if (grid) grid.scrollTop = position.top
                if (position.start !== undefined && position.end !== undefined) element.querySelector<HTMLInputElement>("#idxQ")?.setSelectionRange(position.start, position.end)
                if (position.focused) element.querySelector<HTMLButtonElement>(position.focused)?.focus()
                return
              }
              if (props.reviewAt !== undefined) {
                element.querySelector<HTMLElement>(".screen-link.here")?.scrollIntoView({ block: "nearest" })
              }
            })
            return
          }
          element.setAttribute("open", "")
        }}
        id="directory"
        aria-label="Review all screens"
        onKeyDown={handleDialogKey}
        onCancel={(event) => { event.preventDefault(); props.onClose() }}
        onClick={(event) => {
          if (event.target !== event.currentTarget) return
          const rect = event.currentTarget.getBoundingClientRect()
          if (event.clientX < rect.left || event.clientX > rect.right || event.clientY < rect.top || event.clientY > rect.bottom) {
            props.onClose()
          }
        }}
      >
        <div class="index-head">
          <div>
            <h2>Screen index</h2>
            <span id="checkedTotal">{statusText()}</span>
          </div>
          <input
            id="idxQ"
            type="search"
            placeholder="Find a screen or component"
            aria-label="Find a screen or component"
            value={query()}
            onInput={(event) => {
              setQuery(event.currentTarget.value)
              if (grid) grid.scrollTop = 0
            }}
            onKeyDown={(event) => {
              if (event.key !== "Enter" || event.isComposing || event.keyCode === 229 || event.defaultPrevented || event.repeat) return
              event.preventDefault()
              const first = filtered().groups[0]?.items[0]
              if (first) props.onJump(first.number)
            }}
          />
          <button type="button" class="index-close" aria-label="Close screen index" onClick={props.onClose}>
            <Icon name="close" size={18} />
          </button>
        </div>
        <div class="screen-grid" ref={grid}>
          <For each={SCREEN_GROUPS}>
            {(group) => (
              <section aria-label={group.title} hidden={!visibleGroupIDs().has(group.id)}>
                <h3>
                  <Icon name={group.icon} size={16} />
                  <span>{group.title}</span>
                </h3>
                <For each={group.items}>
                  {(entry) => {
                    const checked = () => props.reviewed.has(entry.number)
                    const hidden = () => !visibleNumbers().has(entry.number)
                    return (
                      <div class={props.reviewAt === entry.number ? "screen-link here" : "screen-link"} hidden={hidden()}>
                        <button type="button" class="jump-to" data-screen={entry.number} onClick={() => props.onJump(entry.number)}>
                          <span class="screen-link__num">{String(entry.number).padStart(2, "0")}</span>
                          <span>{entry.name}</span>
                        </button>
                        <button
                          type="button"
                          class={checked() ? "screen-check mint" : "screen-check"}
                          data-screen={entry.number}
                          disabled={props.unscoped}
                          aria-label={`Check ${entry.name}`}
                          aria-pressed={checked()}
                          onClick={() => props.onToggleCheck(entry.number)}
                        >
                          <CheckCircle checked={checked()} size={16} />
                        </button>
                      </div>
                    )
                  }}
                </For>
              </section>
            )}
          </For>
          <Show when={searching() && filtered().matchCount === 0}>
            <p class="screen-empty">No matching screens.</p>
          </Show>
        </div>
        <div class="review-foot">
          <Show when={!props.unscoped} fallback={<small>Sign in and select a device to save checks.</small>}>
            <Show when={props.saveError} fallback={<small>Checks stay in this browser</small>}><small role="alert">Checks could not be saved. Free space and retry.</small></Show>
          </Show>
          <button type="button" class="nav-item" data-action="guide" aria-label="Guided tour" onClick={props.onGuide}><Icon name="play" size={15} /><span>Guided tour</span></button>
          <button
            type="button"
            class="btn primary"
            onClick={() => {
              const action = primary()
              if (action.kind === "recheck") {
                props.onRecheckAll()
                return
              }
              props.onJump(action.target)
            }}
          >
            <span>{primary().label}</span>
            <Icon name="arrow-right" size={15} />
          </button>
        </div>
      </dialog>
    </Show>
  )
}

export function ScreenReviewBar(props: {
  readonly unscoped?: boolean
  readonly reviewAt?: number
  readonly checked: boolean
  readonly onOpenIndex: () => void
  readonly saveError?: boolean
  readonly onToggleCheck: (screen: number) => void
  readonly onStep: (screen: number) => void
  readonly onExit: () => void
}): JSX.Element {
  const entry = () => props.reviewAt === undefined ? undefined : screenByNumber(props.reviewAt)
  return (
    <Show when={entry()}>
      {(current) => (
        <div id="checkBar" role="region" aria-label="Screen review bar">
          <button type="button" class="nav-item" data-action="screens" aria-label={`Screens ${current().number} / ${SCREEN_COUNT}`} aria-haspopup="dialog" onClick={event => {
            event.currentTarget.focus({ preventScroll: true })
            props.onOpenIndex()
          }}>
            <GridGlyph />
            <span>Screens</span>
            {` ${current().number} / ${SCREEN_COUNT}`}
          </button>
          <strong role={props.saveError ? "alert" : undefined}>{props.saveError ? "Check not saved" : current().name}</strong>
          <button
            type="button"
            class={props.checked ? "nav-item mint" : "nav-item"}
            data-action="check"
            disabled={props.unscoped}
            aria-label={props.unscoped ? "Sign in and select a device to save checks" : "Mark screen checked"}
            aria-pressed={props.checked}
            onClick={() => props.onToggleCheck(current().number)}
          >
            <CheckCircle checked={props.checked} size={17} />
            <span>{props.checked ? "Checked" : "Mark checked"}</span>
          </button>
          <button type="button" class="check-icon" data-action="prev" aria-label="Previous screen" onClick={() => props.onStep(stepScreen(current().number, -1))}>
            <Icon name="arrow-left" size={16} />
          </button>
          <button type="button" class="check-icon" data-action="next" aria-label="Next screen" onClick={() => props.onStep(stepScreen(current().number, 1))}>
            <Icon name="arrow-right" size={16} />
          </button>
          <button type="button" class="check-icon" data-action="exit" aria-label="Exit review" onClick={props.onExit}>
            <Icon name="close" size={16} />
          </button>
        </div>
      )}
    </Show>
  )
}
const suiteGroups = SCREEN_GROUPS.filter(group => group.items[0]!.number >= 64)

const SUITE_ENTRY_ICONS: Readonly<Record<number, IconName>> = {
  64: "play",
  65: "key",
  66: "user",
  67: "devices",
  68: "refresh",
  69: "terminal",
  70: "bell",
  71: "sessions",
  72: "plus",
  73: "settings",
  74: "messages-square",
  75: "queue",
  76: "target",
  77: "zap",
  78: "list",
  79: "code",
  80: "bookmark",
  81: "folder",
  82: "folder-plus",
  83: "office",
  84: "team",
  85: "settings",
  86: "columns",
  87: "monitor",
  88: "check-all",
  89: "help",
  90: "file-text",
  91: "shield",
  92: "key",
  93: "reset",
  94: "history",
  95: "diff",
  96: "folder",
  97: "git-branch",
  98: "undo",
  99: "file-text",
  100: "plug",
  101: "monitor",
  102: "server",
  103: "user",
  104: "plug",
  105: "sparkles",
  106: "package",
  107: "target",
  108: "globe",
  109: "laptop",
  110: "cpu",
  111: "download",
  112: "microphone",
  113: "globe",
  114: "microphone-off",
  115: "monitor",
  116: "hand",
  117: "usage",
  118: "cpu",
  119: "list",
  120: "history",
  121: "columns",
  122: "chat",
  123: "folder",
  124: "zap",
  125: "team",
  126: "message-square",
  127: "check",
  128: "alert",
  129: "shield",
  130: "check",
  131: "edit",
  132: "refresh",
  133: "panel-left",
  134: "send",
  135: "sparkles",
}

export function suiteEntryIcon(screen: number, fallback: IconName): IconName {
  return SUITE_ENTRY_ICONS[screen] ?? fallback
}

type SuiteRailScrollTarget = {
  scrollTop: number
  readonly scrollHeight: number
  readonly clientHeight: number
  getBoundingClientRect(): { readonly top: number; readonly height: number }
}

type SuiteRailEntryTarget = {
  getBoundingClientRect(): { readonly top: number; readonly height: number }
  scrollIntoView(options?: ScrollIntoViewOptions): void
}

export function revealSuiteRailEntry(nav: SuiteRailScrollTarget | undefined, entry: SuiteRailEntryTarget | null | undefined) {
  if (!nav || !entry) return
  const navRect = nav.getBoundingClientRect()
  if (nav.clientHeight <= 0 || navRect.height <= 0) {
    entry.scrollIntoView({ block: "center" })
    return
  }
  const entryRect = entry.getBoundingClientRect()
  const maxScroll = Math.max(0, nav.scrollHeight - nav.clientHeight)
  const centered = nav.scrollTop + (entryRect.top - navRect.top) - (nav.clientHeight - entryRect.height) / 2
  nav.scrollTop = Math.max(0, Math.min(maxScroll, Math.round(centered)))
}

export function SuitePages(props: {
  readonly screen: number
  readonly group: string
  readonly wide?: boolean
  readonly hideHeading?: boolean
  readonly centered?: boolean
  readonly bare?: boolean
  readonly active?: boolean
  readonly class?: string
  readonly onNavigate: (screen: number) => void
  readonly onIndex: () => void
  readonly onCommands?: (button: HTMLButtonElement) => void
  readonly children: JSX.Element
}) {
  const [query, setQuery] = createSignal("")
  const [list, setList] = createSignal(false)
  const matches = createMemo(() => filterScreenGroups(suiteGroups, query()).groups)
  let search!: HTMLInputElement
  let navigation!: HTMLElement
  let heading: HTMLHeadingElement | undefined
  let body!: HTMLElement
  let revealFrame: number | undefined
  const cancelReveal = () => {
    if (revealFrame !== undefined && typeof cancelAnimationFrame === "function") cancelAnimationFrame(revealFrame)
    revealFrame = undefined
  }
  const revealCurrent = () => {
    cancelReveal()
    const run = () => {
      revealFrame = undefined
      revealSuiteRailEntry(navigation, navigation?.querySelector<HTMLElement>('[aria-current="page"]'))
    }
    if (typeof requestAnimationFrame === "function") revealFrame = requestAnimationFrame(run)
    else queueMicrotask(run)
  }
  const showPage = (focusHeading = true) => {
    setList(false)
    setQuery("")
    revealCurrent()
    if (focusHeading) queueMicrotask(() => heading?.focus({ preventScroll: true }))
  }
  const showList = () => {
    setList(true)
    revealCurrent()
    queueMicrotask(() => search?.focus())
  }
  const select = (screen: number) => {
    showPage(!props.hideHeading)
    if (screen !== props.screen) props.onNavigate(screen)
  }
  createEffect(on(() => [props.screen, props.active !== false] as const, ([screen, active], prev) => {
    if (!active) return
    const screenChanged = prev !== undefined && prev[0] !== screen
    if (screenChanged && body) body.scrollTop = 0
    if (screenChanged) showPage(!props.hideHeading)
    else revealCurrent()
  }, { defer: true }))
  const key = (event: KeyboardEvent) => {
    if (event.defaultPrevented || event.isComposing || event.ctrlKey || event.altKey || event.metaKey || document.querySelector("dialog[open]")) return
    if (event.key === "/" && !(event.target instanceof HTMLElement && event.target.closest("input,textarea,select,[contenteditable]"))) {
      event.preventDefault()
      showList()
    }
    if (event.key === "Escape" && (list() || query() || document.activeElement === search)) {
      event.preventDefault()
      if (query()) setQuery("")
      else showPage(!props.hideHeading)
    }
  }
  onMount(() => {
    document.addEventListener("keydown", key, true)
    onCleanup(() => {
      document.removeEventListener("keydown", key, true)
      cancelReveal()
    })
    if (props.active !== false) revealCurrent()
  })
  const sectionClass = () => [
    "preferences",
    ...(props.class
      ? [props.class]
      : ["suite-page", ...(props.wide ? ["suite-page--wide"] : []), ...(props.centered ? ["suite-page--centered"] : []), ...(props.bare ? ["suite-page--bare"] : [])]),
    ...(list() ? ["preferences--list"] : []),
  ].join(" ")
  return <section class={sectionClass()} aria-label={props.group}>
    <aside class="preferences__rail">
      <label><Icon name="search" size={17} /><input ref={search} type="search" aria-label="Find a page" placeholder="Find a page" value={query()} onInput={event => setQuery(event.currentTarget.value)} onKeyDown={event => {
        const first = matches()[0]?.items[0]
        if (!event.isComposing && event.key === "Enter" && first) {
          event.preventDefault()
          select(first.number)
        }
      }} /><kbd>/</kbd></label>
      <nav ref={navigation} aria-label="All pages">
        <For each={matches()} fallback={<p>No matching pages.</p>}>{group => <>
          <h3>{group.title}</h3>
          <For each={group.items}>{entry => <button type="button" aria-current={entry.number === props.screen ? "page" : undefined} onClick={() => select(entry.number)}>
            <Icon name={suiteEntryIcon(entry.number, group.icon)} size={16} />{entry.name}
          </button>}</For>
        </>}</For>
      </nav>
      <button type="button" onClick={props.onIndex}><GridGlyph />Screen index<Icon name="chevron-right" size={16} /></button>
    </aside>
    <article ref={body} class="preferences__body" aria-label="Page content">
      <div class="preferences__inner">
        <button type="button" class="preferences__back" aria-label="All pages" onClick={showList}><Icon name="arrow-left" size={16} />All pages</button>
        <Show when={!props.hideHeading}>
          <div class="preferences__heading">
            <div><span class="audio-access__group">{props.group}</span><h1 tabindex="-1" ref={heading}>{screenByNumber(props.screen)?.name}</h1></div>
            <Show when={props.onCommands}>{(openCommands) => <button class="button button--ghost button--icon" type="button" aria-label="Commands" onClick={event => openCommands()(event.currentTarget)}><Icon name="terminal" size={18} /></button>}</Show>
          </div>
        </Show>
        {props.children}
      </div>
    </article>
  </section>
}

export function AudioAccessPages(props: {
  readonly screen: number
  readonly onNavigate: (screen: number) => void
  readonly onIndex: () => void
  readonly onCommands: (button: HTMLButtonElement) => void
  readonly children: JSX.Element
}) {
  return <SuitePages
    screen={props.screen}
    group="Audio & access"
    class="audio-access"
    onNavigate={props.onNavigate}
    onIndex={props.onIndex}
    onCommands={props.onCommands}
  >{props.children}</SuitePages>
}
