import { createSignal } from "solid-js"
import { browserStorage, readStored, writeStored, type StorageLike } from "../../lib/storage"

export const accents = { Mint: "#73e3bd", Sky: "#7bdaf2", Iris: "#bca7ff", Rose: "#ff93b1", Amber: "#ffbd74" }
export const toolCallModes = ["grouped", "separate"] as const
export type ToolCallMode = (typeof toolCallModes)[number]
export const pasteCollapseModes = ["5", "10", "25", "never"] as const
export type PasteCollapseMode = (typeof pasteCollapseModes)[number]
export const workspaceActions = { commands: "Commands", new: "New session", settings: "Settings", focus: "Focus view" }
export type WorkspaceAction = keyof typeof workspaceActions
export type WorkspaceDisplay = {
  side: "left" | "right"
  startup: boolean
  accent: keyof typeof accents
  density: "Comfortable" | "Compact"
  size: "Small" | "Default" | "Large"
  toolCalls: ToolCallMode
  collapsePastes: PasteCollapseMode
  keys: Record<WorkspaceAction, string>
}
export type WorkspaceAppearance = Omit<WorkspaceDisplay, "keys" | "toolCalls" | "collapsePastes">
export const displayDefaults: WorkspaceDisplay = {
  side: "right", startup: true, accent: "Mint", density: "Comfortable", size: "Default",
  toolCalls: "grouped", collapsePastes: "10",
  keys: { commands: "Mod+K", new: "Mod+N", settings: "Mod+,", focus: "Mod+2" },
}
export const appearanceDefaults: WorkspaceAppearance = {
  side: displayDefaults.side,
  startup: displayDefaults.startup,
  accent: displayDefaults.accent,
  density: displayDefaults.density,
  size: displayDefaults.size,
}
const key = "ycoding.workspace.display.v3"
export const actionKeys = Object.keys(workspaceActions) as WorkspaceAction[]

function decode(raw: string): WorkspaceDisplay | undefined {
  const value: unknown = JSON.parse(raw)
  if (typeof value !== "object" || !value) return
  const prefs = value as Partial<WorkspaceDisplay>
  if (typeof prefs.startup !== "boolean" || !prefs.side || !["left", "right"].includes(prefs.side) || !prefs.accent || !Object.hasOwn(accents, prefs.accent)) return
  if (!prefs.size || !["Small", "Default", "Large"].includes(prefs.size) || !prefs.density || !["Comfortable", "Compact"].includes(prefs.density)) return
  const toolCalls = prefs.toolCalls === undefined ? displayDefaults.toolCalls : prefs.toolCalls
  const collapsePastes = prefs.collapsePastes === undefined ? displayDefaults.collapsePastes : prefs.collapsePastes
  if (!toolCallModes.includes(toolCalls) || !pasteCollapseModes.includes(collapsePastes)) return
  if (!prefs.keys || !actionKeys.every((id) => validChord(prefs.keys![id])) || new Set(actionKeys.map((id) => prefs.keys![id])).size !== actionKeys.length) return
  return {
    side: prefs.side,
    startup: prefs.startup,
    accent: prefs.accent,
    density: prefs.density,
    size: prefs.size,
    toolCalls,
    collapsePastes,
    keys: prefs.keys,
  }
}

function validChord(chord: string) {
  return /^(?:Mod\+(?:Alt\+)?|Alt\+)(?:Shift\+)?[A-Z0-9,./;]$/.test(chord) && !["Alt+1", "Alt+3", "Mod+C", "Mod+V", "Mod+X", "Mod+A", "Mod+Z", "Mod+W", "Mod+Q", "Mod+R", "Mod+T", "Mod+L"].includes(chord)
}

export function workspaceChord(event: Pick<KeyboardEvent, "key" | "ctrlKey" | "metaKey" | "altKey" | "shiftKey" | "isComposing">) {
  if (event.isComposing || event.metaKey && event.ctrlKey || event.key.length !== 1) return
  const chord = `${event.metaKey || event.ctrlKey ? "Mod+" : ""}${event.altKey ? "Alt+" : ""}${event.shiftKey ? "Shift+" : ""}${event.key.toUpperCase()}`
  return validChord(chord) ? chord : undefined
}

export function createWorkspaceDisplay(storage: StorageLike | null | undefined) {
  const [read, set] = createSignal(readStored(storage, key, decode) ?? displayDefaults)
  const update = (changes: Partial<WorkspaceDisplay>) => {
    const next = { ...read(), ...changes }
    if (!writeStored(storage, key, JSON.stringify(next))) return false
    set(next)
    return true
  }
  const bind = (id: WorkspaceAction, chord: string) => {
    if (!validChord(chord)) return "This shortcut is reserved. Use a modifier and a letter or digit."
    const collision = actionKeys.find((other) => other !== id && read().keys[other] === chord)
    if (collision) return `Already used by ${workspaceActions[collision]}.`
    if (!update({ keys: { ...read().keys, [id]: chord } })) return "Cannot save shortcuts in this browser."
    return undefined
  }
  const resetAppearance = () => update(appearanceDefaults)
  return { read, update, bind, resetAppearance }
}

const display = createWorkspaceDisplay(browserStorage())
export const workspaceDisplay = display.read
export const updateWorkspaceDisplay = display.update
export const bindWorkspaceKey = display.bind
export const resetWorkspaceAppearance = display.resetAppearance
export function matchesWorkspaceKey(event: KeyboardEvent, action: WorkspaceAction) {
  return !event.defaultPrevented && !event.repeat && !event.getModifierState?.("AltGraph") && workspaceChord(event) === workspaceDisplay().keys[action]
}
