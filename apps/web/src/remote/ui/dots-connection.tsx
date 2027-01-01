import { Show, createEffect, createMemo, createSignal, onCleanup } from "solid-js"
import { Portal } from "solid-js/web"
import { Modal } from "../../ui/modal"
import { useRemote } from "../context"
import { dotsClient } from "../dots"
import { describeOutcome } from "../outcome"
import { remoteKeys } from "../queries"
import { createRemoteQuery } from "../query"
import { attachTargetValid, detachTargetValid, dotsConnectionView } from "../view-model"
import type { RemoteDotsComputerTarget } from "@ycoding-ai/remote"
import "./dots-connection.css"

function Fact(props: { readonly label: string; readonly value?: string; readonly message?: string }) {
  return <div><dt class="field__label">{props.label}</dt><dd>{props.value}<Show when={props.message}><p class="field__hint">{props.message}</p></Show></dd></div>
}

export function DotsConnection(props: { readonly returnFocus: HTMLElement; readonly onClose: () => void }) {
  const remote = useRemote()
  const [visible, setVisible] = createSignal(true)
  const [mutation, setMutation] = createSignal<{ readonly key: string; readonly pending: boolean; readonly message?: string }>()
  const scope = () => remote.state().transport.kind === "open" ? remote.scope() : undefined
  const key = () => scope() ? remoteKeys.dots(scope()!) : ["remote", "dots", "idle"] as const
  const query = createRemoteQuery(remote.store.queryClient, () => {
    const owner = scope()
    return {
      queryKey: key(),
      enabled: visible() && owner !== undefined,
      staleTime: 0,
      retry: false,
      refetchOnMount: "always" as const,
      refetchInterval: visible() && owner !== undefined ? 5000 : false as const,
      queryFn: ({ signal }: { signal: AbortSignal }) => dotsClient(remote.store.link, owner!).get(signal),
    }
  })
  const [confirmingAttach, setConfirmingAttach] = createSignal(false)
  const [confirmingDetach, setConfirmingDetach] = createSignal(false)
  let attachTarget: RemoteDotsComputerTarget | undefined
  let detachTarget: RemoteDotsComputerTarget | undefined
  createEffect(() => {
    const result = query()
    const current = { status: result.data, online: scope() !== undefined, error: result.isError ? result.error.message : undefined }
    if (confirmingAttach() && !attachTargetValid({ ...current, target: attachTarget })) setConfirmingAttach(false)
    if (confirmingDetach() && !detachTargetValid({ ...current, target: detachTarget })) setConfirmingDetach(false)
  })
  createEffect(() => {
    if (mutation()?.key !== JSON.stringify(key())) setMutation(undefined)
  })
  onCleanup(() => setVisible(false))
  const view = createMemo(() => {
    const result = query()
    return dotsConnectionView({
      status: result.data,
      computer: remote.state().devices.find((device) => device.id === remote.state().activeDeviceID)?.name,
      online: scope() !== undefined,
      loading: result.isPending,
      refreshing: result.isFetching && result.data !== undefined,
      pending: mutation()?.pending === true,
      error: result.isError ? result.error.message : undefined,
    })
  })
  const refresh = () => { if (visible() && scope()) void query().refetch({ cancelRefetch: false }) }
  const run = (call: (client: ReturnType<typeof dotsClient>) => ReturnType<ReturnType<typeof dotsClient>["set"]>, subject: string) => {
    const owner = scope()
    if (!owner || !visible()) return
    const pending = { key: JSON.stringify(key()), pending: true }
    setMutation(pending)
    const owns = () => visible() && mutation() === pending && pending.key === JSON.stringify(key())
    void call(dotsClient(remote.store.link, owner)).then(async (outcome) => {
      if (!owns()) return
      if (outcome.status !== "ok") {
        setMutation({ key: pending.key, pending: false, message: describeOutcome(outcome, subject) })
        refresh()
        return
      }
      await remote.store.queryClient.invalidateQueries({ queryKey: key(), exact: true })
      if (owns()) setMutation(undefined)
    }, () => {
      if (!owns()) return
      setMutation({ key: pending.key, pending: false, message: `${subject} outcome is unknown. Refresh to check; the change was not replayed.` })
      refresh()
    })
  }
  const change = () => {
    const status = query().data
    if (!status || !view().canChange) return
    run((client) => client.set(!status.access.enabled, status.access.revision), "Dots access")
  }
  const attach = () => {
    const result = query()
    if (!confirmingAttach() || !view().canAttach || !attachTargetValid({ status: result.data, online: scope() !== undefined, error: result.isError ? result.error.message : undefined, target: attachTarget })) return
    setConfirmingAttach(false)
    run((client) => client.attach(attachTarget), "Dots computer")
  }
  const detach = () => {
    const result = query()
    if (!confirmingDetach() || !view().canDetach || !detachTargetValid({ status: result.data, online: scope() !== undefined, error: result.isError ? result.error.message : undefined, target: detachTarget })) return
    setConfirmingDetach(false)
    run((client) => client.detach(detachTarget), "Dots computer")
  }
  return <Portal><Modal label="Dots connection" class="overlay--dialog overlay--dots" returnFocus={props.returnFocus} onDismiss={() => setVisible(false)} onClose={props.onClose}>
    <div class="stack dots-connection" aria-busy={view().refreshing || mutation()?.pending === true}>
      <p class="field__hint">{view().accessScope}</p>
      <dl class="stack dots-connection__facts">
        <Fact label="Computer" value={view().computer} />
        <Show when={view().name}><Fact label="Name" value={view().name} /></Show>
        <Show when={view().executor?.name}><Fact label="Executor name" value={view().executor?.name} /></Show>
        <Fact label="Profile" value={view().profile} />
        <Fact label="Configuration" value={view().configuration} message={view().configurationMessage} />
        <Fact label="Access" value={view().access} />
        <Fact label="Transport" value={view().transport} message={view().connectionMessage} />
        <Show when={view().executor}><Fact label="Executor" value={view().executor?.label} message={view().executor?.message} /></Show>
        <Show when={view().executor?.readiness}><Fact label="Cloud readiness" value={view().executor?.readiness} /></Show>
        <Show when={view().executor?.usableForTasks}><Fact label="Dots tasks" value={view().executor?.usableForTasks} /></Show>
        <Show when={view().executor?.dotEnvironment}><Fact label="Dot environment" value={view().executor?.dotEnvironment} /></Show>
      </dl>
      <Show when={view().notice}><p class="field__hint" role={query().isError ? "alert" : "status"}>{view().notice}</p></Show>
      <Show when={mutation()?.message}><p class="field__hint" role="alert">{mutation()?.message}</p></Show>
      <div class="dots-connection__actions">
        <button type="button" class="button button--primary" disabled={!view().canChange} onClick={change}>{view().action}</button>
        <button type="button" class="button button--secondary" disabled={!scope() || query().isPending || mutation()?.pending} onClick={refresh}>Refresh</button>
      </div>
      <Show when={view().executor?.label === "Not attached"}>
        <Show when={confirmingAttach()} fallback={<div><button type="button" class="button button--secondary" disabled={!view().canAttach} onClick={() => { attachTarget = query().data?.computer?.target; setConfirmingAttach(true) }}>{view().attachAction}</button></div>}>
          <div class="stack" role="group" aria-label="Confirm computer change">
            <p class="field__hint">{view().attachScope} Continue?</p>
            <div class="dots-connection__actions">
              <button type="button" class="button button--primary" disabled={!view().canAttach} onClick={attach}>Use this computer</button>
              <button type="button" class="button button--secondary" onClick={() => setConfirmingAttach(false)}>Cancel</button>
            </div>
          </div>
        </Show>
      </Show>
      <Show when={view().executor?.label === "Attached"}>
        <Show when={confirmingDetach()} fallback={<div><button type="button" class="button button--secondary" disabled={!view().canDetach} onClick={() => { detachTarget = query().data?.computer?.target; setConfirmingDetach(true) }}>{view().detachAction}</button></div>}>
          <div class="stack" role="group" aria-label="Confirm computer detachment">
            <p class="field__hint">{view().detachScope} Continue?</p>
            <div class="dots-connection__actions">
              <button type="button" class="button button--primary" disabled={!view().canDetach} onClick={detach}>Detach this computer</button>
              <button type="button" class="button button--secondary" onClick={() => setConfirmingDetach(false)}>Cancel</button>
            </div>
          </div>
        </Show>
      </Show>
    </div>
  </Modal></Portal>
}
