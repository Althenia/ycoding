import { createEffect, createMemo, createSignal, on, onCleanup, Show } from "solid-js"
import { heldStopGeneration, interactionViewLabel } from "../../../interaction-control"
import type { ForegroundCheck } from "../../../store"
import { canCancelSubagent, shellExecution, type TeamActionOutcome } from "../../team-model"
import type { PhoneProps } from "../contract"
import { PhoneNotice, PhoneRow } from "../controls"
import { Confirm, useDetail } from "./shared"
import { controlsReady, recoveryPending, selectedTeam, taskRevision, teamActions } from "./team"

type Subject = { title: string; description: string; key: string; run: () => Promise<TeamActionOutcome> }
type Detail = ReturnType<typeof useDetail>
type Check = ForegroundCheck & { key: string }

function useForeground(detail: Detail, enabled: () => boolean) {
  const store = detail.remote.store
  const [answer, setAnswer] = createSignal<Check>()
  const [attempt, setAttempt] = createSignal(0)
  const live = detail.remote.select(state => state.live)
  const key = createMemo(() => {
    const view = detail.view()
    if (!enabled() || !view || !detail.current() || detail.session()?.parentID || !detail.state().owner?.id) return undefined
    return JSON.stringify([detail.scope(), store.selectionFence(), view.sourceEpoch, view.status, view.executionStarted, view.executionObserved, detail.state().history?.status === "stale",
      detail.state().sessionStatus?.running.has(view.id), attempt()])
  })
  createEffect(on([key, live], ([current]) => {
    setAnswer(undefined)
    const view = detail.view()
    if (!current || !view) return
    const controller = new AbortController()
    onCleanup(() => controller.abort())
    const owns = detail.ticket()
    void store.readForeground(view.id, controller.signal).then(result => {
      if (!controller.signal.aborted && owns() && key() === current) setAnswer({ ...result, key: current })
    })
  }))
  const checked = () => answer()?.key === key() ? answer() : undefined
  const run = createMemo(() => {
    const execution = checked()?.run
    if (!execution || detail.state().justSent?.[execution.sessionID]?.stop || detail.state().mutations.some(entry =>
      entry.sessionID === execution.sessionID && entry.kind === "interrupt" && entry.state !== "failed")) return undefined
    return execution
  })
  return { run, pending: () => !!key() && !checked(), error: () => checked()?.error, idle: () => !!checked() && !checked()?.run && !checked()?.error, retry: () => setAttempt(value => value + 1) }
}

export function ForegroundStop(props: { phone: PhoneProps; detail: Detail }) {
  const check = useForeground(props.detail, () => props.phone.sheet === "run")
  const visibleSession = createMemo<string | undefined>(previous => {
    const view = props.detail.view()
    if (view && (previous === view.id || view.status === "running" || props.detail.state().sessionStatus?.running.has(view.id) || check.run())) return view.id
    return undefined
  })
  return <Show when={check.run()} fallback={<Show when={visibleSession() && (check.pending() || check.error() || check.idle())}>
    <PhoneRow title="Check run" icon="refresh" value={check.pending() ? "Checking…" : check.error() ? "Retry" : "No foreground run"} detail={check.error()} busy={check.pending()} disabled={check.pending()} onClick={check.retry}/>
  </Show>}>{run => <PhoneRow title="Stop run" tone="danger" icon="stop" value="Review" onClick={() => {
    const target = run()
    props.phone.go("stop", { sessionID: target.sessionID, itemID: "foreground", revision: target.revision })
  }}/>}</Show>
}

