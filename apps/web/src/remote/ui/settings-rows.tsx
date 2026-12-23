import { createEffect, createSignal, For, Show, untrack, type JSX } from "solid-js"
import { Icon } from "../../ui/icon"

export function SettingsGroup(props: { readonly id: string; readonly title: string; readonly children: JSX.Element }) {
  return <section class="preferences__group" aria-labelledby={props.id}><h2 id={props.id}>{props.title}</h2>{props.children}</section>
}

export function SettingsRow(props: { readonly label: string; readonly hint?: string; readonly hintID?: string; readonly children: JSX.Element }) {
  return <div class="preferences__row"><span class="preferences__copy"><strong>{props.label}</strong><Show when={props.hint}><small id={props.hintID}>{props.hint}</small></Show></span>{props.children}</div>
}

export function SettingsValue(props: { readonly children: JSX.Element }) {
  return <span class="preferences__value">{props.children}</span>
}

export function SettingsLink(props: { readonly label: string; readonly hint?: string; readonly name?: string; readonly onOpen: (source: HTMLElement) => void }) {
  return (
    <button type="button" class="preferences__link" aria-label={props.name} onClick={(event) => props.onOpen(event.currentTarget)}>
      <span class="preferences__copy"><strong>{props.label}</strong><Show when={props.hint}><small>{props.hint}</small></Show></span>
      <Icon name="chevron-right" size={18} />
    </button>
  )
}

export function SettingsMore(props: { readonly summary: string; readonly open?: boolean; readonly children: JSX.Element }) {
  const [opened, setOpened] = createSignal(false)
  let details!: HTMLDetailsElement
  createEffect(() => { if (props.open) details.open = true })
  return (
    <details ref={details} class="preferences__more" open={untrack(() => props.open)} onToggle={(event) => { if (event.currentTarget.open) setOpened(true) }}>
      <summary>{props.summary}</summary>
      <Show when={props.open || opened()}>{props.children}</Show>
    </details>
  )
}

export function SegmentedControl<T extends string>(props: {
  readonly label: string
  readonly options: readonly { readonly value: T; readonly label: string }[]
  readonly value: T | undefined
  readonly onChange?: (value: T) => void
  readonly disabled?: boolean
  readonly describedBy?: string
}) {
  const index = () => Math.max(0, props.options.findIndex((option) => option.value === props.value))
  return (
    <div
      class="preferences__seg"
      role="group"
      aria-label={props.label}
      aria-describedby={props.describedBy}
      data-empty={props.value === undefined ? "" : undefined}
      style={{ "--seg-count": String(props.options.length), "--seg-index": String(index()) }}
    >
      <For each={props.options}>
        {(option) => (
          <button type="button" disabled={props.disabled} aria-pressed={props.value === option.value} onClick={() => props.onChange?.(option.value)}>
            {option.label}
          </button>
        )}
      </For>
    </div>
  )
}
