import { expect, test } from "bun:test"
import type { RemoteWorkspaceInfo } from "@ycoding-ai/remote"
import { createRemoteHttp } from "./http"
import { preferredComposerModel } from "./preferences"
import { remoteKeys } from "./queries"
import { createRemoteStore } from "./store"
import type { RemoteRequestOutcome } from "./transport"
import { submission } from "./ui/composer-logic"

const sessionID = "ses_auto"
const workspace: RemoteWorkspaceInfo = { id: "work_one", projectID: "project_hash", directory: "/workspace/ycoding", name: "YCoding" }
const pinned = { providerID: "openai", id: "gpt-6-sol" }
const info = (id: string) => ({ id, scope: "bound", title: "Auto", model: pinned, projectID: workspace.projectID, location: { directory: workspace.directory }, time: { created: 1, updated: 1 } })

function fixture(switched: RemoteRequestOutcome) {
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
        if (operation === "session.switchModel") return switched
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

test("Auto on an existing chat sends no model and drops the pinned one", async () => {
  const { store, requests } = fixture({ status: "ok", value: { data: {} } })
  try {
    store.connect("dev_1")
    await store.selectSession(sessionID)
    expect(store.state().selectedSessionInfo?.model).toMatchObject(pinned)
    expect(await store.switchModel(undefined)).toBe(true)
    expect(requests.filter((request) => request.operation === "session.switchModel").map((request) => request.input)).toEqual([{}])
    expect(store.state().selectedSessionInfo?.model).toBeUndefined()
  } finally { store.dispose() }
})

test("a failed switch to Auto keeps the old choice and says why", async () => {
  const { store } = fixture({ status: "failed", error: { code: "invalid_message", message: "Session transition in progress" } })
  try {
    store.connect("dev_1")
    await store.selectSession(sessionID)
    expect(await store.switchModel(undefined)).toBe(false)
    expect(store.state().selectedSessionInfo?.model).toMatchObject(pinned)
    expect(JSON.stringify(store.state().mutations)).toContain("Session transition in progress")
  } finally { store.dispose() }
})

test("a new chat with Auto creates the Session without a model, and an earlier explicit choice stays preselected", async () => {
  const catalog = { status: "ready" as const, defaultModel: pinned, agents: [], models: [{ ...pinned, name: "GPT-6 Sol", variants: [] }], commands: [], skills: [], references: [], resources: [] }
  expect(preferredComposerModel(catalog, pinned)).toEqual(pinned)
  const { store, requests } = fixture({ status: "ok", value: { data: {} } })
  try {
    store.connect("dev_1")
    store.queryClient.setQueryData(remoteKeys.workspaces({ deviceID: "dev_1", generation: store.state().generation }), [workspace])
    const sent = submission("hello", [], catalog, "steer", undefined, preferredComposerModel(catalog, undefined))
    if (sent.kind !== "prompt") throw new Error(sent.kind)
    await store.createSession({ workspaceID: workspace.id, ...(sent.input.model ? { model: sent.input.model } : {}) })
    const created = requests.find((request) => request.operation === "session.create")?.input
    expect(created?.id).toBe("ses_created")
    expect(created).not.toHaveProperty("model")
  } finally { store.dispose() }
})
