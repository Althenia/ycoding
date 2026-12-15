import { createSignal, onCleanup, type JSX } from "solid-js"
import { createToastTimer, toastDuration, toastExit } from "./toast-timer"

export const maxToasts = 3

export function Toast(props: {
  readonly class: string
  readonly role?: "status" | "alert"
  readonly onDismiss: () => void
  readonly children: (dismiss: () => boolean) => JSX.Element
}): JSX.Element {
  const [state, setState] = createSignal({ paused: false, leaving: false })
  const timer = createToastTimer({ duration: toastDuration, exit: toastExit, onChange: setState, onDone: () => props.onDismiss() })
  onCleanup(timer.dispose)
  return (
    <div class={`yc-toast ${props.class}`} classList={{ "yc-toast--paused": state().paused, "yc-toast--leaving": state().leaving }} role={props.role}
      onMouseEnter={() => timer.pause("hover")} onMouseLeave={() => timer.resume("hover")}
      onFocusIn={() => timer.pause("focus")} onFocusOut={(event) => {
        if (!(event.relatedTarget instanceof Node) || !event.currentTarget.contains(event.relatedTarget)) timer.resume("focus")
      }}>
      {props.children(timer.dismiss)}
      <span class="yc-toast__progress" aria-hidden="true" />
    </div>
  )
}
