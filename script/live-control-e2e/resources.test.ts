import { expect, test } from "bun:test"
import { cpuSeconds, descriptors, percentile, summarize, threads, traffic } from "./resources"

test("cpu time parses minutes, hours and days from ps", () => {
  expect(cpuSeconds("0:01.25")).toBe(1.25)
  expect(cpuSeconds("12:03.50")).toBe(723.5)
  expect(cpuSeconds("1:02:03.00")).toBe(3723)
  expect(cpuSeconds("2-01:00:00.00")).toBe(176400)
})

test("threads count every ps -M row after the header", () => {
  const output = [
    "USER   PID   TT  %CPU STAT PRI     STIME     UTIME COMMAND",
    "viadz 4409 s000   0.0 S    31T   0:00.01   0:00.02 /bin/x",
    "      4409         0.0 S    31T   0:00.00   0:00.00",
    "      4409         0.0 S    31T   0:00.00   0:00.00",
  ].join("\n")
  expect(threads(output)).toBe(3)
})

test("descriptors count open files, sockets, TCP and listening sockets", () => {
  const output = [
    "COMMAND   PID  USER   FD   TYPE  DEVICE SIZE/OFF NODE NAME",
    "x       4409 viadz  cwd    DIR   1,17      640    2 /",
    "x       4409 viadz  txt    REG   1,17   100000   99 /bin/x",
    "x       4409 viadz    0u   CHR   16,0   0t0     925 /dev/ttys000",
    "x       4409 viadz    3u  unix 0x1       0t0         ->0x2",
    "x       4409 viadz    4u  IPv4 0x3       0t0     TCP 127.0.0.1:18084 (LISTEN)",
    "x       4409 viadz    5u  IPv6 0x4       0t0     TCP [::1]:5000->[::1]:6000 (ESTABLISHED)",
    "x       4409 viadz    6u   REG   1,17      10    5 /dev/null",
  ].join("\n")
  expect(descriptors(output)).toEqual({ fds: 5, sockets: 3, tcp: 2, listening: 1 })
})

test("network bytes come from the process row of nettop", () => {
  expect(traffic(",bytes_in,bytes_out,\nycoding-runtime.87035,14395,11002,\n")).toEqual({ bytesIn: 14395, bytesOut: 11002 })
  expect(traffic(",bytes_in,bytes_out,\n")).toEqual({ bytesIn: 0, bytesOut: 0 })
})

test("percentiles use nearest rank and summaries report count, p50, p95 and max", () => {
  const values = Array.from({ length: 100 }, (_, index) => index + 1)
  expect(percentile(values, 50)).toBe(50)
  expect(percentile(values, 95)).toBe(95)
  expect(percentile([7], 95)).toBe(7)
  expect(summarize([3, 1, 2])).toEqual({ count: 3, p50: 2, p95: 3, max: 3 })
})
