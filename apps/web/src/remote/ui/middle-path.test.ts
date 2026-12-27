import { expect, test } from "bun:test"
import { middlePath } from "./middle-path"

test("a long project path is shortened in the middle and keeps its folder name", () => {
  expect(middlePath("/Users/dev/.ycoding/data/tasks/private-worker-WQV6sA/machine/spend-large")).toBe("/Users/…/machine/spend-large")
})

test("short names and names without folders are shown whole", () => {
  expect(middlePath("/work/api")).toBe("/work/api")
  expect(middlePath("a project name that is longer than the limit allows")).toBe("a project name that is longer than the limit allows")
})

test("a folder name longer than the limit keeps its end", () => {
  const shown = middlePath(`/a/b/c/${"x".repeat(60)}-end`)
  expect(shown.length).toBe(34)
  expect(shown.endsWith("-end")).toBe(true)
})

test("Windows paths keep their drive, final directory and separator without splitting a character", () => {
  expect(middlePath(String.raw`D:\long\prefix\with\many\folders\machine\spend-large`)).toBe("D:\\…\\machine\\spend-large")
  expect(middlePath(String.raw`D:\work\api`)).toBe(String.raw`D:\work\api`)
  const shown = middlePath("/root/" + "📂".repeat(35) + "-end")
  expect(shown.endsWith("-end")).toBe(true)
  expect(shown).toMatch(/^…📂/u)
})
