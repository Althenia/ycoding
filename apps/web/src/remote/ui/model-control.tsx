import { For, Show, batch, createEffect, createMemo, createSignal, onCleanup, onMount } from "solid-js"
import { Portal } from "solid-js/web"
import { Icon } from "../../ui/icon"
import { Modal } from "../../ui/modal"
import type { ModelOption } from "../catalog"
import type { ModelRefView } from "../projection"
import { modelEffortNotice } from "../view-model"
import { autoModelLabel, defaultVariantForModel, effortLabel, effortLevel, filterModelOptions, footerModelName, modelSelection, modelSpeeds, orderedModelOptions, orderedVariants, pickModelOption, profileForModel, switchModelSpeed, variantsForModel, type ModelPickerOption, type ModelSpeed } from "./composer-logic"

const sparkles = [
  { x: 6, y: 34, delay: 0, size: 2 }, { x: 13, y: 66, delay: 0.7, size: 1.5 }, { x: 21, y: 28, delay: 1.3, size: 2.5 },
  { x: 29, y: 58, delay: 0.4, size: 1.5 }, { x: 37, y: 40, delay: 1.9, size: 2 }, { x: 44, y: 70, delay: 1.1, size: 1.5 },
  { x: 52, y: 30, delay: 0.2, size: 2.5 }, { x: 60, y: 62, delay: 1.6, size: 2 }, { x: 68, y: 44, delay: 0.9, size: 1.5 },
  { x: 76, y: 26, delay: 1.4, size: 2 }, { x: 83, y: 64, delay: 0.5, size: 2.5 }, { x: 91, y: 38, delay: 1.8, size: 1.5 },
] as const

const speedDescription = { standard: "Regular request routing", fast: "Faster request routing", ultrafast: "Fastest offered routing" } as const

export function modelProfiles(option: ModelOption | undefined) {
  return [
    ...(option?.enabled === false && option.profiles?.length ? [] : [{ value: "", label: "Use provider default", detail: "Use the provider's default profile" }]),
    ...(option?.profiles ?? []).map(profile => ({ value: profile.name, label: profile.name, detail: profile.active ? "Global provider default" : undefined })),
  ]
}

export function modelWithProfile(item: ModelOption, profile: string, current?: string, remembered?: string): ModelRefView {
  const selected = profile || undefined
  const variant = defaultVariantForModel(item, selected, remembered) ?? defaultVariantForModel(item, selected, current)
  return { providerID: item.providerID, id: item.id, ...(variant === undefined ? {} : { variant }), ...(selected === undefined ? {} : { profile: selected }) }
}

export function CustomModelForm(props: {
  readonly models: readonly ModelOption[]
  readonly submit: (model: ModelRefView) => Promise<string | undefined>
  readonly accepted: () => void
}) {
  const list = `model-providers-${crypto.randomUUID()}`
  const [refusal, setRefusal] = createSignal<string>()
  const [busy, setBusy] = createSignal(false)
  const submit = async (form: HTMLFormElement) => {
    const data = new FormData(form)
    const providerID = data.get("provider")
    const id = data.get("model")
    if (typeof providerID !== "string" || !providerID.trim() || typeof id !== "string" || !id.trim() || busy()) return
    setBusy(true)
    setRefusal(undefined)
    const error = await props.submit({ providerID, id })
    if (!form.isConnected) return
    setBusy(false)
    if (error === undefined) return props.accepted()
    setRefusal(error)
  }
  return <form class="model-control__custom-form" onSubmit={event => { event.preventDefault(); void submit(event.currentTarget) }}>
    <label>Provider<input name="provider" list={list} autocomplete="off" required readOnly={busy()} /></label>
    <datalist id={list}><For each={[...new Set(props.models.map(item => item.providerID))]}>{provider => <option value={provider} />}</For></datalist>
    <label>Model name<input name="model" autocomplete="off" required readOnly={busy()} /></label>
    <Show when={refusal()}>{message => <p class="field__hint" role="alert">{message()}</p>}</Show>
    <button type="submit" class="button button--primary button--small" disabled={busy()}>Use model</button>
  </form>
}

