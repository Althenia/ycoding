import type { IconName } from "../../ui/icon"
import { readStored, writeStored, type StorageLike } from "../../lib/storage"

export const SCREEN_DESIGN_REVISION = "v3"
export const SCREEN_COUNT = 135

export const GUIDE_SCENES = [
  { screen: 24, title: "Live transcript", duration: 2900 },
  { screen: 24, title: "Jump to a decision", duration: 1900 },
  { screen: 26, title: "Ask while you work", duration: 3300 },
  { screen: 2, title: "Board", duration: 2150 },
  { screen: 3, title: "Timeline", duration: 1950 },
  { screen: 18, title: "Interactive answer", duration: 2000 },
  { screen: 18, title: "Explore the assembly", duration: 2350 },
  { screen: 18, title: "Inspect a part", duration: 2300 },
  { screen: 56, title: "Audition a voice", duration: 4600 },
  { screen: 58, title: "Live Control", duration: 4700 },
  { screen: 33, title: "Draw on screen", duration: 2600 },
  { screen: 27, title: "Meeting recap", duration: 3000 },
] as const

export type ScreenEntry = {
  readonly number: number
  readonly name: string
}

export type ScreenGroup = {
  readonly id: string
  readonly title: string
  readonly icon: IconName
  readonly items: readonly ScreenEntry[]
}

