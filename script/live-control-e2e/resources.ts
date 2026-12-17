export function cpuSeconds(value: string) {
  const [days, clock] = value.includes("-") ? value.split("-") : ["0", value]
  const parts = clock.split(":").map(Number)
  const seconds = parts.reduce((total, part) => total * 60 + part, 0)
  return Math.round((Number(days) * 86400 + seconds) * 100) / 100
}

export function threads(psM: string) {
  return psM.trim().split("\n").length - 1
}

export function descriptors(lsof: string) {
  const rows = lsof.trim().split("\n").slice(1).map((line) => line.trim().split(/\s+/))
  const open = rows.filter((row) => /^\d+/.test(row[3] ?? ""))
  const sockets = open.filter((row) => ["unix", "IPv4", "IPv6", "systm"].includes(row[4]))
  const tcp = sockets.filter((row) => row.includes("TCP"))
  return { fds: open.length, sockets: sockets.length, tcp: tcp.length, listening: tcp.filter((row) => row.at(-1) === "(LISTEN)").length }
}

export function traffic(nettop: string) {
  const row = nettop.trim().split("\n")[1]?.split(",") ?? []
  return { bytesIn: Number(row[1] ?? 0), bytesOut: Number(row[2] ?? 0) }
}

export function percentile(values: number[], rank: number) {
  const sorted = [...values].sort((left, right) => left - right)
  return sorted[Math.max(0, Math.ceil((rank / 100) * sorted.length) - 1)]
}

export function summarize(values: number[]) {
  return { count: values.length, p50: percentile(values, 50), p95: percentile(values, 95), max: Math.max(...values) }
}

function run(argv: string[]) {
  return Bun.spawnSync(argv, { stderr: "ignore" }).stdout.toString()
}

export function snapshot(pid: number) {
  const [rss, time] = run(["/bin/ps", "-o", "rss=,time=", "-p", String(pid)]).trim().split(/\s+/)
  if (!time) return null
  return {
    pid,
    cpu: cpuSeconds(time),
    rssKiB: Number(rss),
    threads: threads(run(["/bin/ps", "-M", "-p", String(pid)])),
    ...descriptors(run(["/usr/sbin/lsof", "-n", "-P", "-p", String(pid)])),
    ...traffic(run(["/usr/bin/nettop", "-P", "-L", "1", "-x", "-J", "bytes_in,bytes_out", "-p", String(pid)])),
  }
}

export async function window(pid: number, seconds: number) {
  const first = snapshot(pid)
  const started = performance.now()
  await Bun.sleep(seconds * 1000)
  const last = snapshot(pid)
  if (!first || !last) return null
  const wall = (performance.now() - started) / 1000
  return { ...last, cpuPercent: Math.round(((last.cpu - first.cpu) / wall) * 10000) / 100, seconds: Math.round(wall * 10) / 10 }
}
