import type { SessionOrchestrationSummary, SessionOrchestrationTask } from "@ycoding-ai/client"
import { Plugin } from "@ycoding-ai/plugin/tui"
import { createEffect, createMemo, createSignal, For, onCleanup, Show } from "solid-js"
import {
  useCoordinationOptional,
  type BlockedSubagent,
  type SwarmNode,
  type SwarmNodeState,
} from "../../context/coordination"
import { useData } from "../../context/data"
import { useRoute } from "../../context/route"
import { useTheme } from "../../context/theme"
import { RailRow, RailSection, RailSubheading, useRail } from "../../routes/session/rail-section"
import { getGlyph } from "../../ui/glyph"
import { Locale } from "../../util/locale"
import { isActiveSubagent } from "../../util/subagent"
import { formatSubagentElapsed } from "../../util/time"

type SwarmBucket = "running" | "waiting" | "idle" | "failed" | "blocked" | "finished"

export type SwarmRow = {
  sessionID: string
  depth: number
  role: SwarmNode["role"]
  title: string
  state: SwarmNodeState | "blocked"
  bucket: SwarmBucket
  detail?: string
}

const swarmBuckets: Record<SwarmNodeState, SwarmBucket> = {
  idle: "idle",
  starting: "running",
  running: "running",
  supervising: "running",
  cancelling: "running",
  waiting: "waiting",
  failed: "failed",
  lost: "failed",
  completed: "finished",
  cancelled: "finished",
}

const swarmSummaryOrder: ReadonlyArray<SwarmBucket> = ["running", "waiting", "idle", "failed", "blocked", "finished"]

/** Flattens the recorded Master -> member -> subagent relationships depth first, in recorded order. */
export function swarmRows(nodes: ReadonlyArray<SwarmNode>, blocked: ReadonlyArray<BlockedSubagent> = []): SwarmRow[] {
  const known = new Set(nodes.map((node) => node.sessionID))
  const rows: SwarmRow[] = []
  const visited = new Set<string>()
  const visit = (parent: string | undefined, depth: number) => {
    nodes
      .filter((node) => (node.parentSessionID !== undefined && known.has(node.parentSessionID) ? node.parentSessionID : undefined) === parent)
      .forEach((node) => {
        if (visited.has(node.sessionID)) return
        visited.add(node.sessionID)
        rows.push({
          sessionID: node.sessionID,
          depth,
          role: node.role,
          title: node.title,
          state: node.state,
          bucket: swarmBuckets[node.state],
          ...(node.detail === undefined ? {} : { detail: node.detail }),
        })
        visit(node.sessionID, depth + 1)
      })
    blocked
      .filter((entry) => (known.has(entry.parentSessionID) ? entry.parentSessionID : undefined) === parent)
      .forEach((entry) =>
        rows.push({
          sessionID: entry.id,
          depth,
          role: "subagent",
          title: entry.agent,
          state: "blocked",
          bucket: "blocked",
          detail: entry.message ? `${entry.reason} · ${entry.message}` : entry.reason,
        }),
      )
  }
  visit(undefined, 0)
  return rows
}

export function swarmSummary(rows: ReadonlyArray<SwarmRow>) {
  return swarmSummaryOrder
    .map((bucket) => [bucket, rows.filter((row) => row.bucket === bucket).length] as const)
    .filter(([, count]) => count > 0)
    .map(([bucket, count]) => `${count} ${bucket}`)
    .join(" · ")
}

function SubagentRail(props: { sessionID: string }) {
  const route = useRoute()
  const data = useData()
  const page = createMemo(() => data.session.subagent.page(props.sessionID))
  const navigation = createMemo(() => data.session.subagent.navigation(props.sessionID))
  const [now, setNow] = createSignal(Date.now())
  createEffect(() => {
    const tasks = page()?.data ?? []
    if (!tasks.some((task) => isActiveSubagent(task.state))) return
    const interval = setInterval(() => setNow(Date.now()), 1000)
    onCleanup(() => clearInterval(interval))
  })

  const coordination = useCoordinationOptional()
  const swarm = createMemo(() => {
    const nodes = coordination?.swarmOf(props.sessionID)
    return nodes ? swarmRows(nodes, coordination?.blockedIn(nodes)) : undefined
  })

  return (
    <SubagentRailContent
      swarm={swarm()}
      tasks={page()?.data ?? []}
      summary={page()?.summary}
      position={navigation().position}
      now={now()}
      onSelect={(sessionID) => route.navigate({ type: "session", sessionID })}
      onLoadOlder={() => void data.session.subagent.loadOlder(props.sessionID)}
      onLoadNewer={() => void data.session.subagent.loadNewer(props.sessionID)}
    />
  )
}

