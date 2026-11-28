import { TextAttributes } from "@opentui/core"
import { useTerminalDimensions } from "@opentui/solid"
import { createMemo, createSignal, For, Show } from "solid-js"
import { useCoordinationOptional, type SwarmFeedEntry } from "../../context/coordination"
import { Keymap } from "../../context/keymap"
import { useRoute } from "../../context/route"
import { useTheme } from "../../context/theme"
import { swarmRows, type SwarmRow } from "../../feature-plugins/sidebar/subagents"
import { DialogHeader, DialogTitle, useDialog } from "../../ui/dialog"
import { Locale } from "../../util/locale"

export const SWARM_BOARD_COMMAND = "swarm.board"

const parts = ["roster", "feed", "details"] as const
type Part = (typeof parts)[number]

export function swarmStatus(rows: ReadonlyArray<SwarmRow>) {
  const count = (bucket: SwarmRow["bucket"]) => rows.filter((row) => row.bucket === bucket).length
  const active = count("running")
  const waiting = count("waiting")
  const blocked = count("blocked")
  return { active, waiting, blocked, text: `${active} active · ${waiting} waiting · ${blocked} blocked` }
}

export function windowAround(length: number, selected: number, size: number) {
  const start = Math.max(0, Math.min(selected - Math.floor(size / 2), length - size))
  return { start, end: Math.min(length, start + size) }
}

export function eventTime(created: number) {
  return new Date(created).toLocaleTimeString(undefined, { timeStyle: "medium", hourCycle: "h23" })
}

function useSwarm(sessionID: () => string) {
  const coordination = useCoordinationOptional()
  const nodes = createMemo(() => coordination?.swarmOf(sessionID()))
  const rows = createMemo(() => {
    const current = nodes()
    return current ? swarmRows(current, coordination?.blockedIn(current)) : []
  })
  const feed = createMemo(() => {
    const current = nodes()
    return current ? (coordination?.feedOf(current) ?? []) : []
  })
  return { rows, feed, exists: () => rows().length > 1, readStatus: () => coordination?.swarmReadStatus(sessionID()) }
}

export function useSwarmAvailable(sessionID: () => string) {
  return useSwarm(sessionID).exists
}

export function SwarmStatusRow(props: { sessionID: string }) {
  const { theme } = useTheme()
  const swarm = useSwarm(() => props.sessionID)
  const shortcut = Keymap.useShortcut(SWARM_BOARD_COMMAND)
  const status = createMemo(() => swarmStatus(swarm.rows()))
  const attention = () => status().waiting > 0 || status().blocked > 0
  return (
    <Show when={swarm.exists() || swarm.readStatus() === "loading" || swarm.readStatus() === "unavailable"}>
      <box id="session.swarm.status" flexDirection="row" height={1} flexShrink={0} paddingLeft={3} paddingRight={3} gap={2}>
        <text fg={theme.text.subdued} wrapMode="none" flexShrink={0}>
          SWARM
        </text>
        <text
          fg={swarm.readStatus() === "unavailable" || attention() ? theme.text.feedback.warning.default : swarm.readStatus() === "loading" ? theme.text.subdued : theme.text.feedback.info.default}
          wrapMode="none"
          truncate
          flexShrink={1}
        >
          {swarm.readStatus() === "loading" ? "Loading swarm…" : swarm.readStatus() === "unavailable" ? "Swarm unavailable" : status().text}
        </text>
        <box flexGrow={1} />
        <Show when={swarm.exists() && shortcut()}>
          <text fg={theme.text.subdued} wrapMode="none" flexShrink={0}>
            {shortcut()} board
          </text>
        </Show>
      </box>
    </Show>
  )
}

function layoutFor(height: number, rows: number, feed: number) {
  const available = Math.max(9, height - Math.floor(height / 4) - 7)
  const roster = Math.max(3, Math.min(rows, Math.floor(available * 0.35)))
  const list = Math.max(3, Math.min(Math.max(feed, 3), Math.floor(available * 0.35)))
  return { roster, feed: list, details: Math.max(3, available - roster - list) }
}

