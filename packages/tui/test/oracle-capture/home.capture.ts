import { test } from "bun:test"
import { renderScreen } from "../screen/harness"
import { encode, fixtures, idle, route, stableRoute, type Screen } from "./common"

async function capture(name: string, width: number, height: number, keys: (screen: Screen) => Promise<void>) {
  const screen = await renderScreen({
    width,
    height,
    kittyKeyboard: true,
    settle: (s) => s.captureCharFrame().includes("Message YCoding…") && s.captureCharFrame().includes("What should we build?"),
    route: stableRoute((url) => route(url), false),
  })
  try {
    await idle(screen)
    await Bun.sleep(200)
    await screen.renderOnce()
    await keys(screen)
    await Bun.sleep(100)
    await screen.renderOnce()
    await Bun.write(`${fixtures}/home-slash-${name}-${width}x${height}.panel`, encode(screen, width, height, { x: 0, y: 0, w: width, h: height }))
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

test("home all", () => capture("all", 110, 50, type("/")), 40_000)
test("home narrow", () => capture("all", 80, 24, type("/")), 40_000)
test("home wide", () => capture("all", 140, 40, type("/")), 40_000)
test("home mo", () => capture("mo", 110, 50, type("/mo")), 40_000)
test("home none", () => capture("none", 110, 50, type("/zzqx")), 40_000)
test("home down", () => capture("down12", 110, 50, then(type("/"), arrow("down", 12))), 40_000)

test("home catalog", async () => {
  const screen = await renderScreen({
    width: 110,
    height: 50,
    kittyKeyboard: true,
    settle: (s) => s.captureCharFrame().includes("Message YCoding…") && s.captureCharFrame().includes("What should we build?"),
    route: stableRoute((url) => route(url), false),
  })
  try {
    await idle(screen)
    await Bun.sleep(200)
    await screen.renderOnce()
    await type("/")(screen)
    await Bun.sleep(100)
    await screen.renderOnce()
    const rows = new Map<string, string>()
    for (let step = 0; step < 40; step++) {
      for (const line of screen.lines()) {
        const match = line.match(/^┃ {3}(\/\S+)\s+(.*?)\s*┃$/)
        if (match) rows.set(match[1], match[2])
      }
      screen.input.pressArrow("down")
      await Bun.sleep(15)
      await screen.renderOnce()
    }
    await Bun.write(`${fixtures}/home-slash-catalog.tsv`, [...rows].map(([name, description]) => `${name}\t${description}`).join("\n") + "\n")
  } finally {
    await screen.dispose()
  }
}, 60_000)

async function landing(width: number, height: number) {
  const screen = await renderScreen({
    width,
    height,
    kittyKeyboard: true,
    settle: (s) => s.captureCharFrame().includes("Message YCoding…") && s.captureCharFrame().includes("What should we build?"),
    route: stableRoute((url) => route(url), false),
  })
  try {
    await idle(screen)
    await Bun.sleep(200)
    await screen.renderOnce()
    const body = screen.lines().slice(3, height - 3).map((line) => `|${line.trimEnd()}`)
    await Bun.write(`${fixtures}/landing-body-${width}x${height}.txt`, body.join("\n") + "\n")
  } finally {
    await screen.dispose()
  }
}

for (const [width, height] of [[189, 69], [220, 69], [80, 24]]) {
  test(`landing ${width}x${height}`, () => landing(width, height), 40_000)
}
