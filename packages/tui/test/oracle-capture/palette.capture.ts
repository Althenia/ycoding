import { test } from "bun:test"
import { Plugin } from "@ycoding-ai/plugin/tui"
import { COMMAND_PALETTE_COMMAND, Keymap, type KeymapCommand } from "../../src/context/keymap"
import { createBuiltins } from "../../src/plugin/builtins"
import { renderScreen } from "../screen/harness"
import { encode, fixtures, idle, stableRoute, route, sessionID, type Screen } from "./common"

async function capture(name: string, width: number, height: number, inSession: boolean, keys: (screen: Screen) => Promise<void>) {
  const screen = await renderScreen({
    width,
    height,
    kittyKeyboard: true,
    args: inSession ? { sessionID } : {},
    settle: (s) => {
      const frame = s.captureCharFrame()
      return frame.includes("Message YCoding…") && !frame.includes("Loading session…")
    },
    route: stableRoute((url) => route(url), inSession),
  })
  try {
    await idle(screen)
    screen.input.pressKey("p", { ctrl: true })
    await screen.renderOnce()
    await Bun.sleep(100)
    await keys(screen)
    await Bun.sleep(100)
    await screen.renderOnce()
    await Bun.write(`${fixtures}/palette-${name}-${width}x${height}.panel`, encode(screen, width, height))
  } finally {
    await screen.dispose()
  }
}

const none = async () => {}
const press = (key: "down" | "up", count: number) => async (screen: Screen) => {
  for (let i = 0; i < count; i++) {
    screen.input.pressArrow(key)
    await Bun.sleep(15)
    await screen.renderOnce()
  }
}
const type = (text: string) => async (screen: Screen) => {
  await screen.input.typeText(text)
  await screen.renderOnce()
}

for (const [width, height] of [[189, 69], [110, 50], [80, 24]]) {
  test(`home ${width}x${height}`, () => capture("home", width, height, false, none), 40_000)
  test(`session ${width}x${height}`, () => capture("session", width, height, true, none), 40_000)
}
for (const count of [1, 5, 12, 13, 14, 20, 50]) {
  test(`down ${count}`, () => capture(`session-down${count}`, 189, 69, true, press("down", count)), 40_000)
}
test("wrap up", () => capture("session-down-1", 189, 69, true, press("up", 1)), 40_000)
test("narrow scroll", () => capture("session-down30", 80, 24, true, press("down", 30)), 40_000)
test("filter mod", () => capture("filter-mod", 189, 69, true, type("mod")), 40_000)
test("filter none", () => capture("filter-none", 110, 50, true, type("zzqx")), 40_000)
test("filter slash", () => capture("filter-slash", 189, 69, true, type("/new")), 40_000)
test("filter space", () => capture("filter-space", 189, 69, true, type("sw se")), 40_000)

async function catalog(name: string, inSession: boolean) {
  const probe: { commands: () => readonly KeymapCommand[]; shortcuts?: ReturnType<typeof Keymap.useShortcuts> } = { commands: () => [] }
  const screen = await renderScreen({
    width: 189,
    height: 69,
    kittyKeyboard: true,
    args: inSession ? { sessionID } : {},
    settle: (s) => {
      const frame = s.captureCharFrame()
      return frame.includes("Message YCoding…") && !frame.includes("Loading session…")
    },
    route: stableRoute((url) => route(url), inSession),
    builtins: [
      ...createBuiltins(),
      Plugin.define({
        id: "oracle.catalog",
        setup(context) {
          context.ui.slot("app", () => {
            probe.commands = Keymap.useCommands()
            probe.shortcuts = Keymap.useShortcuts()
            return null
          })
        },
      }),
    ],
  })
  try {
    await idle(screen)
    const commands = probe.commands().filter((command) => command.id && command.palette && command.id !== COMMAND_PALETTE_COMMAND)
    const ordered = [...new Set(commands.map((command) => command.group ?? ""))].flatMap((group) => commands.filter((command) => (command.group ?? "") === group))
    const statuses = new Map<string, string>()
    for (const command of ordered.filter((command) => "paletteStatus" in command)) statuses.set(command.id!, await status(screen, command.title ?? command.id!))
    const rows = ordered.map((command) => [
      command.group ?? "",
      command.title ?? command.id,
      command.description ?? "",
      statuses.get(command.id!) ?? probe.shortcuts?.all(command.id!)?.replaceAll("ctrl+", "⌃") ?? "",
      command.slash ? [command.slash.name, ...(command.slash.aliases ?? [])].map((slash) => `/${slash}`).join(" ") : "",
    ].join("\t"))
    await Bun.write(`${fixtures}/palette-catalog-${name}.tsv`, rows.join("\n") + "\n")
  } finally {
    await screen.dispose()
  }
}

async function status(screen: Screen, title: string) {
  screen.input.pressKey("p", { ctrl: true })
  await screen.renderOnce()
  await Bun.sleep(100)
  await screen.input.typeText(title)
  await Bun.sleep(100)
  await screen.renderOnce()
  const line = screen.lines().findLast((row) => row.includes(title)) ?? ""
  screen.input.pressEscape()
  await Bun.sleep(100)
  await screen.renderOnce()
  return line.slice(line.indexOf(title) + title.length).trim()
}

test("catalog home", () => catalog("home", false), 40_000)
test("catalog session", () => catalog("session", true), 40_000)
