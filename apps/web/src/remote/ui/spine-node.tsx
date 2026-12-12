import { Match, Show, Switch, type JSX } from "solid-js"
import { Icon } from "../../ui/icon"
import { folio, type SpineMark } from "./focus-spine"
import "./spine-node.css"

/** One node on the Focus spine, drawn in the gutter beside its transcript row. */
export function SpineNode(props: { readonly mark: SpineMark }): JSX.Element {
  return <span class="spine-node" data-kind={props.mark.kind} aria-hidden="true">
    <Show when={props.mark.ordinal}>{(ordinal) => <span class="spine-node__folio">{folio(ordinal())}</span>}</Show>
    <Switch>
      <Match when={props.mark.kind === "tool"}><span class="spine-node__mark"><Icon name="terminal" size={10} /></span></Match>
      <Match when={props.mark.kind === "subagent"}><span class="spine-node__mark"><Icon name="git-fork" size={10} /></span><svg class="spine-node__twig" width="28" height="22" viewBox="0 0 28 22"><path d="M 2 2 C 2 12, 10 16, 26 16" /></svg></Match>
      <Match when={props.mark.kind === "error"}><span class="spine-node__mark"><Icon name="alert" size={10} /></span></Match>
      <Match when={true}><span class="spine-node__mark" /></Match>
    </Switch>
  </span>
}
