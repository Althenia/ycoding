import { navigateWorkspace } from "./composer-shortcuts"
import { For, Show, createMemo, type JSX } from "solid-js"
import { commandPreview } from "@ycoding-ai/remote/atelier"
import { Icon } from "../../ui/icon"
import { useRemote } from "../context"
import { parseUnifiedPatch } from "../file-change-diff"
import { formatPartDuration } from "../projection"
import { scenarioEntries } from "../scenario-sync"
import { boardDetail, type BoardChanges } from "./board-model"
import { answerBlocks, answerProse } from "./intelligent/answer"
import { updateBlock } from "./intelligent/block-state"
import { hasTypedAnswer, openWorkingGroup } from "./intelligent/answer-workspace"
import { AnswerLive } from "./intelligent/continuity"
import { savedResult } from "./intelligent/intelligent-block"
import { savedList } from "./intelligent/scenario-saved"
import { responseReason, type PromptUnit, type UnitStatus } from "./prompt-units"
import { liveStatusLine, stepsLabel } from "./unit-status"
import { sessionProjectLabel } from "../view-model"
import { landingActiveRows } from "./landing-model"
import { WorkspaceOverview } from "./workspace-overview"
import "./session-board-lanes.css"

const statusWord: Readonly<Record<UnitStatus, string>> = {
  running: "Running",
  done: "Done",
  failed: "Failed",
  interrupted: "Interrupted",
}

type ChangedFile = BoardChanges["files"][number]

type SavedScenarioRow = {
  readonly unitID: string
  readonly blockTitle: string
  readonly scope: string
  readonly entryID: string
  readonly label: string
  readonly summary: string
  readonly revision: number
}

