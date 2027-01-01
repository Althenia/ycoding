import { createSignal, For, Show } from "solid-js"
import { useRemote } from "../context"
import { describeOutcome } from "../outcome"
import { createRemoteQuery } from "../query"
import { SettingsRow, SettingsValue } from "./settings-rows"
import { SwitchControl } from "./switch-control"

const runtimeNames = { shared: "Shared", private: "Private", standalone: "Standalone" } as const

export type AgentSettings = {
  readonly defaultAgent: string
  readonly skills: boolean
  readonly memory: boolean
  readonly runtime: keyof typeof runtimeNames
}

export type AgentSettingsInput = { readonly defaultAgent?: string; readonly skills?: boolean; readonly memory?: boolean }

export const agentSettingsDefaults = { defaultAgent: "god", skills: true, memory: true } as const

export const runtimeName = (kind: AgentSettings["runtime"] | undefined) => kind === undefined ? "Runtime not reported" : runtimeNames[kind]

export function readAgentSettings(value: unknown): AgentSettings {
  const data = typeof value === "object" && value !== null ? Reflect.get(value, "data") : undefined
  const field = (name: string): unknown => typeof data === "object" && data !== null ? Reflect.get(data, name) : undefined
  const defaultAgent = field("defaultAgent")
  const skills = field("skills")
  const memory = field("memory")
  const runtime = field("runtime")
  if (typeof defaultAgent !== "string" || typeof skills !== "boolean" || typeof memory !== "boolean" ||
    (runtime !== "shared" && runtime !== "private" && runtime !== "standalone"))
    throw new Error("The machine returned invalid agent settings.")
  return { defaultAgent, skills, memory, runtime }
}

export function useAgentSettings() {
  const remote = useRemote()
  const scope = () => remote.state().activeDeviceID !== undefined && remote.state().transport.kind === "open" ? remote.scope() : undefined
  const [saving, setSaving] = createSignal(false)
  const [failure, setFailure] = createSignal<string>()
  const query = createRemoteQuery(remote.store.queryClient, () => {
    const owner = scope()
    return {
      queryKey: ["remote", "agent-settings", owner] as const,
      enabled: owner !== undefined,
      retry: false,
      queryFn: async ({ signal }: { signal: AbortSignal }) => {
        const outcome = await remote.store.link.request(owner!, "agent.settings.get", { signal })
        if (outcome.status !== "ok") throw new Error(describeOutcome(outcome, "Agent settings"))
        return readAgentSettings(outcome.value)
      },
    }
  })
  const status = () => scope() ? query().data : undefined
  const save = async (input: AgentSettingsInput) => {
    const owner = scope()
    if (!owner || saving()) return false
    setSaving(true)
    setFailure(undefined)
    const outcome = await remote.store.link.request(owner, "agent.settings.set", { input })
    if (outcome.status !== "ok") setFailure(describeOutcome(outcome, "Agent settings"))
    await query().refetch()
    setSaving(false)
    return outcome.status === "ok"
  }
  return { status, reading: () => query().isFetching, save, saving, failure }
}

export function AgentSettingsRows(props: {
  readonly status?: AgentSettings
  readonly agents: readonly { readonly id: string; readonly name: string }[]
  readonly saving: boolean
  readonly failure?: string
  readonly onSave: (input: AgentSettingsInput) => unknown
}) {
  const choices = () => {
    const current = props.status?.defaultAgent
    return current === undefined || props.agents.some((agent) => agent.id === current) ? props.agents : [{ id: current, name: current }, ...props.agents]
  }
  const toggle = (key: "skills" | "memory", label: string, hint: string) => (
    <SettingsRow label={label} hint={hint}>
      <Show when={props.status} fallback={<span class="preferences__inline-actions"><SettingsValue>Setting not reported</SettingsValue><SwitchControl label={label} checked={false} disabled onToggle={() => {}} /></span>}>
        {(current) => <SwitchControl label={label} checked={current()[key]} disabled={props.saving} onToggle={() => props.onSave({ [key]: !current()[key] })} />}
      </Show>
    </SettingsRow>
  )
  return <>
    <SettingsRow label="Default agent" hint="Used when a new Session on this machine names no agent.">
      <select aria-label="Default agent" disabled={props.status === undefined || props.saving} onChange={async (event) => {
        const select = event.currentTarget
        if (await props.onSave({ defaultAgent: select.value }) === false && props.status) select.value = props.status.defaultAgent
      }}>
        <Show when={props.status} fallback={<option>Default agent not reported</option>}>
          <For each={choices()}>{(agent) => <option value={agent.id} selected={agent.id === props.status?.defaultAgent}>{agent.name}</option>}</For>
        </Show>
      </select>
    </SettingsRow>
    {toggle("skills", "Skill activation", "Let skills load on this machine.")}
    {toggle("memory", "Project memory", "Include relevant notes in the next turn.")}
    <Show when={props.failure}>{(message) => <p class="preferences__alert" role="alert">{message()}</p>}</Show>
  </>
}
