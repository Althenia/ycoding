import { expect, test } from "bun:test"
import { renderToString } from "solid-js/web"
import { ComposerShortcuts } from "./composer-shortcuts"

test("the workspace menu marks the open destination and offers every other tool once", () => {
  const html = renderToString(() => <ComposerShortcuts screen={38} active={14} />)
  const entries = html.match(/<button[^>]*role="menuitemcheckbox"[\s\S]*?<\/button>/g) ?? []
  expect(entries.map(row => row.replace(/<[^>]*>/g, ""))).toEqual(["Sessions", "Projects", "Activity", "Running", "Review", "Changes", "Context", "Usage", "Settings", "Artifacts"])
  const selected = entries.filter(row => row.includes('aria-checked="true"'))
  expect(selected).toHaveLength(1)
  expect(selected[0]).toContain("Context")
})

test("the meeting menu offers return instead of another recording while active", () => {
  const idle = renderToString(() => <ComposerShortcuts screen={37} />)
  const running = renderToString(() => <ComposerShortcuts screen={37} meetingActive />)
  expect(idle).toContain("Start a meeting")
  expect(idle).not.toContain("Open live meeting")
  expect(running).toContain("Open live meeting")
  expect(running).not.toContain("Start a meeting")
  expect(running).toContain("Voice &amp; audio")
  expect(running).toContain("Live Control")
})

test("Voice commands name the selected voice and keep call, settings and current meeting destinations separate", () => {
  const html = renderToString(() => <ComposerShortcuts screen={36} meetingActive />)
  expect(html).toContain("Voice conversation")
  expect(html).toContain("Ask about meeting")
  expect(html).not.toContain("Start a meeting")
  expect(html).toContain("Voice &amp; audio")
  expect(html).toContain("Direct")
})

test("the open Session's More tools menu keeps browsing machine files, and offers it only where it can open", () => {
  const offered = renderToString(() => <ComposerShortcuts screen={38} browse={() => {}} />)
  expect(offered).toContain('aria-label="Browse machine files or folders"')
  expect(renderToString(() => <ComposerShortcuts screen={38} />)).not.toContain("Browse machine files or folders")
})