export const SCREEN_GROUPS: readonly ScreenGroup[] = [
  {
    id: "workspace",
    title: "Workspace",
    icon: "panel-left",
    items: [
      { number: 1, name: "Focus & composer" },
      { number: 2, name: "Board" },
      { number: 3, name: "Timeline" },
      { number: 4, name: "Sessions" },
      { number: 5, name: "Activity" },
      { number: 6, name: "Settings" },
    ],
  },
  {
    id: "projects-team",
    title: "Projects & team",
    icon: "team",
    items: [
      { number: 7, name: "Projects" },
      { number: 8, name: "Team tree" },
      { number: 9, name: "Subagents" },
      { number: 10, name: "Shells" },
      { number: 11, name: "Agent detail" },
      { number: 12, name: "Shell output" },
      { number: 13, name: "Running tasks" },
    ],
  },
  {
    id: "context-usage",
    title: "Context & usage",
    icon: "usage",
    items: [
      { number: 14, name: "Context window" },
      { number: 15, name: "Tool breakdown" },
      { number: 16, name: "Token usage" },
      { number: 17, name: "Spend & quotas" },
    ],
  },
  {
    id: "conversation",
    title: "Conversation",
    icon: "chat",
    items: [
      { number: 18, name: "3D assembly" },
      { number: 19, name: "Rollout sliders" },
      { number: 20, name: "Artifacts" },
      { number: 21, name: "Changes" },
      { number: 22, name: "Review" },
    ],
  },
  {
    id: "meetings",
    title: "Meetings",
    icon: "audio-lines",
    items: [
      { number: 23, name: "Meeting home" },
      { number: 24, name: "Live transcript" },
      { number: 25, name: "Pause & resume" },
      { number: 26, name: "Ask about meeting" },
      { number: 27, name: "Recap & actions" },
    ],
  },
  {
    id: "voice-mac",
    title: "Voice & Mac",
    icon: "microphone",
    items: [
      { number: 28, name: "Gemini Live" },
      { number: 29, name: "OpenAI Realtime" },
      { number: 30, name: "Persona & sounds" },
      { number: 31, name: "Live Control" },
      { number: 32, name: "Active pill" },
      { number: 33, name: "Draw on screen" },
    ],
  },
  {
    id: "composer-controls",
    title: "Composer controls",
    icon: "plus",
    items: [
      { number: 34, name: "Attachments" },
      { number: 35, name: "Model picker" },
      { number: 36, name: "Voice commands" },
      { number: 37, name: "Meeting shortcuts" },
      { number: 38, name: "More tools" },
    ],
  },
  {
    id: "detail-controls",
    title: "Detail controls",
    icon: "settings",
    items: [
      { number: 39, name: "Machine filter" },
      { number: 40, name: "Agent context" },
      { number: 41, name: "Compaction" },
      { number: 42, name: "Meeting sources" },
      { number: 43, name: "Drawing tools" },
    ],
  },
  {
    id: "recovery",
    title: "Recovery",
    icon: "reset",
    items: [
      { number: 44, name: "Model list offline" },
      { number: 45, name: "Interrupted update" },
      { number: 46, name: "Voice busy" },
      { number: 47, name: "Disconnected audio" },
      { number: 48, name: "Mac access off" },
    ],
  },
  {
    id: "settings-pages",
    title: "Settings pages",
    icon: "settings",
    items: [
      { number: 49, name: "Appearance" },
      { number: 50, name: "Workspace" },
      { number: 51, name: "Notifications" },
      { number: 52, name: "Keyboard shortcuts" },
      { number: 53, name: "Office" },
      { number: 54, name: "Models & providers" },
      { number: 55, name: "Agents & skills" },
      { number: 56, name: "Voice & audio" },
      { number: 57, name: "Meetings" },
      { number: 58, name: "Live Control" },
      { number: 59, name: "Machine & pairing" },
      { number: 60, name: "Integrations" },
      { number: 61, name: "Privacy & permissions" },
      { number: 62, name: "App & diagnostics" },
      { number: 63, name: "Account & devices" },
    ],
  },
  {
    id: "access-navigation",
    title: "Access & navigation",
    icon: "monitor",
    items: [
      { number: 64, name: "Start YCoding" },
      { number: 65, name: "Sign in" },
      { number: 66, name: "Workspace invitation" },
      { number: 67, name: "Pair a device" },
      { number: 68, name: "Connection recovery" },
      { number: 69, name: "Command palette" },
      { number: 70, name: "Notifications inbox" },
    ],
  },
  {
    id: "session-tools",
    title: "Session tools",
    icon: "chat",
    items: [
      { number: 71, name: "Session library" },
      { number: 72, name: "New chat location" },
      { number: 73, name: "Manage session" },
      { number: 74, name: "Side chats" },
      { number: 75, name: "Pending messages" },
      { number: 76, name: "Session goal" },
      { number: 77, name: "Profile & effort" },
      { number: 78, name: "Prompt map" },
      { number: 79, name: "Tool details" },
      { number: 80, name: "Cue & Recall" },
    ],
  },
  {
    id: "project-coordination",
    title: "Project coordination",
    icon: "folder",
    items: [
      { number: 81, name: "Workspaces" },
      { number: 82, name: "New project" },
      { number: 83, name: "Project Home" },
      { number: 84, name: "Project members" },
      { number: 85, name: "Project settings" },
      { number: 86, name: "Swarm board" },
      { number: 87, name: "Office floor" },
    ],
  },
  {
    id: "decisions-recovery",
    title: "Decisions & recovery",
    icon: "check-all",
    items: [
      { number: 88, name: "Team review" },
      { number: 89, name: "Agent question" },
      { number: 90, name: "Structured request" },
      { number: 91, name: "Guardrail decision" },
      { number: 92, name: "Access request" },
      { number: 93, name: "Restart recovery" },
      { number: 94, name: "Decision history" },
      { number: 95, name: "Skill conflict" },
    ],
  },
  {
    id: "files-results",
    title: "Files & results",
    icon: "file",
    items: [
      { number: 96, name: "Workspace files" },
      { number: 97, name: "Compare revisions" },
      { number: 98, name: "Restore changes" },
      { number: 99, name: "Artifact viewer" },
      { number: 100, name: "MCP app" },
    ],
  },
  {
    id: "management",
    title: "Management",
    icon: "cpu",
    items: [
      { number: 101, name: "System overview" },
      { number: 102, name: "Provider registry" },
      { number: 103, name: "Provider accounts" },
      { number: 104, name: "MCP servers" },
      { number: 105, name: "Skills" },
      { number: 106, name: "Plugins" },
      { number: 107, name: "Dots" },
      { number: 108, name: "Browser targets" },
      { number: 109, name: "Machine manager" },
      { number: 110, name: "Runtime diagnostics" },
      { number: 111, name: "Updates" },
    ],
  },
  {
    id: "audio-access",
    title: "Audio & access",
    icon: "audio-lines",
    items: [
      { number: 112, name: "Voice conversation" },
      { number: 113, name: "Meeting translation" },
      { number: 114, name: "Meeting without speech" },
      { number: 115, name: "Mac setup" },
      { number: 116, name: "Manual takeover" },
    ],
  },
  {
    id: "usage-reports",
    title: "Usage reports",
    icon: "usage",
    items: [
      { number: 117, name: "Usage overview" },
      { number: 118, name: "Models" },
      { number: 119, name: "Daily usage" },
      { number: 120, name: "Hourly usage" },
      { number: 121, name: "Monthly usage" },
      { number: 122, name: "Session usage" },
      { number: 123, name: "Project usage" },
      { number: 124, name: "Performance stats" },
      { number: 125, name: "Agent usage" },
      { number: 126, name: "Prompt usage" },
      { number: 127, name: "Task usage" },
      { number: 128, name: "Model incidents" },
      { number: 129, name: "Provider limits" },
    ],
  },
  {
    id: "component-states",
    title: "Component states",
    icon: "list",
    items: [
      { number: 130, name: "Buttons & feedback" },
      { number: 131, name: "Inputs & selectors" },
      { number: 132, name: "Loading & recovery" },
      { number: 133, name: "Overlays & sheets" },
      { number: 134, name: "Composer states" },
      { number: 135, name: "Motion & typography" },
    ],
  },
]

