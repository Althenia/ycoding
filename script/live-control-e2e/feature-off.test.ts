import { expect, test } from "bun:test"
import { judgeOff } from "./feature-off"

const quiet = { requests: 3, completed: 3, aborted: 0, refused: 0 }
const sample = (cpuPercent: number, bytesOut: number) => ({ cpuPercent, bytesOut, threads: 30, fds: 70 })

test("an idle runtime with live control off makes no planner call, spawns no helper and stays quiet", () => {
  expect(judgeOff(quiet, quiet, [], sample(0.2, 100), sample(0.3, 100))).toEqual([])
})

test("planner calls, a helper, capture or speech processes and CPU or network growth are each reported", () => {
  expect(judgeOff(quiet, { ...quiet, requests: 5 }, ["ycoding-interaction", "sherpa-onnx"], sample(0.2, 100), sample(2.5, 4196)))
    .toEqual(["2 planner requests while off", "child process ycoding-interaction while off", "child process sherpa-onnx while off",
      "idle CPU 2.5% exceeds 1%", "4096 bytes sent while off"])
})
