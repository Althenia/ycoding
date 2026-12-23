import "./switch-control.css"

export function SwitchControl(props: {
  readonly label: string
  readonly checked: boolean
  readonly disabled?: boolean
  readonly describedBy?: string
  readonly onToggle: (source: HTMLElement) => void
}) {
  return (
    <button
      type="button"
      class="preferences__switch"
      role="switch"
      aria-label={props.label}
      aria-checked={props.checked}
      disabled={props.disabled}
      aria-describedby={props.describedBy}
      onClick={(event) => props.onToggle(event.currentTarget)}
    >
      <span class="preferences__switch-track" aria-hidden="true" />
    </button>
  )
}
