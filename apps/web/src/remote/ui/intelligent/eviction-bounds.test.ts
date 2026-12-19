import { afterAll, beforeEach, expect, test } from "bun:test"
import { purgeAnswers } from "../../answer-purge"

const disk = new Map<string, string>()
const original = { localStorage: globalThis.localStorage }
Object.assign(globalThis, {
  localStorage: {
    getItem: (key: string) => disk.get(key) ?? null,
    setItem: (key: string, value: string) => void disk.set(key, value),
  },
})
afterAll(() => Object.assign(globalThis, original))

const state = await import("./block-state")

beforeEach(() => {
  disk.clear()
})

test("purging a session clears its seeded selection key while keeping sibling sessions", () => {
  const sesA = "acct/dev_evict/ses_a/msg_1/0/bike"
  const sesB = "acct/dev_evict/ses_b/msg_1/0/bike"
  state.seedSelection(sesA, "frame")
  state.seedSelection(sesB, "fork")
  expect(state.blockState(sesA).selected).toBe("frame")
  expect(state.blockState(sesB).selected).toBe("fork")

  purgeAnswers("dev_evict", "ses_a")
  expect(state.blockState(sesA).selected).toBeUndefined()
  expect(state.blockState(sesB).selected).toBe("fork")

  state.seedSelection(sesA, "wheel")
  expect(state.blockState(sesA).selected).toBe("wheel")
})

test("evicting beyond the 48-scope limit releases old seeded selection keys", () => {
  for (let i = 0; i < 64; i++) {
    state.seedSelection(`acct/dev_cap/ses_${i}/msg_1/0/bike`, `part-${i}`)
  }
  expect(state.blockState("acct/dev_cap/ses_0/msg_1/0/bike").selected).toBeUndefined()
  state.seedSelection("acct/dev_cap/ses_0/msg_1/0/bike", "reseeded")
  expect(state.blockState("acct/dev_cap/ses_0/msg_1/0/bike").selected).toBe("reseeded")
})
