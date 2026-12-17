import { expect, test } from "bun:test"
import { parseStl } from "./mesh-artifact"

test("reads an ASCII STL into positions and bounds and refuses bytes that are not a mesh", () => {
  const ascii = new TextEncoder().encode("solid plate\nfacet normal 0 0 1\nouter loop\nvertex 0 0 0\nvertex 4 0 0\nvertex 0 2 -1\nendloop\nendfacet\nendsolid plate\n")
  expect(parseStl(ascii, "plate@rev")).toEqual({ status: "ready", key: "plate@rev", positions: new Float32Array([0, 0, 0, 4, 0, 0, 0, 2, -1]), min: [0, 0, -1], max: [4, 2, 0] })
  expect(parseStl(new TextEncoder().encode("not a mesh"), "notes@rev")).toEqual({ status: "failed", message: "it is not a readable STL mesh" })
})
