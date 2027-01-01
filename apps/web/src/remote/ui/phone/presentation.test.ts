import { expect, test } from "bun:test"
import { renderToString } from "solid-js/web"
import { declarationsWhere, readStylesheet } from "../../../styles/css-rules"
import type { AssistantPart } from "../../projection"
import { mediaLabels } from "../../presentation/media-results"
import { groupAssistantParts } from "../tool-grouping"
import { PhoneRow } from "./controls"

test("only the project submit row submits the form; other phone rows remain buttons or plain text", () => {
  const submit = renderToString(() => PhoneRow({ title: "Create project", type: "submit", value: "Creating…", busy: true, disabled: true }))
  expect(submit).toContain('<button type="submit"')
  expect(submit).toContain('aria-label="Create project"')
  expect(submit).toContain('aria-busy="true"')
  expect(submit).toContain("disabled")
  expect(submit).toContain("Creating…")
  const location = renderToString(() => PhoneRow({ title: "Location", onClick: () => { throw new Error("Unexpected activation") } }))
  expect(location).toContain('<button type="button"')
  expect(renderToString(() => PhoneRow({ title: "Location" }))).not.toContain("<button")
})

test("phone component reference uses the 93px rhythm and the same control surfaces across all 53 examples", async () => {
  const sheet = await readStylesheet("../remote/ui/phone/details/details.css")
  const rule = (selector: string) => declarationsWhere(sheet, item => item.header === selector)
  expect(rule(".phone .pd-specimen")["min-block-size"]).toBe("93px")
  expect(rule(".phone .pd-specimen h2")["min-block-size"]).toBe("31px")
  expect(rule(".phone .pd-control")).toMatchObject({
    "min-block-size": "48px", "border-radius": "14px", background: "var(--yc-plane-sheet)",
  })
  expect(rule(".phone .pd-specimen[data-solid] .phone-button")).toMatchObject({
    background: "var(--yc-accent-solid)", color: "var(--yc-ink-inverse)",
  })
})

test("phone reply groups preserve each generated media attempt between ordinary steps, including nested attempts", () => {
  const tool = (callID: string, name: string, structured?: Record<string, unknown>): AssistantPart => ({
    kind: "tool", callID, name, providerExecuted: false, status: "completed", content: [], structured,
  })
  const parts = [tool("read", "read"), tool("img", "image_gen"), tool("clip", "video_gen"),
    tool("nested", "execute", { toolCalls: [{ name: "image_gen", id: "i" }, { name: "video_gen", id: "v" }] }),
    tool("first", "read"), tool("last", "read")]
  for (const mode of ["grouped", "separate"] as const) {
    const groups = groupAssistantParts(parts, mode)
    const media = groups.filter(group => group.parts.some(part => part.kind === "tool" && mediaLabels(part).length))
    expect(media.map(group => group.key)).toEqual(["tool:img", "tool:clip", "tool:nested"])
    expect(media.map(group => group.parts.length)).toEqual([1, 1, 1])
    expect(groups.flatMap(group => group.parts)).toEqual(parts)
  }
})