export const SCREEN_LIST: readonly ScreenEntry[] = SCREEN_GROUPS.flatMap((group) => group.items)

export function isValidScreenNumber(value: unknown): value is number {
  return typeof value === "number" && Number.isInteger(value) && value >= 1 && value <= SCREEN_COUNT
}

export function screenByNumber(screen: number): ScreenEntry | undefined {
  if (!isValidScreenNumber(screen)) return undefined
  return SCREEN_LIST[screen - 1]
}

export function filterScreenGroups(groups: readonly ScreenGroup[], query: string): {
  readonly groups: readonly ScreenGroup[]
  readonly matchCount: number
} {
  const term = query.trim().toLowerCase()
  if (!term) {
    return {
      groups,
      matchCount: groups.reduce((sum, group) => sum + group.items.length, 0),
    }
  }
  const filtered: ScreenGroup[] = []
  let matchCount = 0
  for (const group of groups) {
    const groupTitle = group.title.toLowerCase()
    const items = group.items.filter((entry) => {
      const padded = String(entry.number).padStart(2, "0")
      return `${padded} ${entry.number} ${entry.name} ${groupTitle}`.toLowerCase().includes(term)
    })
    if (items.length === 0) continue
    filtered.push({ ...group, items })
    matchCount += items.length
  }
  return { groups: filtered, matchCount }
}

const SCREEN_HASH_PATTERN = /^#screen\/([1-9]\d*)$/

export function parseScreenHash(hash: string): number | undefined {
  const match = SCREEN_HASH_PATTERN.exec(hash)
  if (!match) return undefined
  const value = Number(match[1])
  return isValidScreenNumber(value) ? value : undefined
}

export function formatScreenHash(screen: number): string {
  return `#screen/${screen}`
}

export function screenReviewKey(userID?: string, deviceID?: string): string | undefined {
  if (!userID?.trim() || !deviceID?.trim()) return undefined
  const part = (value: string) => value.replaceAll("%", "%25").replaceAll(":", "%3A")
  return `ycoding.screen-review:${SCREEN_DESIGN_REVISION}:${part(userID)}:${part(deviceID)}`
}

export function readReviewedScreens(storage: StorageLike | undefined, key: string | undefined): ReadonlySet<number> {
  if (!key) return new Set()
  const parsed = readStored(storage, key, (raw) => {
    const value: unknown = JSON.parse(raw)
    if (!Array.isArray(value)) return undefined
    return value.filter(isValidScreenNumber)
  })
  return new Set(parsed ?? [])
}

export function writeReviewedScreens(storage: StorageLike | undefined, key: string | undefined, reviewed: ReadonlySet<number>): boolean {
  if (!key) return false
  const sorted = [...reviewed].filter(isValidScreenNumber).sort((a, b) => a - b)
  return writeStored(storage, key, JSON.stringify(sorted))
}

