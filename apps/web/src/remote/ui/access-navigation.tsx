import { createSignal, For, onCleanup, onMount, Show, type JSX } from "solid-js"
import { Icon, type IconName } from "../../ui/icon"
import { REMOTE_INVITE_PATH } from "../../routes"
import { Link } from "../../ui/link"
import { BrandMark, ThemeToggle } from "../../ui/site"
import { createScreenGuide, createScreenReview, ScreenGuide, GridGlyph, ScreenIndexDialog, ScreenReviewBar } from "./screen-index"
import { SCREEN_GROUPS, parseScreenHash, screenByNumber, screenReviewKey } from "./screen-index-model"
import "./access-navigation.css"

const accessIcons: Readonly<Record<number, IconName>> = {
  64: "panel-left", 65: "user", 66: "team", 67: "monitor", 68: "refresh", 69: "key", 70: "bell",
  71: "sessions", 72: "folder", 73: "edit", 74: "chat", 75: "send", 76: "target", 77: "usage",
  78: "list", 79: "terminal", 80: "history", 81: "git-branch", 82: "folder-plus", 83: "folder",
  84: "team", 85: "settings", 86: "columns", 87: "office", 88: "check-all", 89: "help",
}

export function AccessNavigation(props: { children: JSX.Element }) {
  const [query, setQuery] = createSignal("")
  const [list, showList] = createSignal(false)
  const [destination, setDestination] = createSignal<number>()
  const [indexOpen, setIndexOpen] = createSignal(false)
  const guide = createScreenGuide(() => "signed-out")
  const review = createScreenReview(() => screenReviewKey())
  let opener: HTMLElement | undefined
  let indexButton!: HTMLButtonElement
  const showIndex = () => {
    opener = document.activeElement instanceof HTMLElement && document.activeElement !== document.body ? document.activeElement : indexButton
    setIndexOpen(true)
  }
  const closeIndex = () => {
    setIndexOpen(false)
    if (location.hash === "#screens") history.replaceState(history.state, "", destination() === undefined ? `${location.pathname}${location.search}` : `#screen/${destination()}`)
    opener?.focus({ preventScroll: true })
  }
  let search!: HTMLInputElement
  let heading!: HTMLHeadingElement
  const open = () => { showList(true); search.focus() }
  const select = (screen?: number) => {
    setIndexOpen(false)
    const url = new URL(location.href)
    url.hash = screen === undefined ? "" : `screen/${screen}`
    history.replaceState(history.state, "", url)
    setDestination(screen)
    showList(false)
    queueMicrotask(() => heading.focus())
  }
  const results = () => SCREEN_GROUPS.flatMap((group) => {
    const items = group.items.filter((item) => item.number >= 64 && item.number < 130 && `${item.name} ${group.title}`.toLowerCase().includes(query().trim().toLowerCase()))
    return items.length ? [{ ...group, items }] : []
  })
  onMount(() => {
    const sync = () => {
      if (location.hash === "#screens") return showIndex()
      setIndexOpen(false)
      setDestination(parseScreenHash(location.hash))
      showList(false)
      queueMicrotask(() => search.closest("aside")?.querySelector('[aria-current="page"]')?.scrollIntoView({ block: "nearest" }))
    }
    sync()
    window.addEventListener("hashchange", sync)
    onCleanup(() => window.removeEventListener("hashchange", sync))
    const key = (event: KeyboardEvent) => {
      if (indexOpen() || event.defaultPrevented || event.isComposing || event.ctrlKey || event.metaKey || event.altKey) return
      if (event.key === "/" && !(event.target instanceof HTMLElement && event.target.closest("input,textarea,select,[contenteditable]"))) { event.preventDefault(); open() }
      if (event.key !== "Escape" || !(list() || query())) return
      event.preventDefault()
      if (query()) {
        setQuery("")
        if (search.getClientRects().length) search.focus()
        return
      }
      showList(false)
      heading.focus({ preventScroll: true })
    }
    document.addEventListener("keydown", key)
    onCleanup(() => document.removeEventListener("keydown", key))
  })
  return <>
    <header class="sign-in__bar">
      <Link to="/" reloadDocument class="brand" ariaLabel="YCoding home"><BrandMark compact /></Link>
      <span class="sign-in__trail">Access & navigation</span>
      <button ref={indexButton} type="button" class="button button--ghost button--icon" aria-label="Screen index" aria-haspopup="dialog" onClick={showIndex}><GridGlyph /></button>
      <ThemeToggle />
      <Link to="/" reloadDocument class="button button--ghost button--icon" ariaLabel="Close sign-in"><Icon name="close" /></Link>
    </header>
    <div class="preferences sign-in__layout" classList={{ "preferences--list": list() }}>
    <aside class="preferences__rail"><label><Icon name="search" /><input ref={search} type="search" aria-label="Find a page" placeholder="Find a page" value={query()} onInput={(event) => setQuery(event.currentTarget.value)} onKeyDown={(event) => {
      const first = results()[0]?.items[0]
      if (first && query().trim() && event.key === "Enter" && !event.isComposing) { event.preventDefault(); select(first.number) }
    }} /><kbd>/</kbd></label>
    <nav aria-label="Workspace pages"><For each={results()} fallback={<p>No matching pages.</p>}>{(group) => <><h3>{group.title}</h3><For each={group.items}>{(item) =>
      <button type="button" aria-current={item.number === (destination() ?? 65) ? "page" : undefined} onClick={() => select(item.number)}><Icon name={accessIcons[item.number] ?? group.icon} />{item.name}</button>}</For></>}</For></nav>
      <button type="button" aria-haspopup="dialog" onClick={showIndex}><GridGlyph />Screen index<Icon name="chevron-right" /></button>
    </aside>
    <div class="preferences__body sign-in__content">
      <button type="button" class="preferences__back" onClick={open}><Icon name="arrow-left" />All pages</button>
      <div class="sign-in__heading"><span>Access & navigation</span><h1 ref={heading} tabIndex={-1}>Sign in</h1></div>
      <Show when={destination() !== 65 && destination()}>{(id) => <p role="status">Sign in to open {screenByNumber(id())?.name}.</p>}</Show>
      <Show when={destination() === 66}><Link to={REMOTE_INVITE_PATH} reloadDocument class="text-link">Open workspace invitation</Link></Show>
      {props.children}
    </div>
  </div>
  <ScreenIndexDialog unscoped onGuide={() => { closeIndex(); guide.start() }} open={indexOpen()} reviewAt={destination()} reviewed={review.checked()} onJump={select} saveError={review.saveError()} onToggleCheck={review.toggle} onRecheckAll={() => { if (review.reset()) select(1) }} onClose={closeIndex} />
  <ScreenGuide guide={guide} detail={() => "Sign in to open this screen."} onOpen={select} />
  <ScreenReviewBar unscoped reviewAt={guide.current() ? undefined : destination()} checked={review.checked().has(destination() ?? 0)} onOpenIndex={showIndex} saveError={review.saveError()} onToggleCheck={review.toggle} onStep={select} onExit={() => select()} />
  </>
}
