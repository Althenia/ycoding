import { Show, createSignal } from "solid-js"
import { render } from "solid-js/web"
import { RemoteProvider } from "../src/remote/context"
import { createRemoteHttp } from "../src/remote/http"
import { createRemoteStore } from "../src/remote/store"
import { ArtifactDock } from "../src/remote/ui/artifact-dock"
import { ScreenReviewBar } from "../src/remote/ui/screen-index"
import "../src/styles/tokens.css"
import "../src/styles/base.css"

const root = document.getElementById("root")
if (!root) throw new Error("Artifact dock fixture root missing")

const store = createRemoteStore({
  http: createRemoteHttp(),
  createTransport: () => {
    throw new Error("Fixture must not open remote transport")
  },
})

store.container.setState((current) => ({
  ...current,
  activeDeviceID: "dev_fixture",
  activeSessionID: "ses_fixture",
  connection: { kind: "connected", deviceName: "Fixture Mac" },
  transport: { kind: "open" },
  view: {
    id: "ses_fixture",
    title: "Artifact verification",
    status: "idle",
    messages: [],
    requests: [],
    unhandledEvents: 0,
  },
}))

function Fixture() {
  const [mounted, setMounted] = createSignal(true)
  const [reviewBar, setReviewBar] = createSignal(false)
  return (
    <RemoteProvider createStore={() => ({ ...store, load: async () => {} })}>
      <div class="app" style={{ display: "grid", "block-size": "100dvh" }}>
        <div style={{ "grid-area": "header" }}>
          <button type="button" data-fixture-toggle-dock onClick={() => setMounted((value) => !value)}>
            Toggle dock
          </button>
          <button
            type="button"
            data-fixture-session-a
            onClick={() => store.container.setState((current) => ({ ...current, activeSessionID: "ses_fixture" }))}
          >
            Session A
          </button>
          <button
            type="button"
            data-fixture-session-b
            onClick={() => store.container.setState((current) => ({ ...current, activeSessionID: "ses_other" }))}
          >
            Session B
          </button>
          <button
            type="button"
            data-fixture-toggle-review-bar
            onClick={() => setReviewBar((value) => !value)}
          >
            Toggle review bar
          </button>
        </div>
        <div style={{ "grid-area": "workspace", width: "358px", padding: "17px 19px", background: "var(--yc-plane-sheet)" }}>
          <Show when={mounted()}>
            <ArtifactDock />
          </Show>
        </div>
        <ScreenReviewBar
          reviewAt={reviewBar() ? 99 : undefined}
          checked={false}
          onOpenIndex={() => {}}
          onToggleCheck={() => {}}
          onStep={() => {}}
          onExit={() => setReviewBar(false)}
        />
      </div>
    </RemoteProvider>
  )
}

render(() => <Fixture />, root)
