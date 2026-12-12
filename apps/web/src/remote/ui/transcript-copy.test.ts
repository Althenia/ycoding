import { expect, test } from "bun:test"
import { fragmentText, joinCopyParts, type CopyNode } from "./transcript-copy"

const text = (value: string): CopyNode => ({ nodeType: 3, nodeName: "#text", textContent: value, childNodes: [] })
const element = (nodeName: string, children: readonly CopyNode[], dataset?: Record<string, string>): CopyNode => ({ nodeType: 1, nodeName, textContent: null, childNodes: children, dataset })
const fragment = (children: readonly CopyNode[]): CopyNode => ({ nodeType: 11, nodeName: "#document-fragment", textContent: null, childNodes: children })

test("flattens a partial selection to logical text without renderer decoration", () => {
  const selection = fragment([
    element("P", [text("First "), element("STRONG", [text("para")])]),
    element("DIV", [element("BUTTON", [text("Copy code")], { copySkip: "" })], { copySkip: "" }),
    element("PRE", [text("  indented\nline")]),
    element("P", [text("a"), element("BR", []), text("b")]),
  ])
  expect(fragmentText(selection)).toBe("First para\n  indented\nline\na\nb\n")
})

test("copies table cells as tab separated rows", () => {
  const row = (cells: readonly string[]) => element("TR", cells.map((cell) => element("TD", [text(cell)])))
  expect(fragmentText(element("TABLE", [row(["a", "b"]), row(["c\nd", "e"])]))).toBe("a\tb\nc d\te\n")
})

test("joins copy segments and canonical blocks without stray blank edges", () => {
  expect(joinCopyParts(["Intro\n", "| a |\n| --- |\n| 1 |", "\n\n", "Outro  \n"])).toBe("Intro\n\n| a |\n| --- |\n| 1 |\n\nOutro")
  expect(joinCopyParts(["", "```ts\n  x\n```", ""])).toBe("```ts\n  x\n```")
})
