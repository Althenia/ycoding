import { expect, test } from "bun:test"
import { renderToString } from "solid-js/web"
import { TeamOpsWorkspace } from "./team-view"
import type { TeamPanelData } from "./team-model"

const data = (shellStatus: TeamPanelData["shellStatus"]): TeamPanelData => ({ rootID: "ses_root", status: "ready", pageLoading: false, shellStatus, sideChats: [], sideChatStatus: "ready", sideChatLoading: false, tasks: [], shells: [] })
const shown = (shellStatus: TeamPanelData["shellStatus"]) => renderToString(() => <TeamOpsWorkspace mode="shells" workspaceLabel="Focus" onBackToWorkspace={() => {}} data={() => data(shellStatus)} currentSessionID="ses_root" now={() => 1} projects={[]} machines={[]} onOpen={() => {}} onCancel={async () => ({ status: "ok" })} onViewShell={async () => { throw new Error("unused") }} onKillShell={async () => ({ status: "ok" })} onRefreshShells={async () => {}} />)

test("shells that could not be read offer another try", () => {
  expect(shown("error")).toContain("Shells unavailable.")
  expect(shown("error")).toContain("Try again")
})

test("a machine that does not list shells offers nothing to retry", () => {
  expect(shown("unsupported")).toContain("Shells unavailable on this machine.")
  expect(shown("unsupported")).not.toContain("Try again")
})