export function SessionBoardLanes(props: {
  readonly title: string
  readonly units: readonly PromptUnit[]
  readonly changes: readonly BoardChanges[]
  readonly pendingCount: number
  readonly olderHistory: boolean
  readonly olderLoading: boolean
  readonly zoom: number
  readonly now?: () => number
  readonly onOpenUnit: (unitID: string, messageID?: string) => void
  readonly onOpenSession?: (sessionID: string) => void
  readonly onAttempt?: (eventID: string, messageID: string) => void
  readonly onLoadOlder: () => void
  readonly onPreview?: (selector: string) => void
  readonly onJumpPending: () => void
  readonly onJumpWorkflow: () => void
}): JSX.Element {
  const remote = useRemote()
  const detail = createMemo(() => boardDetail(props.zoom))
  const latest = createMemo(() => props.units.at(-1))
  const prompts = createMemo(() => new Map(props.units.map(unit => [unit.id, unit])))
  const working = createMemo(() => {
    const state = remote.state()
    return landingActiveRows({
      tasks: state.team?.tasks,
      shells: state.team?.shells,
      sessions: state.sessions,
      activeRunningSessionID: state.view?.status === "running" ? state.view.id : undefined,
      activeRunningStartedAt: state.view?.status === "running" ? state.view.executionStarted : undefined,
      workspaceLabel: sessionProjectLabel,
    }).length > 0
  })

  const latestFiles = createMemo((): readonly ChangedFile[] => {
    const unit = latest()
    if (!unit) return []
    const ids = new Set(unit.messageIDs)
    return props.changes
      .filter((change) => ids.has(change.placementMessageID))
      .flatMap((change) => change.files)
  })

  const previewFile = createMemo(() => latestFiles().find((file) => file.diff && !file.unavailable))
  const previewPatch = createMemo(() => {
    const patch = previewFile()?.diff
    return patch ? parseUnifiedPatch(patch)?.unified : undefined
  })
  const patchLimit = createMemo(() => (detail() === "detail" ? 16 : 8))

  const savedScenarios = createMemo((): readonly SavedScenarioRow[] => {
    const index = remote.state().view?.scenarios
    return props.units.flatMap((unit) => {
      const final = unit.final
      if (!final) return []
      return answerBlocks(final.messageID, final.ordinal, final.text).flatMap((block) =>
        savedList(scenarioEntries(index, { messageID: final.messageID, part: final.ordinal, blockID: block.id })).map((entry) => ({
          unitID: unit.id,
          blockTitle: block.spec.title,
          scope: block.scope,
          entryID: entry.id,
          label: entry.label,
          summary: savedResult(entry),
          revision: entry.revision,
        })),
      )
    })
  })

  const typedUnitID = createMemo(() => props.units.findLast((unit) => hasTypedAnswer(unit.final?.text))?.id)

  const recordedFiles = createMemo((): readonly (ChangedFile & { readonly unitID?: string; readonly promptID?: string })[] => {
    const owner = new Map<string, PromptUnit>()
    for (const unit of props.units) {
      for (const messageID of unit.messageIDs) owner.set(messageID, unit)
    }
    const seen = new Set<string>()
    return props.changes
      .flatMap((change) => {
        const unit = owner.get(change.placementMessageID)
        return change.files.map((file) => ({ ...file, unitID: unit?.id, promptID: unit?.promptID }))
      })
      .filter((file) => {
        if (seen.has(file.path)) return false
        seen.add(file.path)
        return true
      })
  })

  const latestProse = createMemo(() => {
    const answer = latest()?.partial ?? latest()?.final
    return answer ? answerProse(answer.text, answerBlocks(answer.messageID, answer.ordinal, answer.text).length > 0).trim() : ""
  })

  return (
    <section class="session-board" data-detail={detail()} aria-label={`${props.title} board`}>
      <header class="session-board__bar">
        <h2 class="session-board__title">{props.title}</h2>
        <div class="session-board__bar-actions">
          <Show when={props.pendingCount > 0}>
            <button
              type="button"
              class="button button--ghost button--small session-board__pending-btn"
              onClick={props.onJumpPending}
            >
              <Icon name="alert" size={14} />
              {props.pendingCount === 1 ? "1 pending request" : `${props.pendingCount} pending requests`}
            </button>
          </Show>
          <Show when={props.olderHistory}>
            <button
              type="button"
              class="button button--ghost button--small"
              disabled={props.olderLoading}
              onClick={props.onLoadOlder}
            >
              {props.olderLoading ? "Reaching further back…" : "Load older history"}
            </button>
          </Show>
          <button
            type="button"
            class="button button--ghost button--small"
            data-action="board-sessions"
            onClick={() => navigateWorkspace(4)}
          >
            <Icon name="columns" size={14} />
            Sessions
          </button>
        </div>
      </header>

      <div class="session-board__lanes">
        <section class="session-board__lane session-board__lane--conversation" data-board-lane="conversation" aria-label="Conversation">
          <h3 class="session-board__lane-title">Conversation</h3>
          <ol class="session-board__prompts">
            <For each={[...prompts().keys()]}>
              {(id) => {
                const unit = () => prompts().get(id)!
                return (
                  <li>
                    <button
                      type="button"
                      class="session-board__prompt-btn"
                      data-latest={unit().id === latest()?.id ? "" : undefined}
                      onClick={() => props.onOpenUnit(unit().id, unit().promptID)}
                    >
                      <span class="session-board__prompt-text">{unit().prompt ?? "Continued work"}</span>
                      <span class="session-board__prompt-meta">
                        <span class="session-board__status" data-status={unit().status}>
                          <span class="session-board__status-dot" aria-hidden="true" />
                          {statusWord[unit().status]}
                        </span>
                        <Show when={unit().attachments.length > 0}>
                          <span>{unit().attachments.length === 1 ? "1 attachment" : `${unit().attachments.length} attachments`}</span>
                        </Show>
                      </span>
                    </button>
                  </li>
                )
              }}
            </For>
          </ol>
        </section>

        <section class="session-board__lane session-board__lane--result" data-board-lane="result" aria-label="Working result">
          <h3 class="session-board__lane-title">Working result</h3>
          <Show when={working()}><WorkspaceOverview selected onOpenSession={props.onOpenSession} /></Show>
          <Show when={latest()}>
            {(unit) => (
              <>
                <div class="session-board__result-head">
                  <span class="session-board__status" data-status={unit().status}>
                    <span class="session-board__status-dot" aria-hidden="true" />
                    {statusWord[unit().status]}
                  </span>
                  <p class="session-board__result-meta">
                    <span>{stepsLabel(unit().steps)}</span>
                    <span>{unit().tools === 1 ? "1 tool" : `${unit().tools} tools`}</span>
                    <Show when={unit().children.length > 0}>
                      <span>{unit().children.length === 1 ? "1 subagent" : `${unit().children.length} subagents`}</span>
                    </Show>
                  </p>
                </div>

                <Show when={unit().status === "running"}>
                  <p class="session-board__prose" data-live="" role="status">
                    {liveStatusLine(unit(), props.now ? props.now() : Date.now())}
                  </p>
                </Show>
                <Show when={unit().final && hasTypedAnswer(unit().final!.text) ? unit().final : undefined}>
                  {(final) => <AnswerLive messageID={final().messageID} ordinal={final().ordinal} text={final().text} />}
                </Show>
                <Show when={latestProse()}>{(prose) => <p class="session-board__prose">{prose()}</p>}</Show>
                <Show when={responseReason(unit())}>{(reason) => <p class="session-board__prose" role="status">{reason()}</p>}</Show>

                <Show when={unit().recent.length > 0}>
                  <ul class="session-board__tools">
                    <For each={unit().recent}>
                      {(tool) => (
                        <li data-tone={tool.tone}>
                          <span class="session-board__tool-mark" aria-hidden="true" />
                          <span class="session-board__tool-name">{tool.summary}</span>
                          <Show when={tool.duration !== undefined}>
                            <span>{formatPartDuration(tool.duration!)}</span>
                          </Show>
                        </li>
                      )}
                    </For>
                  </ul>
                </Show>

                <Show when={unit().children.length > 0}>
                  <ul class="session-board__sublist" aria-label="Subagents">
                    <For each={unit().children}>
                      {(child) => (
                        <li>
                          <button
                            type="button"
                            class="session-board__row-btn"
                            disabled={!props.onOpenSession}
                            onClick={() => props.onOpenSession?.(child.sessionID)}
                          >
                            <span class="session-board__row-label">{child.description ?? child.agent ?? child.sessionID}</span>
                            <Icon name="chevron-right" size={14} />
                          </button>
                        </li>
                      )}
                    </For>
                  </ul>
                </Show>

                <Show when={unit().shells.length > 0}>
                  <ul class="session-board__sublist" aria-label="Shells">
                    <For each={unit().shells}>
                      {(shell) => (
                        <li>
                          <button
                            type="button"
                            class="session-board__row-btn"
                            disabled={!props.onAttempt}
                            onClick={() => props.onAttempt?.(shell.eventID, shell.messageID)}
                          >
                            <span class="session-board__row-label">{commandPreview(shell.command) ?? "Command not recorded"}</span>
                            <span>{shell.status}</span>
                          </button>
                        </li>
                      )}
                    </For>
                  </ul>
                </Show>

                <Show when={latestFiles().length > 0}>
                  <div class="session-board__diff" role="region" aria-label="Recorded changes">
                    <For each={latestFiles().slice(0, detail() === "detail" ? 6 : 3)}>
                      {(file) => (
                        <div class="session-board__diff-head">
                          <code class="session-board__diff-path">{file.path}</code>
                          <span>
                            <span class="session-board__added">+{file.additions}</span>{" "}
                            <span class="session-board__removed">−{file.deletions}</span>
                          </span>
                        </div>
                      )}
                    </For>
                    <Show when={previewPatch()?.length}>
                      <div class="session-board__patch" role="region" aria-label={`Diff preview: ${previewFile()?.path ?? "file"}`}>
                        <For each={previewPatch()?.slice(0, patchLimit())}>
                          {(line) => (
                            <code data-line={line.kind}>
                              {line.kind === "added" ? "+ " : line.kind === "removed" ? "− " : ""}
                              {line.text}
                            </code>
                          )}
                        </For>
                      </div>
                    </Show>
                  </div>
                </Show>
              </>
            )}
          </Show>
        </section>

        <section class="session-board__lane session-board__lane--saved" data-board-lane="saved" aria-label="Saved">
          <h3 class="session-board__lane-title">Saved</h3>
          <Show
            when={savedScenarios().length > 0 || recordedFiles().length > 0}
            fallback={<p class="session-board__empty">No saved scenarios or diffs yet.</p>}
          >
            <Show when={savedScenarios().length > 0}>
              <div class="session-board__saved-section">
                <p class="session-board__saved-label">Scenarios</p>
                <ol class="session-board__saved-list">
                  <For each={savedScenarios()}>
                    {(entry) => (
                      <li>
                        <button
                          type="button"
                          class="session-board__saved-btn"
                          data-scenario={entry.entryID}
                          data-scope={entry.scope}
                          onClick={() => {
                            props.onPreview?.(`[data-scope="${CSS.escape(entry.scope)}"][data-scenario="${CSS.escape(entry.entryID)}"]`)
                            updateBlock(entry.scope, { viewing: entry.entryID })
                            openWorkingGroup(entry.unitID)
                          }}
                        >
                          <strong>{entry.label}</strong>
                          <span class="session-board__saved-meta">
                            {entry.blockTitle} · {entry.summary} · r{entry.revision}
                          </span>
                        </button>
                      </li>
                    )}
                  </For>
                </ol>
              </div>
            </Show>

            <Show when={recordedFiles().length > 0}>
              <div class="session-board__saved-section">
                <p class="session-board__saved-label">Changed files</p>
                <ul class="session-board__saved-list">
                  <For each={recordedFiles().slice(0, detail() === "detail" ? 12 : 6)}>
                    {(file) => (
                      <li>
                        <Show
                          when={file.unitID !== undefined ? file.unitID : undefined}
                          fallback={
                            <div class="session-board__saved-item">
                              <code class="session-board__diff-path">{file.path}</code>
                              <span class="session-board__saved-meta">
                                <span class="session-board__added">+{file.additions}</span>{" "}
                                <span class="session-board__removed">−{file.deletions}</span>
                              </span>
                            </div>
                          }
                        >
                          {(unitID) => (
                            <button
                              type="button"
                              class="session-board__saved-btn"
                              onClick={() => props.onOpenUnit(unitID(), file.promptID)}
                            >
                              <code class="session-board__diff-path">{file.path}</code>
                              <span class="session-board__saved-meta">
                                <span class="session-board__added">+{file.additions}</span>{" "}
                                <span class="session-board__removed">−{file.deletions}</span>
                              </span>
                            </button>
                          )}
                        </Show>
                      </li>
                    )}
                  </For>
                </ul>
              </div>
            </Show>
          </Show>

          <Show when={typedUnitID()}>
            {(unitID) => (
              <button
                type="button"
                class="button button--ghost button--small session-board__prompt-view-btn"
                data-action="open-prompt-view"
                onClick={() => {
                  props.onPreview?.(".session-board__prompt-view-btn")
                  openWorkingGroup(unitID())
                }}
              >
                Open prompt view
              </button>
            )}
          </Show>
        </section>
      </div>
      <button type="button" class="button button--ghost button--small session-board__jump" data-action="board-workflow" onClick={props.onJumpWorkflow}>Workflow</button>
    </section>
  )
}
