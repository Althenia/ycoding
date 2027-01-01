import { Show, createSignal, onCleanup } from "solid-js"
import { useRemote } from "../context"
import type { MessageAttachment } from "../projection"
import { Icon } from "../../ui/icon"

export function downloadAttachment(blob: Blob, name: string) {
  const url = URL.createObjectURL(blob)
  const link = document.createElement("a")
  link.href = url
  link.download = name
  link.click()
  setTimeout(() => URL.revokeObjectURL(url), 1_000)
}

export function AttachmentDownload(props: { readonly file: MessageAttachment }) {
  const remote = useRemote()
  const [pending, setPending] = createSignal(false)
  const [error, setError] = createSignal<string>()
  let controller: AbortController | undefined
  onCleanup(() => controller?.abort())

  const ready = () => remote.state().transport.kind === "open" && remote.state().activeSessionID !== undefined
  const download = async () => {
    const { activeSessionID, activeDeviceID } = remote.state()
    if (!ready() || !activeSessionID || !activeDeviceID || pending()) return
    const file = props.file
    const attempt = new AbortController()
    controller = attempt
    setPending(true)
    setError(undefined)
    try {
      const blob = await remote.store.loadAttachmentFile({ ...file, deviceID: activeDeviceID, sessionID: activeSessionID }, attempt.signal)
      if (attempt.signal.aborted || remote.state().activeSessionID !== activeSessionID || remote.state().activeDeviceID !== activeDeviceID) return
      downloadAttachment(blob, file.name)
    } catch {
      if (!attempt.signal.aborted && remote.state().activeSessionID === activeSessionID && remote.state().activeDeviceID === activeDeviceID)
        setError("Could not download this attachment. Try again.")
    } finally {
      if (!attempt.signal.aborted) setPending(false)
    }
  }
  const size = () => props.file.bytes < 1_024 ? `${props.file.bytes} B` : `${(props.file.bytes / 1_024).toFixed(1)} KB`
  return <>
    <button type="button" class="button transcript-file" aria-label={`Download ${props.file.name}`} aria-busy={pending()} disabled={pending() || !ready()} onClick={() => void download()}>
      <Icon name="paperclip" size={16} />{props.file.name} · {size()}
    </button>
    <Show when={error()}>{(message) => <p class="transcript-message__error" role="status">{message()}</p>}</Show>
  </>
}
