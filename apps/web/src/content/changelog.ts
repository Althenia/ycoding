/**
 * Curated public changelog.
 *
 * Authored from the per-version release notes shipped with each release. It
 * describes user-visible behavior only and omits removed or internal surfaces.
 */

export type ChangeTag = "Added" | "Changed" | "Fixed"

export type ChangeEntry = {
  readonly tag: ChangeTag
  readonly text: string
}

export type ReleaseEntry = {
  readonly version: string
  readonly date: string
  readonly title: string
  readonly tags: readonly ChangeTag[]
  readonly changes: readonly ChangeEntry[]
}

export const RELEASES: readonly ReleaseEntry[] = [
  {
    version: "0.1.2",
    date: "2026-12-12",
    title: "One release for Desktop and the terminal",
    tags: ["Added", "Changed", "Fixed"],
    changes: [
      { tag: "Added", text: "A Dot can delegate work to a separate YCoding Session. The calling thread gets notified when a decision is needed or the work finishes." },
      { tag: "Changed", text: "On Apple Silicon, the installer puts YCoding Desktop in ~/Applications and installs the terminal app and runtime from the same release. Use --cli-only to skip Desktop." },
      { tag: "Changed", text: "In Desktop, choose Settings → Updates → Install update to update Desktop, the terminal app and the runtime together." },
      { tag: "Changed", text: "Board, Focus and Timeline have a new look across the terminal, Desktop and the web. Running tasks are easier to spot, and the web layout adapts to phone screens." },
      { tag: "Changed", text: "In the terminal, the dotted Board background shows through below shorter stacks of cards." },
      { tag: "Changed", text: "Session lists and status updates no longer wait for unrelated background work to finish." },
      { tag: "Fixed", text: "Desktop loads your login shell’s environment when starting a runtime, so local MCP servers can find tools you added to PATH in your shell profile." },
      { tag: "Fixed", text: "Desktop autocomplete opens below the draft when space above is tight, keeping the selected suggestion and keyboard shortcuts in view." },
    ],
  },
  {
    version: "0.1.1",
    date: "2026-12-12",
    title: "New chats open in Focus",
    tags: ["Added", "Changed", "Fixed"],
    changes: [
      { tag: "Added", text: "Drop files into the composer without sending them. In the terminal, this works when the terminal pastes local file paths or file URLs." },
      { tag: "Added", text: "Choose a model while a chat is running. The current request finishes before the switch takes effect." },
      { tag: "Changed", text: "New chats open in Focus. Sending another message keeps your chosen view." },
      { tag: "Changed", text: "Desktop and the web app use Geist Pixel Square. The landing page shows your model without context or cache figures." },
      { tag: "Fixed", text: "Review requests stay available while a model switch is pending. An unconfirmed switch is not automatically repeated." },
      { tag: "Fixed", text: "On wide screens, web replies use the available conversation width instead of wrapping halfway across the page." },
    ],
  },
  {
    version: "0.1.0",
    date: "2026-12-12",
    title: "Coding Sessions in the terminal and on the web",
    tags: ["Added"],
    changes: [
      { tag: "Added", text: "Start a coding Session in the terminal, review proposed edits and shell commands, and decide which actions to allow." },
      { tag: "Added", text: "Delegate independent tasks to subagents and follow their progress from the same Session." },
      { tag: "Added", text: "Connect the web app to a running YCoding service to read conversations, send prompts and respond to approval requests from another device." },
    ],
  },
]

export function changeTagCounts(releases: readonly ReleaseEntry[]): Record<ChangeTag, number> {
  return releases
    .flatMap((release) => release.changes)
    .reduce<Record<ChangeTag, number>>(
      (counts, change) => ({ ...counts, [change.tag]: counts[change.tag] + 1 }),
      { Added: 0, Changed: 0, Fixed: 0 },
    )
}

export function releaseYears(releases: readonly ReleaseEntry[]): readonly string[] {
  return [...new Set(releases.map((release) => release.date.slice(0, 4)))].sort().reverse()
}