export function ModelControl(props: { readonly models: readonly ModelOption[]; readonly selected?: ModelRefView; readonly selectionKey?: string; readonly custom?: (model: ModelRefView) => Promise<string | undefined>; readonly recent?: readonly ModelRefView[]; readonly disabled?: boolean; readonly pending?: boolean; readonly auto?: { readonly active: boolean; readonly using?: ModelRefView; readonly choose: () => void }; readonly rememberedVariant?: (model: ModelOption, profile?: string) => string | undefined; readonly onChange: (model: ModelRefView) => void }) {
  const [view, setView] = createSignal<"models" | "settings" | "settings-models" | "profile" | "speed" | "custom">()
  const [query, setQuery] = createSignal("")
  const [active, setActive] = createSignal<string>()
  const [compact, setCompact] = createSignal(false)
  const [position, setPosition] = createSignal<{ left: number; top: number; width: number; maxHeight?: number }>({ left: 8, top: 8, width: 380 })
  const [drag, setDrag] = createSignal<number>()
  let press: { pointerID: number; x: number } | undefined
  const open = () => view() !== undefined
  const listing = () => view() === "models" || view() === "settings-models"
  const nested = () => view() === "settings-models" || view() === "profile" || view() === "speed"
  const selection = createMemo(() => modelSelection(props.models, props.selected))
  const selected = () => selection().model
  const option = createMemo(() => props.models.find((item) => item.providerID === selected()?.providerID && item.id === selected()?.id))
  const speeds = createMemo(() => modelSpeeds(props.models, selected()))
  const displayOption = () => speeds()?.base ?? option()
  const autoLabel = () => autoModelLabel(props.models, props.auto?.using)
  const name = () => props.auto?.active ? autoLabel() : footerModelName(props.selected, displayOption())
  const stops = () => orderedVariants(variantsForModel(option(), selected()?.profile))
  const selectedIndex = () => {
    const variant = selected()?.variant
    return variant === undefined ? 0 : Math.max(0, stops().indexOf(variant))
  }
  const fraction = () => drag() ?? (stops().length < 2 ? 0 : selectedIndex() / (stops().length - 1))
  const level = () => selection().blocked || selected()?.variant === undefined ? "unselected" : effortLevel(selected()?.variant)
  const glow = () => drag() ?? (selected()?.variant === undefined ? 0 : (selectedIndex() + 1) / stops().length)
  const effort = () => selection().blocked ? `Unavailable: ${selected()?.variant ?? selected()?.id}` : selected()?.variant === undefined ? "Model settings" : effortLabel(selected()!.variant!)
  const profileLabel = () => selected()?.profile === undefined ? option()?.enabled === false && (option()?.profiles?.length ?? 0) > 0 ? "Choose a profile" : "Default"
    : option()?.profiles?.some((profile) => profile.name === selected()?.profile) ? selected()!.profile : `Unavailable: ${selected()!.profile}`
  const profiles = () => modelProfiles(option())
  // The row template reads this for every model. A plain function repeats the catalog sort and freezes the sheet.
  const orderedModels = createMemo(() => orderedModelOptions(props.models, props.recent ?? [], selected()))
  const modelProfile = (item: ModelPickerOption) => profileForModel(props.models, selected(), item)
  const models = createMemo(() => filterModelOptions(orderedModels(), selected(), query()))
  const rowKey = (item: ModelPickerOption) => JSON.stringify([item.providerID, item.id, modelProfile(item), item.recentSelection?.id, item.recentSelection?.variant])
  const activeIndex = createMemo(() => models().findIndex(item => rowKey(item) === active()))
  const autoShown = () => props.auto !== undefined && "auto".includes(query().trim().toLowerCase())
  const autoActive = () => autoShown() && active() === "auto"
  const highlight = (index: number) => {
    if (index < 0) return setActive("auto")
    const item = models()[index]
    return setActive(item && rowKey(item))
  }
  const isRecent = (item: ModelPickerOption) => item.recentSelection !== undefined
  const recentCount = createMemo(() => models().filter(isRecent).length)
  let trigger: HTMLButtonElement | undefined
  let surface: HTMLDivElement | undefined
  let search: HTMLInputElement | undefined
  let modelSwitch: HTMLButtonElement | undefined
  let settingsInvoker: HTMLButtonElement | undefined
  const id = `model-control-${crypto.randomUUID()}`
  let dismissSheet: (() => void) | undefined
  const panelLabel = () => listing() ? "Choose model" : view() === "profile" ? "Choose profile" : view() === "custom" ? "Custom model" : view() === "speed" ? "Model speed" : "Model settings"

  const close = (focus = false) => {
    if (compact() && dismissSheet) { dismissSheet(); return }
    settingsInvoker = undefined
    press = undefined
    setView(undefined)
    setDrag(undefined)
    setQuery("")
    if (focus) trigger?.focus({ preventScroll: true })
  }
  let previousSelectionKey = props.selectionKey
  createEffect(() => {
    if (props.selectionKey === previousSelectionKey && !props.disabled) return
    previousSelectionKey = props.selectionKey
    close()
  })
  const chooseVariant = (index: number) => {
    const item = option()
    const variant = stops()[index]
    if (!item || variant === undefined) return
    props.onChange({ providerID: item.providerID, id: item.id, variant, ...(selected()?.profile === undefined ? {} : { profile: selected()!.profile }) })
  }
  const clearOverride = () => {
    const item = option()
    if (item) props.onChange({ providerID: item.providerID, id: item.id, ...(selected()?.profile === undefined ? {} : { profile: selected()!.profile }) })
  }
  const returnToSettings = () => {
    setQuery("")
    press = undefined
    setDrag(undefined)
    setView("settings")
  }
  const openModels = (invoker?: HTMLButtonElement) => {
    settingsInvoker = invoker
    highlight(props.auto?.active ? -1 : 0)
    setView(invoker ? "settings-models" : "models")
  }
  const chooseSpeed = (speed: ModelSpeed) => {
    const next = switchModelSpeed(props.models, selected(), speed)
    if (next) props.onChange(next)
    returnToSettings()
  }
  const chooseProfile = (profile: string) => {
    const item = option()
    if (!item || !profiles().some((entry) => entry.value === profile)) return
    props.onChange(modelWithProfile(item, profile, selected()?.variant, props.rememberedVariant?.(item, profile || undefined)))
    returnToSettings()
  }
  const chooseModel = (item: ModelPickerOption) => {
    const chosen = pickModelOption(props.models, item, selected(), props.rememberedVariant)
    if (!chosen) return
    props.onChange(chosen)
    if (view() === "settings-models") returnToSettings()
    else close(true)
  }
  const chooseAuto = () => {
    if (!props.auto?.active) props.auto?.choose()
    if (view() === "settings-models") returnToSettings()
    else close(true)
  }
  const escape = (event: KeyboardEvent) => {
    if (event.key !== "Escape" || event.isComposing) return
    event.preventDefault()
    event.stopPropagation()
    if (nested()) returnToSettings()
    else close(true)
  }
  const composer = () => trigger?.closest("[data-composer-frame]")
  const reposition = () => {
    if (!open() || compact() || !trigger || !surface) return
    const rect = trigger.getBoundingClientRect()
    const clear = (composer() ?? trigger).getBoundingClientRect().top
    const bar = document.getElementById("checkBar")
    const bottomLimit = bar ? Math.min(window.innerHeight, bar.getBoundingClientRect().top) : window.innerHeight
    const maxHeight = Math.max(120, Math.min(640, bottomLimit - 16))
    const height = Math.min(surface.offsetHeight, maxHeight)
    const width = Math.min(380, window.innerWidth - 16)
    const top = clear - height >= 16 ? clear - height - 8 : Math.max(8, Math.min(rect.bottom + 8, bottomLimit - height - 8))
    setPosition({ left: Math.min(Math.max(8, rect.left), window.innerWidth - width - 8), top, width, ...(bottomLimit < window.innerHeight ? { maxHeight } : {}) })
  }
  const pointerFraction = (event: PointerEvent & { currentTarget: HTMLDivElement }) => {
    const track = event.currentTarget.querySelector(".model-control__track")!
    const rect = track.getBoundingClientRect()
    const thumb = track.querySelector(".model-control__thumb")!.getBoundingClientRect().width
    return Math.max(0, Math.min(1, (event.clientX - rect.left - thumb / 2) / Math.max(1, rect.width - thumb)))
  }
  const cancelPress = (event: PointerEvent) => {
    if (press?.pointerID !== event.pointerId) return
    press = undefined
    setDrag(undefined)
  }
  onMount(() => {
    const media = window.matchMedia("(max-width: 767px), (max-height: 599px) and (pointer: coarse)")
    setCompact(media.matches)
    const resize = () => { dismissSheet = undefined; close(); setCompact(media.matches) }
    const outside = (event: PointerEvent) => {
      if (compact()) return
      if (open() && event.target instanceof Node && !surface?.contains(event.target) && !trigger?.contains(event.target)) close()
    }
    const screen = (event: Event) => {
      if (!(event instanceof CustomEvent) || !trigger?.closest(".composer__actions") || trigger.closest("[inert]") || !trigger.getClientRects().length) return
      if (event.detail === 35 && !props.disabled) openModels()
      else if (event.detail === 77 && !props.disabled) returnToSettings()
      else if (open()) close()
    }
    window.addEventListener("ycoding-screen", screen)
    media.addEventListener("change", resize)
    document.addEventListener("pointerdown", outside)
    window.addEventListener("resize", reposition)
    window.addEventListener("scroll", reposition, true)
    onCleanup(() => {
      window.removeEventListener("ycoding-screen", screen)
      media.removeEventListener("change", resize)
      document.removeEventListener("pointerdown", outside)
      window.removeEventListener("resize", reposition)
      window.removeEventListener("scroll", reposition, true)
    })
  })
  createEffect(() => {
    const page = view()
    if (!page) return
    const frame = composer()
    const observer = frame && !compact() ? new ResizeObserver(reposition) : undefined
    if (frame) observer?.observe(frame)
    onCleanup(() => observer?.disconnect())
    queueMicrotask(() => {
      if (view() !== page) return
      if (surface) observer?.observe(surface)
      reposition()
      const target = page === "custom" ? surface?.querySelector<HTMLElement>('input[name="provider"]') : listing() ? search : nested() ? surface?.querySelector<HTMLElement>('[role="option"][aria-selected="true"]:not([disabled])') ?? surface?.querySelector<HTMLElement>('[role="option"]:not([disabled])') : settingsInvoker ?? modelSwitch
      target?.focus({ preventScroll: true })
      if (page === "settings") settingsInvoker = undefined
    })
  })
  const settingsAction = () => <button type="button" class="button button--ghost button--icon model-control__list-settings" aria-label="Model settings" onClick={returnToSettings}><Icon name="settings" /></button>
  return <div class="model-control">
    <button ref={trigger} type="button" class="model-control__trigger" classList={{ "mini-picker__trigger--pending": props.pending }} aria-label="Model" aria-description={`${name()}${selected()?.profile ? `; profile ${selected()?.profile}` : ""}${props.pending ? "; applies with your next send" : ""}`} aria-expanded={open()} aria-haspopup="dialog" disabled={props.disabled} onClick={() => { if (open()) close(); else openModels() }}>
      <span class="status-footer__bolt" data-tier={speeds()?.active ?? "standard"} aria-hidden="true">ϟ</span><Show when={props.auto?.active} fallback={<span class="model-control__name">{name()}</span>}><span class="model-control__auto">Auto</span><span class="model-control__name">{name().slice("Auto".length).trim()}</span></Show><Show when={!props.auto?.active && selected()?.profile}><span class="model-control__effort">{selected()?.profile}</span></Show><Show when={!props.auto?.active && stops().length && selected()?.variant !== undefined}><span class="model-control__effort">{effort()}</span></Show><Icon name="chevron-down" />
    </button>
    <Show when={open()}><Portal ref={(portal) => portal.addEventListener("keydown", escape, { capture: true })}>{(() => {
      const content = <div ref={surface} class="mini-picker__surface model-control__surface" classList={{ "mini-picker__surface--sheet": compact(), "model-control__surface--dragging": drag() !== undefined }} data-level={level()} style={compact() ? undefined : { left: `${position().left}px`, top: `${position().top}px`, width: `${position().width}px`, ...(position().maxHeight !== undefined ? { "max-block-size": `${position().maxHeight}px` } : {}) }} role={compact() ? undefined : "dialog"} aria-label={compact() ? undefined : panelLabel()} onKeyDown={(event) => {
        if ((view() === "profile" || view() === "speed") && ["ArrowDown", "ArrowUp", "Home", "End"].includes(event.key)) {
          event.preventDefault()
          const options = [...surface!.querySelectorAll<HTMLButtonElement>('[role="option"]:not([disabled])')]
          const index = options.findIndex((option) => option === document.activeElement)
          const next = event.key === "Home" ? 0 : event.key === "End" ? options.length - 1 : (index + (event.key === "ArrowDown" ? 1 : -1) + options.length) % options.length
          options[next]?.focus()
        }
      }}>
        <Show when={view() !== "settings" && !compact()}><div class="mini-picker__heading"><Show when={nested()}><button type="button" class="model-control__back" aria-label="Back to model settings" onClick={returnToSettings}><Icon name="chevron-right" /></button></Show><strong>{panelLabel()}</strong><Show when={view() === "models"}>{settingsAction()}</Show><button type="button" aria-label="Close model picker" onClick={() => close(true)}><Icon name="close" /></button></div></Show>
        <Show when={view() === "profile" || view() === "speed"}><div class="mini-picker__list model-control__choices" classList={{ "model-control__choices--speed": view() === "speed" }} role="listbox" aria-label={view() === "profile" ? "Profiles" : "Model speeds"}>
          <Show when={view() === "profile"}><For each={profiles()}>{(profile) => <button type="button" class="mini-picker__option" role="option" aria-selected={(selected()?.profile ?? "") === profile.value} onClick={() => chooseProfile(profile.value)}>{profile.label}<Show when={profile.detail}><small>{profile.detail}</small></Show></button>}</For><Show when={!profiles().length}><p class="mini-picker__empty">No available profiles</p></Show></Show>
          <Show when={view() === "speed"}><For each={speeds()?.options}>{(speed) => <button type="button" class="mini-picker__option model-control__speed-option" data-tier={speed.speed} role="option" aria-label={speed.label} aria-selected={speeds()?.active === speed.speed} disabled={!speed.available} aria-description={speed.available ? speedDescription[speed.speed] : "The selected profile is not available at this speed. Choose an available profile first."} onClick={() => chooseSpeed(speed.speed)}><span class="model-control__speed-mark" aria-hidden="true"><i /><i /><i /></span><span class="model-control__speed-copy"><strong>{speed.label}</strong><small>{speed.available ? speedDescription[speed.speed] : "Selected profile unavailable"}</small></span><Show when={speeds()?.active === speed.speed}><Icon name="check" size={18} /></Show></button>}</For></Show>
        </div></Show>
        <Show when={view() !== "models" && view() !== "custom"}><div hidden={view() !== "settings"} inert={view() !== "settings"}>
          <div class="model-control__hero">
            <button ref={modelSwitch} type="button" class="model-control__switch" aria-label="Choose model" aria-description={`${displayOption()?.name ?? "Model"}; ${effort()}`} aria-haspopup="listbox" aria-expanded={view() === "settings-models"} onClick={(event) => openModels(event.currentTarget)}><strong>{effort()}</strong><span>{displayOption()?.name ?? "Choose model"}<Icon name="chevron-down" /></span></button>
            <button type="button" class="model-control__fast" aria-label="Model speed" aria-pressed={speeds()?.active !== undefined && speeds()?.active !== "standard"} aria-expanded={view() === "speed"} aria-haspopup="listbox" aria-disabled={(speeds()?.options.length ?? 0) < 2} aria-description={(speeds()?.options.length ?? 0) < 2 ? `No alternate model speed for ${displayOption()?.name ?? "this model"}` : `Current speed: ${speeds()?.options.find((entry) => entry.speed === speeds()?.active)?.label}`} data-tooltip="Model speed" onClick={(event) => { if ((speeds()?.options.length ?? 0) < 2) return; settingsInvoker = event.currentTarget; setView("speed") }}><Icon name="zap" /></button>
            <div class="model-control__heading-actions"><Show when={view() === "settings" && option() && !(option()?.enabled === false && !(option()?.profiles?.length))}><button type="button" aria-label="Clear reasoning effort override" data-tooltip="Clear reasoning effort override" onClick={clearOverride}><Icon name="reset" /></button></Show><Show when={view() === "settings" && !compact()}><button type="button" aria-label="Close model picker" onClick={() => close(true)}><Icon name="close" /></button></Show></div>
          </div>
          <Show when={option()}><div class="model-control__profile"><button type="button" aria-label="Profile" aria-haspopup="listbox" aria-expanded={view() === "profile"} disabled={props.disabled} onClick={(event) => { settingsInvoker = event.currentTarget; setView("profile") }}><span>Profile · {profileLabel()}</span><Icon name="chevron-right" /></button></div></Show>
        </div></Show>
        <Show when={view() === "settings"}>
          <Show when={modelEffortNotice({ known: option() !== undefined, blocked: selection().blocked === true, variants: stops().length })}>{(notice) => <p class="field__hint" style={{ padding: "var(--yc-space-2) var(--yc-space-3)" }}>{notice()}</p>}</Show>
          <Show when={stops().length && !selection().blocked}><div class="model-control__slider" role="slider" tabindex="0" aria-label="Reasoning effort" aria-valuemin="0" aria-valuemax={stops().length - 1} aria-valuenow={selectedIndex()} aria-valuetext={selected()?.variant === undefined ? "No effort override" : effort()} onKeyDown={(event) => {
            const next = event.key === "Home" ? 0 : event.key === "End" ? stops().length - 1 : event.key === "ArrowRight" || event.key === "ArrowUp" || event.key === "PageUp" ? Math.min(stops().length - 1, selectedIndex() + 1) : event.key === "ArrowLeft" || event.key === "ArrowDown" || event.key === "PageDown" ? Math.max(0, selectedIndex() - 1) : undefined
            if (next === undefined) return
            event.preventDefault()
            chooseVariant(next)
          }} onPointerDown={(event) => {
            if (event.button !== 0 || press) return
            press = { pointerID: event.pointerId, x: event.clientX }
            event.currentTarget.focus({ preventScroll: true })
            event.currentTarget.setPointerCapture(event.pointerId)
          }} onPointerMove={(event) => {
            if (press?.pointerID !== event.pointerId || (drag() === undefined && Math.abs(event.clientX - press.x) < 4)) return
            setDrag(pointerFraction(event))
          }} onPointerUp={(event) => {
            if (press?.pointerID !== event.pointerId) return
            const next = Math.round(pointerFraction(event) * (stops().length - 1))
            batch(() => { cancelPress(event); chooseVariant(next) })
          }} onPointerCancel={cancelPress} onLostPointerCapture={cancelPress}>
            <div class="model-control__track" style={{ "--composer-effort-fraction": String(fraction()), "--composer-effort-glow": String(glow()) }}><div class="model-control__fill"><For each={[JSON.stringify(selected())]}>{() => <div class="model-control__sparkles" aria-hidden="true"><For each={sparkles}>{(sparkle) => <i style={{ left: `${sparkle.x}%`, top: `${sparkle.y}%`, "--composer-sparkle-delay": `${-sparkle.delay}s`, "--composer-sparkle-size": `${sparkle.size}px` }} />}</For></div>}</For></div><span class="model-control__thumb" /></div>
            <div class="model-control__labels" style={{ "grid-template-columns": `repeat(${stops().length}, minmax(0, 1fr))` }}><For each={stops()}>{(variant) => <span data-active={selected()?.variant === variant ? "" : undefined}>{effortLabel(variant)}</span>}</For></div>
          </div></Show>
        </Show>
        <Show when={listing()}><input ref={search} class="mini-picker__search" type="search" role="combobox" aria-autocomplete="list" aria-expanded="true" aria-controls={`${id}-list`} aria-activedescendant={autoActive() ? `${id}-auto` : activeIndex() >= 0 ? `${id}-${activeIndex()}` : undefined} aria-label="Search models" placeholder="Search models…" value={query()} onInput={(event) => { setQuery(event.currentTarget.value); highlight(props.auto?.active ? -1 : 0) }} onKeyDown={(event) => {
          const offset = autoShown() ? 1 : 0
          const count = models().length + offset
          if (event.isComposing || !count) return
          if (event.key === "ArrowDown" || event.key === "ArrowUp") {
            event.preventDefault()
            const position = autoActive() ? 0 : activeIndex() < 0 ? 0 : activeIndex() + offset
            highlight((position + (event.key === "ArrowDown" ? 1 : -1) + count) % count - offset)
            document.getElementById(autoActive() ? `${id}-auto` : `${id}-${activeIndex()}`)?.scrollIntoView({ block: "nearest" })
          }
          if (event.key === "Enter") {
            event.preventDefault()
            if (autoActive()) return chooseAuto()
            const item = models()[activeIndex()]
            if (item) chooseModel(item)
          }
        }} /><div id={`${id}-list`} class="mini-picker__list" role="listbox" aria-label="Models"><Show when={autoShown()}><button id={`${id}-auto`} type="button" role="option" aria-selected={props.auto!.active} class="mini-picker__option model-control__model" classList={{ "mini-picker__option--active": autoActive() }} onPointerMove={() => highlight(-1)} onClick={chooseAuto}>{autoLabel()}<small>Agent's or default model</small></button></Show><For each={models()}>{(item, index) => {
          const profile = () => modelProfile(item)
          const isSelected = () => !props.auto?.active && displayOption()?.providerID === item.providerID && displayOption()?.id === item.id && selected()?.profile === profile()
          return <><Show when={index() === 0 || index() === recentCount() || !isRecent(item) && !isRecent(models()[index() - 1]!) && models()[index() - 1]?.providerID !== item.providerID}><div class="mini-picker__group model-control__provider" role="presentation">{isRecent(item) ? "Recent" : item.providerName ?? item.providerID}</div></Show><button id={`${id}-${index()}`} type="button" role="option" aria-label={`${item.name} · ${item.providerName ?? item.providerID} · ${item.speed?.base ?? item.id}${profile() ? ` · profile ${profile()}` : ""}`} aria-description={item.providerName && item.providerName !== item.providerID ? `Provider ID: ${item.providerID}.` : undefined} aria-selected={isSelected()} class="mini-picker__option model-control__model" classList={{ "mini-picker__option--active": activeIndex() === index() }} onPointerMove={() => highlight(index())} onClick={() => chooseModel(item)}>{item.name}<small>{isRecent(item) ? `${item.providerName ?? item.providerID} · ` : ""}{profile() ? `Profile ${profile()} · ` : ""}{item.speed?.base ?? item.id}</small></button></>
        }}</For><Show when={!models().length}><p class="mini-picker__empty">Nothing matches that.</p></Show></div><Show when={props.custom}><button type="button" class="mini-picker__option model-control__custom" onClick={() => setView("custom")}><Icon name="plus" size={16} />Custom model</button></Show></Show>
        <Show when={view() === "custom" && props.custom}>{submit => <CustomModelForm models={props.models} submit={submit()} accepted={() => close(true)} />}</Show>
      </div>
      return compact() ? <Modal class="overlay--sheet overlay--composer-picker overlay--model-control" label={panelLabel()} header={<><Show when={nested()}><button type="button" class="button button--ghost button--icon" aria-label="Back to model settings" onClick={returnToSettings}><Icon name="arrow-left" /></button></Show><strong>{panelLabel()}</strong><Show when={view() === "models"}>{settingsAction()}</Show></>} returnFocus={trigger!} requestClose={(close) => { dismissSheet = close }} onClose={() => { dismissSheet = undefined; close() }}>{content}</Modal> : content
    })()}</Portal></Show>
  </div>
}
