import { createSignal } from "solid-js"
import { render } from "solid-js/web"
import fixture from "../../../packages/protocol/test/fixtures/swarm-execution.json"
import { applySwarmEvent, emptySwarmLedger, swarmExecution } from "../src/remote/coordination"
import { SwarmPane } from "../src/remote/ui/swarm-pane"
import "../src/styles/tokens.css"
import "../src/styles/base.css"

const [ledger, setLedger] = createSignal(fixture.events.reduce(applySwarmEvent, emptySwarmLedger))
Object.assign(window, { swarmPush: (event: unknown) => setLedger((current) => applySwarmEvent(current, event)) })
render(() => <SwarmPane execution={() => swarmExecution(ledger(), fixture.expected.masterID)!}
  onOpenSession={(id) => { document.body.dataset.openedSession = id }} onOpenEvent={(id) => { document.body.dataset.openedEvent = id }} />, document.getElementById("app")!)
