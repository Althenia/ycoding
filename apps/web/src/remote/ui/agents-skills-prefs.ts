import { createSignal } from "solid-js"
import { browserStorage, readStored, writeStored, type StorageLike } from "../../lib/storage"

export type AgentsSkillsPrefs = {
  readonly defaultAgent?: string
}

export const agentsSkillsDefaults: AgentsSkillsPrefs = {}

const storageKey = "ycoding.workspace.agents.v3"

const encodeScopePart = (value: string) => encodeURIComponent(value)

export function agentsSkillsScopeKey(deviceID?: string, workspaceID?: string, ownerID?: string): string {
  const parts = [
    ownerID ? `owner:${encodeScopePart(ownerID)}` : undefined,
    deviceID ? `device:${encodeScopePart(deviceID)}` : undefined,
    workspaceID ? `workspace:${encodeScopePart(workspaceID)}` : undefined,
  ].filter((part): part is string => part !== undefined)
  return parts.length > 0 ? parts.join("/") : "default"
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value)
}

function decodeEntry(value: unknown): AgentsSkillsPrefs | undefined {
  if (!isRecord(value)) return undefined
  if (value.defaultAgent !== undefined && (typeof value.defaultAgent !== "string" || !value.defaultAgent.trim())) return undefined
  return value.defaultAgent === undefined ? {} : { defaultAgent: value.defaultAgent }
}

function decodeMap(raw: string): Record<string, AgentsSkillsPrefs> | undefined {
  const value: unknown = JSON.parse(raw)
  if (!isRecord(value)) return undefined
  const entries = Object.entries(value).flatMap(([scope, entry]) => {
    const decoded = decodeEntry(entry)
    return decoded ? [[scope, decoded] as const] : []
  })
  return Object.fromEntries(entries)
}

export function createAgentsSkillsPrefs(storage: StorageLike | null | undefined) {
  const [map, setMap] = createSignal<Record<string, AgentsSkillsPrefs>>(readStored(storage, storageKey, decodeMap) ?? {})
  const read = (scope: string): AgentsSkillsPrefs => map()[scope] ?? agentsSkillsDefaults
  const update = (scope: string, patch: Partial<AgentsSkillsPrefs>): boolean => {
    const current = read(scope)
    const defaultAgent = "defaultAgent" in patch ? patch.defaultAgent : current.defaultAgent
    const nextEntry: AgentsSkillsPrefs = defaultAgent === undefined || !defaultAgent.trim() ? {} : { defaultAgent }
    const nextMap = { ...map(), [scope]: nextEntry }
    if (!writeStored(storage, storageKey, JSON.stringify(nextMap))) return false
    setMap(nextMap)
    return true
  }
  return { read, update }
}

const store = createAgentsSkillsPrefs(browserStorage())
export const readAgentsSkillsScope = store.read
export const updateAgentsSkillsScope = store.update
