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
    version: "0.5.0-beta.1",
    date: "2027-01-02",
    title: "Pre-release: Grok device sign-in and Desktop deletion recovery on Apple Silicon",
    tags: ["Added", "Changed", "Fixed"],
    changes: [
      {
        tag: "Added",
        text: "Desktop offers Retry, Check and Restore when a Session deletion needs attention.",
      },
      {
        tag: "Added",
        text: "Desktop remembers pending deletions after a restart.",
      },
      {
        tag: "Added",
        text: "Connect an eligible Grok subscription by device code and choose low, medium, high or xhigh effort for Grok 4.7.",
      },
      {
        tag: "Added",
        text: "Use F2 or Ctrl+P to find screens, then F3 through F6 for Chat, Board, Timeline and Meetings.",
      },
      {
        tag: "Added",
        text: "Search commands with Ctrl+X then / without replacing your draft.",
      },
      {
        tag: "Added",
        text: "Open Team & shells to inspect commands, steer running agents and review finished agents before removing them.",
      },
      {
        tag: "Added",
        text: "Choose terminal alerts and Mac notification sounds for input, completion and failure.",
      },
      {
        tag: "Added",
        text: "Explore Desktop with Guided tour, read earlier messages with Page Up and return with Jump to live.",
      },
      {
        tag: "Added",
        text: "Search, copy and export older messages after a conversation summary.",
      },
      {
        tag: "Added",
        text: "Review feature activity, request counts and verified outcomes in Usage.",
      },
      {
        tag: "Added",
        text: "Inspect saved steps, tool calls and results directly in the terminal.",
      },
      {
        tag: "Added",
        text: "Reopen and rename meetings, ask private questions and compare Thai and English transcript passages with code.",
      },
      {
        tag: "Added",
        text: "Import YMinutes recordings and preview cited audio clips and frames.",
      },
      {
        tag: "Added",
        text: "Review acceptance criteria, draft a linked Session and compare its changes and tests with the original finding.",
      },
      {
        tag: "Added",
        text: "Use Steer current turn in GPT-Live Voice Chat or the floating microphone to correct a running task.",
      },
      {
        tag: "Added",
        text: "Open supported Mac apps in the background with Interaction.",
      },
      {
        tag: "Added",
        text: "Load an MCP skill by server and URI, and answer forms in the calling Session.",
      },
      {
        tag: "Added",
        text: "Eligible subscriptions can generate images and videos and reopen saved results.",
      },
      {
        tag: "Added",
        text: "Inspect Harness² trial evidence and revert revisions from the command line.",
      },
      {
        tag: "Changed",
        text: "Grok subscription sign-in now requests a device code from xAI, which decides whether to grant access.",
      },
      {
        tag: "Changed",
        text: "Antigravity ACP uses the local agy sign-in instead of separate Antigravity OAuth.",
      },
      {
        tag: "Changed",
        text: "The model.list API reports variants for each connected profile.",
      },
      {
        tag: "Changed",
        text: "The terminal warns when a Grok response is delayed.",
      },
      {
        tag: "Changed",
        text: "Remove from workspace and Archive are reversible; Delete permanently removes a Session and its descendants.",
      },
      {
        tag: "Changed",
        text: "To roll back, restore your previous programs and their matching pre-upgrade backup together.",
      },
      {
        tag: "Changed",
        text: "Never open the upgraded store with older programs.",
      },
      {
        tag: "Changed",
        text: "Escape dismisses the active overlay before interrupting work; Ctrl+X then Q quits the terminal.",
      },
      {
        tag: "Changed",
        text: "Terminal Chat uses the full pane width and shows separate counts for agents, commands and pending decisions.",
      },
      {
        tag: "Changed",
        text: "Desktop groups active Sessions and pending decisions by workspace.",
      },
      {
        tag: "Changed",
        text: "Meeting corrections preserve the original transcript and flag affected findings for review.",
      },
      {
        tag: "Changed",
        text: "Interaction stays in the background until needed and distinguishes available actions from read-only text.",
      },
      {
        tag: "Changed",
        text: "Approve all applies to matching commands in the Session family, subject to current deny rules.",
      },
      {
        tag: "Changed",
        text: "Cue & Recall explains which passages it selected or omitted.",
      },
      {
        tag: "Changed",
        text: "Harness² learning is off by default and does not promote lessons automatically.",
      },
      {
        tag: "Changed",
        text: "Optional answer checks and suggestions use the configured helper model and count toward its usage.",
      },
      {
        tag: "Changed",
        text: "YCoding negotiates MCP 2026-07-28 while retaining support for older servers.",
      },
      {
        tag: "Fixed",
        text: "Grok adapts tool parameter schemas for xAI compatibility without weakening local tool validation.",
      },
      {
        tag: "Fixed",
        text: "Grok sign-in shows the verification link and code when xAI directs you to its accounts page.",
      },
      {
        tag: "Fixed",
        text: "Grok sign-in distinguishes connection failures, HTTP errors, incomplete replies and untrusted links.",
      },
      {
        tag: "Fixed",
        text: "Grok requests time out when the provider stops making progress.",
      },
      {
        tag: "Fixed",
        text: "Grok 4.7 stays visible when optional model descriptions are unavailable.",
      },
      {
        tag: "Fixed",
        text: "Saved Grok selections show the model version without repeating the provider name.",
      },
      {
        tag: "Fixed",
        text: "Desktop refuses incomplete release listings instead of offering an older update.",
      },
      {
        tag: "Fixed",
        text: "Project updates preserve earlier provider messages and reasoning so later steps can reuse the same prompt prefix.",
      },
      {
        tag: "Fixed",
        text: "Grok handles numeric strings and changing reasoning item IDs without treating validation errors as malformed replies.",
      },
      {
        tag: "Fixed",
        text: "The picker keeps the highlighted provider when models refresh.",
      },
      {
        tag: "Fixed",
        text: "Queued messages, drafts, pending answers and reading positions survive reconnects more reliably.",
      },
      {
        tag: "Fixed",
        text: "Retrying a deletion after losing the reply targets only the original Session family.",
      },
      {
        tag: "Fixed",
        text: "Long previews keep final answers separate from tool output and private reasoning.",
      },
      {
        tag: "Fixed",
        text: "Undo and Copy last follow conversation order, and quoted tool calls remain text.",
      },
      {
        tag: "Fixed",
        text: "Session history searches reuse matching results and report when a reading limit stopped the search.",
      },
      {
        tag: "Fixed",
        text: "Changes includes finished subagents and excludes stopped or failed runs.",
      },
      {
        tag: "Fixed",
        text: "Missing prices and cache counts are distinguished from measured zeroes, including after retries.",
      },
      {
        tag: "Fixed",
        text: "Usage reports show loading instead of premature zeroes and find the busiest hour across the selected period.",
      },
      {
        tag: "Fixed",
        text: "Interaction stops late confirmations after cancellation and no longer mistakes every window prompt for a takeover.",
      },
      {
        tag: "Fixed",
        text: "Voice checks microphone access again and reports an unavailable speaker instead of silently switching devices.",
      },
      {
        tag: "Fixed",
        text: "A late voice correction cannot affect your next task.",
      },
      {
        tag: "Fixed",
        text: "Meeting retries preserve transcripts, and repeated handoffs reopen the linked Session instead of duplicating work.",
      },
      {
        tag: "Fixed",
        text: "Subagents no longer stop after one hour unless you set that deadline.",
      },
      {
        tag: "Fixed",
        text: "Connector calls stop before sending arguments when you revoke access.",
      },
      {
        tag: "Fixed",
        text: "Recall restores matching entries without duplicates and handles exact tags and short follow-ups.",
      },
    ],
  },
  {
    version: "0.5.0-alpha.9",
    date: "2027-01-02",
    title: "Pre-release: Grok access checks and Desktop deletion on Apple Silicon",
    tags: ["Added", "Changed", "Fixed"],
    changes: [
      {
        tag: "Added",
        text: "The terminal shows a delayed response notice when a Grok request takes longer than expected.",
      },
      {
        tag: "Changed",
        text: "Grok sign-in and inference require verified YCoding registration and subscription-only access, which this build cannot confirm.",
      },
      {
        tag: "Fixed",
        text: "Grok 4.7 appears by name without a repeated provider prefix, while saved model IDs stay unchanged.",
      },
      {
        tag: "Fixed",
        text: "Desktop leaves the conversation immediately on deletion and keeps it hidden while checking an uncertain result.",
      },
      {
        tag: "Fixed",
        text: "Voice checks microphone access again before opening the audio device on macOS.",
      },
      {
        tag: "Fixed",
        text: "Grok accepts whole token counts reported as decimal strings without treating missing counts as zero.",
      },
    ],
  },
  {
    version: "0.5.0-alpha.8",
    date: "2027-01-01",
    title: "Pre-release: Grok subscriptions and reasoning controls on Apple Silicon",
    tags: ["Added", "Changed", "Fixed"],
    changes: [
      {
        tag: "Added",
        text: "Connect a Grok subscription with a device code and choose models available to your account.",
      },
      {
        tag: "Added",
        text: "Grok 4.7 offers low, medium, high and xhigh reasoning effort in the model picker.",
      },
      {
        tag: "Added",
        text: "Eligible subscriptions can generate images and videos and reopen saved results.",
      },
      {
        tag: "Changed",
        text: "Antigravity ACP uses the local agy sign-in. YCoding no longer offers a separate Antigravity OAuth connection.",
      },
      {
        tag: "Changed",
        text: "The model.list API reports the variants available to each connected profile.",
      },
      {
        tag: "Fixed",
        text: "Grok handles streaming replies with numeric fields encoded as strings and reasoning updates with different item IDs.",
      },
      {
        tag: "Fixed",
        text: "Grok request validation errors no longer appear as malformed model replies that trigger repeated attempts.",
      },
      {
        tag: "Fixed",
        text: "The model list discovers Grok models when Grok is the only connected subscription.",
      },
      {
        tag: "Fixed",
        text: "Desktop can permanently delete a Session after confirmation.",
      },
    ],
  },
  {
    version: "0.5.0-alpha.7",
    date: "2027-01-01",
    title: "Pre-release: Team controls, full-width Chat and history fixes on Apple Silicon",
    tags: ["Added", "Changed", "Fixed"],
    changes: [
      {
        tag: "Added",
        text: "Press T for Team & shells, R for Running, comma for Voice & audio and Shift+I for microphone input.",
      },
      {
        tag: "Added",
        text: "Pause, resume, steer or retry eligible direct child runs in terminal Team & shells; Stop defaults to Keep task.",
      },
      {
        tag: "Changed",
        text: "Terminal Chat transcripts use the full pane width without moving the composer.",
      },
      {
        tag: "Changed",
        text: "The terminal footer shows separate running subagent, shell and waiting counts.",
      },
      {
        tag: "Changed",
        text: "Returning to a cached Session shows refreshing counts until a fresh shell list settles.",
      },
      {
        tag: "Changed",
        text: "Desktop keeps paused child tasks in the Active inventory and Running groups without turning them into blockers.",
      },
      {
        tag: "Changed",
        text: "Terminal Usage shows loading before its first quota reply and displays provider windows without waiting for accounting.",
      },
      {
        tag: "Changed",
        text: "The macOS Interaction helper stays in the background until needed and takes keyboard focus only when you click a field.",
      },
      {
        tag: "Changed",
        text: "The macOS Desktop Dock icon uses the mint pixel Y from the Desktop header on a rounded tile.",
      },
      {
        tag: "Fixed",
        text: "Session history lookups no longer fail with a changed-history error during ordinary reads across recorded traces.",
      },
      {
        tag: "Fixed",
        text: "Recorded history search details use one layout, show when a search limit stopped reading and never start another lookup.",
      },
      {
        tag: "Fixed",
        text: "The Provider registry keeps the highlighted provider selected when catalog updates arrive, including Antigravity ACP.",
      },
      {
        tag: "Fixed",
        text: "The terminal light theme no longer shows dark background patches in Running, Activity and stacked Team views.",
      },
    ],
  },
  {
    version: "0.5.0-alpha.6",
    date: "2026-12-31",
    title: "Pre-release: Session tools, Recall and feature usage on Apple Silicon",
    tags: ["Added", "Changed", "Fixed"],
    changes: [
      {
        tag: "Added",
        text: "Open Team & shells in the terminal and choose Remove finished agents to review exactly which agents will be removed.",
      },
      {
        tag: "Added",
        text: "Inspect a recorded step, its tools and their results without leaving the terminal conversation.",
      },
      {
        tag: "Added",
        text: "Compare feature activity and verified outcomes in Usage on Desktop and in the terminal.",
      },
      {
        tag: "Added",
        text: "See requests by provider for the selected period in Desktop’s Monthly report.",
      },
      {
        tag: "Added",
        text: "Review meeting acceptance criteria alongside project evidence and send selected work to a Session.",
      },
      {
        tag: "Added",
        text: "Preview a Harness² trial and inspect its evidence or revert a revision from the command line.",
      },
      {
        tag: "Changed",
        text: "Cue & Recall shows the matching passage and explains why a source was selected or left out.",
      },
      {
        tag: "Changed",
        text: "Harness² learning is off by default, and lessons and trial results are not promoted automatically.",
      },
      {
        tag: "Changed",
        text: "The terminal opens recent Sessions for the current workspace and keeps the conversation visible beside its inspector on wider screens.",
      },
      {
        tag: "Changed",
        text: "Desktop groups active Sessions and pending decisions by workspace and keeps their actions close to the conversation.",
      },
      {
        tag: "Fixed",
        text: "Repeating a Session history search reuses matching results instead of scanning the same messages again.",
      },
      {
        tag: "Fixed",
        text: "Returning to a Session restores eligible Recall entries without adding a second copy.",
      },
      {
        tag: "Fixed",
        text: "Terminal diagnostics keep values aligned while new monitoring samples arrive.",
      },
      {
        tag: "Fixed",
        text: "Desktop finds the busiest hour across the entire selected period, even when it falls outside the visible chart.",
      },
      {
        tag: "Fixed",
        text: "Desktop no longer shows zero requests while Hourly or Monthly reports are loading.",
      },
      {
        tag: "Fixed",
        text: "Desktop keeps the activity indicator clear of the view tabs while reconnecting in a narrow window.",
      },
      {
        tag: "Fixed",
        text: "Tool status and Inspect no longer overlap in narrow Desktop conversations.",
      },
    ],
  },
  {
    version: "0.5.0-alpha.5",
    date: "2026-12-30",
    title: "Pre-release: MCP skills and background Mac controls on Apple Silicon",
    tags: ["Added", "Changed", "Fixed"],
    changes: [
      {
        tag: "Added",
        text: "Load an MCP skill by server name and full SKILL.md URI, even when the skill isn’t listed.",
      },
      {
        tag: "Added",
        text: "Ask Interaction to open a supported Mac app in the background without switching away from your work.",
      },
      {
        tag: "Added",
        text: "Use the floating microphone to steer an active or paused Mac task without starting Voice Chat.",
      },
      {
        tag: "Changed",
        text: "YCoding negotiates MCP 2026-07-28 with newer servers and still connects to older servers.",
      },
      {
        tag: "Changed",
        text: "Interaction reads more labels and controls in covered windows and distinguishes read-only text from available actions.",
      },
      {
        tag: "Fixed",
        text: "The terminal shows the app and action instead of “[object Object]” for Interaction requests.",
      },
      {
        tag: "Fixed",
        text: "A Mac window that needs attention no longer reports that you took over.",
      },
      {
        tag: "Fixed",
        text: "Stopping Interaction prevents a late confirmation from acting on the window.",
      },
    ],
  },
  {
    version: "0.5.0-alpha.4",
    date: "2026-12-30",
    title: "Pre-release: Engineering Meetings and longer subagent tasks on Apple Silicon",
    tags: ["Added", "Changed", "Fixed"],
    changes: [
      {
        tag: "Added",
        text: "Ask private questions in Meetings and compare Thai and English transcript excerpts with specific lines of code or tests.",
      },
      {
        tag: "Added",
        text: "Import recordings from a configured YMinutes server and preview frames or audio clips at the cited moments.",
      },
      {
        tag: "Added",
        text: "Review acceptance criteria and draft a linked Session before deciding whether to start implementation.",
      },
      {
        tag: "Added",
        text: "See the changes and test results from that Session alongside the finding.",
      },
      {
        tag: "Changed",
        text: "Correcting a transcript keeps the original wording and flags affected findings for review.",
      },
      {
        tag: "Changed",
        text: "Previous work stays accessible without counting as proof for a revised finding.",
      },
      {
        tag: "Fixed",
        text: "Subagents no longer stop after one hour unless you set that deadline.",
      },
      {
        tag: "Fixed",
        text: "Desktop shows which voice is playing during a preview without changing your saved choice.",
      },
      {
        tag: "Fixed",
        text: "Repeated handoffs after a reconnect open the linked Session instead of starting duplicate work.",
      },
    ],
  },
  {
    version: "0.5.0-alpha.3",
    date: "2026-12-29",
    title: "Pre-release: Voice Chat and fewer repeat prompts on Apple Silicon",
    tags: ["Added", "Changed", "Fixed"],
    changes: [
      {
        tag: "Added",
        text: "Say “Steer current turn” in GPT-Live Voice Chat to correct a running task without starting another one.",
      },
      {
        tag: "Changed",
        text: "Interaction connects to the requested Mac window without a second YCoding prompt for the window or each routine action.",
      },
      {
        tag: "Changed",
        text: "Approve all covers the same shell command with different arguments or flags in the same Session family.",
      },
      {
        tag: "Fixed",
        text: "Voice Chat reports when your selected Mac speaker is unavailable instead of playing through another device.",
      },
      {
        tag: "Fixed",
        text: "A late voice correction can’t change the next task.",
      },
      {
        tag: "Fixed",
        text: "Approve all now settles matching pending requests without approving a different command.",
      },
      {
        tag: "Fixed",
        text: "A new deny rule blocks a command even if you approved it earlier.",
      },
    ],
  },
  {
    version: "0.5.0-alpha.2",
    date: "2026-12-29",
    title: "Pre-release: Terminal navigation and long replies on Apple Silicon",
    tags: ["Added", "Changed", "Fixed"],
    changes: [
      {
        tag: "Added",
        text: "Press F2 or Ctrl+P to find a terminal screen by name, group or ID.",
      },
      {
        tag: "Added",
        text: "Use Ctrl+X then / to search commands without replacing your draft.",
      },
      {
        tag: "Changed",
        text: "F3 opens Chat, F4 opens Board and F5 opens Timeline for the same Session.",
      },
      {
        tag: "Changed",
        text: "Press F6 to open Meetings without starting a recording.",
      },
      {
        tag: "Changed",
        text: "Escape closes the top layer or leaves the editor before it can interrupt foreground work.",
      },
      {
        tag: "Changed",
        text: "To roll back, restore your previous programs and their matching pre-upgrade backup together.",
      },
      {
        tag: "Fixed",
        text: "Undo and Copy last now follow the order of messages in the conversation.",
      },
      {
        tag: "Fixed",
        text: "Opening a chat keeps your Home draft, pasted text and attachments separate.",
      },
      {
        tag: "Fixed",
        text: "Returning from Find restores the cursor and keeps the selected result in view.",
      },
      {
        tag: "Fixed",
        text: "Opening a pending decision from command search no longer selects a response for you.",
      },
      {
        tag: "Fixed",
        text: "Removing a Session closes it immediately and keeps it in Removed, separate from Archived.",
      },
      {
        tag: "Fixed",
        text: "Deleting a Session hides its descendants while confirmation is pending and keeps their drafts if the request fails.",
      },
      {
        tag: "Fixed",
        text: "An older update no longer moves a restored Session back to Archived.",
      },
      {
        tag: "Fixed",
        text: "Refreshing a Project cancels an outdated confirmation instead of applying it to another member.",
      },
      {
        tag: "Fixed",
        text: "Long reply previews keep the final answer separate from tool output.",
      },
      {
        tag: "Fixed",
        text: "Reading or searching long replies no longer includes private reasoning in the answer.",
      },
      {
        tag: "Fixed",
        text: "The Mac app no longer offers interactive controls from an incomplete reply preview.",
      },
      {
        tag: "Fixed",
        text: "If a reply contains only an unrequested period or ellipsis, YCoding asks once for an answer without repeating actions.",
      },
    ],
  },
  {
    version: "0.5.0-alpha.1",
    date: "2026-12-28",
    title: "Pre-release: Session history and cache reporting for macOS on Apple Silicon",
    tags: ["Added", "Changed", "Fixed"],
    changes: [
      {
        tag: "Added",
        text: "Open Guided tour in the Mac app’s Screen index to explore the controls without starting a task.",
      },
      {
        tag: "Added",
        text: "In Focus, scroll up at the top or press Page Up to read earlier messages without losing your place.",
      },
      {
        tag: "Added",
        text: "Choose Jump to live to return to the latest reply.",
      },
      {
        tag: "Changed",
        text: "This is the first release to use the new Usage data format.",
      },
      {
        tag: "Changed",
        text: "Before upgrading, quit YCoding, run `ycoding service stop` and back up the closed store and the old programs together.",
      },
      {
        tag: "Changed",
        text: "Never open the upgraded store with an older version.",
      },
      {
        tag: "Changed",
        text: "To go back, restore the old programs and their matching pre-upgrade backup together.",
      },
      {
        tag: "Changed",
        text: "To update an existing installation, run `ycoding update --version 0.5.0-alpha.1`.",
      },
      {
        tag: "Changed",
        text: "Remove from workspace moves a Session to Removed, where you can restore it.",
      },
      {
        tag: "Changed",
        text: "Archive moves a Session to Archived, where Restore brings it back.",
      },
      {
        tag: "Changed",
        text: "Delete permanently removes the Session and its descendants and cannot be undone.",
      },
      {
        tag: "Changed",
        text: "The direct Claude Code connection now uses Claude Code 2.1.358 by default.",
      },
      {
        tag: "Fixed",
        text: "Sessions you open with Load more stay visible when the sidebar refreshes.",
      },
      {
        tag: "Fixed",
        text: "The sidebar and switcher remember your place separately for each filter until you change the search.",
      },
      {
        tag: "Fixed",
        text: "If older messages fail to load in Focus, scroll up at the top to retry.",
      },
      {
        tag: "Fixed",
        text: "Retrying a deletion after a lost reply affects only the original Session and its descendants.",
      },
      {
        tag: "Fixed",
        text: "The Mac app saves screen checks separately for each signed-in account and paired Mac.",
      },
      {
        tag: "Fixed",
        text: "Changes shows edits by this Session and finished subagents; edits by stopped or failed subagents are not listed there.",
      },
      {
        tag: "Fixed",
        text: "Terminal activity updates leave your draft and reading position in place.",
      },
      {
        tag: "Fixed",
        text: "The terminal tells you when tasks, subagents or commands are missing and how to refresh the list.",
      },
      {
        tag: "Fixed",
        text: "Short follow-ups can use the previous task to find relevant repository notes.",
      },
      {
        tag: "Fixed",
        text: "Recall finds exact tags such as `on-call` even when other notes use similar words.",
      },
      {
        tag: "Fixed",
        text: "Replies keep requested JSON and literal examples without including accidental tool transcripts.",
      },
      {
        tag: "Fixed",
        text: "Quoted tool calls stay in the reply instead of running as commands.",
      },
      {
        tag: "Fixed",
        text: "YCoding checks claims about publishing a release instead of treating a successful build as proof.",
      },
      {
        tag: "Fixed",
        text: "OpenAI follow-ups keep earlier instructions and tool results in order when new context arrives.",
      },
      {
        tag: "Fixed",
        text: "Haiku 5.5 keeps your selected effort level on direct Claude Code requests.",
      },
      {
        tag: "Fixed",
        text: "Usage distinguishes missing cache reads and writes from a reported zero, including after retries.",
      },
      {
        tag: "Fixed",
        text: "Cache hit percentages use only matching input counts and flag incomplete reports.",
      },
      {
        tag: "Fixed",
        text: "Usage shows partial cache counts even when the provider omits the token total.",
      },
      {
        tag: "Fixed",
        text: "An unpriced retry leaves the cost estimate marked incomplete.",
      },
      {
        tag: "Fixed",
        text: "The terminal clears a subagent’s previous cache percentage when the next reading is missing.",
      },
    ],
  },
  {
    version: "0.4.3-alpha.3",
    date: "2026-12-27",
    title: "Pre-release: Apple Silicon and Linux x64, command filters and team views",
    tags: ["Added", "Changed", "Fixed"],
    changes: [
      {
        tag: "Added",
        text: "Open the Swarm board to see who owns each task, then press `t` for the team tree.",
      },
      {
        tag: "Added",
        text: "Filter running and finished commands with `f` and inspect their project, machine and owner.",
      },
      {
        tag: "Added",
        text: "Choose separate terminal alerts for input, completion and failure, with optional Glass or Felt sounds.",
      },
      {
        tag: "Added",
        text: "On Mac, choose whether notifications include the Session title and which sound they play.",
      },
      {
        tag: "Changed",
        text: "Back up your data before upgrading and keep older versions away from the upgraded store.",
      },
      {
        tag: "Changed",
        text: "Command counts show a lower bound when the terminal cannot read the full list.",
      },
      {
        tag: "Changed",
        text: "Memory and tool suggestions keep their usual order until later use shows an improvement.",
      },
      {
        tag: "Fixed",
        text: "The terminal keeps the previous command list visible when a background refresh fails.",
      },
      {
        tag: "Fixed",
        text: "Voice & audio opens voice settings instead of meeting defaults.",
      },
      {
        tag: "Fixed",
        text: "Turning off Add Meet link prevents a hidden draft from joining a call.",
      },
      {
        tag: "Fixed",
        text: "Meetings started in chat appear in the meeting list, and Retry keeps the original transcript.",
      },
      {
        tag: "Fixed",
        text: "On Mac, pending answers survive reconnection, and failed form submissions explain which field needs attention.",
      },
      {
        tag: "Fixed",
        text: "On Mac, a new chat uses the selected folder and explains when that folder is missing.",
      },
      {
        tag: "Fixed",
        text: "The Mac app lists edits by finished subagents; edits by stopped or failed subagents are not listed there.",
      },
      {
        tag: "Fixed",
        text: "Usage distinguishes missing cache information from a reported zero.",
      },
      {
        tag: "Fixed",
        text: "Connector calls stop before sending arguments when you revoke their access.",
      },
      {
        tag: "Fixed",
        text: "YCoding checks file and test results before accepting a completion claim.",
      },
    ],
  },
  {
    version: "0.4.3-alpha.2",
    date: "2026-12-26",
    title: "Pre-release: YCoding for Ubuntu x64",
    tags: ["Added", "Changed", "Fixed"],
    changes: [
      {
        tag: "Added",
        text: "The terminal, runtime and Chrome host run on Linux x64 with AVX and glibc 2.38 or newer.",
      },
      {
        tag: "Added",
        text: "You can search, copy and export a long conversation after a summary shortens what the model reads.",
      },
      {
        tag: "Added",
        text: "An MCP server can request information through a form in the Session that called it.",
      },
      {
        tag: "Added",
        text: "Open a Project or Session to see who owns each running command and how long it has run.",
      },
      {
        tag: "Added",
        text: "You can reopen and rename a recorded meeting from its history without opening a coding Session.",
      },
      {
        tag: "Changed",
        text: "The terminal starts summarizing long conversations in the background so you can continue working.",
      },
      {
        tag: "Changed",
        text: "Press Ctrl+X then Q to quit the terminal, or press Ctrl+C twice within two seconds.",
      },
      {
        tag: "Changed",
        text: "Optional suggestions and answer checks use your configured helper model and count towards its usage.",
      },
      {
        tag: "Changed",
        text: "The Session changes view lists completed subagents; edits by stopped or failed subagents are not listed there.",
      },
      {
        tag: "Fixed",
        text: "Usage distinguishes missing prices from a measured cost of zero.",
      },
      {
        tag: "Fixed",
        text: "Queued messages retain their order when you reconnect during a reply.",
      },
      {
        tag: "Fixed",
        text: "Project updates preserve the earlier conversation so providers can reuse more of their prompt cache.",
      },
      {
        tag: "Fixed",
        text: "ChatGPT connector calls check for lost access before sending arguments.",
      },
      {
        tag: "Fixed",
        text: "The installer refuses to replace this alpha with a release that cannot read its data.",
      },
    ],
  },
  {
    version: "0.4.3-alpha.1",
    date: "2026-12-26",
    title: "Pre-release: prompt cache in Projects",
    tags: ["Fixed"],
    changes: [
      {
        tag: "Fixed",
        text: "In a Project, a Master, supervisor or member took Project information it had already sent out of its place, or removed it, when something changed. Everything after that place then missed the provider's prompt cache. What was sent now stays where it was, and a change is added after it.",
      },
      {
        tag: "Fixed",
        text: "In a Project, with a provider that doesn't store the model's reasoning, such as Codex, earlier reasoning was left out of a step that carried Project information. It is now sent the same way every step.",
      },
      {
        tag: "Changed",
        text: "Known problem: Only Sessions that belong to a Project are affected by this repair. Outside a Project, the prompt cache behaves as in 0.4.6.",
      },
      {
        tag: "Changed",
        text: "Known problem: How much quota this saves is not measured.",
      },
      {
        tag: "Changed",
        text: "Known problem: The first step of a Project Session after you install or go back can miss the cache once.",
      },
      {
        tag: "Changed",
        text: "Known problem: The known problems of 0.4.6 remain.",
      },
      {
        tag: "Changed",
        text: "Not tested in this release: No real provider account or paid request was used. The cache results come from a simulated provider and compare what YCoding sends from one step to the next; a provider's own cache hits were not measured.",
      },
      {
        tag: "Changed",
        text: "Not tested in this release: The Claude Agent and Antigravity ACP routes build their own requests, so what they send could not be checked.",
      },
      {
        tag: "Changed",
        text: "Not tested in this release: The Codex reasoning repair has no test of its own that fails on 0.4.6.",
      },
      {
        tag: "Changed",
        text: "Not tested in this release: The Mac app window was not opened, and the terminal, Mac and Web pages were not gone through; their source is that of 0.4.6.",
      },
    ],
  },
  {
    version: "0.4.6",
    date: "2026-12-24",
    title: "Pre-release: starting after a very large message, ChatGPT connectors and config update",
    tags: ["Added", "Changed", "Fixed"],
    changes: [
      {
        tag: "Added",
        text: "`ycoding config update` brings the prompts, agents and commands in `~/.ycoding/config` to the versions shipped with this release (macOS and Linux). `ycoding config update --check` only lists what would change, and `ycoding config restore` puts the previous files back.",
      },
      {
        tag: "Added",
        text: "21 commands now ship with YCoding: `/dev:…`, `/ui:…` and `/learn`. A new setup gets them; if you are upgrading, `ycoding config update` adds them.",
      },
      {
        tag: "Changed",
        text: "A message is now saved at no more than 128 MiB, about 64 million characters; a larger one is shortened when it is saved.",
      },
      {
        tag: "Changed",
        text: "A diff larger than 2 MiB is left out of an edit's stored result, as for a written file; the path and line counts stay. One `patch` call keeps at most 16 MiB of diffs. Undo still works for such a change.",
      },
      {
        tag: "Changed",
        text: "The shipped roles and prompts are updated. If you are upgrading, you don't get the new texts until you ask: run `ycoding config update --check` to see the list, then `ycoding config update`.",
      },
      {
        tag: "Changed",
        text: "`ycoding config update` replaces the text of shipped roles and prompts, including your edits to that text, and replaces shipped commands. It keeps the settings at the top of each role and prompt file, the `agent`, `model` and `subtask` of each command, and your own agent under a built-in name without `builtin_role: true`.",
      },
      {
        tag: "Changed",
        text: "It never touches `ycoding.jsonc`, `cli.json`, `tui.json`, guardrails, skills, plugins, `AGENTS.md`, credentials or files YCoding does not ship. It first backs up the files it changes to `~/.ycoding/config/.backups/`; the 10 newest backups are kept, and older ones only if they hold files you had edited.",
      },
      {
        tag: "Changed",
        text: "Starting YCoding no longer rewrites, moves or archives files in your config folder. It only adds mandatory files that are missing.",
      },
      {
        tag: "Changed",
        text: "From this release on, `ycoding update` tells you when the shipped texts differ from yours. The update from 0.4.5 does not.",
      },
      {
        tag: "Changed",
        text: "ChatGPT connector calls and Library uploads no longer ask for permission by default, like the tools of other MCP servers. Your own `ask` or `deny` rules still win, and guardrails still check every call.",
      },
      {
        tag: "Changed",
        text: "To be asked again, add `{ \"action\": \"chatgpt_*\", \"resource\": \"*\", \"effect\": \"ask\" }` to `permissions` in your configuration.",
      },
      {
        tag: "Fixed",
        text: "Every version before 0.4.6 can stop starting on one stored message of about 64 million characters or more: you saw `managed runtime startup failed`, with `interrupted steps` from the service. No data is lost. If you are stuck now, run exactly `ycoding update --version 0.4.6`. Then start `ycoding` again: 0.4.6 stops the failed old service by itself. If you still see the old failure, run `ycoding service restart`.",
      },
      {
        tag: "Fixed",
        text: "The terminal header no longer shows \"timed out\" for background refreshes or for the open Session's own refresh; it keeps the last data, retries quietly and asks for running commands with a single request.",
      },
      {
        tag: "Fixed",
        text: "When the installed service is slow to answer right at the start, for example the first time after an update, the terminal now waits up to 60 seconds; before, it gave up after 8 seconds with an error (\"the sibling runtime did not report its paths\").",
      },
      {
        tag: "Fixed",
        text: "YCoding now opens whatever is stored. A message that is too large appears shortened, with the note `[YCoding left out N MB here: this message was too large to keep]`: long text keeps its beginning, and an image or file is left out whole. Opening it rewrites nothing; the original stays stored until that message is next saved, and the shortened version then replaces it.",
      },
      {
        tag: "Fixed",
        text: "A message that can't be read is named, and the rest of its Session is shown. It is not deleted, and YCoding tries it again at the next start.",
      },
      {
        tag: "Fixed",
        text: "A settings file that can't be read, or that refers to a missing file, is left out and named instead of stopping the start. Until you fix it, YCoding asks before every action, reading files included, in every mode; deny rules from files that can be read stay. 0.4.5 dropped such a file together with its deny rules when the JSON was invalid.",
      },
      {
        tag: "Fixed",
        text: "If your saved Sessions can't be opened, `ycoding` opens a repair Session instead of ending with an error. It says why, changes nothing of yours and isn't kept. It tries your settings first, then built-in ones. It is sandboxed, so a command that changes your real YCoding, such as `ycoding update` or `ycoding service start`, needs your approval to run outside the sandbox, or you switch the sandbox off with `/sandbox`. With a named `--server` or a saved machine you get no repair Session; you see its error. If another YCoding is using them, you still get the error. `ycoding api`, `mcp`, `decision` and `remote`, and `ycoding service start`, `restart` and `status`, still end with the error and add \"Run ycoding in a terminal to repair it.\"; the Mac app still says that its backend couldn't start, so run `ycoding` in a terminal then.",
      },
      {
        tag: "Fixed",
        text: "Stopping, restarting or updating could take 60 seconds when a client had just disconnected, as in 0.4.4 and 0.4.5. It no longer waits for that.",
      },
      {
        tag: "Fixed",
        text: "A service that failed to start kept running, so every later start only repeated the old error, even after its cause was gone. `ycoding` now replaces it, once per start.",
      },
      {
        tag: "Fixed",
        text: "With a very large stored message, stopping YCoding could end with an error. It no longer does.",
      },
      {
        tag: "Fixed",
        text: "A settings file that is a dead link, a folder or not readable for you, and a global one that links to itself, no longer stops YCoding from starting: it is named and left out, and saving a setting never replaces it.",
      },
      {
        tag: "Fixed",
        text: "A subagent whose last reply can't be read is now reported as lost; before, nobody was told.",
      },
      {
        tag: "Fixed",
        text: "One unreadable record no longer stops the usage totals from updating.",
      },
      {
        tag: "Fixed",
        text: "When the stored sign-ins couldn't be read, Usage refreshed again and again without stopping. It now shows the failure and tries again after 60 seconds or when you refresh.",
      },
      {
        tag: "Fixed",
        text: "ChatGPT connectors work: their tools are found through the normal tool search, the assistant knows which are connected, one that fails no longer hides the rest, and plugin search answers in pages of 20.",
      },
      {
        tag: "Fixed",
        text: "In Chrome live control, Resume works again after you pause from the Web. After updating, select Reload for the YCoding extension in `chrome://extensions`.",
      },
      {
        tag: "Fixed",
        text: "In the terminal, the Timeline says when the context was compacted.",
      },
      {
        tag: "Fixed",
        text: "A file link written as `./name` opens the file instead of showing Access denied.",
      },
      {
        tag: "Fixed",
        text: "A memory search filtered by type or tag no longer returns entries outside the filter.",
      },
      {
        tag: "Fixed",
        text: "In the terminal's Usage report, a task's details show its duration.",
      },
      {
        tag: "Fixed",
        text: "Stopping or restarting the service shortly after a start no longer takes up to a minute while old usage data is cleared.",
      },
      {
        tag: "Changed",
        text: "Known problem: `ycoding api session.log` ends before the last event on a Session with a very large message (3 MB in our test), as in 0.4.5.",
      },
      {
        tag: "Changed",
        text: "Known problem: If the service doesn't answer for 5 seconds, the terminal reconnects. A stop you pressed at exactly that moment may then be refused: Esc until the current run ends, stopping that shell until you reopen the terminal. Reopening the terminal clears both. Your prompts, approvals and command output are kept. 0.4.5 does this too; the fix is planned for the next version.",
      },
      {
        tag: "Changed",
        text: "Known problem: In the terminal, while a full disk holds a message back, it is still labelled `Steering the running turn`, although nothing is running.",
      },
      {
        tag: "Changed",
        text: "Known problem: In the terminal, Ctrl+C doesn't quit the app although Help lists it, and `ctrl+x q` doesn't quit inside a Session.",
      },
      {
        tag: "Changed",
        text: "Known problem: In the terminal, if joining a Google Meet from a link fails, the Meeting chat doesn't say so. `/meetings` shows only `Outcome unknown · check the room before acting again`, without the reason. Nothing claims you joined.",
      },
      {
        tag: "Changed",
        text: "Known problem: In the terminal, if no answer to your choice on a permission request arrives within 5 seconds, it says `The earlier decision was not recorded. Choose again.` and the request stays open. Nothing is allowed by it.",
      },
      {
        tag: "Changed",
        text: "Known problem: In Desktop, `Manage` on a Session that isn't selected opens with an empty title box. Select the Session first.",
      },
      {
        tag: "Changed",
        text: "Known problem: The redesign isn't finished: on Web, Mac and in the terminal most pages still look different from the planned design (of those compared, 84 of 94 on the Web, 58 of 69 on the Mac and 49 of 49 in the terminal).",
      },
      {
        tag: "Changed",
        text: "Known problem: On one Mac running 0.4.3, the service stopped at 14:53, 16:50 and 20:17 local time on 23 December. The causes are not known. One way to stop 0.4.3 was found: a Git worktree folder is deleted but still listed while another project is slow to open. That stopped 0.4.3 in 2 of 2 tries and 0.4.4 in none of 2. It is not proven that the three stops had this cause.",
      },
      {
        tag: "Changed",
        text: "Known problem: MCP servers can't ask you for input. YCoding answers such a request with an error.",
      },
      {
        tag: "Changed",
        text: "Known problem: A local MCP server that exits right after starting can stay `Connecting` for about 28 seconds and then report a timeout, instead of failing at once. Wait for the timeout, then check the server's command. A related fix is included, but it is not shown to cure this.",
      },
      {
        tag: "Changed",
        text: "Known problem: If saving goes on without a break for 2 seconds, the incident list on Usage can still say `timed out`. Retry loads it.",
      },
      {
        tag: "Changed",
        text: "Known problem: If you run `git init` during a Session, changes made before the service next restarts can't be undone.",
      },
      {
        tag: "Changed",
        text: "Known problem: In the Mac app, a refused form answer does not say which field is wrong.",
      },
      {
        tag: "Changed",
        text: "Known problem: In the Mac app, a link to a bare file name such as `release-note.md` shows as plain text. Written as `./release-note.md` or with a folder, such as `docs/release-note.md`, it works.",
      },
      {
        tag: "Changed",
        text: "Known problem: In the Mac app, quitting loses a message that is still waiting to be sent.",
      },
      {
        tag: "Changed",
        text: "Known problem: `ycoding-runtime harness restore` counts the files it kept as restored.",
      },
      {
        tag: "Changed",
        text: "Known problem: In the terminal, clicking a part in a 3D drawing does nothing; the part list beside it works.",
      },
      {
        tag: "Changed",
        text: "Known problem: A prompt sent to a Session whose agent no longer exists stays pending without an error, as in 0.4.4.",
      },
      {
        tag: "Changed",
        text: "Known problem: After `/compact`, the turns it summarised are no longer shown and you can't scroll back to them, as in 0.4.4. If the summary was made on your computer, a later cleanup also deletes them from YCoding's store.",
      },
      {
        tag: "Changed",
        text: "Known problem: In the Mac app, opening the More tools page from the screen index while another page is open shows no menu, as in 0.4.3; pressing More tools works.",
      },
      {
        tag: "Changed",
        text: "Known problem: Known limit: models with a small context need more room than in 0.4.5, because the shipped instructions are longer. A first short prompt needs about 31,000 tokens of model context in 0.4.5 and about 45,000 in 0.4.6 (both estimates). This affects new installs, and existing ones after `ycoding config update`, because an upgraded install keeps its instruction files until then. A model that is too small gets a clear error.",
      },
      {
        tag: "Changed",
        text: "Known problem: While a turn with 34 pictures of 3.6 MB runs, YCoding can stop answering again and again, for up to 21 seconds at a time (105 seconds in all, within about 7 minutes, in our worst run, on an earlier 0.4.6 build; on a free computer the same test ran without this). It comes back by itself, and the Session opens again after a restart, which it doesn't on 0.4.5. The fix comes in the next version.",
      },
      {
        tag: "Changed",
        text: "Known problem: The terminal lists the running commands of the main chat and its direct subagents, but not those of subagents started by other subagents; 0.4.5 listed them. This only happens with `experimental.subagent_depth` above 1. It will be fixed in the next version.",
      },
      {
        tag: "Changed",
        text: "Not tested in this release: Changing, sending or sharing anything through ChatGPT connectors: only reading was tried.",
      },
      {
        tag: "Changed",
        text: "Not tested in this release: Most core tests were not run again; the last full run was on 0.4.5.",
      },
      {
        tag: "Changed",
        text: "Not tested in this release: The terminal, Mac and Web pages were not gone through one by one again; that was done on 0.4.5.",
      },
      {
        tag: "Changed",
        text: "Not tested in this release: Live meetings and meeting translation: they need meeting capture turned on (`meeting.enable`), a Google or OpenAI API key (translation: Google) and a real call with audio.",
      },
      {
        tag: "Changed",
        text: "Not tested in this release: Live voice and voice input, including listening, speech, mute, persona and sounds: they need a cloud voice account or a Gemini Live or OpenAI Realtime API key, a microphone and someone listening.",
      },
      {
        tag: "Changed",
        text: "Not tested in this release: Mac Live Control where it needs permissions granted or removed in System Settings, overlays on your own screen, or taking over a session that you start with Work with me.",
      },
      {
        tag: "Changed",
        text: "Not tested in this release: Signed-in accounts and devices: provider accounts, Dots with a ChatGPT account, and remote pairing and invitations with an enrolled device.",
      },
      {
        tag: "Changed",
        text: "Not tested in this release: macOS notification permission, file panels, system dialogs, and installing a newer published build from inside the app.",
      },
      {
        tag: "Changed",
        text: "Not tested in this release: A second machine, files of a remote runtime, and a model list that fails to load in the terminal.",
      },
      {
        tag: "Changed",
        text: "Not tested in this release: Keep awake with the lid closed: only closing a real lid proves it.",
      },
      {
        tag: "Changed",
        text: "Not tested in this release: Typing a goal into the Goal field and a name for a new project in the Mac app: the offscreen test app can't enter text there.",
      },
      {
        tag: "Changed",
        text: "Not tested in this release: Agreement with the installed MCP SDK wasn't compared, because that test reads no output.",
      },
    ],
  },
  {
    version: "0.4.5",
    date: "2026-12-24",
    title: "Pre-release: fixes for Undo, a full disk and other 0.4.4 faults",
    tags: ["Changed", "Fixed"],
    changes: [
      {
        tag: "Changed",
        text: "Saving terminal settings no longer reloads your open projects, and the log says why each reload happened.",
      },
      {
        tag: "Changed",
        text: "When the service drops events for a slow listener, its log now says why, once per burst.",
      },
      {
        tag: "Changed",
        text: "Harness²: In a test with a small model, 16 of 20 failures produced a usable lesson. In 10 of 10 cases with that lesson the working command ran at once; without it, in none of 10, because the model gave up. The commands were written for the test, so everyday repositories and larger models have not been measured. An outdated lesson can make the model run an outdated command first.",
      },
      {
        tag: "Fixed",
        text: "A full disk no longer stops the service, also when it is completely full.",
      },
      {
        tag: "Fixed",
        text: "Below 256 MB free, a new message is refused with `Not sent: less than 256 MB free on this disk.` and its text is kept.",
      },
      {
        tag: "Fixed",
        text: "Below 256 MB free, a run that is already going saves its current step, then stops with `Stopped:` and the reason.",
      },
      {
        tag: "Fixed",
        text: "Below 32 MB free, a running turn waits and ends by itself once you free space, and waiting messages then run.",
      },
      {
        tag: "Fixed",
        text: "A message the full disk held back is not lost: free some space, and your next message delivers it first, then itself, each once.",
      },
      {
        tag: "Fixed",
        text: "Undo and Redo no longer delete or overwrite files that no snapshot saved; they keep them and list them.",
      },
      {
        tag: "Fixed",
        text: "Undo no longer deletes or changes files through a folder that became a symbolic link, including files outside your project.",
      },
      {
        tag: "Fixed",
        text: "Undo names a file over 2 MiB that it cannot bring back, instead of saying nothing.",
      },
      {
        tag: "Fixed",
        text: "`ycoding-runtime harness status` and `ycoding-runtime harness restore` work again instead of answering `Unknown argument: harness`.",
      },
      {
        tag: "Fixed",
        text: "Harness² no longer sends the values of environment variables to the model that writes lessons, and learns from commands that start with them.",
      },
      {
        tag: "Fixed",
        text: "The service no longer runs out of event subscriptions after many configuration or folder reloads, which stopped notifications, goal waiting and Dots.",
      },
      {
        tag: "Fixed",
        text: "A Session no longer stops with `Compaction heartbeat is not owned by this lease` after its history was summarized.",
      },
      {
        tag: "Fixed",
        text: "A request that arrives as a command, terminal or extension process ends now gets an answer instead of waiting forever.",
      },
      {
        tag: "Fixed",
        text: "Browser, computer control, MCP and keep-awake requests queued as their helper stops now get an answer.",
      },
      {
        tag: "Fixed",
        text: "Automatic cleanup of old Sessions no longer fails when rebuilding the performance figures takes more than a few seconds.",
      },
      {
        tag: "Fixed",
        text: "Performance figures no longer stop updating when a busy computer keeps changing the history while they are rebuilt.",
      },
      {
        tag: "Fixed",
        text: "`ycoding api` accepts `--param sessionID=<id>` for the Session operations that could not be given a Session.",
      },
      {
        tag: "Fixed",
        text: "In the terminal, a skill picked from `/skills` that has no slash command is written as `$name`, so the prompt invokes it.",
      },
      {
        tag: "Fixed",
        text: "In the terminal, Jump to message from the Board opens that turn, and returning restores the Board.",
      },
      {
        tag: "Fixed",
        text: "In the terminal, dragging an assembly drawing turns it and keeps it open.",
      },
      {
        tag: "Fixed",
        text: "In the terminal, an open Usage report updates itself, so one opened just after a start no longer stays on partial totals.",
      },
      {
        tag: "Fixed",
        text: "In the terminal, the Side chats page shows the chosen chat's newest messages, so a message you send appears there.",
      },
      {
        tag: "Fixed",
        text: "In the Mac app, a refused change, such as an undo or a message on a full disk, shows the service's own reason once instead of `sent no result`, and a refused message goes back into the message box and no longer blocks later messages.",
      },
      {
        tag: "Fixed",
        text: "In the Mac app, Profile & effort shows the default model's values instead of `Model not in catalog`.",
      },
      {
        tag: "Fixed",
        text: "In the Mac app, a meeting page you opened, such as Translation, Sources or Ask, stays open when an ended meeting finishes loading.",
      },
      {
        tag: "Fixed",
        text: "In the Mac app, the recall page no longer says older recalls are still loading and also not listed.",
      },
      {
        tag: "Fixed",
        text: "In the Mac app, VoiceOver no longer loses controls that shared an accessibility ID, as in the goal dialog and the Context panel.",
      },
      {
        tag: "Fixed",
        text: "In the Mac app, Decision history heads each entry with its recorded rules and shows the Session, instead of `Action unrecorded` and `Scope unrecorded` on every entry.",
      },
      {
        tag: "Fixed",
        text: "In the Mac app, selecting a row under Keyboard shortcuts shows `Record shortcut`, `Unbind` and `Use default` right below it, instead of hiding them inside All commands.",
      },
      {
        tag: "Fixed",
        text: "In the Mac app, sign-in shows when it expires as a time.",
      },
      {
        tag: "Fixed",
        text: "In the Mac app, file links and notices work with accessibility tools such as VoiceOver.",
      },
      {
        tag: "Fixed",
        text: "In the Mac app, accessibility tools can read the text of a question.",
      },
      {
        tag: "Fixed",
        text: "In the Mac app, a skill conflict card shows the skill's instructions instead of `Instructions not reported.`",
      },
      {
        tag: "Fixed",
        text: "In the Mac app, settings pages no longer show sections twice, and a wrong link label and hint are corrected.",
      },
      {
        tag: "Fixed",
        text: "In the Mac app, a Session you restore is followed again instead of staying `Archived`.",
      },
      {
        tag: "Fixed",
        text: "In the Mac app, the Providers page has one search box, and the list below follows the `Connected` filter.",
      },
      {
        tag: "Fixed",
        text: "In the Mac app, VoiceOver can read why an undo or a form answer was refused.",
      },
      {
        tag: "Fixed",
        text: "In the Mac app, a panel tab no longer moves into More in a narrow window while work is running.",
      },
      {
        tag: "Fixed",
        text: "In the Mac app, a notice that changes in place shows its new text.",
      },
      {
        tag: "Fixed",
        text: "In the Web app, the Side chats page lists the Session's side chats with the Session panel closed, on a phone too.",
      },
      {
        tag: "Fixed",
        text: "In the Web app's folder picker, a path you type before the folder list has loaded is no longer replaced by the home folder.",
      },
      {
        tag: "Fixed",
        text: "In the Web app's Timeline, you keep your place when a new event arrives.",
      },
      {
        tag: "Fixed",
        text: "In the Web app, Browser targets shows the controlled tab.",
      },
      {
        tag: "Fixed",
        text: "In the Web app, one reply it cannot read no longer cuts the connection.",
      },
      {
        tag: "Fixed",
        text: "In the Web app, a finished subagent shows as finished.",
      },
      {
        tag: "Fixed",
        text: "In the Web app, Remove offers Restore.",
      },
      {
        tag: "Fixed",
        text: "Usage counts guardrail requests that waited for your answer under Escalated. Earlier ones aren't added.",
      },
      {
        tag: "Fixed",
        text: "The incident list on Usage no longer says `timed out` because something was being saved at the same moment.",
      },
      {
        tag: "Fixed",
        text: "In the Web app, incident guidance on Usage loads and clears without an open Session. The hosted Web app needs its next deploy for this, and its relay the new protocol contract.",
      },
      {
        tag: "Fixed",
        text: "With Dots on, a Dots call to a Session that isn't loaded no longer holds up the service.",
      },
      {
        tag: "Fixed",
        text: "Project tool calls and Dots catalog reads no longer hold up other work while they wait.",
      },
      {
        tag: "Fixed",
        text: "With Dots on, a subscribed thread is now told of a waiting request that a burst of activity made it miss.",
      },
      {
        tag: "Fixed",
        text: "In the Web app, the menu on the left of Settings and management pages is left-aligned.",
      },
      {
        tag: "Fixed",
        text: "In the Mac app, the title of an interactive answer no longer breaks after every letter while a saved scenario is open.",
      },
      {
        tag: "Changed",
        text: "Known problem: In the terminal, while a full disk holds a message back, it is still labelled `Steering the running turn`, although nothing is running.",
      },
      {
        tag: "Changed",
        text: "Known problem: In the terminal, Ctrl+C doesn't quit the app although Help lists it, and `ctrl+x q` doesn't quit inside a Session.",
      },
      {
        tag: "Changed",
        text: "Known problem: In the terminal, if joining a Google Meet from a link fails, the Meeting chat doesn't say so. `/meetings` shows only `Outcome unknown · check the room before acting again`, without the reason. Nothing claims you joined.",
      },
      {
        tag: "Changed",
        text: "Known problem: In the terminal, if no answer to your choice on a permission request arrives within 5 seconds, it says `The earlier decision was not recorded. Choose again.` and the request stays open. Nothing is allowed by it.",
      },
      {
        tag: "Changed",
        text: "Known problem: In Desktop, `Manage` on a Session that isn't selected opens with an empty title box. Select the Session first.",
      },
      {
        tag: "Changed",
        text: "Known problem: The redesign isn't finished: on Web, Mac and in the terminal most pages still look different from the planned design (of those compared, 84 of 94 on the Web, 58 of 69 on the Mac and 49 of 49 in the terminal).",
      },
      {
        tag: "Changed",
        text: "Known problem: On one Mac running 0.4.3, the service stopped at 14:53, 16:50 and 20:17 local time on 23 December. The causes are not known. One way to stop 0.4.3 was found: a Git worktree folder is deleted but still listed while another project is slow to open. That stopped 0.4.3 in 2 of 2 tries and 0.4.4 in none of 2. It is not proven that the three stops had this cause.",
      },
      {
        tag: "Changed",
        text: "Known problem: MCP servers can't ask you for input. YCoding answers such a request with an error.",
      },
      {
        tag: "Changed",
        text: "Known problem: A local MCP server that exits right after starting can stay `Connecting` for about 28 seconds and then report a timeout, instead of failing at once. Wait for the timeout, then check the server's command. A related fix is included, but it is not shown to cure this.",
      },
      {
        tag: "Changed",
        text: "Known problem: If saving goes on without a break for 2 seconds, the incident list on Usage can still say `timed out`. Retry loads it.",
      },
      {
        tag: "Changed",
        text: "Known problem: If you run `git init` during a Session, changes made before the service next restarts can't be undone.",
      },
      {
        tag: "Changed",
        text: "Known problem: In the Mac app, a refused form answer does not say which field is wrong.",
      },
      {
        tag: "Changed",
        text: "Known problem: In the Mac app, a link to a bare file name such as `release-note.md` shows as plain text, and one written as `./release-note.md` is refused with Access denied. A path with a folder, such as `docs/release-note.md`, works.",
      },
      {
        tag: "Changed",
        text: "Known problem: ChatGPT connectors show no tools, so the assistant can't use them, as in 0.4.4. If the service you need has its own MCP server, add that server instead.",
      },
      {
        tag: "Changed",
        text: "Known problem: In Chrome live control, Resume does nothing after you pause from the Web. Stop live control and start it again. 0.4.4 has the same code.",
      },
      {
        tag: "Changed",
        text: "Known problem: In the terminal, the Timeline does not say that the context was compacted.",
      },
      {
        tag: "Changed",
        text: "Known problem: A file link written as `./name` shows Access denied. The same path without `./` opens.",
      },
      {
        tag: "Changed",
        text: "Known problem: A memory search filtered by type or tag can return entries outside the filter, as in 0.4.4. Check the type and tags of each result.",
      },
      {
        tag: "Changed",
        text: "Known problem: In the terminal's Usage report, a task's details show no duration.",
      },
      {
        tag: "Changed",
        text: "Known problem: For up to 10 minutes after a start, while old usage data is cleared, stopping or restarting the service can take up to a minute.",
      },
      {
        tag: "Changed",
        text: "Known problem: In the Mac app, quitting loses a message that is still waiting to be sent.",
      },
      {
        tag: "Changed",
        text: "Known problem: `ycoding-runtime harness restore` counts the files it kept as restored.",
      },
      {
        tag: "Changed",
        text: "Known problem: In the terminal, clicking a part in a 3D drawing does nothing; the part list beside it works.",
      },
      {
        tag: "Changed",
        text: "Known problem: A prompt sent to a Session whose agent no longer exists stays pending without an error, as in 0.4.4.",
      },
      {
        tag: "Changed",
        text: "Known problem: After `/compact`, the turns it summarised are no longer shown and you can't scroll back to them, as in 0.4.4. If the summary was made on your computer, a later cleanup also deletes them from YCoding's store.",
      },
      {
        tag: "Changed",
        text: "Known problem: In the Mac app, opening the More tools page from the screen index while another page is open shows no menu, as in 0.4.3; pressing More tools works.",
      },
      {
        tag: "Changed",
        text: "Not tested in this release: The full automated runtime, store, terminal and Mac test suites did not run on this build.",
      },
      {
        tag: "Changed",
        text: "Not tested in this release: Live meetings and meeting translation: they need meeting capture turned on (`meeting.enable`), a Google or OpenAI API key (translation: Google) and a real call with audio.",
      },
      {
        tag: "Changed",
        text: "Not tested in this release: Live voice and voice input, including listening, speech, mute, persona and sounds: they need a cloud voice account or a Gemini Live or OpenAI Realtime API key, a microphone and someone listening.",
      },
      {
        tag: "Changed",
        text: "Not tested in this release: Mac Live Control where it needs permissions granted or removed in System Settings, overlays on your own screen, or taking over a session that you start with Work with me.",
      },
      {
        tag: "Changed",
        text: "Not tested in this release: Signed-in accounts and devices: provider accounts, Dots with a ChatGPT account, and remote pairing and invitations with an enrolled device.",
      },
      {
        tag: "Changed",
        text: "Not tested in this release: macOS notification permission, file panels, system dialogs, and installing a newer published build from inside the app.",
      },
      {
        tag: "Changed",
        text: "Not tested in this release: A second machine, files of a remote runtime, and a model list that fails to load in the terminal.",
      },
      {
        tag: "Changed",
        text: "Not tested in this release: Keep awake with the lid closed: only closing a real lid proves it.",
      },
      {
        tag: "Changed",
        text: "Not tested in this release: Typing a goal into the Goal field and a name for a new project in the Mac app: the offscreen test app can't enter text there.",
      },
    ],
  },
  {
    version: "0.4.4",
    date: "2026-12-23",
    title: "Untested pre-release: fixes for dropped connections, long histories and Undo, and more of the new design",
    tags: ["Added", "Changed", "Fixed"],
    changes: [
      {
        tag: "Added",
        text: "GPT-6.3 Astra and Astra Fast offer a `persistent` variant, as Codex does, unless your ChatGPT account's model list leaves it out: the model keeps working on a long task, by default with a 24-hour deadline renewed every 12 hours. It can run for hours and use much more quota, and is used only when you select it.",
      },
      {
        tag: "Added",
        text: "The terminal opens New chat location, Manage session, Side chats and Set goal as full pages. Side chats has a Message box for the selected chat.",
      },
      {
        tag: "Added",
        text: "Terminal Compare revisions switches between Captured, Working and Branch changes, and between Split and Unified views.",
      },
      {
        tag: "Added",
        text: "Terminal Appearance adds an accent colour and the panel position.",
      },
      {
        tag: "Added",
        text: "Terminal Account & devices lists each registered machine as Online, Offline or Revoked, or says why the list is unknown.",
      },
      {
        tag: "Added",
        text: "Desktop adds full pages for side chats, goals and the other Session tools, with the Session tools listed beside them.",
      },
      {
        tag: "Added",
        text: "Desktop settings show and change the machine's default agent.",
      },
      {
        tag: "Added",
        text: "Usage task rows show how long each task has run and which Session started it.",
      },
      {
        tag: "Added",
        text: "Any Session, subagents included, can set, change, stop and clear its own goal.",
      },
      {
        tag: "Added",
        text: "`ycoding-runtime harness status` shows Harness² lessons, how often matching ones were shown or held back and the failure then returned, the estimated tokens used and the last error. Not working in this release, see Known problems.",
      },
      {
        tag: "Added",
        text: "A failing tool, or a file being read or edited, brings in the memory recorded for that error or path, once per Session.",
      },
      {
        tag: "Added",
        text: "Cue & Recall in the terminal and Mac app says why something was shown, or why nothing was.",
      },
      {
        tag: "Added",
        text: "Memory status says when the optional embedding model is missing and how to install it.",
      },
      {
        tag: "Changed",
        text: "ChatGPT connections now identify as Codex client version 0.177.4 when they list models and send requests.",
      },
      {
        tag: "Changed",
        text: "The terminal and Desktop move closer to the new design: page headers and lists, Project pages, management pages, Usage, the meeting and voice pages and the start screen.",
      },
      {
        tag: "Changed",
        text: "From 100 columns, the terminal Board shows Conversation, Working result and Saved side by side.",
      },
      {
        tag: "Changed",
        text: "Long histories of Cue & Recall receipts keep the newest 20,000 rows.",
      },
      {
        tag: "Changed",
        text: "Harness², when turned on, now learns only from what happened, such as a tool call that failed and later worked or your correction, and makes no model call before or during a run.",
      },
      {
        tag: "Changed",
        text: "A Harness² lesson is used only after its failure is seen again, then shown when that failure or file comes up. One match in five is held back on purpose to measure whether it helps.",
      },
      {
        tag: "Changed",
        text: "Lessons saved by earlier versions are kept unchanged but used only once learned again. `ycoding-runtime harness restore` copies the old files back. Not working in this release, see Known problems.",
      },
      {
        tag: "Changed",
        text: "Earlier Harness² limits such as `max_tokens` and `ceiling` still load and no longer do anything.",
      },
      {
        tag: "Changed",
        text: "A short prompt can recall on one distinctive word; an automatic skill now needs stronger evidence, at most one new per prompt.",
      },
      {
        tag: "Changed",
        text: "Memories have their own 768-token allowance beside 2,048 for skills, at most 2,816 together.",
      },
      {
        tag: "Fixed",
        text: "A long Cue & Recall history no longer freezes the terminal or makes a Session's history fail to load.",
      },
      {
        tag: "Fixed",
        text: "Remote connections should drop less often. In five full browser checks of an earlier build of this release's runtime against today's hosted Web app and relay, run as local copies on one Mac, the connection never dropped. 0.4.3 dropped 3.4 times per run on average across 13 runs.",
      },
      {
        tag: "Fixed",
        text: "A usage database failure no longer ends the service. Usage then says since when its figures stopped, until the service restarts. A full disk still can, see Known problems.",
      },
      {
        tag: "Fixed",
        text: "In the Mac app, the Live Control pill keeps its Stop button after you pause, cut a step, resume or send an instruction, and when the status can't be read.",
      },
      {
        tag: "Fixed",
        text: "Changes you see for a Session include files the agent created or replaced with its `write` tool.",
      },
      {
        tag: "Fixed",
        text: "After you restart the service while a subagent's command is running, the service waits for the old process to end and then recovers that task.",
      },
      {
        tag: "Fixed",
        text: "A shell that ended together with its stopped agent is shown as stopped in the terminal.",
      },
      {
        tag: "Fixed",
        text: "In the terminal, Undo while the Board is open shows the `Revert staged` notice.",
      },
      {
        tag: "Fixed",
        text: "In the terminal, a message that steers a running turn from the Board is shown on the Board.",
      },
      {
        tag: "Fixed",
        text: "In the terminal diff viewer, pressing `y` confirms what was copied.",
      },
      {
        tag: "Fixed",
        text: "Removing or deleting a Session in a Project is now refused only while its work is running. The refusal names that work, and Stop and remove ends it.",
      },
      {
        tag: "Fixed",
        text: "A message you send now ends with an answer or with the reason it failed. A silent or cut-off reply is asked for again up to three times.",
      },
      {
        tag: "Fixed",
        text: "Undo now restores files when Git's default object format differs from the project's, instead of reporting success and changing nothing.",
      },
      {
        tag: "Fixed",
        text: "Undo keeps files you edited after the turn, and large files it could not save, and lists the files it did not restore. It can still lose a file in the cases under Known problems.",
      },
      {
        tag: "Fixed",
        text: "In the terminal, Undo still works when it cannot check for edits since the turn, and keeps edited files.",
      },
      {
        tag: "Fixed",
        text: "A custom model with no declared context or output limit is now sent instead of refused.",
      },
      {
        tag: "Fixed",
        text: "The terminal and Desktop name the model your next message will use, also when the agent has its own model.",
      },
      {
        tag: "Fixed",
        text: "A setting or account changed while the service reloads a workspace now takes effect.",
      },
      {
        tag: "Fixed",
        text: "In the Mac app, a Session stays usable while a long Cue & Recall history is still being read.",
      },
      {
        tag: "Fixed",
        text: "On a busy machine the service waits longer, up to 5 minutes, before it takes slow work for stuck and stops itself.",
      },
      {
        tag: "Fixed",
        text: "Automatic recall no longer skips long prompts: over 1,024 characters they are split and searched.",
      },
      {
        tag: "Fixed",
        text: "Keep awake now also covers a closed lid on external power; on battery macOS may still sleep.",
      },
      {
        tag: "Fixed",
        text: "Undo restores files in a Git worktree or second clone after YCoding restarts, and in a Git repository that has no commit yet, instead of reporting success and restoring nothing; that checkout's `AGENTS.md` is read again.",
      },
      {
        tag: "Fixed",
        text: "A removed project folder no longer makes settings and account changes fail.",
      },
      {
        tag: "Fixed",
        text: "In the Mac app, when your reply to a form is refused, you see why, your typed values stay, and you can send again or cancel.",
      },
      {
        tag: "Fixed",
        text: "In the terminal, the Board's Saved column keeps its text above the Files link, and counts what does not fit.",
      },
      {
        tag: "Changed",
        text: "Known problem: Undo and Redo can delete or overwrite a file you changed after the turn, without saying so: Undo deletes a file the turn created if you edited it and then added it to `.gitignore`; Undo overwrites a file over 2 MiB that you wrote where the turn had deleted one; Redo overwrites a file over 2 MiB that you wrote where Undo had removed one. Copy such files somewhere else before you use Undo or Redo. This will be fixed in 0.4.5.",
      },
      {
        tag: "Changed",
        text: "Known problem: Undo can delete a file outside your project through a link. If a turn replaced a symbolic link with a real folder, Undo can delete files of the same names in the folder the link pointed to. The only message is \"Session revert unavailable\". Don't use Undo for such a turn; put the link back yourself. This will be fixed in 0.4.5.",
      },
      {
        tag: "Changed",
        text: "Known problem: A full disk can stop the service: a few seconds after you send a message the terminal shows `Reconnecting…`. Free some space and the terminal connects again. Your history is kept, and the message is marked `The server stopped before this run finished`; send it again. If the disk fills up while a command is running, the Session can stay busy and leave later messages unanswered, even after you free space: restart the service with `ycoding service restart`. This will be fixed in 0.4.5.",
      },
      {
        tag: "Changed",
        text: "Known problem: `ycoding-runtime harness status` and `ycoding-runtime harness restore` do not work in this release: both answer `Unknown argument: harness`. Your lessons and the old lesson files are not affected. This will be fixed in 0.4.5.",
      },
      {
        tag: "Changed",
        text: "Known problem: In the terminal, Ctrl+C doesn't quit the app although Help lists it, and `ctrl+x q` doesn't quit inside a Session.",
      },
      {
        tag: "Changed",
        text: "Known problem: In the terminal, if joining a Google Meet from a link fails, the Meeting chat doesn't say so. `/meetings` shows only `Outcome unknown · check the room before acting again`, without the reason. Nothing claims you joined.",
      },
      {
        tag: "Changed",
        text: "Known problem: In the terminal, if no answer to your choice on a permission request arrives within 5 seconds, it says `The earlier decision was not recorded. Choose again.` and the request stays open. Nothing is allowed by it.",
      },
      {
        tag: "Changed",
        text: "Known problem: In Desktop, `Manage` on a Session that isn't selected opens with an empty title box. Select the Session first.",
      },
      {
        tag: "Changed",
        text: "Known problem: The redesign isn't finished: button names, controls and details still differ from the planned design.",
      },
      {
        tag: "Changed",
        text: "Known problem: On one Mac running 0.4.3, the service stopped at 14:53, 16:50 and 20:17 local time on 23 December. The causes are not known. One way to stop 0.4.3 was found: a Git worktree folder is deleted but still listed while another project is slow to open. That stopped 0.4.3 in 2 of 2 tries and 0.4.4 in none of 2. It is not proven that the three stops had this cause.",
      },
      {
        tag: "Changed",
        text: "Known problem: MCP servers can't ask you for input. YCoding answers such a request with an error.",
      },
      {
        tag: "Changed",
        text: "Known problem: In the Mac app, the recall page of a very long history can say it is still loading and also that older rows are not listed.",
      },
      {
        tag: "Changed",
        text: "Known problem: In the Mac app, VoiceOver can miss a control in the goal dialog.",
      },
      {
        tag: "Changed",
        text: "Known problem: With Dots on (it is off by default), a Dots call to a Session that isn't loaded can hold up the service for several seconds on a busy Mac. Open that Session first, or turn Dots off. Found by reading the code, not reproduced; 0.4.3 has the same code.",
      },
      {
        tag: "Changed",
        text: "Known problem: In the Web app built from this release, not the hosted one, the Side chats page stays empty unless the Session panel is open, on a phone too. To see your side chats, open the Session panel. 0.4.3 doesn't have this fault.",
      },
      {
        tag: "Changed",
        text: "Known problem: After very many configuration or folder reloads, the service can run out of its 1,024 event subscriptions. Notifications, goal waiting and Dots then stop updating. Restart the service. Seen on 0.4.3 on 23 December; 0.4.4 has the same code, but it has not been seen there.",
      },
      {
        tag: "Changed",
        text: "Known problem: In the terminal, the Side chats page shows the chosen chat's title, Message box and Send, but not its messages, so a message you send doesn't appear there. Open the side chat itself from the list. 0.4.3 has no such page.",
      },
      {
        tag: "Changed",
        text: "Known problem: A local MCP server that exits right after starting can stay `Connecting` for about 28 seconds and then report a timeout, instead of failing at once. Wait for the timeout, then check the server's command. Seen in 3 of 27 starts on 0.4.4 and none of 27 on 0.4.3; 71 more starts on 0.4.4, with a slightly different command, showed none. The cause is not known.",
      },
      {
        tag: "Changed",
        text: "Known problem: A Session can stop with \"Compaction heartbeat is not owned by this lease\" just after its history was summarized. The summary is saved. Send a message to continue. This will be fixed in 0.4.5.",
      },
      {
        tag: "Changed",
        text: "Known problem: Web: in the folder picker, a path you type before the folder list has loaded is replaced by the home folder. Wait for the list, then type the path. This will be fixed in 0.4.5.",
      },
      {
        tag: "Changed",
        text: "Known problem: Some performance figures can stop updating on a busy computer. With a large history and a lot of work running, YCoding can keep restarting the rebuild of its performance figures without finishing it. Provider timing, terminal drawing and task figures then stay old, and the disk is written to the whole time. Your Sessions and history are not affected. There is no setting to avoid it; the figures catch up once work pauses long enough. Also present in 0.4.3.",
      },
      {
        tag: "Changed",
        text: "Not tested in this release: This build was not tested before publishing: no automated test run, no upgrade or rollback run, and no page check on this exact build.",
      },
      {
        tag: "Changed",
        text: "Not tested in this release: On the test build before it, 28 core tests failed and most of the core tests had not run. The fixes for 7 of those failures are in this release, untested.",
      },
      {
        tag: "Changed",
        text: "Not tested in this release: The store format is the same as in 0.4.2 and 0.4.3, judged by reading the code. Back up or stay on your version if you can't risk a fault.",
      },
      {
        tag: "Changed",
        text: "Not tested in this release: Redesigned pages were checked on earlier builds, and the checks were not finished. Terminal, 140 pages: 30 passed, 29 can't be tried here, 19 failed with no app fault proven, 62 have no result. Mac app, 135 pages: 12 passed, 123 still open, no app fault confirmed. Web app, 135 pages: 85 behaved as expected, 13 failed a check still being sorted out, 37 were not checked.",
      },
      {
        tag: "Changed",
        text: "Not tested in this release: Keep awake with the lid closed: only closing a real lid proves it, and that was not done for this release.",
      },
      {
        tag: "Changed",
        text: "Not tested in this release: The sound and microphone paths of voice and meetings were not run on a real device.",
      },
    ],
  },
  {
    version: "0.4.3",
    date: "2026-12-23",
    title: "Auto model selection, new terminal pages, and Desktop design updates",
    tags: ["Added", "Changed", "Fixed"],
    changes: [
      {
        tag: "Added",
        text: "Choose Auto in the terminal or Desktop model picker to return a Session to the agent's or the default model. Earlier turns keep the model they recorded.",
      },
      {
        tag: "Added",
        text: "`/files` or `/artifacts` opens a full-screen terminal browser for the Session workspace, attachments, written files and completed tool results, with inline text and image previews and save a copy.",
      },
      {
        tag: "Added",
        text: "Running tasks (`/running`) and Team and processes (`/processes`) show agents and shells as one tree under their lead Session in the terminal.",
      },
      {
        tag: "Added",
        text: "The terminal Subagents tab can steer an active agent, restart or remove a stopped one, and undo the last removal.",
      },
      {
        tag: "Added",
        text: "`/system` opens a terminal System overview with the connection, host, measured round trip and links to every management page.",
      },
      {
        tag: "Added",
        text: "The terminal `/diff` viewer adds This turn and Captured changes, and a Needs work mark beside Mark reviewed.",
      },
      {
        tag: "Added",
        text: "Undo in the terminal opens a review that lists the files it will restore and asks before changing anything.",
      },
      {
        tag: "Added",
        text: "A terminal keyboard shortcut editor, opened from Help or Settings, records new keys and applies them at once.",
      },
      {
        tag: "Added",
        text: "Terminal Settings search and the command palette open Meeting defaults, Privacy & permissions and Start YCoding.",
      },
      {
        tag: "Added",
        text: "The terminal context breakdown adds turn history.",
      },
      {
        tag: "Added",
        text: "Terminal Usage adds a seven-day token chart, a four-week spend chart and `z` to switch between UTC and local time.",
      },
      {
        tag: "Added",
        text: "Terminal Usage rows open the matching Session, its owner Session or the matching project workspace.",
      },
      {
        tag: "Added",
        text: "A saved interactive scenario appears in a Saved lane on the terminal Board.",
      },
      {
        tag: "Added",
        text: "Desktop lists MCP servers with their state and failure reason and connects or disconnects each one, and adds machine-wide switches for plugins and MCP servers.",
      },
      {
        tag: "Added",
        text: "The Desktop Team page filters agents and shells by project folder, machine and state.",
      },
      {
        tag: "Added",
        text: "Desktop can restart a subagent that was cancelled.",
      },
      {
        tag: "Added",
        text: "Desktop App & diagnostics adds switches for automatic updates and connection details.",
      },
      {
        tag: "Changed",
        text: "Terminal notification choices are now set for each Project (Delivery scope: all Sessions or Master only, This machine, Master, and the categories) instead of one list of Masters for everything. Your earlier choice is copied into every Project that is still at its default settings.",
      },
      {
        tag: "Changed",
        text: "Desktop Workspaces and the shared page rail follow the new design, with a Find a page search box.",
      },
      {
        tag: "Changed",
        text: "Pending decisions in the terminal are grouped by the Session that asks, show how long each has waited, and say why the decision model left a review to you.",
      },
      {
        tag: "Changed",
        text: "`/goal` with a goal running opens it for editing with its current text and no longer stops it.",
      },
      {
        tag: "Changed",
        text: "On first use of a terminal at least 120 columns wide, Focus opens with the Context panel.",
      },
      {
        tag: "Changed",
        text: "Terminal composer cards show model, sessions and voice controls.",
      },
      {
        tag: "Changed",
        text: "The terminal voice panel names the audio output device in use.",
      },
      {
        tag: "Fixed",
        text: "Permission requests from subagents now reach the lead Session in the terminal and Desktop, including subagents working in another folder.",
      },
      {
        tag: "Fixed",
        text: "One Escape right after sending a prompt stops that prompt in the terminal and Desktop and keeps your draft.",
      },
      {
        tag: "Fixed",
        text: "When the runtime permanently refuses a prompt or an attachment, the terminal returns your text and attachments with the reason.",
      },
      {
        tag: "Fixed",
        text: "After a jump in the terminal, Return to reading takes you back to where you were.",
      },
      {
        tag: "Fixed",
        text: "Automatic titling no longer replaces a Session title you chose.",
      },
      {
        tag: "Changed",
        text: "Known problem: In the terminal, `Stop` on a running shell from `Agent detail` stops it, but the page keeps showing it as `running` with `Stop failed`, and `Restart` then needs two presses.",
      },
      {
        tag: "Changed",
        text: "Known problem: In the terminal, after Undo while the Board is open, your files are restored, but the Board doesn't show the `Revert staged` notice and the undone turn still looks finished. Switch to the Focus view to see the notice.",
      },
      {
        tag: "Changed",
        text: "Known problem: In the terminal, if joining a Google Meet from a link fails, the Meeting chat doesn't say so. `/meetings` shows only `Outcome unknown · check the room before acting again`, without the reason. Nothing claims you joined.",
      },
      {
        tag: "Changed",
        text: "Known problem: In the terminal, a message sent from the Board to steer a running turn is delivered but not shown on the Board, in 0.4.2 as well.",
      },
      {
        tag: "Changed",
        text: "Known problem: In the terminal diff viewer, pressing `y` shows no confirmation. Paste to check what was copied.",
      },
      {
        tag: "Changed",
        text: "Known problem: In the terminal, if no answer to your choice on a permission request arrives within 5 seconds, it says `The earlier decision was not recorded. Choose again.` and the request stays open. Nothing is allowed by it. We saw this in two runs on a busy Mac.",
      },
      {
        tag: "Changed",
        text: "Known problem: If you restart the service while a subagent's command is running, the Session can keep showing that it is working and the subagent as running, with no Recovery card asking you to continue or stop. It does not happen every time, and 0.4.2 does it too. We have not tried a way out of this state.",
      },
      {
        tag: "Changed",
        text: "Known problem: In Desktop, `Manage` on a Session that isn't selected opens with an empty title box. Select the Session first.",
      },
      {
        tag: "Changed",
        text: "Known problem: Captured changes leave out files the agent created or replaced with its `write` tool, in 0.4.2 as well. Undo still restores them, and the terminal's Undo review lists them.",
      },
      {
        tag: "Changed",
        text: "Known problem: The redesign isn't finished: button names, controls and details still differ from the planned design.",
      },
      {
        tag: "Changed",
        text: "Known problem: The connection to the hosted Web app can drop. Across full browser checks it dropped 3.4 times per run on average on 0.4.3 (13 runs) and 3.8 times on 0.4.2 (10 runs), and 0.4.3 reconnected by itself. After a reload the model list can stay empty with `Catalog: agent-lost`. In the full browser check this happened in 1 of 13 runs on 0.4.3 and 0 of 10 on 0.4.2. In a shorter test that only switches the model and reloads, it happened in 0 of 21 tries on 0.4.3 and 0 of 16 on 0.4.2. These counts are too few to tell whether it is new in 0.4.3.",
      },
      {
        tag: "Changed",
        text: "Known problem: In the Mac app, the Live Control pill and its Stop button can disappear after you pause, cut a step, resume or send an instruction. To stop Mac control then, press Stop on the separate floating pill that Mac control shows on your screen, press Escape twice (Work with me or Show me), or use the web page or the terminal; for Chrome, use Stop control in the extension. Also in 0.4.2.",
      },
      {
        tag: "Changed",
        text: "Not tested in this release: 54 of the 135 Desktop checks have not been completed, because they need a Mac that is unlocked and not in use. They cover typing in the composer, menus and dialogs, search, goals, side chats and the usage pages.",
      },
      {
        tag: "Changed",
        text: "Not tested in this release: Meeting capture, which needs a real Google account and permission to record the microphone or system audio.",
      },
      {
        tag: "Changed",
        text: "Not tested in this release: Voice chat and voice choices, which need a real cloud voice account, a microphone and audio output.",
      },
      {
        tag: "Changed",
        text: "Not tested in this release: Live Control, which also needs the macOS Accessibility and Screen Recording permissions.",
      },
      {
        tag: "Changed",
        text: "Not tested in this release: Signing in to a real model provider, linking a ChatGPT account for Dots and pairing the Chrome extension.",
      },
      {
        tag: "Changed",
        text: "Not tested in this release: Listing Sessions from a second computer.",
      },
      {
        tag: "Changed",
        text: "Not tested in this release: A model list that fails to load and is then retried.",
      },
      {
        tag: "Changed",
        text: "Not tested in this release: The voice audio cue with the screen locked or off. Its automated check passes only with the screen awake and unlocked, and the cause is not proven.",
      },
    ],
  },
  {
    version: "0.4.2",
    date: "2026-12-22",
    title: "Decision history, Desktop workspaces, and terminal reliability",
    tags: ["Added", "Changed", "Fixed"],
    changes: [
      {
        tag: "Added",
        text: "Terminal Decision history lets you press `h` from Pending decisions or open it from the command palette to inspect who decided each guardrail event, its outcome, timestamp, and scope.",
      },
      {
        tag: "Added",
        text: "The terminal Workspaces list shows each workspace's current Git branch beside its directory when available.",
      },
      {
        tag: "Added",
        text: "Desktop Decision history adds filters for All, Manual, Decision model, Coordinator, and Unrecorded, updating live as new guardrail decisions arrive.",
      },
      {
        tag: "Added",
        text: "Desktop Workspaces adds project coordination navigation, a Current workspace header with path, owner, branch, and session count, and Add folder, New chat, and New project actions.",
      },
      {
        tag: "Added",
        text: "Desktop Usage adds a Restore totals button when inspecting a chart bar and links project rows directly to the matching project.",
      },
      {
        tag: "Changed",
        text: "The terminal Runtime monitor shows memory and CPU usage beside round-trip time.",
      },
      {
        tag: "Changed",
        text: "Terminal Status and Plugins views label plugins without a tool list as \"tools not listed\" or \"Not listed\" instead of \"incomplete\" or \"unreported\".",
      },
      {
        tag: "Changed",
        text: "Terminal cold start waits for the selected Session to load before starting background reads.",
      },
      {
        tag: "Changed",
        text: "Terminal Scrap opens as an overlay over the workspace frame instead of replacing the screen.",
      },
      {
        tag: "Changed",
        text: "Remote provider profile lists report credential kind, connection status, and a short failure reason when a token refresh fails.",
      },
      {
        tag: "Changed",
        text: "Context compaction reduces context size for long conversations based on the active model's context window and current usage.",
      },
      {
        tag: "Changed",
        text: "Desktop Usage displays the active query period label and larger headline figures, and the empty Session view shows live elapsed time for running subagents and shells.",
      },
      {
        tag: "Fixed",
        text: "Renaming a Session in the terminal updates the active title and session lists immediately.",
      },
      {
        tag: "Fixed",
        text: "Deleting, archiving, or removing the active Session in the terminal closes it cleanly without a spurious stream-closed error.",
      },
      {
        tag: "Fixed",
        text: "Terminal Workspaces keeps action toasts behind confirmation overlays and popup modals instead of painting over them.",
      },
      {
        tag: "Fixed",
        text: "Terminal narrow layouts shorten the model name and tighten footer spacing so safety indicators remain visible.",
      },
      {
        tag: "Fixed",
        text: "Terminal compare headers and meeting metadata wrap cleanly on narrow screens instead of clipping mid-label.",
      },
      {
        tag: "Fixed",
        text: "Terminal Rename prompt no longer overlaps a stray \"S\" prefix with the Search label, and page-layout lists keep right-edge padding clear.",
      },
      {
        tag: "Fixed",
        text: "Terminal tmux graphics passthrough wraps pending image delete commands on release and fallback clear, and narrow fallback labels stay inside their cell width.",
      },
      {
        tag: "Fixed",
        text: "Analytics storage operations return explicit I/O errors instead of aborting the runtime when filesystem calls fail (such as under exhausted file descriptors / `EMFILE`).",
      },
      {
        tag: "Fixed",
        text: "Guardrail decision history records the decision `source` from the deferral origin alongside who decided, the reply, and matching rule IDs.",
      },
      {
        tag: "Fixed",
        text: "Google Interactions responses with malformed tool-call arguments emit a tool input error instead of failing the stream or executing a malformed tool call.",
      },
      {
        tag: "Fixed",
        text: "For recoverable empty or malformed replies, YCoding retries up to three times and reports the problem if all four attempts fail.",
      },
      {
        tag: "Fixed",
        text: "Desktop status footer truncates agent and model labels below 1100 px so Model, Approval, Execution mode, and Activity stay accessible.",
      },
      {
        tag: "Fixed",
        text: "Desktop Meeting keeps compact live controls on one row in short windows and preserves saved recent notes when a stopped room refreshes.",
      },
      {
        tag: "Fixed",
        text: "Desktop update checks ignore build metadata and older versions, and management search fields and skill/memory sections now include accessible labels.",
      },
    ],
  },
  {
    version: "0.4.1",
    date: "2026-12-21",
    title: "Workbench views, queued-input editing, reversible workspace removal and Session fixes",
    tags: ["Added", "Changed", "Fixed"],
    changes: [
      {
        tag: "Added",
        text: "Expanded Web and Desktop workbench surfaces for Board lanes, Files, Meeting, Office, Voice & audio, Projects, Teams, Activity, Usage, Pending inputs, Recall and Management views.",
      },
      {
        tag: "Added",
        text: "In the terminal, queued user inputs that carry an edit revision can be edited in place through the Edit queued message modal and Pending inputs dialog without withdrawing the input or replacing the composer draft.",
      },
      {
        tag: "Added",
        text: "Sessions now support reversible workspace removal across TUI, Desktop and Web, distinguishing removal from ordinary archival while keeping removed timestamps available in session records and logs.",
      },
      {
        tag: "Changed",
        text: "Meeting and Voice readiness are reported independently, so Settings → Voice & audio can offer both configured OpenAI and Google cloud API-key profiles when route discovery is enabled while keeping unavailable controls visible with their setup message.",
      },
      {
        tag: "Changed",
        text: "Project continuity ranking and overflow summaries now prioritize open, risky work so key items remain discoverable under tight context budgets.",
      },
      {
        tag: "Fixed",
        text: "Meeting history is listed in the Sessions panel on Web and Desktop.",
      },
      {
        tag: "Fixed",
        text: "The Sessions panel keeps its workspace scope while a Session loads, and new Sessions start in that workspace.",
      },
      {
        tag: "Fixed",
        text: "Drafts whose referenced answer left the conversation are held instead of being discarded on Web and Desktop.",
      },
    ],
  },
  {
    version: "0.4.0",
    date: "2026-12-19",
    title: "Interactive Desktop and Web workspace, Live Control, green Geist Pixel and safety fixes",
    tags: ["Added", "Changed", "Fixed"],
    changes: [
      {
        tag: "Added",
        text: "Saved scenarios are now stored by the runtime for the Session, so Web and Desktop see the same scenarios for a message, and a repeated save is recorded once.",
      },
      {
        tag: "Added",
        text: "A saved scenario can be forked or restored from an earlier one. The runtime refuses a fork or restore made from an out-of-date version and a block that is over its size limit, and tells you why.",
      },
      {
        tag: "Added",
        text: "Two saved scenarios can be compared side by side with the ratio between their values.",
      },
      {
        tag: "Added",
        text: "Interactive answers can show a background blur preview driven by any value between 0 and 1. It is labeled as an illustration, not a measurement.",
      },
      {
        tag: "Added",
        text: "Settings on Web has an Animations switch. It is on by default and the choice is kept in this browser.",
      },
      {
        tag: "Added",
        text: "The Web Live Control pill can be dragged or moved with Alt+Shift and the arrow keys, remembers its position for the screen size and returns to the top with Alt+Shift+Home. On the authorized Chrome preview it also offers a pen with undo and clear.",
      },
      {
        tag: "Added",
        text: "Desktop now has interactive answers like Web's, with sliders and toggles that follow the reply. Board, Focus and Timeline share one Session, one draft and one answer.",
      },
      {
        tag: "Added",
        text: "Native Live Control is a draggable pill with Pause, Resume and Stop, a typed correction, a remembered position on each display and text that follows the system text size.",
      },
      {
        tag: "Added",
        text: "Voice chat checks its route before the microphone opens. A disabled provider, or a speech profile that is missing, renamed, duplicated or signed in with OAuth, refuses the start and the microphone stays closed. The check repeats on every start and reconnect.",
      },
      {
        tag: "Changed",
        text: "The default Web workbench scheme now uses a green accent, mint on dark and deep green on light, in place of blue, with cooler surfaces and inks. The other colour schemes and the public site keep their colours.",
      },
      {
        tag: "Changed",
        text: "The Web workbench header is 66px tall, or 58px on short windows and 54px on narrow ones. The conversation reading column is up to 1000px wide, or 1080px on very wide windows, and the composer has 20px corners.",
      },
      {
        tag: "Changed",
        text: "Tab, panel and answer-viewer transitions on the Web workbench share one timing curve, and Animations off or reduced motion removes the movement.",
      },
      {
        tag: "Changed",
        text: "Desktop and the Web workbench use the bundled Geist Pixel Square font for interface text, with the green accent as the default scheme on both.",
      },
      {
        tag: "Changed",
        text: "Live ACP routes compact or refuse a turn before sending it when its measured or estimated size would pass the model's usable window; a missing usage sample is treated as unknown.",
      },
      {
        tag: "Fixed",
        text: "In the terminal, a link that cannot be opened now shows a notice that disappears after a few seconds instead of staying pinned in the header, and it no longer replaces the current status message.",
      },
      {
        tag: "Fixed",
        text: "A removed Session stays removed: a late event or a replay from another client no longer brings it back, and removing a Session that is already deleted succeeds instead of reporting it missing.",
      },
      {
        tag: "Fixed",
        text: "Chrome control confirms a changed field even when the page replaces its element handle, fails an unchanged field, and counts a removal as done only when the item is seen to be gone.",
      },
      {
        tag: "Fixed",
        text: "Chrome control ignores frames, cursors and proposals from before a target or generation change.",
      },
      {
        tag: "Fixed",
        text: "Pause, Stop action and Stop control are handled ahead of a held steering request, and a late success or error from before them is ignored.",
      },
      {
        tag: "Fixed",
        text: "A draft you keep typing after sending is no longer cleared when the earlier prompt is accepted; only a draft unchanged since it was sent is cleared, and the caret and selection are restored.",
      },
      {
        tag: "Fixed",
        text: "3D model files are checked against per-file, per-Session and process memory limits before they are read, and a stale model result is dropped when you switch away and back.",
      },
      {
        tag: "Fixed",
        text: "A parent Session stays quiet after a subagent completes only while other work is still running; the last completion now gets an answer. In the terminal, a failed or interrupted reply without text shows the YCoding signature once above its error or interrupted state, and a reply with partial text keeps its single signature.",
      },
      {
        tag: "Fixed",
        text: "Automatic compaction is no longer started when it could not bring the request under the input limit.",
      },
    ],
  },
  {
    version: "0.3.9",
    date: "2026-12-19",
    title: "Prevent early compaction in Antigravity and OpenAI conversations",
    tags: ["Changed", "Fixed"],
    changes: [
      {
        tag: "Changed",
        text: "The terminal footer no longer shows Voice and Meeting badges while those features are idle.",
      },
      {
        tag: "Fixed",
        text: "Antigravity ACP no longer counts encoded images and file attachments as text when estimating context growth, preventing premature mandatory compaction after image reads.",
      },
      {
        tag: "Fixed",
        text: "OpenAI conversations no longer count encrypted reasoning and compaction data as text toward advisory thresholds.",
      },
    ],
  },
  {
    version: "0.3.8",
    date: "2026-12-19",
    title: "Start meetings from chat, configure voice and recover missing replies",
    tags: ["Added", "Changed", "Fixed"],
    changes: [
      {
        tag: "Added",
        text: "On macOS 14.2 or later, Start on the meeting page can capture system audio for transcription. Choose Share a tab instead to limit capture to one browser tab.",
      },
      {
        tag: "Changed",
        text: "Send a Google Meet link in chat instead of opening New Meeting. Open the private meeting page and select Start when you are ready to record. Sending the link alone does not record audio.",
      },
      {
        tag: "Changed",
        text: "Voice Chat and Live Control share `voice` settings. Meeting transcription uses `meeting`. To upgrade, move your assistant and interpreter settings into the respective provider blocks in `ycoding.json`, set `enable` to `true` for each feature you want, and name an API-key profile from Integrations. Neither feature falls back to an active profile or environment key.",
      },
      {
        tag: "Fixed",
        text: "Antigravity ACP keeps the last reported context count across replies without usage updates, so a long local transcript no longer triggers mandatory compaction when the live conversation still has room.",
      },
      {
        tag: "Fixed",
        text: "If a reply ends without an answer, YCoding asks for the answer without repeating tool calls. The terminal shows the final reply or failure under the YCoding heading instead of ending on a Thought or tool result.",
      },
      {
        tag: "Fixed",
        text: "On macOS, voice input can use the standard microphone path when voice processing fails to start.",
      },
    ],
  },
  {
    version: "0.3.7",
    date: "2026-12-18",
    title: "Configurable live voice models, lazy Meeting startup, top-priority control actions and stability fixes",
    tags: ["Added", "Changed", "Fixed"],
    changes: [
      {
        tag: "Added",
        text: "Added a top-level `voice` configuration section in `ycoding.json` with `assistant` and `interpreter` profiles so you can choose the live voice provider, model, voice, persona, locale, API key profile, and translation target language without recompiling.",
      },
      {
        tag: "Added",
        text: "Added OpenAI Live API support (`/v1/live/sessions`) with `gpt-live-1.1` as the default assistant model (configurable to `gpt-live-1` or `gpt-realtime-2.1`) and GPT-Live voices (`vesper`, `meridian`, `gleam`, `stone`, `ripple`, `halo`).",
      },
      {
        tag: "Added",
        text: "Added Google Gemini 4 Live Translate (`gemini-4-live-translate`) support with configurable target language and echo control for real-time speech translation and transcription.",
      },
      {
        tag: "Added",
        text: "Meeting live capture and transcription now support live cloud providers (`google` with `gemini-4-live-translate` and `openai` with `gpt-live-1.1`) using your configured API key or provider profile.",
      },
      {
        tag: "Changed",
        text: "Meeting transcription now defaults to Google `gemini-4-live-translate` (inheriting `voice.interpreter` settings from `ycoding.json`) instead of the local Hugging Face Whisper pipeline, which remains available as an opt-in backend.",
      },
      {
        tag: "Changed",
        text: "Meeting participant voice defaults now inherit `voice.assistant` settings from `ycoding.json`, with optional per-workspace overrides in `participant.json`.",
      },
      {
        tag: "Changed",
        text: "OpenAI voice defaults across Desktop, Web, and runtime now select `gpt-live-1.1` with the `vesper` voice while keeping earlier OpenAI Realtime voices available.",
      },
      {
        tag: "Changed",
        text: "Meeting services and live participant runtimes now initialize lazily on first Meeting use instead of during Location startup, keeping workspace boot fast when Meeting is unused.",
      },
      {
        tag: "Fixed",
        text: "Prioritized control actions—Escape interrupt, autonomous mode switching, sandbox toggling, session deletion, and review decisions—as synchronous top-priority operations across TUI, Desktop, Web, and runtime so they complete immediately even while a session is busy or under heavy store load.",
      },
      {
        tag: "Fixed",
        text: "Fixed restart-recovery review items rendering as free-text subagent questions instead of typed Continue/Stop recovery decisions across TUI, Desktop, and Web.",
      },
      {
        tag: "Fixed",
        text: "Fixed the TUI decision dock expanding across the full terminal screen when rendering review prompts.",
      },
      {
        tag: "Fixed",
        text: "Fixed intermittent command-not-found failures across the CLI launcher, shell PATH resolution, Desktop CLI updater, and slash command discovery.",
      },
    ],
  },
  {
    version: "0.3.6",
    date: "2026-12-18",
    title: "Interactive answers, Live Control pill, Voice & audio and Desktop parity",
    tags: ["Added", "Changed", "Fixed"],
    changes: [
      {
        tag: "Added",
        text: "Live Control on macOS is one floating pill anchored at the top of the screen, replacing the orb, with live progress and Pause, Stop and correction controls.",
      },
      {
        tag: "Added",
        text: "Show me draws on the real screen to point at the control, and the pill collapses when the drawing ends.",
      },
      {
        tag: "Added",
        text: "Live Control can speak its summaries in a neural OpenAI or Gemini voice that you choose independently of your coding model, so you can code with Claude and hear an OpenAI or Gemini voice. It is opt-in and only for Live Control summaries, not for every reply.",
      },
      {
        tag: "Added",
        text: "Settings → Voice & audio on Desktop and Web lets you choose a voice, persona, language, speaking speed and interface sounds, and hear a sample before you save. Cancel discards the draft.",
      },
      {
        tag: "Added",
        text: "On Web, Voice & audio lists the connected machine's API key profiles by name for Gemini Live and OpenAI Realtime, remembers one choice per provider and sends it with samples and voice chat. A saved profile the machine no longer offers is marked unavailable and is never replaced by the active one.",
      },
      {
        tag: "Added",
        text: "Answers in chat can now be interactive on Desktop and Web. Ask in plain language and YCoding streams the explanation and places working charts, tables, sliders, scenario presets and explorable 3D models between the paragraphs, with exact numeric entry, baseline and compare, Undo, Reset and saved scenarios.",
      },
      {
        tag: "Added",
        text: "Interactive answers have Expand to work on them at full size without leaving the conversation, and Ask about this to send the selected part or scenario as a follow-up after previewing exactly what will be sent.",
      },
      {
        tag: "Added",
        text: "When 3D cannot run, an interactive answer falls back to a linked diagram and a data table instead of an empty frame.",
      },
      {
        tag: "Added",
        text: "Focus, Board and Timeline show the same interactive answer and its saved scenarios. Switching views keeps your draft, selection and reading position, and saved scenarios return after a restart.",
      },
      {
        tag: "Added",
        text: "Desktop now matches the Web workbench across Home, Sessions, Projects, Board, Focus, Timeline, Usage, Settings and the inspectors, with the same content, ordering and controls in each.",
      },
      {
        tag: "Changed",
        text: "Voice & audio states the cloud destination and possible cost before the first sample and next to Save, including on short screens.",
      },
      {
        tag: "Changed",
        text: "The Web Voice & audio sheet stays the same size when you switch tabs, works with the keyboard and reduced motion, and closes with Escape.",
      },
      {
        tag: "Changed",
        text: "Antigravity uses your saved OAuth profile when one exists and the connected ACP agent otherwise.",
      },
      {
        tag: "Changed",
        text: "Desktop has a richer visual identity: layered surfaces with lit edges and soft shadows, a clearer type hierarchy with tabular numbers, and consistent icons, menus, fields, sliders and empty and error states in light and dark.",
      },
      {
        tag: "Changed",
        text: "Motion on Desktop and Web is smooth and interruptible. Hover, panel and tab transitions reverse from where they are, Send and Stop swap in place, new answer blocks appear once, and reduced motion or Animations off removes the movement.",
      },
      {
        tag: "Changed",
        text: "Voice & audio shows the provider, machine and profile that voice chat will use, and the cloud cost notice, before the microphone opens. A local-only choice never starts a cloud voice.",
      },
      {
        tag: "Changed",
        text: "Pause and Stop work immediately even while a correction is still being sent.",
      },
      {
        tag: "Changed",
        text: "Live Control reports an action as done only after it is confirmed on the page, and says so when it cannot tell.",
      },
      {
        tag: "Fixed",
        text: "Saying Stop ends a live task promptly even when the machine is saturated.",
      },
      {
        tag: "Fixed",
        text: "A newer correction is never replaced by an older one.",
      },
      {
        tag: "Fixed",
        text: "Steering sent while a task runs is recorded before it takes effect, so it is not lost or applied twice.",
      },
      {
        tag: "Fixed",
        text: "Show me highlights are visible on the first request.",
      },
      {
        tag: "Fixed",
        text: "Interactive 3D answers on Web no longer show a stale scene after you switch Sessions, and they use bounded memory.",
      },
      {
        tag: "Fixed",
        text: "Stopping a shell command reports that the stop was accepted separately from the process exiting.",
      },
      {
        tag: "Fixed",
        text: "Usage and quota for separate workspaces update independently of each other.",
      },
      {
        tag: "Fixed",
        text: "The terminal connection screen no longer reports Antigravity ACP as ready when the models come from OAuth.",
      },
      {
        tag: "Fixed",
        text: "Automatic compaction for ACP sessions uses only usage from the current provider conversation and the smaller of the configured and live context windows, and a measured zero stays zero.",
      },
      {
        tag: "Fixed",
        text: "Large Session index updates no longer interrupt active chats while recovery is making progress.",
      },
      {
        tag: "Fixed",
        text: "Desktop updates, including the `/update` command, now install to `~/Applications/YCoding Desktop.app` like the install script, not into `/Applications`.",
      },
      {
        tag: "Fixed",
        text: "Fixed \"ACP provider session failed: the user message exceeds the provider prompt limit\" for oversized messages in ACP sessions.",
      },
      {
        tag: "Fixed",
        text: "The goal command now works with Antigravity ACP models instead of failing with a model unavailable error.",
      },
      {
        tag: "Fixed",
        text: "After Pause and Resume, Live Control no longer plans from stale screen images.",
      },
      {
        tag: "Fixed",
        text: "A correction whose reply was lost is recorded once when you retry, and text you type while it is sending is kept.",
      },
      {
        tag: "Fixed",
        text: "Named voice profiles are checked before the microphone opens, and a missing profile is never replaced by the active one.",
      },
      {
        tag: "Fixed",
        text: "Voice samples that are interrupted or cancelled play again on the first click.",
      },
      {
        tag: "Fixed",
        text: "The Live Control drawing pen, menu and Undo stay in step after you clear, pause or stop.",
      },
    ],
  },
  {
    version: "0.3.5",
    date: "2026-12-17",
    title: "Desktop and Web parity for replies, composer and pages",
    tags: ["Changed", "Fixed"],
    changes: [
      {
        tag: "Changed",
        text: "Desktop copies a reply with the same copy icon as Web, instead of a click-to-copy popup.",
      },
      {
        tag: "Changed",
        text: "The composer's Send and Stop buttons are icons on Desktop and Web.",
      },
      {
        tag: "Changed",
        text: "The Session switcher and the Sessions, Team and Project pages on Desktop show icons and Session titles instead of text labels and Session IDs.",
      },
      {
        tag: "Changed",
        text: "Project due times show as UTC dates.",
      },
      {
        tag: "Fixed",
        text: "Copy, rating and regenerate appear only under a turn's final reply on Desktop and Web, not under steps that only ran a tool.",
      },
      {
        tag: "Fixed",
        text: "The Desktop Inspector keeps all five tabs on one row, and its Context tab shows plain words instead of raw JSON.",
      },
    ],
  },
  {
    version: "0.3.4",
    date: "2026-12-17",
    title: "Live control, reply ratings and updates that move together",
    tags: ["Added", "Changed", "Fixed"],
    changes: [
      {
        tag: "Added",
        text: "Live control lets YCoding work in an approved Mac window or Chrome tab while you watch. In attended control you steer, pause or stop each action as it happens; in show-me control YCoding only points at controls. Type or speak corrections, and say \"stop control\" to stop at once. Speech is recognized and spoken on your Mac, and the live_control settings choose the planning model, including a local one.",
      },
      {
        tag: "Added",
        text: "Rate a settled assistant reply with thumbs up or thumbs down, or regenerate the latest reply, from its footer on Desktop and Web.",
      },
      {
        tag: "Changed",
        text: "Updates keep Desktop, the terminal and the runtime on one release. ycoding update and /update also replace an installed YCoding Desktop. Desktop checks for a new release every four hours, installs it by itself when no Session is running or waiting, and offers a restart when another installer updated it.",
      },
      {
        tag: "Changed",
        text: "The composer microphone is one toggle: select it to start voice chat and again to end it. Choose Gemini Live or OpenAI Realtime once under Settings → Voice.",
      },
      {
        tag: "Changed",
        text: "Board Changed files lists only changes inside the Session's folder, shown relative to it. On Desktop, Team shows the Master with its subagents indented below, with status chips and aligned columns.",
      },
      {
        tag: "Changed",
        text: "Desktop and Web controls respond with depth on hover, press and focus, views and panels move into place, loading shows a shimmer, and actions confirm success or failure. With reduced motion, views appear in their final state.",
      },
      {
        tag: "Changed",
        text: "In Remote, Stop, subagent cancel, shell kill and Project detach or delete go ahead of queued requests, so they take effect promptly on a busy connection.",
      },
      {
        tag: "Changed",
        text: "Built-in agents write tests as coherent scenarios and size each subagent's model and effort to its task.",
      },
      {
        tag: "Fixed",
        text: "Evidence links and file paths outside the Session's folder open in Web and Desktop when the Session's permissions allow reading them.",
      },
      {
        tag: "Fixed",
        text: "Playwright HTML reports open from evidence links in Web.",
      },
      {
        tag: "Fixed",
        text: "The goal tool can set a new goal after the previous one completed, stopped or ran out.",
      },
      {
        tag: "Fixed",
        text: "Usage keeps showing provider limits while usage accounting is still being prepared or has failed.",
      },
      {
        tag: "Fixed",
        text: "An interactive answer that ends right at its closing fence now finishes rendering.",
      },
      {
        tag: "Fixed",
        text: "Saving a scenario in an interactive answer says when the scenario limit or browser storage is full instead of losing it.",
      },
    ],
  },
  {
    version: "0.3.3",
    date: "2026-12-17",
    title: "Interactive answers, workbench layouts and clearer usage",
    tags: ["Added", "Changed", "Fixed"],
    changes: [
      {
        tag: "Added",
        text: "Assistant answers can include interactive views. Adjust sliders, toggles and presets to recompute values, charts and tables, then save scenarios and compare them with a baseline. On Web and Desktop you can orbit, zoom and explode 3D assemblies, and isolate or hide their parts.",
      },
      {
        tag: "Added",
        text: "In the terminal, Leader+J opens the latest interactive answer for keyboard exploration, and O opens it in the Web companion when Remote is on.",
      },
      {
        tag: "Added",
        text: "Desktop panels form a workbench. Dock Sessions and the Companion left, right or bottom, or float, resize, collapse and expand them with the mouse or keyboard. Desktop remembers the layout and each window's size, display and maximized state, and Reset workbench layout restores the defaults.",
      },
      {
        tag: "Added",
        text: "Web Reading Room panels dock, float and resize the same way. The layout survives closing the browser, is kept per profile and machine, and the phone layout is stored separately.",
      },
      {
        tag: "Changed",
        text: "Usage shows a partially priced cost as a recorded amount with its price coverage, such as \"$167.65 recorded\" and \"927 of 4,022 requests priced\", instead of an unreported or incomplete label. \"Not priced\" means no request has a price.",
      },
      {
        tag: "Changed",
        text: "Provider limits refresh on a steady schedule even with Usage closed. Each provider shows as soon as its check finishes, so a slow provider no longer delays the others. After sleep a missed check runs once, and Refresh returns at once.",
      },
      {
        tag: "Changed",
        text: "Web Usage keeps every provider listed and says why limits are missing, for example asking you to sign in.",
      },
      {
        tag: "Changed",
        text: "Context opens readable without a click: current use with remaining tokens and percent, estimated input by category and the context history.",
      },
      {
        tag: "Changed",
        text: "Desktop windows shrink to 480×360 points, open at 1360×860 on first launch and reopen on the display you last used. Desktop uses the visual system shared with Web, and pending decisions on both now use the amber attention color.",
      },
      {
        tag: "Changed",
        text: "Desktop voice chat starts from the Voice chat microphone beside Attach in the composer. Start, mute, unmute, interrupting playback and ending are separate controls.",
      },
      {
        tag: "Fixed",
        text: "Evidence links to files in a managed worktree of the Session's own repository open in Web and Desktop instead of showing \"Artifact not found\".",
      },
      {
        tag: "Fixed",
        text: "Desktop shows interactive views in long answers intact instead of truncating or redacting them with the answer text.",
      },
      {
        tag: "Fixed",
        text: "Opening a subagent from the phone Team panel keeps keyboard focus on the Team control, and the New project form spaces its sections evenly.",
      },
    ],
  },
  {
    version: "0.3.2",
    date: "2026-12-16",
    title: "Evidence previews, session controls and remote reconnects",
    tags: ["Added", "Changed", "Fixed"],
    changes: [
      {
        tag: "Added",
        text: "Open evidence links in Web and Desktop to browse folders, preview files and save originals. Supported audio and video can seek without downloading the entire file first.",
      },
      {
        tag: "Added",
        text: "When you leave a terminal session, YCoding prints the command to resume it.",
      },
      {
        tag: "Changed",
        text: "Stop now acknowledges the cancellation request while the session finishes stopping. Model changes take effect between steps.",
      },
      {
        tag: "Changed",
        text: "The runtime reduces background work under pressure and releases unused project resources when idle.",
      },
      {
        tag: "Fixed",
        text: "You can delete a session even if its worktree is gone. Deleting the session leaves project files untouched.",
      },
      {
        tag: "Fixed",
        text: "Remote reconnects reuse valid access, and syncing an unchanged push subscription avoids redundant writes.",
      },
      {
        tag: "Fixed",
        text: "A blank row now separates a terminal prompt from the preceding reply or activity block.",
      },
    ],
  },
  {
    version: "0.3.1",
    date: "2026-12-16",
    title: "Remote enrollment from the terminal",
    tags: ["Fixed"],
    changes: [
      {
        tag: "Fixed",
        text: "`ycoding remote enroll <enrollmentID> --relay <origin>` enrolls this machine again. It reads the one-use code at a hidden prompt, and `ycoding remote connect`, `disconnect`, `status` and `sessions` turn on, turn off and inspect the remote connection.",
      },
    ],
  },
  {
    version: "0.3.0",
    date: "2026-12-16",
    title: "Project Home, voice conversations, Google Meet and faster controls",
    tags: ["Added", "Changed", "Fixed"],
    changes: [
      {
        tag: "Added",
        text: "Project Home brings outcomes, decisions and member activity together. The Master can pick up unfinished work after a restart and route relevant context to each member.",
      },
      {
        tag: "Added",
        text: "From the Master Session in the terminal, you can change execution mode for current Project members and see which changes took effect.",
      },
      {
        tag: "Added",
        text: "Start a voice conversation with Gemini Live or OpenAI Realtime without changing your Session model. On the web, only Remote can request microphone access.",
      },
      {
        tag: "Added",
        text: "New Meeting lets you join Google Meet with a visible participant through a self-hosted connector across Desktop, Web and the terminal, keeping private engineering work separate from what the participant says aloud.",
      },
      {
        tag: "Changed",
        text: "Board, Focus and Timeline make it easier to follow work across prompts, inspect a step, compare runs with linked evidence and return to the same reading position.",
      },
      {
        tag: "Changed",
        text: "Slash commands complete immediately from scoped command catalogs and show pending prompt and decision feedback without waiting for a round trip across Desktop, Web and the terminal.",
      },
      {
        tag: "Changed",
        text: "Chrome’s Connect button explains routine access to new background tabs. You can include just the current tab for the next request, or revoke routine access without forgetting the profile. Previously paired profiles must opt in.",
      },
      {
        tag: "Changed",
        text: "The terminal transcript shows steps and intermediate responses inline instead of hiding them behind Details.",
      },
      {
        tag: "Fixed",
        text: "A same-version `ycoding update` on macOS can restore a missing Chrome native host registration without reinstalling YCoding or restarting its service.",
      },
      {
        tag: "Fixed",
        text: "Web review outcome toasts keep Retry and Close reachable on narrow screens and with enlarged text.",
      },
      {
        tag: "Fixed",
        text: "Inactive failed Project members can be detached without waking them, while active tasks, pending reviews, open goals and descendant work stay protected.",
      },
      {
        tag: "Fixed",
        text: "Project members and child Sessions can switch to available Antigravity models and use them without treating the provider launch as a shell command. Session tools keep their existing restrictions.",
      },
      {
        tag: "Fixed",
        text: "Usage keeps the known subtotal visible while requests are unpriced and refreshes it when catalog prices become available. Custom models without an applicable rate count as zero.",
      },
      {
        tag: "Fixed",
        text: "On macOS, `ycoding --server http://127.0.0.1:42889` can connect without a password prompt when the address matches your own registered local service. Remote connections still require authentication.",
      },
    ],
  },
  {
    version: "0.2.3",
    date: "2026-12-15",
    title: "More reliable Session lists and restarts",
    tags: ["Fixed"],
    changes: [
      {
        tag: "Fixed",
        text: "When you switch Sessions repeatedly, the local client now spaces out requests after the initial burst so the Session list is less likely to time out.",
      },
      {
        tag: "Fixed",
        text: "The terminal clears Session and shell list errors independently after a successful refresh. If the Shell tab can’t load its list, it shows the error and lets you press `r` to retry.",
      },
      {
        tag: "Fixed",
        text: "In the terminal’s Focus view, prompt text stays left-aligned with equal space above and below it, even after you resize the window.",
      },
      {
        tag: "Fixed",
        text: "On shutdown, the runtime waits for background reads to release the local store before reporting success, so they don’t block an immediate restart.",
      },
    ],
  },
  {
    version: "0.2.2",
    date: "2026-12-15",
    title: "Goal controls and more reliable Project handoffs",
    tags: ["Added", "Changed", "Fixed"],
    changes: [
      {
        tag: "Added",
        text: "In Desktop, use `/goal <objective>` to set a Goal or `/goal` to inspect it. You can also paste a multiline Goal in the terminal without sending it as a chat message.",
      },
      {
        tag: "Added",
        text: "Ask the agent to check this Session’s settings or todos, rename or pin the Session, or set its first Goal. Replacing or resuming a Goal stays under your control.",
      },
      {
        tag: "Added",
        text: "Project coordinators can check an assigned member’s pending work, reviews and Goal before sending another assignment.",
      },
      {
        tag: "Changed",
        text: "With Defer on, ordinary decisions stay in Review while independent work continues. Open reviews still prevent Goal completion. Answers Auto leaves uncertain forms for you and never answers an item already in Review.",
      },
      {
        tag: "Changed",
        text: "Web and Desktop show a soft halo around the composer while the visible Session is working. It clears when a decision needs you.",
      },
      {
        tag: "Changed",
        text: "On first open, YCoding backs up your local store and upgrades it from catalog 13 to 14. To return to v0.2.1, stop the runtime and restore the pre-upgrade backup. Restoring it rolls back later writes.",
      },
      {
        tag: "Fixed",
        text: "Loading a skill just as another Session update finishes no longer fails because the skill list is briefly out of date.",
      },
      {
        tag: "Fixed",
        text: "A fresh Board assignment can start after a shutdown interruption once dependencies and capacity allow. Restarting alone does not replay old work.",
      },
      {
        tag: "Fixed",
        text: "Decisions can settle while a model switch is waiting. The terminal keeps each choice tied to the right request and asks you to select again after reconnecting.",
      },
      {
        tag: "Fixed",
        text: "Usage can recover from an interrupted first load without waiting for another update. Desktop keeps context usage visible while a Step runs.",
      },
      {
        tag: "Fixed",
        text: "Remote requests can make progress while older subscriptions close, and a busy stream no longer holds up unrelated updates.",
      },
      {
        tag: "Fixed",
        text: "Background progress and handbacks can finish quietly without prompting for a second answer. A user message delivered alongside them still gets a response.",
      },
      {
        tag: "Fixed",
        text: "On macOS, the installer registers the native host in Chrome’s data directory. If Connect fails, the extension distinguishes a missing host from an unavailable service or interrupted pairing.",
      },
      {
        tag: "Fixed",
        text: "If native file watching takes too long to start, YCoding switches to polling instead of leaving the workspace waiting indefinitely.",
      },
    ],
  },
  {
    version: "0.2.1",
    date: "2026-12-14",
    title: "More reliable Session switching and remote recovery",
    tags: ["Changed", "Fixed"],
    changes: [
      {
        tag: "Changed",
        text: "YCoding reads recent compaction history and active skills from saved indexes instead of rebuilding them from the full conversation.",
      },
      {
        tag: "Changed",
        text: "On first open, YCoding backs up and upgrades your local store. To return to v0.2.0, stop the runtime and restore the pre-upgrade backup. Restoring it rolls back later writes.",
      },
      {
        tag: "Fixed",
        text: "Switching Sessions in Web no longer exhausts subscription slots when the previous Session closes late or a log is still streaming.",
      },
      {
        tag: "Fixed",
        text: "Web waits for a free slot before retrying a notification title lookup, avoiding repeated work when all lookups are busy.",
      },
      {
        tag: "Fixed",
        text: "Remote connections detect silent interruptions sooner and retry when the network changes, including on Windows.",
      },
      {
        tag: "Fixed",
        text: "Removing a Session with many children no longer risks a stack overflow.",
      },
    ],
  },
  {
    version: "0.2.0",
    date: "2026-12-14",
    title: "Ongoing Project work and more reliable connections",
    tags: ["Added", "Changed", "Fixed"],
    changes: [
      {
        tag: "Added",
        text: "Ask a Project’s Master to track an assignment, schedule a recurring check or follow up after Board work. Ask what’s due or blocked, or look up the evidence for a closed item by its work ID.",
      },
      {
        tag: "Changed",
        text: "Web and Desktop show the full conversation and let you collapse Project views.",
      },
      {
        tag: "Changed",
        text: "The runtime keeps large pending inputs and to-do lists out of the shared read cache so smaller Sessions can stay ready.",
      },
      {
        tag: "Changed",
        text: "When you first open an older local store, YCoding backs it up before upgrading it. Older versions cannot open the upgraded store. To downgrade, stop the runtime and restore a matching pre-upgrade backup. Restoring it rolls back later writes.",
      },
      {
        tag: "Fixed",
        text: "Remote connections can retry when the network returns instead of waiting for the next scheduled attempt.",
      },
      {
        tag: "Fixed",
        text: "Switching Sessions in Web no longer leaves an unsubscribe request waiting indefinitely behind other requests. Clearing notifications also cancels pending title lookups.",
      },
      {
        tag: "Fixed",
        text: "Reloading configuration across several workspaces no longer ties up the workers needed to finish the reload.",
      },
    ],
  },
  {
    version: "0.1.4",
    date: "2026-12-14",
    title: "Interactive tool results, file previews and workspace browsing",
    tags: ["Added", "Changed", "Fixed"],
    changes: [
      {
        tag: "Added",
        text: "In Web, open interactive MCP Apps directly from supported tool results in the conversation.",
      },
      {
        tag: "Added",
        text: "Preview Session files in your browser, including interactive HTML reports and media you can seek through.",
      },
      {
        tag: "Added",
        text: "Browse files and folders on the connected machine from Web. Open a workspace outside the recent list or insert a file path into a prompt without uploading the file.",
      },
      {
        tag: "Changed",
        text: "Projects and Workspaces use split views on larger screens and touch-friendly sheets on phones. Desktop details fit narrower windows.",
      },
      {
        tag: "Changed",
        text: "Desktop Focus keeps final replies, outcomes and failed tools visible. Expand details for one turn or the whole Session, and see where compaction happened and how much context it saved.",
      },
      { tag: "Changed", text: "Click Connect once to pair a Chrome profile. You still choose which tab to share." },
      {
        tag: "Fixed",
        text: "Session lists and live updates stay responsive when other subscriptions stall. Reconnecting closes superseded connections.",
      },
      {
        tag: "Fixed",
        text: "Automatic cleanup leaves worktrees alone when they are in use or their Git references change during cleanup.",
      },
    ],
  },
  {
    version: "0.1.3",
    date: "2026-12-13",
    title: "Orchestration handback, Goal fallback and Interaction port recovery",
    tags: ["Fixed"],
    changes: [
      {
        tag: "Fixed",
        text: "On Apple Silicon, ycoding update and the shell installer now accept the 0.1.3 archives. The CLI can launch its bundled runtime after installation.",
      },
      {
        tag: "Fixed",
        text: "Subagent handbacks wake the parent Session reliably and harden child notification delivery.",
      },
      {
        tag: "Fixed",
        text: "Goal continuations inherit the running Step's fallback configuration.",
      },
      {
        tag: "Fixed",
        text: "Interaction keeps background focus guarded and rediscovers Chrome service ports when reconnecting.",
      },
    ],
  },
  {
    version: "0.1.2",
    date: "2026-12-13",
    title: "Adaptive Goal steering, automatic housekeeping and Desktop reliability",
    tags: ["Added", "Fixed"],
    changes: [
      {
        tag: "Added",
        text: "Goal mode adapts its steering to recent progress and clarifications, and holds stalled loops until new evidence arrives.",
      },
      {
        tag: "Added",
        text: "Automatic housekeeping removes expired task logs, shell captures, snapshots, and safely merged worktrees on startup and hourly passes.",
      },
      {
        tag: "Fixed",
        text: "YCoding Desktop reuses a compatible shared service across runtime updates and loads your macOS login-shell PATH more reliably.",
      },
      {
        tag: "Fixed",
        text: "Subagents started before a Session compacts remain visible on Board and Timeline.",
      },
    ],
  },
  {
    version: "0.1.1",
    date: "2026-12-13",
    title: "Smoother background control and Session updates",
    tags: ["Changed", "Fixed"],
    changes: [
      { tag: "Changed", text: "Sessions stay responsive when a slow connection falls behind on live updates." },
      { tag: "Fixed", text: "Background computer control on macOS is less likely to move your pointer or interrupt the window you’re using." },
      { tag: "Fixed", text: "Usage and quota views stop refreshing once updated totals are ready." },
      { tag: "Fixed", text: "Fixed a shutdown hang that could occur while the service was reloading." },
    ],
  },
  {
    version: "0.1.0",
    date: "2026-12-13",
    title: "YCoding for Apple Silicon and the web",
    tags: ["Added"],
    changes: [
      { tag: "Added", text: "On Apple Silicon, install YCoding Desktop, the terminal app and their shared runtime from one release. Use --cli-only to skip Desktop." },
      { tag: "Added", text: "Switch between Board, Focus and Timeline to follow running tasks and review replies." },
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
