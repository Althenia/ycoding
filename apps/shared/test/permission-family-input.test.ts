import { expect, test } from "bun:test"
import { validRemoteInput } from "../src/remote/index"
import { prepareRemoteRequest } from "../src/remote/wire"

test("a permission list may ask for the Session family and nothing else", () => {
  expect(validRemoteInput("session.permission.list", undefined)).toBe(true)
  expect(validRemoteInput("session.permission.list", { family: true })).toBe(true)
  expect(validRemoteInput("session.permission.list", { family: "true" })).toBe(false)
  expect(validRemoteInput("session.permission.list", { family: true, location: "/x" })).toBe(false)
  const encoded = (input?: Readonly<Record<string, unknown>>) =>
    prepareRemoteRequest("session.permission.list", { sessionID: "ses_a", ...(input ? { input } : {}) })
  expect(encoded({ family: true }).payload).not.toEqual(encoded().payload)
})
