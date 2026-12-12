import { For, type JSX } from "solid-js"
import { SITE } from "../content/site"
import { Icon } from "./icon"

export function ExampleBoard(): JSX.Element {
  const sample = SITE.example
  return (
    <figure class="signal-board" aria-label={sample.label}>
      <figcaption><Icon name="sessions" size={16} />{sample.label}<span>Board</span></figcaption>
      <div class="signal-board__sheet">
        <strong><span>01</span> Prompt</strong>
        <p>{sample.prompt}</p>
      </div>
      <div class="signal-board__link" aria-hidden="true" />
      <div class="signal-board__sheet signal-board__agents">
        <strong><span>02</span> Agents</strong>
        <ul>
          <For each={sample.agents}>
            {(agent) => <li><b>{agent.name}</b>{agent.task}</li>}
          </For>
        </ul>
      </div>
      <div class="signal-board__link signal-board__link--fork" aria-hidden="true" />
      <div class="signal-board__results">
        <div class="signal-board__sheet">
          <strong><span>03</span> Diff</strong>
          <p><code>{sample.file}</code> <ins>+{sample.additions}</ins> <del>−{sample.removals}</del></p>
        </div>
        <div class="signal-board__sheet">
          <strong><span>04</span> Permission</strong>
          <p>{sample.gate}</p>
        </div>
      </div>
    </figure>
  )
}
