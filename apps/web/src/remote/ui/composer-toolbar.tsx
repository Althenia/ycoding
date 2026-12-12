import { createSignal, createUniqueId, onCleanup, onMount, type JSX } from "solid-js"

/** The status footer row of the Session composer. Its secondary controls sit inline while the row fits and move into a named Controls panel when it does not, so they stay reachable at every width (root DESIGN.md R23). */
export function ComposerToolbar(props: { readonly compact?: boolean; readonly children: JSX.Element; readonly secondary: JSX.Element }) {
  const id = createUniqueId()
  const [narrow, setNarrow] = createSignal(false)
  const [open, setOpen] = createSignal(false)
  const compact = () => props.compact === true || narrow()
  let bar!: HTMLDivElement
  let items!: HTMLDivElement
  let panel!: HTMLDivElement
  let trigger!: HTMLButtonElement
  const controls = () => [...panel.querySelectorAll<HTMLButtonElement>("button:not(:disabled)")].filter((button) =>
    button.getClientRects().length > 0 && getComputedStyle(button).visibility === "visible" && button.closest('[role="dialog"], [role="menu"], [role="listbox"]') === panel)
  const close = (restoreFocus: boolean) => {
    setOpen(false)
    if (restoreFocus) trigger.focus({ preventScroll: true })
  }
  onMount(() => {
    let frame: number | undefined
    const fit = () => {
      frame = undefined
      if (!bar.getBoundingClientRect().width) return
      bar.dataset.measuring = "true"
      const next = items.scrollWidth > items.clientWidth + 0.5
      delete bar.dataset.measuring
      if (next === narrow()) return
      const was = compact()
      setNarrow(next)
      if (compact() === was) return
      if (!next && panel.contains(document.activeElement)) queueMicrotask(() => trigger.focus({ preventScroll: true }))
      setOpen(false)
    }
    const schedule = () => { frame ??= requestAnimationFrame(fit) }
    const observer = new ResizeObserver(schedule)
    observer.observe(bar)
    const mutations = new MutationObserver(schedule)
    mutations.observe(items, { childList: true, subtree: true, characterData: true })
    const dismiss = (event: PointerEvent) => {
      if (open() && event.target instanceof Element && !bar.contains(event.target) && !panel.querySelector('[aria-expanded="true"]') && !event.target.closest('[role="dialog"], [role="menu"], [role="listbox"]')) close(false)
    }
    document.addEventListener("pointerdown", dismiss)
    onCleanup(() => {
      observer.disconnect()
      mutations.disconnect()
      if (frame !== undefined) cancelAnimationFrame(frame)
      document.removeEventListener("pointerdown", dismiss)
    })
  })
  const keyboard: JSX.EventHandler<HTMLDivElement, KeyboardEvent> = (event) => {
    if (!compact() || !open() || event.defaultPrevented || event.isComposing || event.altKey || event.ctrlKey || event.metaKey) return
    const focus = document.activeElement
    const layer = focus?.closest('[role="dialog"], [role="menu"], [role="listbox"]')
    if (layer && layer !== panel) return
    if (event.key === "Escape") {
      event.preventDefault()
      event.stopPropagation()
      close(true)
      return
    }
    if ((event.key !== "ArrowDown" && event.key !== "ArrowUp") || !(focus instanceof HTMLButtonElement)) return
    const actions = controls()
    const at = actions.indexOf(focus)
    if (at < 0) return
    event.preventDefault()
    actions[(at + (event.key === "ArrowDown" ? 1 : actions.length - 1)) % actions.length]?.focus()
  }
  return <div ref={bar} class="composer-toolbar" role="group" aria-label="Session controls" data-overflow={compact() ? "true" : undefined} onKeyDown={keyboard}>
    <div ref={items} class="composer-toolbar__items">
      {props.children}
      <button ref={trigger} type="button" class="composer-toolbar__more" aria-label="More composer controls" aria-haspopup="dialog" aria-expanded={open()} aria-controls={id} hidden={!compact()} onClick={() => {
        if (open()) return close(true)
        setOpen(true)
        queueMicrotask(() => (controls()[0] ?? panel).focus({ preventScroll: true }))
      }}>Controls</button>
      <div ref={panel} id={id} class="composer-toolbar__secondary" role={compact() ? "dialog" : undefined} aria-label={compact() ? "Composer controls" : undefined} tabindex={compact() ? -1 : undefined} data-open={open() ? "true" : undefined} inert={compact() && !open()}>{props.secondary}</div>
    </div>
  </div>
}
