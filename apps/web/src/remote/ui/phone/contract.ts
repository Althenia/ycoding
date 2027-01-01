import type { CatalogTarget } from "../../catalog"
import type { MeetingWorkspace } from "../../meeting"
import type { OfficeSettingsStore } from "../../office/storage"
import type { PaletteModelBinding } from "../command-palette-model"
import type { createMeetingDraft } from "../meeting-surfaces"
import type { NotificationInbox } from "../notifications"
import type { ProjectsData } from "../projects"
import type { ReadingRoom } from "../reading-room"

export const destinations = [
  { id: "focus", title: "Focus", group: "Workspace", commands: ["FocusSheet", "LoadOlder", "FirstMessage", "LastMessage", "Sidebar", "Thinking", "Scrollbar", "Grouping", "LastUser", "ReturnPosition", "Interrupt", "Parent", "NextChild", "PreviousChild"] },
  { id: "board", title: "Board", group: "Workspace", commands: ["Board", "BoardToggle", "BoardMore"] },
  { id: "timeline", title: "Timeline", group: "Workspace", commands: ["UnitTimeline", "Timeline"] },
  { id: "home", title: "New session", group: "Workspace", commands: ["New"] },
  { id: "sessions", title: "Session library", group: "Workspace", commands: ["Sessions"] },
  { id: "projects", title: "Projects", group: "Workspace", commands: ["Projects"] },
  { id: "project", title: "Project overview", group: "Workspace", commands: [] },
  { id: "members", title: "Project members", group: "Workspace", commands: ["ProjectMembers"] },
  { id: "newproject", title: "Create project", group: "Workspace", commands: [] },
  { id: "projectsettings", title: "Project settings", group: "Workspace", commands: ["ProjectSettings"] },
  { id: "spaces", title: "Workspaces", group: "Workspace", commands: ["Workspaces"] },
  { id: "location", title: "Chat location", group: "Workspace", commands: [] },
  { id: "directory", title: "Change directory", group: "Workspace", commands: ["Cd"] },
  { id: "manage", title: "Manage session", group: "Conversation", commands: [] },
  { id: "archive", title: "Archived sessions", group: "Conversation", commands: [] },
  { id: "rename", title: "Rename session", group: "Conversation", commands: ["Rename"] },
  { id: "fork", title: "Fork session", group: "Conversation", commands: ["Fork"] },
  { id: "newfork", title: "New fork", group: "Conversation", commands: [] },
  { id: "share", title: "Share session", group: "Conversation", commands: ["Share"] },
  { id: "move", title: "Move session", group: "Conversation", commands: ["Move"] },
  { id: "export", title: "Export transcript", group: "Conversation", commands: ["Export", "ExportAttachment"] },
  { id: "find", title: "Find in conversation", group: "Conversation", commands: ["Find"] },
  { id: "message", title: "Message actions", group: "Conversation", commands: ["CopyLast", "Copy"] },
  { id: "editor", title: "Draft editor", group: "Conversation", commands: ["Editor", "ClearEditorSelection"] },
  { id: "attach", title: "Attach context", group: "Conversation", commands: [] },
  { id: "mention", title: "Mention", group: "Conversation", commands: [] },
  { id: "more", title: "More tools", group: "Conversation", commands: [] },
  { id: "prompt", title: "Generate prompt", group: "Conversation", commands: ["Prompt"] },
  { id: "suggest", title: "Suggested reply", group: "Conversation", commands: ["Suggest"] },
  { id: "stash", title: "Stashed drafts", group: "Conversation", commands: ["Stash", "StashPop", "StashList"] },
  { id: "side", title: "Side chats", group: "Conversation", commands: [] },
  { id: "btw", title: "Side chat", group: "Conversation", commands: ["Btw", "BtwSend"] },
  { id: "pending", title: "Pending prompts", group: "Conversation", commands: ["Pending"] },
  { id: "retry", title: "Recover draft", group: "Conversation", commands: ["RetrySend", "RetryHistory"] },
  { id: "goal", title: "Autonomous goal", group: "Conversation", commands: ["GoalToggle", "GoalStop"] },
  { id: "setgoal", title: "Set autonomous goal", group: "Conversation", commands: ["GoalSet"] },
  { id: "terminal", title: "Session terminal", group: "Conversation", commands: ["Suspend", "TerminalTitle", "Terminals"] },
  { id: "team", title: "Team & processes", group: "Team & work", commands: ["Processes"] },
  { id: "tasks", title: "Running tasks", group: "Team & work", commands: ["Background", "Running"] },
  { id: "swarm", title: "Swarm", group: "Team & work", commands: ["Swarm"] },
  { id: "office", title: "Office", group: "Team & work", commands: [] },
  { id: "subagents", title: "Subagents", group: "Team & work", commands: ["Subagents"] },
  { id: "agent", title: "Agent details", group: "Team & work", commands: ["Steer"] },
  { id: "shells", title: "Shells", group: "Team & work", commands: ["Shells"] },
  { id: "shellarchive", title: "Archived shells", group: "Team & work", commands: [] },
  { id: "shell", title: "Shell output", group: "Team & work", commands: [] },
  { id: "tool", title: "Tool details", group: "Team & work", commands: [] },
  { id: "changes", title: "Captured changes", group: "Team & work", commands: ["Changes", "RetryChanges"] },
  { id: "diff", title: "Compare revisions", group: "Team & work", commands: ["Diff"] },
  { id: "files", title: "Files & artifacts", group: "Team & work", commands: ["Files"] },
  { id: "artifacts", title: "Artifacts", group: "Team & work", commands: [] },
  { id: "artifact", title: "Artifact viewer", group: "Team & work", commands: [] },
  { id: "image", title: "Image viewer", group: "Team & work", commands: [] },
  { id: "answer", title: "Interactive answer", group: "Team & work", commands: [] },
  { id: "undo", title: "Undo changes?", group: "Team & work", commands: ["Undo", "Redo"] },
  { id: "reviews", title: "Pending decisions", group: "Review & decisions", commands: ["Reviews"] },
  { id: "decisions", title: "Decision history", group: "Review & decisions", commands: ["DecisionHistory"] },
  { id: "autonomy", title: "Autonomy", group: "Review & decisions", commands: ["Approval", "ApprovalManual", "ApprovalApproveForMe", "ApprovalAuto", "Defer", "Sandbox"] },
  { id: "approve", title: "Allow this edit?", group: "Review & decisions", commands: ["GateAllowOnce", "GateAllowSession", "GateDeny"] },
  { id: "guard", title: "Guardrail review", group: "Review & decisions", commands: [] },
  { id: "question", title: "Choose a target", group: "Review & decisions", commands: [] },
  { id: "form", title: "Answer form", group: "Review & decisions", commands: [] },
  { id: "settled", title: "Decision receipt", group: "Review & decisions", commands: [] },
  { id: "delete", title: "Delete session permanently?", group: "Review & decisions", commands: [] },
  { id: "unlink", title: "Remove from workspace?", group: "Review & decisions", commands: [] },
  { id: "remove", title: "Remove project?", group: "Review & decisions", commands: [] },
  { id: "discard", title: "Discard this draft?", group: "Review & decisions", commands: ["DiscardSend"] },
  { id: "stop", title: "Stop this task?", group: "Review & decisions", commands: [] },
  { id: "restore", title: "Restore three files?", group: "Review & decisions", commands: [] },
  { id: "exit", title: "Leave YCoding?", group: "Review & decisions", commands: ["Exit"] },
  { id: "meet", title: "Meetings", group: "Meetings & voice", commands: ["Meetings"] },
  { id: "live", title: "Live meeting", group: "Meetings & voice", commands: [] },
  { id: "meetmenu", title: "Meeting controls", group: "Meetings & voice", commands: [] },
  { id: "source", title: "Audio source", group: "Meetings & voice", commands: [] },
  { id: "link", title: "Join meeting", group: "Meetings & voice", commands: [] },
  { id: "transcript", title: "Live transcript", group: "Meetings & voice", commands: [] },
  { id: "notes", title: "Meeting notes", group: "Meetings & voice", commands: [] },
  { id: "activity", title: "Meeting activity", group: "Meetings & voice", commands: [] },
  { id: "speech", title: "Speech", group: "Meetings & voice", commands: [] },
  { id: "ask", title: "Ask about meeting", group: "Meetings & voice", commands: [] },
  { id: "end", title: "End meeting?", group: "Meetings & voice", commands: [] },
  { id: "recaps", title: "Meeting history", group: "Meetings & voice", commands: [] },
  { id: "recap", title: "Meeting recap", group: "Meetings & voice", commands: [] },
  { id: "meetingactions", title: "Review meeting actions", group: "Meetings & voice", commands: [] },
  { id: "voice", title: "Voice conversation", group: "Meetings & voice", commands: ["Voice"] },
  { id: "voicemenu", title: "Voice controls", group: "Meetings & voice", commands: [] },
  { id: "control", title: "Live control", group: "Meetings & voice", commands: ["Refresh", "InteractionStop", "InteractionResume", "Interaction"] },
  { id: "browser", title: "Isolated browser", group: "Meetings & voice", commands: ["IsolatedBrowser"] },
  { id: "chrome", title: "Connect Chrome", group: "Meetings & voice", commands: ["Chrome"] },
  { id: "usage", title: "Usage", group: "Insights", commands: ["Usage"] },
  { id: "cost", title: "Model costs", group: "Insights", commands: [] },
  { id: "quota", title: "Provider quotas", group: "Insights", commands: [] },
  { id: "incidents", title: "Incidents", group: "Insights", commands: [] },
  { id: "incident", title: "Incident details", group: "Insights", commands: [] },
  { id: "context", title: "Context window", group: "Insights", commands: ["Context"] },
  { id: "recall", title: "Cue & Recall", group: "Insights", commands: [] },
  { id: "memory", title: "Session memory", group: "Insights", commands: ["SessionMemory"] },
  { id: "summary", title: "Conversation summary", group: "Insights", commands: ["Compact"] },
  { id: "monitor", title: "Runtime monitor", group: "Insights", commands: [] },
  { id: "models", title: "Model picker", group: "Tools & connections", commands: ["Models", "ModelCycle", "ModelCycleReverse", "FavoriteCycle", "FavoriteCycleReverse"] },
  { id: "variants", title: "Model variant", group: "Tools & connections", commands: ["VariantCycle", "Variants"] },
  { id: "profile", title: "Model profile", group: "Tools & connections", commands: [] },
  { id: "providers", title: "Provider registry", group: "Tools & connections", commands: ["RefreshProviders"] },
  { id: "agents", title: "Agent picker", group: "Tools & connections", commands: ["Agents", "AgentCycle", "AgentCycleReverse"] },
  { id: "skills", title: "Skills", group: "Tools & connections", commands: ["Skills"] },
  { id: "skill", title: "Skill details", group: "Tools & connections", commands: [] },
  { id: "sessionSkills", title: "Session skills", group: "Tools & connections", commands: ["SessionSkills"] },
  { id: "mcp", title: "MCP servers", group: "Tools & connections", commands: ["Mcp"] },
  { id: "connect", title: "Connect integration", group: "Tools & connections", commands: ["Connect"] },
  { id: "plugins", title: "Plugins", group: "Tools & connections", commands: ["Plugins"] },
  { id: "dots", title: "Dots connection", group: "Tools & connections", commands: ["Dots"] },
  { id: "threads", title: "Dot threads", group: "Tools & connections", commands: ["DotThreads"] },
  { id: "thread", title: "Dot thread", group: "Tools & connections", commands: [] },
  { id: "system", title: "System overview", group: "Tools & connections", commands: ["Overview"] },
  { id: "machines", title: "Machine manager", group: "Tools & connections", commands: ["Machines"] },
  { id: "remote", title: "Remote connection", group: "Tools & connections", commands: ["RemoteToggle"] },
  { id: "start", title: "Start YCoding", group: "Tools & connections", commands: ["StartSource"] },
  { id: "pair", title: "Pair a device", group: "Tools & connections", commands: ["Pair"] },
  { id: "account", title: "Account & devices", group: "Tools & connections", commands: [] },
  { id: "signin", title: "Sign in", group: "Tools & connections", commands: [] },
  { id: "invite", title: "Workspace invitation", group: "Tools & connections", commands: [] },
  { id: "code", title: "Manual sign-in", group: "Tools & connections", commands: [] },
  { id: "status", title: "Connection status", group: "Tools & connections", commands: ["Status", "KeepAwake"] },
  { id: "debug", title: "Diagnostics", group: "Tools & connections", commands: ["Debug"] },
  { id: "scrap", title: "Debug log", group: "Tools & connections", commands: ["Scrap"] },
  { id: "update", title: "Update YCoding", group: "Tools & connections", commands: ["Update"] },
  { id: "repair", title: "Runtime recovery", group: "Tools & connections", commands: [] },
  { id: "settings", title: "Settings", group: "Preferences", commands: ["Settings"] },
  { id: "setappearance", title: "Appearance", group: "Preferences", commands: ["Animations", "DiffWrap"] },
  { id: "setworkspace", title: "Workspace", group: "Preferences", commands: ["FileContext", "PasteSummary"] },
  { id: "setnotifications", title: "Notifications", group: "Preferences", commands: [] },
  { id: "setshortcuts", title: "Keyboard shortcuts", group: "Preferences", commands: [] },
  { id: "setoffice", title: "Office layout", group: "Preferences", commands: [] },
  { id: "setmodels", title: "Models & providers", group: "Preferences", commands: [] },
  { id: "setagents", title: "Agents & skills", group: "Preferences", commands: [] },
  { id: "setvoice", title: "Voice & audio", group: "Preferences", commands: [] },
  { id: "setmeet", title: "Meeting defaults", group: "Preferences", commands: ["MeetingDefaults"] },
  { id: "setcontrol", title: "Live control settings", group: "Preferences", commands: [] },
  { id: "setmachine", title: "Machine & pairing", group: "Preferences", commands: ["MachinePairing"] },
  { id: "setintegrations", title: "Integrations", group: "Preferences", commands: [] },
  { id: "setprivacy", title: "Privacy & permissions", group: "Preferences", commands: ["Telemetry", "Privacy"] },
  { id: "setapp", title: "App & diagnostics", group: "Preferences", commands: [] },
  { id: "setaccount", title: "Profile & devices", group: "Preferences", commands: [] },
  { id: "themes", title: "Theme", group: "Preferences", commands: ["Themes", "ThemeMode", "ThemeLock", "Daybreak"] },
  { id: "binding", title: "Edit shortcut", group: "Preferences", commands: [] },
  { id: "help", title: "Keyboard guide", group: "Reference", commands: ["Help", "Commands"] },
  { id: "docs", title: "Documentation", group: "Reference", commands: ["Docs"] },
  { id: "components", title: "Component library", group: "Reference", commands: ["ComponentStates"] },
  { id: "buttons", title: "Actions & feedback", group: "Reference", commands: [] },
  { id: "inputs", title: "Inputs & selectors", group: "Reference", commands: [] },
  { id: "recovery", title: "Loading & recovery", group: "Reference", commands: [] },
  { id: "overlays", title: "Overlays & sheets", group: "Reference", commands: [] },
  { id: "composers", title: "Composer states", group: "Reference", commands: ["ComposerExample"] },
  { id: "motion", title: "Type & motion", group: "Reference", commands: ["MotionExample"] },
  { id: "blocks", title: "Transcript blocks", group: "Reference", commands: [] },
  { id: "charts", title: "Signals & charts", group: "Reference", commands: [] },
  { id: "farewell", title: "Session closed", group: "Reference", commands: [] },
] as const

