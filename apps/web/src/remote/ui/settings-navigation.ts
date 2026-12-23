import type { IconName } from "../../ui/icon"

export const settingsGroups = ["Preferences", "Intelligence", "System"] as const
export type SettingsPageInfo = {
  id: number
  slug: string
  title: string
  icon: IconName
  terms: string
  related: readonly number[]
}
export const settingsPages: readonly SettingsPageInfo[] = [
  { id: 49, slug: "appearance", title: "Appearance", icon: "sun", terms: "theme dark light system accent color density text size animations motion panel position launch", related: [] },
  { id: 50, slug: "workspace", title: "Workspace", icon: "panel-left", terms: "session autonomy sandbox permissions answers guardrails goal tool calls collapse long pastes model reasoning", related: [71, 76, 75] },
  { id: 51, slug: "notice", title: "Notifications", icon: "bell", terms: "alerts attention task input complete failed sound external push lock screen", related: [70] },
  { id: 52, slug: "keys", title: "Keyboard shortcuts", icon: "key", terms: "commands new session focus bindings emergency stop immediately", related: [69] },
  { id: 53, slug: "office", title: "Office", icon: "office", terms: "start view character labels follow speech bubbles motion rendering quality battery saver", related: [87] },
  { id: 54, slug: "models", title: "Models & providers", icon: "cpu", terms: "profile quota refresh interval speed reasoning effort variant accounts registry usage limits", related: [102, 103] },
  { id: 55, slug: "agents", title: "Agents & skills", icon: "team", terms: "activation project memory recall default agent conflict", related: [8, 95, 80] },
  { id: 56, slug: "voice", title: "Voice & audio", icon: "audio-lines", terms: "sounds cues audition persona output speaker preview", related: [112] },
  { id: 57, slug: "meetings", title: "Meetings", icon: "microphone", terms: "recording transcript language source tab microphone follow history recap", related: [113] },
  { id: 58, slug: "control", title: "Live Control", icon: "crosshair", terms: "pill reset takeover pause highlights stop mac", related: [31, 32, 115, 116] },
  { id: 59, slug: "machine", title: "Machine & pairing", icon: "monitor", terms: "backend shared dedicated wake remote access revoke devices", related: [109, 67] },
  { id: 60, slug: "tools", title: "Integrations", icon: "plug", terms: "plugins tools mcp servers dots browser profile chrome", related: [104, 107] },
  { id: 61, slug: "privacy", title: "Privacy & permissions", icon: "shield", terms: "accessibility screen audio grants saved rules local measurements microphone", related: [94, 115] },
  { id: 62, slug: "system", title: "App & diagnostics", icon: "zap", terms: "application build runtime latency updates network connection details", related: [68] },
  { id: 63, slug: "account", title: "Account & devices", icon: "user", terms: "personal profile registered devices sign out", related: [109, 103] },
]
export const managementPages: readonly SettingsPageInfo[] = [
  { id: 101, slug: "overview", title: "System overview", icon: "server", terms: "runtime overview connected machine latency navigation diagnostics tools", related: [102, 104, 108, 109, 110, 111] },
  { id: 102, slug: "providers", title: "Provider registry", icon: "cpu", terms: "connected available providers models status profile authentication retry", related: [54, 103, 129] },
  { id: 103, slug: "accounts", title: "Provider accounts", icon: "key", terms: "profiles oauth api key activate rename disconnect reconnect refresh", related: [54, 102] },
  { id: 104, slug: "mcp", title: "MCP servers", icon: "plug", terms: "mcp server resources templates local https connect disconnect", related: [60, 100] },
  { id: 105, slug: "skills", title: "Skills", icon: "list", terms: "installed skills search activation source conflict scope slash", related: [55, 95] },
  { id: 106, slug: "plugins", title: "Plugins", icon: "package", terms: "installed plugins tools commands configuration read only", related: [60, 104] },
  { id: 107, slug: "dots", title: "Dots", icon: "chat", terms: "linked assistant connection origin executor messages attach detach", related: [60] },
  { id: 108, slug: "browser", title: "Browser targets", icon: "globe", terms: "chrome paired tab new tab isolated browser reconnect target loss", related: [115, 116, 58] },
  { id: 109, slug: "machines", title: "Machine manager", icon: "devices", terms: "switch machine alias rename online offline revoked pair enroll forget", related: [59, 63, 67] },
  { id: 110, slug: "diagnostics", title: "Runtime diagnostics", icon: "zap", terms: "latency failures routing active workload timestamps stale relay drop", related: [62, 68] },
  { id: 111, slug: "updates", title: "Updates", icon: "download", terms: "installed available builds progress restart failed rollback pwa", related: [62, 101] },
]
export const allSettingsPages: readonly SettingsPageInfo[] = [...settingsPages, ...managementPages]

export function isManagementPage(id: number): boolean {
  return id >= 101 && id <= 111
}

export function settingsDestination(screen: number) {
  if (screen === 28 || screen === 29 || screen === 30 || screen === 46) return 56
  if (screen === 65 || screen === 66 || screen === 67) return 63
  if (screen === 64 || screen === 68) return 59
  return allSettingsPages.find((page) => page.id === screen)?.id
}

function matchPages(pages: readonly SettingsPageInfo[], query: string) {
  const words = query.toLowerCase().trim().split(/\s+/).filter(Boolean)
  if (words.length === 0) return pages
  return pages.filter((page) => words.every((word) => `${page.title} ${page.terms}`.toLowerCase().includes(word)))
}

export function settingsMatches(query: string) {
  return matchPages(settingsPages, query)
}

export function managementMatches(query: string) {
  return matchPages(managementPages, query)
}