export function toggleReviewed(reviewed: ReadonlySet<number>, screen: number): ReadonlySet<number> {
  if (!isValidScreenNumber(screen)) return reviewed
  const next = new Set(reviewed)
  if (next.has(screen)) {
    next.delete(screen)
    return next
  }
  next.add(screen)
  return next
}

export function checkedCount(reviewed: ReadonlySet<number>): number {
  let count = 0
  for (const item of reviewed) {
    if (isValidScreenNumber(item)) count += 1
  }
  return count
}

export function stepScreen(current: number, delta: number): number {
  const zeroBased = isValidScreenNumber(current) ? current - 1 : 0
  return (((zeroBased + delta) % SCREEN_COUNT) + SCREEN_COUNT) % SCREEN_COUNT + 1
}

export function firstUnchecked(reviewed: ReadonlySet<number>): number | undefined {
  return SCREEN_LIST.find((item) => !reviewed.has(item.number))?.number
}

export type ReviewPrimaryAction =
  | { readonly kind: "start"; readonly label: "Start review"; readonly target: number }
  | { readonly kind: "continue"; readonly label: "Continue"; readonly target: number }
  | { readonly kind: "recheck"; readonly label: "Recheck all" }

export function primaryReviewAction(reviewed: ReadonlySet<number>): ReviewPrimaryAction {
  const count = checkedCount(reviewed)
  if (count >= SCREEN_COUNT) return { kind: "recheck", label: "Recheck all" }
  const next = firstUnchecked(reviewed) ?? 1
  if (count === 0) return { kind: "start", label: "Start review", target: next }
  return { kind: "continue", label: "Continue", target: next }
}

export function dispatchScreenEvent(screen: number): boolean {
  if (!isValidScreenNumber(screen) || typeof window === "undefined") return false
  window.dispatchEvent(new CustomEvent("ycoding-screen", { detail: screen }))
  return true
}

export function isSettingsScreenNumber(value: unknown): value is number {
  return typeof value === "number" && Number.isInteger(value) && ((value >= 49 && value <= 63) || (value >= 101 && value <= 111))
}

export function isSurfaceScreenNumber(value: unknown): value is number {
  return typeof value === "number" && Number.isInteger(value) && ((value >= 81 && value <= 87) || value === 112 || value === 115 || value === 116)
}

export function isCoordinationSuiteScreenNumber(value: unknown): value is number {
  return typeof value === "number" && Number.isInteger(value) && value >= 81 && value <= 86
}

export function isFilesScreenNumber(value: unknown): value is number {
  return typeof value === "number" && Number.isInteger(value) && value >= 96 && value <= 100
}

export function isUsageReportScreenNumber(value: unknown): value is number {
  return typeof value === "number" && Number.isInteger(value) && value >= 117 && value <= 129
}

export function shouldShowOpsNav(state: {
  readonly audioActive: boolean
  readonly settingsVisible: boolean
  readonly floorDesks: boolean
  readonly usageActive: boolean
  readonly sessionsActive?: boolean
  readonly workspacesActive?: boolean
  readonly projectsActive?: boolean
  readonly reviewAt?: number
}): boolean {
  return (
    !state.audioActive &&
    !state.settingsVisible &&
    !state.floorDesks &&
    !state.usageActive &&
    !state.sessionsActive &&
    !state.workspacesActive &&
    !state.projectsActive &&
    state.reviewAt !== 71 &&
    !isCoordinationSuiteScreenNumber(state.reviewAt) &&
    !isFilesScreenNumber(state.reviewAt) &&
    !isUsageReportScreenNumber(state.reviewAt)
  )
}

export function isRoutableScreenNumber(value: unknown): value is number {
  return isValidScreenNumber(value)
}

export function dispatchScreenRouteEvent(screen: number): boolean {
  if (!isRoutableScreenNumber(screen) || typeof window === "undefined") return false
  window.dispatchEvent(new CustomEvent("ycoding-screen", { detail: screen }))
  return true
}

export type OpsNavTarget = "projects" | "team" | "subagents" | "shells" | "context" | "usage"

export type OpsNavCount = {
  readonly count: number
  readonly partial: boolean
}
