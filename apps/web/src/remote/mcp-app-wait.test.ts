import { expect, test } from "bun:test"
import type { RemoteWorkspaceInfo } from "@ycoding-ai/remote"
import { createRemoteHttp } from "./http"
import { createRemoteStore } from "./store"

const sessionID = "ses_app"
const app = { resourceUri: "ui://checks/release", html: "<p>ready</p>", tool: "release_status", input: {}, output: {} }
const workspace: RemoteWorkspaceInfo = { id: "work_one", projectID: "project_hash", directory: "/workspace/ycoding", name: "YCoding" }
const pinned = { providerID: "openai", id: "gpt-6-sol" }
const info = (id: string) => ({ id, scope: "bound", title: "Auto", model: pinned, projectID: workspace.projectID, location: { directory: workspace.directory }, time: { created: 1, updated: 1 } })

function fixture(answerMs: number) {
  const requests: { operation: string; input?: Readonly<Record<string, unknown>> }[] = []
  const store = createRemoteStore({
    http: createRemoteHttp(),
    batchMs: 0,
    createSessionID: () => "ses_created",
    createTransport: (_deviceID, callbacks) => ({
      connect: () => callbacks.onStatus?.({ kind: "open" }),
      close: () => {},
      setPriority: () => {},
      status: () => ({ kind: "open" as const }),
      hasMatchingContract: () => true,
      request: async (operation, request) => {
        requests.push({ operation, input: request?.input })
        if (operation === "mcp.app.view") return (request?.timeoutMs ?? 0) > answerMs
          ? { status: "ok" as const, value: { data: app } }
          : { status: "failed" as const, error: { code: "timeout" as const, message: "Timed out" } }
        if (operation === "event.subscribe") return { status: "ok" as const, value: { subscription_id: "sub" } }
        if (operation === "session.create") return { status: "ok" as const, value: { data: info(String(request?.input?.id)) } }
        if (operation === "session.get") return { status: "ok" as const, value: { data: info(String(request?.sessionID)) } }
        if (operation === "session.snapshot") return { status: "ok" as const, value: { sourceEpoch: "epoch_auto", session: info(String(request?.sessionID)), messages: [], watermark: { type: "log.synced", aggregateID: String(request?.sessionID), seq: 0 } } }
        if (operation === "session.autonomy.get") return { status: "ok" as const, value: { data: { mode: "normal", permissions: "manual", guardrails: "manual", answers: "manual", effective: { permissions: "manual", guardrails: "manual", answers: "manual", inherited: {}, deferred: false, guardrailsEnabled: true } } } }
        return { status: "ok" as const, value: { data: [] } }
      },
    }),
  })
  return { store, requests }
}

test("an App the machine reads within its own limit is shown, not reported unavailable", async () => {
  const store = fixture(10_500).store
  try {
    store.connect("dev_1")
    await store.selectSession(sessionID)
    expect(await store.loadMcpApp(sessionID, "msg_one", "call_one")).toEqual(app)
  } finally { store.dispose() }
})
