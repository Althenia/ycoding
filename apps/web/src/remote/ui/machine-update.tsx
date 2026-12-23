import { For, Match, Switch, type JSX } from "solid-js"
import { machineUpdateRows, type MachineUpdateState } from "../update-state"

export function MachineUpdateSection(props: { readonly state: MachineUpdateState }): JSX.Element {
  const rows = () => (props.state.read === "ready" ? machineUpdateRows(props.state.status) : [])
  return (
    <section class="mg-detail" aria-label="Machine update status">
      <h2>Connected machine</h2>
      <Switch>
        <Match when={props.state.read === "idle"}><p class="mg-empty" role="status">Connect to a machine to read its update state.</p></Match>
        <Match when={props.state.read === "loading"}><p class="mg-empty" role="status">Reading update state…</p></Match>
        <Match when={props.state.read === "error" && props.state}>
          {(failed) => <p class="mg-note" role="alert">{failed().message}</p>}
        </Match>
        <Match when={props.state.read === "ready"}>
          <dl><For each={rows()}>{([label, value]) => <><dt>{label}</dt><dd>{value}</dd></>}</For></dl>
        </Match>
      </Switch>
      <p class="mg-note">Installing an update and restarting happen on the machine. This page only reads their state.</p>
    </section>
  )
}
