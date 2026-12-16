import { render } from "solid-js/web"
import { ArtifactReport } from "../src/remote/ui/artifact-report"
import "../src/remote/ui/artifact-preview.css"
import playwrightReport from "./artifact-report/playwright-report/index.html?raw"

const root = document.getElementById("root")
if (!root) throw new Error("Artifact report fixture root missing")
render(() => <div class="artifact-preview__report"><ArtifactReport
  html={playwrightReport}
  filename="playwright-report/index.html"
  reader={(resource) => async () => { throw new Error(`Unexpected report read: ${resource}`) }}
  play={() => undefined}
  fail={(reason) => { document.body.dataset.reportFailure = reason }}
  close={() => undefined}
/></div>, root)
