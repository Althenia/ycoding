import { For, Show, createMemo, type JSX } from "solid-js"
import { Icon } from "../../ui/icon"
import { Modal } from "../../ui/modal"
import { responseReason } from "./prompt-units"
import { answerProse } from "./intelligent/answer"
import type { SheetHandlers } from "./board"
import { CANVAS, boardRelations, shellCommand, shellFailed, shellOutcome, type Board, type CanvasSheet } from "./board-model"

export function TerminalAttempts(props: { readonly sheet: Extract<CanvasSheet, { kind: "shell" }>; readonly handlers: SheetHandlers }): JSX.Element {
  return <ul class="board-sheet__well board-sheet__terminal recess" data-scroll={props.sheet.shells.length > CANVAS.shells ? "" : undefined}>
    <For each={props.sheet.shells.map(shell => JSON.stringify([shell.messageID, shell.eventID]))}>{(_, index) => {
      const shell = () => props.sheet.shells[index()]!
      const command = () => shellCommand(shell())
      return <li>
        <button type="button" class="board-attempt" data-attempt={shell().eventID} data-attempt-message={shell().messageID} disabled={!props.handlers.onAttempt}
          aria-label={`Inspect command ${index() + 1}: ${command()} · ${shellOutcome(shell())}`}
          onClick={event => {
            event.stopPropagation()
            props.handlers.onAttempt?.(shell().eventID, shell().messageID, props.sheet.id)
          }}>
          <code>{command()}</code>
          <span class="board-sheet__exit" data-failed={shellFailed(shell()) ? "" : undefined} data-ok={!shellFailed(shell()) && shell().exit === 0 ? "" : undefined}>{shellOutcome(shell())}</span>
          <span class="board-attempt__open">Open in Focus<Icon name="arrow-up-right" size={14} /></span>
        </button>
      </li>
    }}</For>
  </ul>
}

export function BoardInspection(props: {
  readonly trigger: HTMLElement
  readonly keys: readonly string[]
  readonly sheets: ReadonlyMap<string, CanvasSheet>
  readonly board: Board
  readonly handlers: SheetHandlers
  readonly onClose: () => void
}): JSX.Element {
  const groups = createMemo(() => new Map(props.board.groups.map(group => [group.id, group.unit])))
  const related = (sheet: CanvasSheet) => {
    const ids = boardRelations(props.board, new Set([sheet.id])).sheets
    return [...props.sheets.values()].filter(other => ids.has(other.id)).map(other => {
      if (other.kind === "subagent") return `Subagent: ${other.task.description ?? other.task.sessionID}`
      if (other.kind === "gate") return `Gate: ${other.gate.title}`
      if (other.kind === "shell") return "Terminal"
      if (other.kind === "live") return "Live control"
      if (other.kind === "agent") return other.unit.agent ?? "Agent"
      return other.kind === "prompt" ? "Prompt" : "Diff"
    })
  }
  const details = (sheet: CanvasSheet) => {
    if (sheet.kind === "prompt") return <For each={sheet.unit.attachments}>{file => <code>{file.name}</code>}</For>
    if (sheet.kind === "agent") return <>
      <p>{[sheet.unit.agent, sheet.unit.model, sheet.unit.status].filter(Boolean).join(" · ")}</p>
      <Show when={sheet.unit.partial ?? sheet.unit.final}>{answer => <p>{answerProse(answer().text)}</p>}</Show>
      <Show when={responseReason(sheet.unit) ?? sheet.unit.activity}>{reason => <p>{reason()}</p>}</Show>
      <For each={sheet.unit.recent}>{tool => <code>{tool.summary}</code>}</For>
    </>
    if (sheet.kind === "subagent") return <>
      <p>{[sheet.task.agent, sheet.task.modelLabel, sheet.task.state ?? "Status not received"].filter(Boolean).join(" · ")}</p>
      <p>{sheet.task.description ?? sheet.task.sessionID}</p>
    </>
    if (sheet.kind === "shell") return <TerminalAttempts sheet={sheet} handlers={props.handlers} />
    if (sheet.kind === "diff") return <For each={sheet.files}>{file => <div>
      <code>{file.path} · +{file.additions} −{file.deletions}</code>
      <Show when={!file.unavailable && file.diff} fallback={<p>Patch unavailable</p>}>{patch => <pre tabindex="0" class="recess">{patch()}</pre>}</Show>
    </div>}</For>
    return null
  }
  return <Modal class="overlay--dialog board-inspection" label={props.keys.length === 1 ? "Inspect sheet" : "Inspect selected sheets"} returnFocus={props.trigger} onClose={props.onClose}>
    <For each={props.keys}>{key => <Show when={props.sheets.get(key)} fallback={<p role="status">Selected sheet no longer available.</p>}>{entry => {
      const unit = () => {
        const sheet = entry()
        return sheet.kind === "prompt" || sheet.kind === "agent" ? sheet.unit : groups().get(sheet.unitID)
      }
      const neighbours = createMemo(() => related(entry()))
      return <section class="board-inspection__sheet" tabindex="-1" autofocus={key === props.keys[0]} aria-label={unit()?.prompt ?? "Continued work"}>
        <p class="board-sheet__kicker">{entry().kind === "shell" ? "Terminal" : entry().kind}</p>
        <h3>{unit()?.prompt ?? "Continued work"}</h3>
        <Show when={entry().kind === "prompt"}><p>{unit()?.status}</p></Show>
        {details(entry())}
        <Show when={neighbours().length}><p class="board-inspection__links">Recorded links: {neighbours().join(" · ")}</p></Show>
      </section>
    }}</Show>}</For>
  </Modal>
}
