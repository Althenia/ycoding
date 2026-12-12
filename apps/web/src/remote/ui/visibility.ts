import { createSignal, onCleanup, onMount } from "solid-js"

/** Document visibility as a signal, so looping marks stop while the tab is hidden. */
export function createDocumentVisibility() {
  const [visible, setVisible] = createSignal(true)
  onMount(() => {
    const sync = () => setVisible(document.visibilityState !== "hidden")
    sync()
    document.addEventListener("visibilitychange", sync)
    onCleanup(() => document.removeEventListener("visibilitychange", sync))
  })
  return visible
}
