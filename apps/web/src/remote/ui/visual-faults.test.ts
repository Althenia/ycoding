import { describe, expect, test } from "bun:test"
import { formatMeetingWhen } from "../meeting"
import { contextWindowDisplay, createSessionView } from "../projection"
import { cloudPreviewIssue } from "./voice-audio-settings"
import { savedVoiceHeading } from "./voice-audio-page"
import { createComponent, renderToString } from "solid-js/web"
import { Markdown } from "./markdown"
import { reviewAge } from "./review-box"
import { promptRowName } from "./usage-model"


describe("an interrupted model update", () => {
  const origin = { messageID: "msg_1", ordinal: 0 }
  const patch = '{"v":2,"op":"patch","id":"bike","base":1,"title":"Broken"'
  const show = (text: string, streaming = false) => renderToString(() => createComponent(Markdown, { text, assistant: origin, streaming }))

  test("cut off mid-record shows the finished prose and that the view is partial, never the record", () => {
    const html = show(`Updating the model.\n\n\`\`\`ycoding-ui\n${patch}`)
    expect(html).toContain("Updating the model.")
    expect(html).toContain("Interrupted update · the unfinished view is not shown")
    expect(html).not.toContain("&quot;op&quot;")
    expect(html).not.toContain('"op"')
  })

  test("a closed patch for a view from another reply shows the reason, never the record", () => {
    const html = show(`Updated.\n\n\`\`\`ycoding-ui\n${patch}}\n\`\`\``)
    expect(html).toContain("Updated.")
    expect(html).not.toContain("Component source")
    expect(html).not.toContain("&quot;op&quot;")
  })
})

test("a review item without a sent time says its age is not reported", () => {
  expect(reviewAge(0, 90_000)).toBe("Age: Not reported")
  expect(reviewAge(30_000, 90_000)).toStartWith("Waiting ")
})

test("the meeting source menu lists System audio before Meet tab", async () => {
  const source = await Bun.file(new URL("./meeting-surfaces.tsx", import.meta.url)).text()
  expect(source.indexOf('value: "system-audio", label: "System audio"')).toBeLessThan(source.indexOf('value: "meet-tab", label: "Meet tab"'))
})

describe("a usage prompt row", () => {
  const row = { dimensions: { group: "prompt", attribution: "direct", anchor: { sessionID: "ses_a", inputID: "msg_b" } } } as unknown as Parameters<typeof promptRowName>[0]
  const sessions = [{ id: "ses_a", title: "Release work" }]

  test("is named by the held prompt's first line and the Session title", () => {
    expect(promptRowName(row, 3, sessions, { id: "ses_a", messages: [{ id: "msg_b", kind: "user", text: "\n Fix the header \nsecond" }] })).toBe("Fix the header · Release work")
  })

  test("is numbered by row order when the message is not held, never by its ID", () => {
    expect(promptRowName(row, 3, sessions)).toBe("Prompt 3 · Release work")
    expect(promptRowName(row, 26, [], { id: "ses_other", messages: [] })).toBe("Prompt 26")
  })
})
