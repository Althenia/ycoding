import { Show } from "solid-js"
import "./provider-logo.css"

const logos = new Map<string, { readonly src: string; readonly monochrome?: boolean }>([
  ["anthropic", { src: new URL("../../assets/providers/claude.svg", import.meta.url).href }],
  ["openrouter", { src: new URL("../../assets/providers/openrouter.svg", import.meta.url).href }],
  ["openai", { src: new URL("../../assets/providers/openai.svg", import.meta.url).href, monochrome: true }],
])

export function providerLogo(providerID: string) {
  return logos.get(providerID)
}

export function ProviderLogo(props: { readonly providerID: string }) {
  return <Show when={providerLogo(props.providerID)}>{(logo) =>
    <span class="provider-logo" aria-hidden="true">
      <Show when={logo().monochrome} fallback={<img src={logo().src} alt="" draggable={false} />}>
        <span class="provider-logo__glyph" style={{ "--provider-logo-mask": `url("${logo().src}")` }} />
      </Show>
    </span>
  }</Show>
}
