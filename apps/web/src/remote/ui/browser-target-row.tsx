import { Show } from "solid-js"
import { Icon } from "../../ui/icon"

export function BrowserTargetRow(props: { readonly name: string; readonly detail: string; readonly chosen: boolean; readonly onChoose: () => void }) {
  return <button type="button" class="mg-row mg-row--pick" aria-pressed={props.chosen} onClick={props.onChoose}>
    <Icon name="globe" size={17} />
    <span class="mg-row__copy"><strong>{props.name}</strong><small>{props.detail}</small></span>
    <Show when={props.chosen}><Icon name="check" size={16} /></Show>
  </button>
}
