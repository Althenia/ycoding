import { createSignal, Show } from "solid-js"
import { render } from "solid-js/web"
import { freshnessLabel } from "../src/remote/coordination"
import { ProjectFreshness, ProjectStatus } from "../src/remote/ui/projects"
import "../src/styles/tokens.css"
import "../src/styles/base.css"

function Fixture() {
  const [loaded, setLoaded] = createSignal(false)
  const [failed, setFailed] = createSignal(false)
  const data = { freshness: () => ({ ...freshnessLabel({ updatedAt: loaded() ? 90_000 : 0, failedAt: failed() ? 95_000 : undefined }, 100_000), cause: failed() ? "Projects: Synthetic read failure" : undefined, lastGood: freshnessLabel({ updatedAt: loaded() ? 90_000 : 0, failedAt: undefined }, 100_000).text }) }
  return <main><ProjectFreshness data={data} /><Show when={loaded()} fallback={<button type="button" onClick={() => setLoaded(true)}>Finish initial read</button>}><h1>Release train</h1><ProjectStatus project={{ active: true }} data={data} /><span class="project-badge project-badge--master">Master</span><button type="button" onClick={() => setFailed(true)}>Fail refresh</button><button type="button" onClick={() => setFailed(false)}>Refresh succeeds</button></Show></main>
}

render(() => <Fixture />, document.getElementById("app")!)
