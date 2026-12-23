import { createMutation } from "@tanstack/solid-query"
import { Show, createUniqueId } from "solid-js"
import { isServer } from "solid-js/web"
import { executionModeWord } from "../autonomy"
import { useRemote } from "../context"
import { remoteKeys } from "../queries"
import { createRemoteQuery } from "../query"
import { autonomyDefaultLabel, autonomyDefaultOn, autonomyDefaultsChange, type SessionDefaultsState } from "../session-defaults"
import { SwitchControl } from "./switch-control"
import "./session-defaults.css"

export function SessionDefaultSwitches() {
  const remote = useRemote()
  const reachable = () => remote.state().transport.kind === "open"
  const query = createRemoteQuery(remote.store.queryClient, () => remote.queries.sessionDefaults(remote.scope(), !isServer && reachable()))
  const change = createMutation(() => remote.queries.sessionDefaultsMutation(remote.scope()), () => remote.store.queryClient)
  const state = (): SessionDefaultsState => query().data ?? { read: query().fetchStatus === "fetching" ? "loading" : "idle" }
  const defaults = () => state().defaults
  const shown = () => ({ ...defaults()!, ...state().sending })
  const locked = () => !reachable() || !defaults() || state().sending !== undefined
  const autonomyID = createUniqueId()
  const sandboxID = createUniqueId()
  const autonomyWord = () => defaults() ? autonomyDefaultLabel(shown()) : state().read === "loading" ? "Reading defaults…" : "Not received"
  const sandboxWord = () => {
    if (!defaults()) return state().read === "loading" ? "Reading defaults…" : "Not received"
    const execution = shown().execution
    return execution ? executionModeWord(execution) : "This machine reports no Sandbox default. Update YCoding on it."
  }
  const refresh = () => {
    const scope = remote.scope()
    if (!scope) return
    remote.store.queryClient.setQueryData<SessionDefaultsState>(remoteKeys.sessionDefaults(scope), { ...state(), message: undefined })
    void query().refetch()
  }
  return <div class="session-defaults">
    <div class="session-defaults__row">
      <span><strong>Autonomy</strong><Show when={defaults() !== undefined}><small>Continue working between steps.</small></Show><small id={autonomyID} classList={{ "visually-hidden": defaults() !== undefined }}>{autonomyWord()}</small></span>
      <SwitchControl label="Autonomy" describedBy={autonomyID} checked={defaults() !== undefined && autonomyDefaultOn(shown())} disabled={locked()}
        onToggle={() => change.mutate(autonomyDefaultsChange(!autonomyDefaultOn(shown())))} />
    </div>
    <div class="session-defaults__row">
      <span><strong>Sandbox</strong><Show when={defaults()?.execution !== undefined}><small>Isolate commands from the host.</small></Show><small id={sandboxID} classList={{ "visually-hidden": defaults()?.execution !== undefined }}>{sandboxWord()}</small></span>
      <SwitchControl label="Sandbox" describedBy={sandboxID} checked={defaults() !== undefined && shown().execution === "sandboxed"} disabled={locked() || !defaults()?.execution}
        onToggle={() => change.mutate({ execution: shown().execution === "sandboxed" ? "full_access" : "sandboxed" })} />
    </div>
    <Show when={state().message}>{(message) => <p class="session-defaults__alert" role="alert">{message()} <button type="button" class="button button--secondary button--small" disabled={!reachable()} onClick={refresh}>Refresh</button></p>}</Show>
    <p class="visually-hidden">New Sessions on this machine start with these. Open Sessions keep their own modes.</p>
  </div>
}
