import { For, Show, createEffect, createMemo, createSignal, onCleanup, onMount, type JSX } from "solid-js"
import { Portal } from "solid-js/web"
import { Icon, type IconName } from "../../ui/icon"
import { Modal } from "../../ui/modal"

export type PickerOption = { readonly value: string; readonly label: string; readonly detail?: string; readonly group?: string }

export function ComposerPicker(props: {
  readonly label: string
  readonly value?: string
  readonly placeholder: string
  readonly options: readonly PickerOption[]
  readonly disabled?: boolean
  readonly searchable?: boolean
  readonly icon?: IconName
  readonly pending?: boolean
  readonly required?: boolean
  readonly describedBy?: string
  readonly badge?: string
  readonly onChange: (value: string) => void
}): JSX.Element {
  const id = `composer-picker-${crypto.randomUUID()}`
  const [open, setOpen] = createSignal(false)
  const [closing, setClosing] = createSignal(false)
  const [query, setQuery] = createSignal("")
  const [cursor, setCursor] = createSignal<string>()
  const [compact, setCompact] = createSignal(false)
  const [position, setPosition] = createSignal({ left: 0, top: 0, width: 280 })
  const filtered = createMemo(() => props.options.filter((option) => `${option.label} ${option.detail ?? ""} ${option.group ?? ""}`.toLocaleLowerCase().includes(query().toLocaleLowerCase())))
  const active = createMemo(() => filtered().findIndex(option => option.value === cursor()))
  let trigger: HTMLButtonElement | undefined
  let surface: HTMLDivElement | undefined
  let searchInput: HTMLInputElement | undefined
  let list: HTMLDivElement | undefined
  let closeTimer: ReturnType<typeof setTimeout> | undefined
  let dismissSheet: (() => void) | undefined

  const settle = () => {
    if (closeTimer !== undefined) clearTimeout(closeTimer)
    closeTimer = undefined
    setClosing(false)
    setQuery("")
  }

  const close = (focus = false) => {
    if (!open()) return
    if (compact() && dismissSheet) { dismissSheet(); return }
    if (!window.matchMedia("(prefers-reduced-motion: reduce)").matches) setClosing(true)
    setOpen(false)
    if (focus) trigger?.focus()
    if (closing()) closeTimer = setTimeout(settle, parseFloat(getComputedStyle(document.documentElement).getPropertyValue(compact() ? "--yc-dur-base" : "--yc-dur-quick")))
    else setQuery("")
  }
  const choose = (index: number) => {
    const option = filtered()[index]
    if (!option || props.disabled || !open()) return
    props.onChange(option.value)
    close(true)
  }
  const showActive = () => queueMicrotask(() => document.getElementById(`${id}-${active()}`)?.scrollIntoView({ block: "nearest" }))
  const move = (delta: number) => {
    if (!filtered().length) return
    const origin = active() < 0 && delta < 0 ? 0 : active()
    setCursor(filtered()[(origin + delta + filtered().length) % filtered().length]?.value)
    showActive()
  }
  const keys: JSX.EventHandler<HTMLElement, KeyboardEvent> = (event) => {
    if (closing() || event.isComposing || props.disabled) return
    if (event.key === "Escape") {
      if (!open()) return
      event.preventDefault()
      event.stopPropagation()
      close(true)
      return
    }
    if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      event.preventDefault()
      if (!open()) { setCursor(props.value); setOpen(true) }
      move(event.key === "ArrowDown" ? 1 : -1)
      return
    }
    if (event.key === "Enter" && open()) {
      event.preventDefault()
      choose(active())
    }
  }
  const reposition = () => {
    if (!open() || compact() || !trigger || !surface) return
    const rect = trigger.getBoundingClientRect()
    const width = Math.min(Math.max(rect.width, 280), window.innerWidth - 16)
    const spaceAbove = rect.top - 8
    const spaceBelow = window.innerHeight - rect.bottom - 8
    const top = spaceAbove >= surface.offsetHeight || spaceAbove >= spaceBelow
      ? Math.max(8, rect.top - surface.offsetHeight - 8)
      : rect.bottom + 8
    setPosition({ left: Math.min(Math.max(8, rect.left), window.innerWidth - width - 8), top, width })
  }
  onMount(() => {
    const media = window.matchMedia("(max-width: 767px), (max-height: 599px) and (pointer: coarse)")
    setCompact(media.matches)
    const resize = () => { dismissSheet = undefined; close(); settle(); setCompact(media.matches) }
    const outside = (event: PointerEvent) => {
      if (compact()) return
      if (open() && event.target instanceof Node && !surface?.contains(event.target) && !trigger?.contains(event.target)) close()
    }
    media.addEventListener("change", resize)
    document.addEventListener("pointerdown", outside)
    window.addEventListener("resize", reposition)
    window.addEventListener("scroll", reposition, true)
    onCleanup(() => {
      media.removeEventListener("change", resize)
      document.removeEventListener("pointerdown", outside)
      window.removeEventListener("resize", reposition)
      window.removeEventListener("scroll", reposition, true)
    })
  })
  createEffect(() => {
    if (!open()) return
    if (props.disabled) return close()
    queueMicrotask(() => {
      if (!open()) return
      reposition()
      showActive()
      if (searchInput) searchInput.focus({ preventScroll: compact() })
      else if (compact()) list?.focus({ preventScroll: true })
      else trigger?.focus({ preventScroll: true })
    })
  })
  onCleanup(() => { if (closeTimer !== undefined) clearTimeout(closeTimer) })
  return <div class="mini-picker">
    <button ref={trigger} type="button" class="mini-picker__trigger" classList={{ "mini-picker__trigger--pending": props.pending }} role="combobox" aria-label={props.label} aria-required={props.required ? "true" : undefined} aria-describedby={props.describedBy} aria-description={props.pending ? "applies with your next send" : undefined} aria-haspopup="listbox" aria-expanded={open()} aria-controls={`${id}-list`} aria-activedescendant={open() && !compact() && !props.searchable && active() >= 0 ? `${id}-${active()}` : undefined} disabled={props.disabled} aria-disabled={closing()} onKeyDown={keys} onClick={() => { if (closing()) return; setCursor(filtered().find(option => option.value === props.value)?.value ?? filtered()[0]?.value); if (open()) close(); else setOpen(true) }}>
      <Show when={props.icon}><Icon name={props.icon!} /></Show><span>{props.options.find((option) => option.value === props.value)?.label ?? props.placeholder}</span><Show when={props.badge}><small class="mini-picker__badge">{props.badge}</small></Show><Icon name="chevron-down" />
    </button>
    <Show when={open() || closing()}><Portal>{(() => {
      const content = <div ref={surface} class={`mini-picker__surface${compact() ? " mini-picker__surface--sheet" : ""}`} classList={{ "mini-picker__surface--closing": closing() }} inert={closing()} aria-hidden={closing() ? "true" : undefined} style={compact() ? undefined : { left: `${position().left}px`, top: `${position().top}px`, width: `${position().width}px` }} onKeyDown={keys}>
        <Show when={!compact()}><div class="mini-picker__heading"><strong>{props.label}</strong><button type="button" aria-label={`Close ${props.label}`} onClick={() => close(true)}><Icon name="close" /></button></div></Show>
        <Show when={props.searchable}><input ref={searchInput} class="mini-picker__search" type="search" role="combobox" aria-label={`Search ${props.label}`} aria-autocomplete="list" aria-expanded="true" aria-controls={`${id}-list`} aria-activedescendant={active() >= 0 ? `${id}-${active()}` : undefined} placeholder={`Search ${props.label.toLocaleLowerCase()}…`} value={query()} onInput={(event) => { setQuery(event.currentTarget.value); setCursor(filtered()[0]?.value) }} /></Show>
        <div ref={list} id={`${id}-list`} role="listbox" aria-label={props.label} aria-activedescendant={active() >= 0 ? `${id}-${active()}` : undefined} tabindex={compact() && !props.searchable ? "-1" : undefined} class="mini-picker__list">
          <For each={filtered()}>{(option, index) => <>
            <Show when={option.group && (index() === 0 || filtered()[index() - 1]?.group !== option.group)}><div class="mini-picker__group" role="presentation">{option.group}</div></Show>
            <button id={`${id}-${index()}`} class="mini-picker__option" classList={{ "mini-picker__option--active": index() === active() }} type="button" role="option" aria-selected={props.value === option.value} onPointerMove={() => setCursor(option.value)} onClick={() => choose(index())}>
              <span>{option.label}</span><Show when={option.detail}><small>{option.detail}</small></Show>
            </button>
          </>}</For>
          <Show when={!filtered().length}><p class="mini-picker__empty">Nothing matches that.</p></Show>
        </div>
      </div>
      return compact() ? <Modal class="overlay--sheet overlay--composer-picker" label={props.label} returnFocus={trigger!} requestClose={(close) => { dismissSheet = close }} onDismiss={() => { dismissSheet = undefined; close() }} onClose={() => { dismissSheet = undefined; setOpen(false); settle() }}>{content}</Modal> : content
    })()}</Portal></Show>
  </div>
}
