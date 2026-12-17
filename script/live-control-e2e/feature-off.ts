import type { Stats } from "./races"
import { window } from "./resources"

type Sample = { cpuPercent: number, bytesOut: number }

const watched = ["ycoding-interaction", "sherpa-onnx", "llama-server", "screencapture"]

export function judgeOff(before: Stats, after: Stats, children: string[], first: Sample, last: Sample) {
  const requests = after.requests - before.requests
  const sent = last.bytesOut - first.bytesOut
  return [
    ...(requests > 0 ? [`${requests} planner requests while off`] : []),
    ...children.map((child) => `child process ${child} while off`),
    ...(last.cpuPercent > 1 ? [`idle CPU ${last.cpuPercent}% exceeds 1%`] : []),
    ...(sent > 0 ? [`${sent} bytes sent while off`] : []),
  ]
}

function children(pid: number) {
  const output = Bun.spawnSync(["/bin/ps", "-A", "-o", "ppid=,comm="]).stdout.toString()
  return output.trim().split("\n").map((line) => line.trim().split(/\s+/, 2))
    .filter((row) => Number(row[0]) === pid)
    .map((row) => row[1].split("/").at(-1) ?? "")
    .filter((name) => watched.some((prefix) => name.startsWith(prefix)))
}

async function stats(proxy: string): Promise<Stats> {
  return await (await fetch(`${proxy}/__proxy/stats`)).json()
}

export async function featureOff(pid: number, proxy: string, seconds: number) {
  const before = await stats(proxy)
  const first = await window(pid, 5)
  const last = await window(pid, seconds)
  const after = await stats(proxy)
  if (!first || !last) return { problems: ["runtime exited"], first, last }
  return { first, last, children: children(pid), problems: judgeOff(before, after, children(pid), first, last) }
}

if (import.meta.main) {
  const [pid, proxy, seconds] = process.argv.slice(2)
  if (!pid || !proxy) throw new Error("Usage: feature-off.ts <runtime pid> <proxy URL> [seconds]")
  console.log(JSON.stringify(await featureOff(Number(pid), proxy, Number(seconds ?? 60))))
}
