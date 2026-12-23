import { describe, expect, test } from "bun:test"
import { renderToString } from "solid-js/web"
import { MachineUpdateSection } from "./ui/machine-update"
import { machineUpdateAnswer, machineUpdateRows, type MachineUpdateStatus } from "./update-state"

const rows = (status: Partial<MachineUpdateStatus>) =>
  Object.fromEntries(machineUpdateRows({ running: "0.4.2", installed: "0.4.2", ...status }))

describe("the connected machine's update state", () => {
  test("says Not recorded for every state nothing records", () => {
    expect(rows({})).toEqual({
      "Installed build": "0.4.2",
      "Running build": "0.4.2",
      "Available build": "Not recorded",
      "Last check": "Not recorded",
      Progress: "Not recorded",
      "Waiting for restart": "Not recorded",
      "Failed installation": "Not recorded",
      "Rolled back": "Not recorded",
    })
  })

  test("shows each state the machine reports", () => {
    const shown = rows({
      installed: "0.4.3",
      available: "0.4.4",
      lastCheckedAt: 0,
      progressPercent: 40,
      waitingForRestart: true,
      failure: "checksum mismatch",
      rolledBack: "0.4.1",
    })
    expect(shown["Waiting for restart"]).toBe("Yes, to run 0.4.3")
    expect(shown["Available build"]).toBe("0.4.4")
    expect(shown["Last check"]).not.toBe("Not recorded")
    expect(shown.Progress).toBe("40%")
    expect(shown["Failed installation"]).toBe("checksum mismatch")
    expect(shown["Rolled back"]).toBe("0.4.1")
    expect(rows({ waitingForRestart: false })["Waiting for restart"]).toBe("No")
  })

  test("reads the wire answer and names why a read failed", () => {
    expect(machineUpdateAnswer({ status: "ok", value: { data: { running: "0.4.2", installed: "0.4.3", waitingForRestart: true } } }))
      .toMatchObject({ read: "ready", status: { installed: "0.4.3", waitingForRestart: true } })
    expect(machineUpdateAnswer({ status: "ok", value: {} })).toMatchObject({ read: "error" })
    expect(machineUpdateAnswer({ status: "unknown" } as never)).toEqual({ read: "error", message: "The machine did not answer." })
  })

  test("renders the rows with no control that installs or restarts", () => {
    const html = renderToString(() => <MachineUpdateSection state={{ read: "ready", status: { running: "0.4.2", installed: "0.4.2" } }} />)
    expect(html).toContain("Failed installation")
    expect(html).toContain("happen on the machine")
    expect(html).not.toContain("<button")
  })
})
