import { createSignal, createUniqueId, onCleanup, onMount, type JSX } from "solid-js"
import { Icon } from "../../ui/icon"
import { fitFooter } from "./status-footer"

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
    button.getClientRects().length > 0 && getComputedStyle(button).visibility === "visible" && button.closest('dialog, [role="dialog"], [role="menu"], [role="listbox"]') === panel)
  const close = (restoreFocus: boolean) => {
    setOpen(false)
    if (restoreFocus) trigger.focus({ preventScroll: true })
  }
  onMount(() => {
    fitFooter(items, () => {
      bar.dataset.measuring = "true"
      for (const tier of ["counts", "meters"]) {
        if (items.scrollWidth <= items.clientWidth) break
        items.dataset.fit = items.dataset.fit ? `${items.dataset.fit} ${tier}` : tier
      }
      const next = items.scrollWidth > items.clientWidth
      delete bar.dataset.measuring
      if (next) delete items.dataset.fit
      if (next === narrow()) return
      const was = compact()
      const restore = next ? panel.contains(document.activeElement) : document.activeElement === trigger
      setNarrow(next)
      if (compact() === was) return
      setOpen(false)
      if (restore) queueMicrotask(() => (next ? trigger : panel.querySelector<HTMLButtonElement>("button:not(:disabled)"))?.focus({ preventScroll: true }))
    })
    const dismiss = (event: PointerEvent) => {
      if (open() && event.target instanceof Element && !bar.contains(event.target) && !panel.querySelector('[aria-expanded="true"]') && !event.target.closest('dialog, [role="dialog"], [role="menu"], [role="listbox"]')) close(false)
    }
    document.addEventListener("pointerdown", dismiss)
    onCleanup(() => {
      document.removeEventListener("pointerdown", dismiss)
    })
  })
  const keyboard: JSX.EventHandler<HTMLDivElement, KeyboardEvent> = (event) => {
    if (!compact() || !open() || event.defaultPrevented || event.isComposing || event.altKey || event.ctrlKey || event.metaKey) return
    const focus = document.activeElement
    const layer = focus?.closest('dialog, [role="dialog"], [role="menu"], [role="listbox"]')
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
      }}><Icon name="more" size={16} /><span>Controls</span></button>
      <div ref={panel} id={id} class="composer-toolbar__secondary" role={compact() ? "dialog" : undefined} aria-label={compact() ? "Composer controls" : undefined} tabindex={compact() ? -1 : undefined} data-open={open() ? "true" : undefined} inert={compact() && !open()}>{props.secondary}</div>
    </div>
  </div>
}
