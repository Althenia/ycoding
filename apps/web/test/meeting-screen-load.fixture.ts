import { createRoot, createSignal } from "solid-js"
import { createMeetingScreenLoad } from "../src/remote/meeting"

const loads: string[] = []
createRoot(() => {
  const [state, setState] = createSignal({ workspaceID: "one", revision: 0 })
  createMeetingScreenLoad([() => "home", () => state().workspaceID], () => loads.push(state().workspaceID))
  queueMicrotask(() => {
    for (let revision = 1; revision <= 20; revision++) setState((current) => ({ ...current, revision }))
    setState((current) => ({ ...current, workspaceID: "two" }))
    console.log(JSON.stringify(loads))
  })
})