export type PhoneID = (typeof destinations)[number]["id"]
export type PhoneScreen = PhoneID | "explore" | "search" | "commands"
export const destination = (id: PhoneScreen) => destinations.find(entry => entry.id === id)
export function phoneDestination(hash: string): PhoneScreen | undefined {
  if (hash === "#phone/explore") return "explore"
  if (hash === "#phone/search") return "search"
  return destinations.find(item => hash === `#phone/${item.id}`)?.id
}

export type PhoneTab = "home" | "sessions" | "team" | "meet" | "explore"
export type PhoneSheet = "spaces" | "manage" | "attach" | "message" | "source" | "trace" | "run" | "models" | "agents" | "search" | "setnotifications" | "quota" | "account" | "projectAdd" | "projectNew" | "projectReview"
export type PhoneTarget = {
  readonly sessionID?: string
  readonly messageID?: string
  readonly callID?: string
  readonly taskID?: string
  readonly shellID?: string
  readonly file?: string
  readonly projectID?: string
  readonly itemID?: string
  readonly revision?: string
  readonly screen?: number
}
export type PhoneProps = {
  readonly id: PhoneID
  readonly target: PhoneTarget
  readonly sheet?: PhoneSheet
  readonly go: (id: PhoneScreen, target?: PhoneTarget) => void
  readonly tab: (id: PhoneTab) => void
  readonly back: () => void
  readonly showSheet: (id: PhoneSheet, target?: PhoneTarget) => void
  readonly newChat: (workspaceID?: string) => void
  readonly openSession: (sessionID: string, messageID?: string, callID?: string) => void
  readonly notify: (text: string, error?: boolean) => void
  readonly draft: (text: string) => void
  readonly reader: ReadingRoom
  readonly projects: ProjectsData
  readonly office: OfficeSettingsStore
  readonly inbox: NotificationInbox
  readonly meeting: MeetingWorkspace
  readonly meetingDraft: ReturnType<typeof createMeetingDraft>
  readonly workspaceID?: string
  readonly catalogTarget?: CatalogTarget
  readonly binding?: PaletteModelBinding
  readonly connect: (target: CatalogTarget, returnFocus: HTMLElement) => void
  readonly dots: (returnFocus: HTMLElement) => void
}
