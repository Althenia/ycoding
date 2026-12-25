import "../src/styles/tokens.css"
import "../src/styles/base.css"
import "../src/styles/site.css"
import "../src/styles/docs.css"
import "../src/styles/remote.css"
import "../src/styles/workbench.css"
import "../src/remote/ui/top-bar.css"
import "../src/remote/ui/reading-room.css"
import "../src/remote/ui/management-console.css"
import { render } from "solid-js/web"
import { AtelierViewTabs } from "../src/remote/ui/board"
import { ReviewCount } from "../src/remote/ui/review-count"
import { BrowserTargetRow } from "../src/remote/ui/browser-target-row"

render(() => <div class="app app--session app--selected">
  <header class="app-header top-bar">
    <div class="top-bar__start">
      <button type="button" class="top-bar__switcher"><svg class="top-bar__menu" width="20" height="20" /><span class="top-bar__title">Recovery parent</span><span class="attention-dot" /></button>
    </div>
    <div class="top-bar__middle"><AtelierViewTabs value="focus" onChange={() => {}} /><ReviewCount count={1} onOpen={() => {}} /></div>
    <div class="top-bar__end">
      <button type="button" class="top-bar__mode" data-execution="sandboxed"><svg width="18" height="18" /></button>
      <span class="remote-connection"><span class="status-dot status-dot--online" /></span>
      <span class="yc-notification-center"><button type="button" class="button button--ghost button--icon yc-notification-center__trigger"><svg width="18" height="18" /></button></span>
      <div class="reader-switch" role="group"><button type="button"><svg width="18" height="18" /></button></div>
    </div>
  </header>
  <div class="mg-list" role="list"><BrowserTargetRow name="Chrome" detail="No active target" chosen onChoose={() => {}} /></div>
</div>, document.getElementById("root")!)
