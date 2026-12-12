import { Show, type JSX } from "solid-js"
import { Icon } from "../ui/icon"
import { appUpdate, type createAppUpdate } from "./update"
import "./update-notice.css"

export function UpdateNotice(props: { readonly update?: ReturnType<typeof createAppUpdate> }): JSX.Element {
  const update = () => props.update ?? appUpdate
  return <Show when={update().available()}>
    <aside class="update-notice" aria-label="App update">
      <Icon name="refresh" size={16} />
      <p class="update-notice__text" role="status">
        <span class="update-notice__title">A new version of YCoding is ready.</span>
        <Show when={update().blocked()} fallback={<span class="update-notice__detail">Update reloads this page; your connected machines keep running.</span>}>
          <span class="update-notice__detail update-notice__detail--held">Send or clear your unsent work, then update.</span>
        </Show>
      </p>
      <div class="update-notice__actions">
        <button type="button" class="button button--secondary button--small" onClick={() => update().dismiss()}>Later</button>
        <button type="button" class="button button--primary button--small" disabled={update().applying()} onClick={() => update().apply()}>{update().applying() ? "Updating…" : "Update"}</button>
      </div>
    </aside>
  </Show>
}
