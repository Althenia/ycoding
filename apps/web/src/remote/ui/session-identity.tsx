import type { JSX } from "solid-js"
import { useRemote } from "../context"
import type { SessionInfoView } from "../store"
import { sessionProjectLabel, workspaceLabels } from "../view-model"

export function SessionIdentity(props: { readonly session: SessionInfoView }): JSX.Element {
  const remote = useRemote()
  const identity = () => {
    const state = remote.state()
    const workspace = props.session.workspaceID === undefined ? undefined : workspaceLabels(state.sessionGroups).get(props.session.workspaceID)
    const device = state.devices.find((entry) => entry.id === state.activeDeviceID)
    return [workspace ?? sessionProjectLabel(props.session), device === undefined ? undefined : remote.deviceName(device)].filter(Boolean).join(" · ")
  }
  return <span class="sessions-table__identity">{identity()}</span>
}
