import { expect, test } from "bun:test"
import path from "node:path"

test("service and pressure retirement enforce each growth limit independently", () => {
  const result = Bun.spawnSync(["python3", "-c", `
import runpy, sys
module = runpy.run_path(sys.argv[1])
check = module.get("check_retirement")
assert check is not None, "service retirement has no resource gate"
limits = dict(descriptors=8, sockets=0, threads=4, children=0, rss=128*1024*1024)
warm = dict(descriptors=43, sockets=2, threads=32, children=0, rss=90000000)
boundary = {key: warm[key] + limit for key, limit in limits.items()}
check(warm, boundary)
for key in limits:
    try:
        check(warm, {**boundary, key: boundary[key] + 1})
    except AssertionError as error:
        assert key in str(error), error
    else:
        raise AssertionError(f"accepted excess {key}")
`, path.join(import.meta.dir, "runtime-lifecycle-test.py")])
  expect(result.exitCode, result.stderr.toString()).toBe(0)
})