export function SubagentRailContent(props: {
  tasks: ReadonlyArray<Pick<SessionOrchestrationTask, "sessionID" | "description" | "state" | "question" | "pinnedAt"> & { elapsed?: string }>
  summary?: SessionOrchestrationSummary
  swarm?: ReadonlyArray<SwarmRow>
  position?: "top" | "older"
  now?: number
  onSelect?: (sessionID: string) => void
  onLoadOlder?: () => void
  onLoadNewer?: () => void
}) {
  const { theme } = useTheme()
  const rail = useRail()
  const swarm = createMemo(() => ((props.swarm?.length ?? 0) > 1 ? props.swarm! : []))
  const waiting = createMemo(
    () => (props.summary?.waiting ?? props.tasks.filter((task) => task.question?.text?.trim()).length) + swarm().filter((row) => row.bucket === "waiting").length,
  )
  const summary = createMemo(() =>
    swarm().length > 0
      ? swarmSummary(swarm())
      : `${props.summary?.running ?? props.tasks.filter((task) => task.state === "running").length}/${props.summary?.total ?? props.tasks.length} running${
          waiting() ? ` · ${waiting()} waiting` : ""
        }`,
  )
  const more = createMemo(() => (props.position === "top" ? Math.max(0, (props.summary?.total ?? props.tasks.length) - props.tasks.length) : 0))
  const pinned = createMemo(() => props.tasks.filter((task) => task.pinnedAt !== undefined))
  const remaining = createMemo(() => props.tasks.filter((task) => task.pinnedAt === undefined))

  return (
    <Show when={props.tasks.length > 0 || (props.summary?.total ?? 0) > 0 || swarm().length > 0}>
      <RailSection section="subagents" title="SUBAGENTS" summary={summary()} attention={waiting() > 0}>
        <Show when={pinned().length > 0}>
          <RailRow label="Pinned" value={String(pinned().length)} />
        </Show>
        <For each={[...pinned(), ...remaining()]}>
          {(task, index) => {
            const blocked = () => Boolean(task.question?.text?.trim())
            const glyph = () => getGlyph(blocked() ? "awaitingInput" : "subagent")
            const label = () => {
              const raw = `${glyph().glyph ?? ""} ${String(task.description ?? "").trim()}`.trim() || task.sessionID.slice(0, 8)
              return Locale.truncate(raw, 80)
            }
            const value = () => {
              const q = task.question?.text?.trim()
              if (q) return Locale.truncate(q, 60)
              if (task.state === "supervising") return "supervising"
              if (task.state === "waiting") return "awaiting input"
              const elapsed = (task as { elapsed?: string }).elapsed ?? formatSubagentElapsed(task as SessionOrchestrationTask, props.now ?? Date.now())
              return Locale.truncate(String(elapsed ?? "running").trim() || "running", 60)
            }
            return (
              <box width="100%" flexDirection="column" flexShrink={0}>
                <box width="100%" onMouseUp={() => props.onSelect?.(task.sessionID)}>
                  <RailRow
                    label={label()}
                    value={value()}
                    valueColor={blocked() ? theme.text.feedback.warning.default : theme.text.feedback.info.default}
                  />
                </box>
                <Show when={rail?.allExpanded() && index() < props.tasks.length - 1}>
                  <box height={1} flexShrink={0} />
                </Show>
              </box>
            )
          }}
        </For>
        <Show when={swarm().length > 0}>
          <RailSubheading>Swarm</RailSubheading>
          <For each={swarm()}>
            {(row) => {
              const attention = () => row.bucket === "waiting" || row.bucket === "failed" || row.bucket === "blocked"
              return (
                <box width="100%" flexDirection="column" flexShrink={0} paddingLeft={row.depth * 2}>
                  <box width="100%" onMouseUp={() => row.bucket !== "blocked" && props.onSelect?.(row.sessionID)}>
                    <RailRow
                      label={row.title}
                      value={`${row.role} · ${row.state}`}
                      valueColor={attention() ? theme.text.feedback.warning.default : theme.text.feedback.info.default}
                    />
                  </box>
                  <Show when={row.detail}>
                    {(detail) => <text fg={theme.text.feedback.warning.default}>{Locale.truncate(detail(), 120)}</text>}
                  </Show>
                </box>
              )
            }}
          </For>
        </Show>
        <Show when={more() > 0}>
          <box onMouseUp={() => props.onLoadOlder?.()}>
            <RailRow label={`+${more()} more`} value="older" />
          </box>
        </Show>
        <Show when={props.position === "older" && props.onLoadNewer}>
          <box onMouseUp={() => props.onLoadNewer?.()}>
            <RailRow label="newer" value="top" />
          </box>
        </Show>
      </RailSection>
    </Show>
  )
}

export default Plugin.define({
  id: "internal:sidebar-subagents",
  setup(context) {
    context.ui.slot("sidebar.content", (props) => <SubagentRail sessionID={props.sessionID} />)
  },
})