export function Stop(props: PhoneProps) {
  const detail = useDetail(props)
  const store = detail.remote.store
  const foreground = () => props.target.itemID === "foreground" && !props.target.taskID && !props.target.shellID && !!props.target.sessionID && !!props.target.revision
  const check = useForeground(detail, foreground)
  const [requested, setRequested] = createSignal(false)
  const subject = createMemo((): Subject | undefined => {
    const target = props.target
    const view = detail.view()
    const family = selectedTeam(detail)
    if (!view || !target.revision || target.sessionID !== view.id || target.taskID && target.shellID) return undefined
    if (target.shellID && !target.taskID) {
      const job = family?.shells.find(item => item.id === target.shellID && item.ownerID === target.itemID)
      if (!job || family?.shellStatus !== "ready" || family.refreshing || job.status !== "running" || shellExecution(job) !== target.revision) return undefined
      return { key: target.revision, title: `Stop shell ${job.id}?`, description: `${job.ownerID} · ${job.command}\n${job.cwd ?? "Directory not reported"}\nThe recorded output stays available.`, run: () => store.killTeamShell(job.id, job.pid) }
    }
    if (target.taskID && !target.shellID) {
      const worker = family?.tasks.find(item => item.sessionID === target.taskID)
      if (!worker || !family || !controlsReady(family) || worker.parentID !== family.rootID || worker.stoppedRecovery || view.review?.status !== "ready" || recoveryPending(worker, view) || !canCancelSubagent(worker.state) || taskRevision(worker) !== target.revision) return undefined
      return { key: target.revision, title: `Stop ${worker.agent ?? "worker"}?`, description: `${worker.description}\n${worker.sessionID} · Revision ${worker.revision}. This cancels the selected worker.`, run: () => store.cancelSubagent(worker.sessionID) }
    }
    if (target.itemID === "control") {
      const interaction = detail.state().interaction
      const generation = target.revision
      if (!interaction || interaction.busy === "stop" || heldStopGeneration(interaction) !== generation) return undefined
      return { key: JSON.stringify(["control", view.id, generation]), title: "Stop control?", description: `${interactionViewLabel(interaction.status)}\n${view.title ?? view.id}\nGrant ${generation}. The Session continues.`, run: async () => {
        store.stopInteraction(generation)
        const current = store.state().interaction
        if (current?.busy !== "stop") return { status: "failed", message: current?.notice ?? "Stop could not be sent. Check the current grant." }
        return { status: "ok" }
      } }
    }
    const run = check.run()
    if (!foreground() || !run || run.revision !== target.revision) return undefined
    return { key: run.revision, title: `Stop ${view.title ?? view.id}?`, description: `Interrupt the foreground run in ${view.id}. Its recorded work stays available.`, run: async () => {
      if (!detail.current() || check.run()?.revision !== run.revision)
        return { status: "failed", message: "Check the current run before stopping." }
      const result = await store.interruptForeground(run.sessionID, run.revision)
      if (result.status !== "ok") check.retry()
      return result
    } }
  })
  const actions = teamActions(props, () => subject()?.key ?? props.target.revision ?? "")
  const stop = (key: string) => {
    const current = subject()
    if (!current || key !== current.key || actions.blocked() || requested()) return
    void actions.submit(current.run, () => {
      setRequested(true)
      props.back()
      if (props.target.itemID !== "control") props.notify("Stop request accepted. Check the updated status.")
    })
  }
  return <Show when={subject()} fallback={<>
    <PhoneNotice error={!!check.error()}>{check.pending() ? "Checking this run…" : check.error() ?? (foreground() && !detail.current() ? "Reconnect to verify this run." : props.target.revision ? "The selected target changed or can’t be verified. Check its status first." : "Choose a running item to inspect it before stopping.")}</PhoneNotice>
    <Show when={check.error()}><PhoneRow title="Check run" icon="refresh" onClick={check.retry}/></Show>
    <PhoneRow title="Running tasks" icon="run" onClick={() => props.go("tasks")}/>
    <PhoneRow title="Live control" icon="crosshair" onClick={() => props.go("control")}/>
  </>}>{target => <>
    <Confirm title={target().title} submit="Stop task" busy={actions.pending()} disabled={actions.blocked() || requested()} onCancel={props.back} onConfirm={() => stop(target().key)}>{target().description}</Confirm>
    <Show when={actions.held()}>{notice => <PhoneNotice error={!actions.pending()}>{notice()}</PhoneNotice>}</Show>
    <Show when={!detail.current()}><PhoneNotice error>Reconnect and verify this target before stopping.</PhoneNotice></Show>
  </>}</Show>
}
