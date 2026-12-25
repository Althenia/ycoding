import { describe, expect, test } from "bun:test"
import { renderToString } from "solid-js/web"
import { decodeStrict } from "../../../../shared/src/protocol/v5/index"
import { prepareRemoteRequest, readWireMessage } from "../../../../shared/src/remote/wire"
import { RemoteProvider } from "../context"
import { createRemoteHttp } from "../http"
import { createRemoteStore } from "../store"
import type { RemoteRequestOutcome, RemoteTransportRequest } from "../transport"
import { AgentSettingsRows, readAgentSettings, runtimeName, useAgentSettings } from "./agent-settings"
import { useIntegrationSwitches } from "./settings-v3-pages"

const agents = [{ id: "god", name: "god" }, { id: "architect", name: "Architect" }]
const none = () => {}
const html = (status?: Parameters<typeof AgentSettingsRows>[0]["status"], failure?: string) =>
  renderToString(() => <AgentSettingsRows status={status} agents={agents} saving={false} failure={failure} onSave={none} />).replace(/<!--[^>]*-->/g, "")

describe("agent settings", () => {
  test("a reporting machine shows its default agent and both switches as stored", () => {
    const body = html({ defaultAgent: "architect", skills: true, memory: false, runtime: "shared" })
    expect(body).toMatch(/<option[^>]*value="architect"[^>]*selected/)
    expect(body).toMatch(/aria-label="Skill activation"[^>]*aria-checked="true"/)
    expect(body).toMatch(/aria-label="Project memory"[^>]*aria-checked="false"/)
    expect(body).not.toContain("not reported")
  })

  test("a machine that refuses the read shows not reported with every control off", () => {
    const body = html()
    expect(body).toContain("Setting not reported")
    expect(body).toContain("Default agent not reported")
    expect(body).toMatch(/aria-label="Default agent"[^>]*disabled/)
    expect(body).toMatch(/aria-label="Skill activation"[^>]*disabled/)
    expect(body).toMatch(/aria-label="Project memory"[^>]*disabled/)
  })

  test("a failed write shows its error beside the stored values", () => {
    const body = html({ defaultAgent: "god", skills: true, memory: true, runtime: "private" }, "Agent settings could not be saved.")
    expect(body).toContain('role="alert"')
    expect(body).toContain("Agent settings could not be saved.")
    expect(body).toMatch(/aria-label="Project memory"[^>]*aria-checked="true"/)
  })

  test("the runtime kind reads as a fixed name and an unknown kind is refused", () => {
    expect([runtimeName("shared"), runtimeName("private"), runtimeName("standalone"), runtimeName(undefined)]).toEqual(["Shared", "Private", "Standalone", "Runtime not reported"])
    expect(() => readAgentSettings({ data: { defaultAgent: "god", skills: true, memory: true, runtime: "own" } })).toThrow("invalid agent settings")
  })
})

function pageSaving<Saver>(use: () => Saver, answer: RemoteRequestOutcome) {
  const previous = Object.getOwnPropertyDescriptor(globalThis, "window")
  Object.defineProperty(globalThis, "window", { configurable: true, value: { location: { search: "" } } })
  const store = createRemoteStore({ http: createRemoteHttp(), createTransport: () => { throw new Error("Rendering must not connect") } })
  store.container.setState((current) => ({ ...current, activeDeviceID: "dev_a", transport: { kind: "open" } }))
  const sent: { operation: string; request?: RemoteTransportRequest }[] = []
  const link = { ...store.link, request: async (_scope: unknown, operation: string, request?: RemoteTransportRequest) => {
    if (operation.endsWith(".set")) sent.push({ operation, request })
    return operation.endsWith(".set") ? answer : { status: "ok" as const, value: { data: { defaultAgent: "god", skills: true, memory: true, runtime: "shared", plugins: true, mcpServers: true } } }
  } }
  let saver: Saver | undefined
  const Page = () => {
    saver = use()
    return <></>
  }
  try {
    renderToString(() => <RemoteProvider createStore={() => ({ ...store, link, load: async () => {} })}><Page /></RemoteProvider>)
  } finally {
    if (previous) Object.defineProperty(globalThis, "window", previous)
    else delete (globalThis as { window?: unknown }).window
  }
  return { saver: saver!, sent }
}

function received(sent: { operation: string; request?: RemoteTransportRequest }) {
  const prepared = prepareRemoteRequest(sent.operation, sent.request!)
  const decoded = readWireMessage(prepared.codec.request.schema, decodeStrict(prepared.codec.request.schema, prepared.payload))
  return (decoded as { readonly payload: unknown }).payload
}

const accepted: RemoteRequestOutcome = { status: "ok", value: {} }

describe("saving a setting", () => {
  test("each agent setting reaches the computer as chosen", async () => {
    for (const choice of [{ defaultAgent: "architect" }, { skills: false }, { memory: false }, { memory: true }]) {
      const page = pageSaving(useAgentSettings, accepted)
      expect(await page.saver.save(choice)).toBe(true)
      expect(page.sent.map((entry) => entry.operation)).toEqual(["agent.settings.set"])
      expect(received(page.sent[0]!)).toEqual(choice)
    }
  })

  test("the Plugins and MCP servers switches reach the computer as chosen", async () => {
    for (const choice of [{ plugins: false }, { mcpServers: false }, { mcpServers: true }]) {
      const page = pageSaving(useIntegrationSwitches, accepted)
      expect(await page.saver.save(choice)).toBe(true)
      expect(page.sent.map((entry) => entry.operation)).toEqual(["integration.switches.set"])
      expect(received(page.sent[0]!)).toEqual(choice)
    }
  })

  test("a refused setting reports why and is not called saved", async () => {
    const refused: RemoteRequestOutcome = { status: "failed", error: { code: "invalid_message", message: "That agent is not available on this machine." } }
    const agent = pageSaving(useAgentSettings, refused)
    expect(await agent.saver.save({ defaultAgent: "ghost" })).toBe(false)
    expect(agent.saver.failure()).toContain("That agent is not available on this machine.")
    const integration = pageSaving(useIntegrationSwitches, refused)
    expect(await integration.saver.save({ plugins: false })).toBe(false)
    expect(integration.saver.failure()).toContain("That agent is not available on this machine.")
  })

  test("a request that wraps its fields a second time is refused instead of arriving empty", () => {
    for (const [operation, input] of [["agent.settings.set", { payload: { skills: false } }], ["integration.switches.set", { payload: { plugins: false } }]] as const)
      expect(() => prepareRemoteRequest(operation, { input })).toThrow("payload")
  })
})
