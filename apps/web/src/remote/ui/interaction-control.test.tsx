import { expect, test } from "bun:test"
import { renderToString } from "solid-js/web"
import type { InteractionView } from "../interaction-control"
import { InteractionControl } from "./interaction-control"

const generation = "cf3aa01e-85ca-42fd-af3a-dd706075cb34"
const view = (busy?: InteractionView["busy"]): InteractionView => ({
  status: { state: "active", platform: "macos", generation, label: "Window", control: "attended" }, revealed: false, busy,
})
const render = (current: InteractionView) => renderToString(() => <InteractionControl view={current} inlinePreview={false} onReveal={() => {}} onStop={() => {}} onRefresh={() => {}} onSteer={async () => true} onPause={() => {}} onStopAction={() => {}} />)
const button = (html: string, label: string) => html.match(new RegExp(`<button[^>]*aria-label="${label}"[^>]*>`))?.[0] ?? ""

test("Pause, Stop action and Stop control stay actionable while a correction is sending", () => {
  const html = render(view("steer"))
  for (const label of ["Pause control", "Stop action", "Stop control"]) expect(button(html, label)).toContain('aria-disabled="false"')
  expect(button(html, "Send correction")).toContain('aria-busy="true"')
})

test("the interrupts are disabled only while another interrupt is in flight, and Stop control never is", () => {
  const html = render(view("pause"))
  expect(button(html, "Pause control")).toContain('aria-disabled="true"')
  expect(button(html, "Stop control")).toContain('aria-disabled="false"')
})