export function SwarmBoard(props: { sessionID: string }) {
  const { theme } = useTheme().contextual("elevated")
  const dialog = useDialog()
  const route = useRoute()
  const dimensions = useTerminalDimensions()
  const swarm = useSwarm(() => props.sessionID)
  const [part, setPart] = createSignal<Part>("roster")
  const [rosterIndex, setRosterIndex] = createSignal(0)
  const [pinned, setPinned] = createSignal<string>()
  const [detailsOffset, setDetailsOffset] = createSignal(0)

  const layout = createMemo(() => layoutFor(dimensions().height, swarm.rows().length, swarm.feed().length))
  const following = () => pinned() === undefined || swarm.feed().every((entry) => entry.id !== pinned())
  const feedIndex = createMemo(() => {
    const entries = swarm.feed()
    return following() ? entries.length - 1 : entries.findIndex((entry) => entry.id === pinned())
  })
  const selectedEntry = createMemo<SwarmFeedEntry | undefined>(() => swarm.feed()[feedIndex()])
  const titleOf = (sessionID: string) => swarm.rows().find((row) => row.sessionID === sessionID)?.title ?? sessionID
  const activity = createMemo(
    () =>
      new Map(
        swarm.rows().map((row) => {
          const latest = swarm.feed().findLast((entry) => (row.bucket === "blocked" ? entry.id === row.sessionID : entry.sessionID === row.sessionID))
          return [row.sessionID, row.bucket === "blocked" ? (latest?.reason ?? row.detail ?? "") : (latest?.label ?? "")]
        }),
      ),
  )
  const detailLines = createMemo(() => {
    const entry = selectedEntry()
    if (!entry) return []
    return [
      ["Event", entry.id],
      ["Type", entry.type],
      ["Session", `${titleOf(entry.sessionID)} (${entry.sessionID})`],
      ["Time", eventTime(entry.created)],
      ["Summary", entry.summary],
      ...entry.details,
    ] as ReadonlyArray<readonly [string, string]>
  })

  const moveFeed = (step: number) => {
    const entries = swarm.feed()
    if (entries.length === 0) return
    const next = Math.max(0, Math.min(entries.length - 1, feedIndex() + step))
    setPinned(next === entries.length - 1 ? undefined : entries[next]!.id)
    setDetailsOffset(0)
  }
  const follow = () => {
    setPinned(undefined)
    setDetailsOffset(0)
  }
  const move = (step: number) => {
    if (part() === "roster") setRosterIndex((index) => Math.max(0, Math.min(swarm.rows().length - 1, index + step)))
    else if (part() === "feed") moveFeed(step)
    else setDetailsOffset((offset) => Math.max(0, Math.min(Math.max(0, detailLines().length - layout().details), offset + step)))
  }
  const cycle = (step: number) => setPart((current) => parts[(parts.indexOf(current) + step + parts.length) % parts.length]!)
  const open = () => {
    const row = swarm.rows()[rosterIndex()]
    if (part() !== "roster" || !row || row.bucket === "blocked") return
    dialog.clear()
    route.navigate({ type: "session", sessionID: row.sessionID })
  }

  Keymap.createLayer(() => ({
    mode: "modal",
    commands: [
      { bind: "tab", title: "Next board part", group: "Swarm board", run: () => cycle(1) },
      { bind: "shift+tab", title: "Previous board part", group: "Swarm board", run: () => cycle(-1) },
      { bind: "up", title: "Move up", group: "Swarm board", run: () => move(-1) },
      { bind: "k", title: "Move up", group: "Swarm board", run: () => move(-1) },
      { bind: "down", title: "Move down", group: "Swarm board", run: () => move(1) },
      { bind: "j", title: "Move down", group: "Swarm board", run: () => move(1) },
      { bind: "pageup", title: "Page up", group: "Swarm board", run: () => move(-layout().feed) },
      { bind: "pagedown", title: "Page down", group: "Swarm board", run: () => move(layout().feed) },
      { bind: "f", title: "Follow the live feed", group: "Swarm board", run: follow },
      { bind: "end", title: "Follow the live feed", group: "Swarm board", run: follow },
      { bind: "enter", title: "Open the selected session", group: "Swarm board", run: open },
    ],
  }))

  const heading = (name: Part, label: string, note?: string) => (
    <box flexDirection="row" gap={2} flexShrink={0}>
      <text
        fg={part() === name ? theme.text.action.primary.default : theme.text.subdued}
        attributes={part() === name ? TextAttributes.BOLD : undefined}
        onMouseUp={() => setPart(name)}
      >
        {part() === name ? "▸ " : "  "}
        {label}
      </text>
      <Show when={note}>
        <text fg={theme.text.subdued}>{note}</text>
      </Show>
    </box>
  )

  const rosterWindow = createMemo(() => windowAround(swarm.rows().length, rosterIndex(), layout().roster))
  const feedWindow = createMemo(() => windowAround(swarm.feed().length, feedIndex(), layout().feed))
  const detailsWindow = createMemo(() => detailLines().slice(detailsOffset(), detailsOffset() + layout().details))

  return (
    <box paddingBottom={1} gap={1}>
      <DialogHeader
        title={
          <DialogTitle>
            Swarm board
          </DialogTitle>
        }
      />
      <box paddingLeft={3} paddingRight={3} flexDirection="column" flexShrink={0}>
        {heading("roster", "ROSTER", swarmStatus(swarm.rows()).text)}
        <For each={swarm.rows().slice(rosterWindow().start, rosterWindow().end)}>
          {(row, offset) => {
            const selected = () => rosterWindow().start + offset() === rosterIndex() && part() === "roster"
            const warn = row.bucket === "waiting" || row.bucket === "failed" || row.bucket === "blocked"
            return (
              <box flexDirection="row" height={1} paddingLeft={2 + row.depth * 2} onMouseUp={() => setRosterIndex(rosterWindow().start + offset())}>
                <text fg={selected() ? theme.text.action.primary.default : theme.text.default} wrapMode="none" truncate flexGrow={1} flexShrink={1}>
                  {selected() ? "› " : "  "}
                  {row.title}
                </text>
                <text fg={theme.text.subdued} wrapMode="none" truncate width={26} flexShrink={0}>
                  {activity().get(row.sessionID)}
                </text>
                <text fg={warn ? theme.text.feedback.warning.default : theme.text.feedback.info.default} wrapMode="none" width={24} flexShrink={0}>
                  {`${row.role} · ${row.state}`}
                </text>
              </box>
            )
          }}
        </For>
      </box>
      <box paddingLeft={3} paddingRight={3} flexDirection="column" flexShrink={0}>
        {heading("feed", "FEED", following() ? "live" : "paused · f follow")}
        <Show when={swarm.feed().length === 0}>
          <text fg={theme.text.subdued}>  No execution events yet</text>
        </Show>
        <For each={swarm.feed().slice(feedWindow().start, feedWindow().end)}>
          {(entry, offset) => {
            const selected = () => feedWindow().start + offset() === feedIndex()
            return (
              <box
                flexDirection="row"
                height={1}
                gap={1}
                paddingLeft={2}
                onMouseUp={() => {
                  setPart("feed")
                  setPinned(feedWindow().start + offset() === swarm.feed().length - 1 ? undefined : entry.id)
                  setDetailsOffset(0)
                }}
              >
                <text fg={selected() ? theme.text.action.primary.default : theme.text.subdued} wrapMode="none" flexShrink={0}>
                  {selected() ? "›" : " "} {eventTime(entry.created)}
                </text>
                <text
                  fg={entry.reason ? theme.text.feedback.warning.default : theme.text.default}
                  wrapMode="none"
                  truncate
                  flexShrink={1}
                >
                  {entry.label}  {entry.summary}
                </text>
              </box>
            )
          }}
        </For>
      </box>
      <box paddingLeft={3} paddingRight={3} flexDirection="column" flexShrink={0}>
        {heading("details", "DETAILS")}
        <Show when={selectedEntry()} fallback={<text fg={theme.text.subdued}>  Select an event</text>}>
          <For each={detailsWindow()}>
            {([key, value]) => (
              <box flexDirection="row" paddingLeft={2} gap={1}>
                <text fg={theme.text.subdued} wrapMode="none" width={13} flexShrink={0}>
                  {key}
                </text>
                <text
                  fg={key === "Reason" ? theme.text.feedback.warning.default : theme.text.default}
                  wrapMode="word"
                  flexShrink={1}
                >
                  {Locale.truncate(value, 400)}
                </text>
              </box>
            )}
          </For>
        </Show>
      </box>
      <box paddingLeft={3} flexShrink={0}>
        <text fg={theme.text.subdued}>tab part · ↑↓ move · f follow · enter open session · esc close</text>
      </box>
    </box>
  )
}
