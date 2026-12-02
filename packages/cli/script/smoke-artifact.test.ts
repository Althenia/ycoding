import { expect, test } from "bun:test"
import { smokeArtifact } from "./smoke-artifact"

test("defaults to legacy and requires a valid explicit split artifact", () => {
  expect(smokeArtifact([], "/work").kind).toBe("legacy")
  expect(smokeArtifact([], "/work").directory).toStartWith("/work/dist/")
  expect(smokeArtifact(["--dir=out"], "/work").kind).toBe("legacy")
  expect(() => smokeArtifact(["--artifact=native"], "/work")).toThrow()
  expect(() => smokeArtifact(["--artifact=invalid"], "/work")).toThrow()
  expect(() => smokeArtifact(["--artifact=native", "--artifact=legacy"], "/work")).toThrow()
  const native = smokeArtifact(["--artifact=native", "--dir=out"], "/work")
  expect(native.kind).toBe("native")
  expect(native.runtime).toBe(`${native.directory}/ycoding-runtime${process.platform === "win32" ? ".exe" : ""}`)
  expect(smokeArtifact(["--artifact=legacy", "--dir=out"], "/work").runtime).toBe(smokeArtifact(["--artifact=legacy", "--dir=out"], "/work").frontend)
})
