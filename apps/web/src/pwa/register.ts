import { appUpdate, hasUnsavedWork } from "./update"

const unsavedPage = () => hasUnsavedWork({
  fields: [...document.querySelectorAll<HTMLTextAreaElement | HTMLInputElement>(":is(.composer, .new-session-composer, .request) :is(textarea, input:not([type]), input[type='text'], input[type='number'], input[type='email'], input[type='date'])")]
    .filter((field) => !field.readOnly),
  attachments: document.querySelectorAll(":is(.composer, .new-session-composer) :is(.composer__attachment, .composer__upload)").length,
  choices: document.querySelectorAll(".request :is(input[type='radio'], input[type='checkbox']):checked:not(:disabled)").length,
  delivering: document.querySelectorAll(".delivery-status__dots").length,
})

/**
 * Registers the service worker in production builds only. The worker caches the
 * static shell and never touches API, authentication, or socket traffic. A newer
 * build waits behind the running page until the reader chooses to update.
 */
export function registerServiceWorker(): void {
  if (!import.meta.env.PROD) return
  if (!("serviceWorker" in navigator)) return
  window.addEventListener("load", () => {
    void navigator.serviceWorker.register("/sw.js", { type: "module" }).then((registration) => {
      appUpdate.start(registration, {
        container: navigator.serviceWorker,
        reload: () => window.location.reload(),
        every: (ms, run) => { const timer = window.setInterval(run, ms); return () => window.clearInterval(timer) },
        onResume: (listener) => {
          const visible = () => { if (document.visibilityState === "visible") listener() }
          document.addEventListener("visibilitychange", visible)
          window.addEventListener("online", listener)
          return () => { document.removeEventListener("visibilitychange", visible); window.removeEventListener("online", listener) }
        },
        unsaved: unsavedPage,
        now: Date.now,
      })
    }, () => {
      // A failed registration only means the shell cannot be served offline or updated in place.
    })
  })
}
