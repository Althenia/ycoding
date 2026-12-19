import { render } from "solid-js/web"
import { App } from "./app"
import { boot, RootBoundary } from "./boot"
import { buildOf, createCrashRecorder, newRun } from "./lib/crash"
import { browserStorage } from "./lib/storage"
import { ThemeProvider } from "./theme/theme-store"
import { lockInstalledAppZoom } from "./pwa/installed"
import { registerServiceWorker } from "./pwa/register"
import { pwaInstall } from "./pwa/install"
import "./styles/tokens.css"
import "./styles/base.css"
import "./styles/site.css"
import "./styles/docs.css"
import "./styles/remote.css"
import "./styles/workbench.css"

const record = createCrashRecorder({ storage: browserStorage(), build: buildOf(import.meta.url), run: newRun(), now: Date.now })

boot({
  record,
  root: document.getElementById("app"),
  start: (root) => {
    lockInstalledAppZoom()
    pwaInstall.start()

    render(
      () => (
        <RootBoundary record={record}>
          <ThemeProvider>
            <App />
          </ThemeProvider>
        </RootBoundary>
      ),
      root,
    )

    registerServiceWorker()
  },
})
