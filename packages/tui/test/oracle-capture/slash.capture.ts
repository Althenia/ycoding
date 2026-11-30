import { test } from "bun:test"
import { renderScreen } from "../screen/harness"
import { encode, fixtures, idle, stableRoute, route, sessionID, type Screen } from "./common"

async function open(width: number, height: number) {
  return renderScreen({
    width,
    height,
    kittyKeyboard: true,
    args: { sessionID },
    sessionReady: true,
    settle: (s) => s.captureCharFrame().includes("Message YCoding…") && /defer/.test(s.captureCharFrame()),
    route: stableRoute((url) => route(url)),
  })
}

const settle = async (screen: Screen) => {
  await Bun.sleep(100)
  await screen.renderOnce()
}

async function capture(name: string, width: number, height: number, keys: (screen: Screen) => Promise<void>) {
  const screen = await open(width, height)
  try {
    await idle(screen)
    await settle(screen)
    await keys(screen)
    await settle(screen)
    await Bun.write(`${fixtures}/slash-${name}-${width}x${height}.panel`, encode(screen, width, height, { x: 0, y: 0, w: width, h: height }))
  } finally {
    await screen.dispose()
  }
}

const type = (text: string) => async (screen: Screen) => {
  await screen.input.typeText(text)
  await screen.renderOnce()
}
const then = (...steps: ((screen: Screen) => Promise<void>)[]) => async (screen: Screen) => {
  for (const step of steps) {
    await step(screen)
    await Bun.sleep(30)
    await screen.renderOnce()
  }
}
const arrow = (key: "up" | "down", count: number) => async (screen: Screen) => {
  for (let i = 0; i < count; i++) {
    screen.input.pressArrow(key)
    await Bun.sleep(15)
    await screen.renderOnce()
  }
}
const press = (key: string) => async (screen: Screen) => {
  screen.input.pressKey(key)
  await screen.renderOnce()
}

test("catalog", async () => {
  const screen = await open(110, 50)
  try {
    await idle(screen)
    await settle(screen)
    await type("/")(screen)
    await settle(screen)
    const rows = new Map<string, string>()
    for (let step = 0; step < 50; step++) {
      for (const line of screen.lines()) {
        const match = line.match(/^┃ {3}(\/\S+)\s+(.*?)\s*┃$/)
        if (match) rows.set(match[1], match[2])
      }
      screen.input.pressArrow("down")
      await Bun.sleep(15)
      await screen.renderOnce()
    }
    await Bun.write(`${fixtures}/slash-catalog.tsv`, [...rows].map(([name, description]) => `${name}\t${description}`).join("\n") + "\n")
  } finally {
    await screen.dispose()
  }
}, 60_000)
test("all", () => capture("all", 110, 50, type("/")), 40_000)
test("mo", () => capture("mo", 110, 50, type("/mo")), 40_000)
test("se", () => capture("se", 110, 50, type("/se")), 40_000)
test("none", () => capture("none", 110, 50, type("/zzqx")), 40_000)
test("down 12", () => capture("down12", 110, 50, then(type("/"), arrow("down", 12))), 40_000)
test("up wrap", () => capture("up", 110, 50, then(type("/"), arrow("up", 1))), 40_000)
test("narrow", () => capture("all", 80, 24, type("/")), 40_000)
test("wide", () => capture("all", 140, 40, type("/")), 40_000)
