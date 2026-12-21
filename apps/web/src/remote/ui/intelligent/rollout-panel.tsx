import { Index, Show, createMemo } from "solid-js"
import { rolloutSchedule } from "./rollout-schedule"

export function RolloutPanel(props: { readonly people: number; readonly days: number }) {
  const schedule = createMemo(() => rolloutSchedule(props.people, props.days))
  return <Show when={schedule()}>{plan => {
    const rate = () => plan().remainder > 0 ? `${plan().low}–${plan().low + 1}` : `${plan().low}`
    const unit = () => plan().days === 1 ? "day" : "days"
    return <div class="rollout-panel" data-rollout-cumulative={plan().cumulative.at(-1)}>
      <p class="rollout-panel__summary">
        Invite <strong class="rollout-panel__rate">{rate()} people per day</strong> to reach {plan().people} in {plan().days} {unit()}.
      </p>
      <span class="rollout-panel__label">Total invited</span>
      <div class="rollout-panel__chart" role="list" aria-label={`Cumulative invitations across ${plan().days} days`}>
        <Index each={plan().cumulative}>{(total, index) => {
          const day = index + 1
          const count = () => plan().daily[index] ?? 0
          const height = () => Number((total() / plan().people * 88).toFixed(2))
          return <div class="rollout-panel__bar" role="listitem" data-rollout-day={day} title={`Day ${day} · +${count()} (${total()} total)`}>
            <span class="rollout-panel__fill" style={{ height: `${height()}%` }} />
            <span class="rollout-panel__day">{day}</span>
          </div>
        }}</Index>
      </div>
    </div>
  }}</Show>
}
