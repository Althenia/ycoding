import { expect, test } from "bun:test"
import { pillClearance, pillObstacles } from "./transcript-rail"

test("subscription videos: the jump control stays clear of playback, activity and its attribution", () => {
  for (const selector of [".video-result", ".video-result__status", ".transcript-message:has(.video-results) > .transcript-message__head"])
    expect(pillObstacles.split(", ")).toContain(selector)
})

test("the jump control steps above every control it would cover, not only request actions", async () => {
  for (const control of ["button", "a[href]", "input", "select", "textarea", "summary", ".request__actions", ".transcript-message__receipt", ".image-result", ".image-result__status", ".transcript-message:has(.image-results) > .transcript-message__head"])
    expect(pillObstacles.split(", ")).toContain(control)
  expect(await Bun.file(new URL("./transcript-nav.tsx", import.meta.url)).text()).toContain("querySelectorAll<HTMLElement>(pillObstacles)")
})

test("stacked controls under the jump control leave it in the first free place above them", () => {
  const pill = { left: 500, width: 48, bottom: 700, height: 48, gap: 8 }
  const buttons = [{ left: 480, right: 560, top: 660, bottom: 690 }, { left: 480, right: 560, top: 610, bottom: 640 }, { left: 0, right: 100, top: 560, bottom: 600 }]
  const bottom = pill.bottom - pillClearance(pill, buttons)
  for (const button of buttons.slice(0, 2)) expect(bottom <= button.top || bottom - pill.height >= button.bottom).toBe(true)
})
