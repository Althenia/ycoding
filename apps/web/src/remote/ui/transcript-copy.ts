export type CopyNode = {
  readonly nodeType: number
  readonly nodeName: string
  readonly textContent: string | null
  readonly childNodes: ArrayLike<CopyNode>
  readonly dataset?: Readonly<Record<string, string | undefined>>
}

export const copySources = new WeakMap<Element, () => string>()

const rowBreakNames = new Set(["P", "DIV", "LI", "UL", "OL", "PRE", "BLOCKQUOTE", "TR", "TABLE", "ARTICLE", "SECTION", "HEADER", "H1", "H2", "H3", "H4", "H5", "H6", "HR"])

export function fragmentText(node: CopyNode): string {
  if (node.nodeType === 3) return node.textContent ?? ""
  if (node.nodeType !== 1 && node.nodeType !== 11) return ""
  if (node.dataset?.copySkip !== undefined) return ""
  if (node.nodeName === "BR") return "\n"
  const children = Array.from(node.childNodes, fragmentText)
  const text = node.nodeName === "TR"
    ? children.map((cell) => cell.replace(/[\t\r\n]+/g, " ").trim()).join("\t")
    : children.join("")
  if (!rowBreakNames.has(node.nodeName)) return text
  return text.endsWith("\n") ? text : `${text}\n`
}

export function joinCopyParts(parts: readonly string[]): string {
  return parts.map((part) => part.replace(/^\n+|\s+$/g, "")).filter((part) => part.length > 0).join("\n\n")
}

function fullyContained(range: Range, element: Element): boolean {
  return range.comparePoint(element, 0) === 0 && range.comparePoint(element, element.childNodes.length) === 0
}

export function transcriptSelectionText(range: Range, root: ParentNode): string | undefined {
  const blocks = Array.from(root.querySelectorAll(".transcript-md__table, .transcript-md__code"))
    .filter((element) => copySources.has(element) && range.intersectsNode(element) && fullyContained(range, element))
  if (blocks.length === 0) return undefined
  const parts: string[] = []
  let rest = range.cloneRange()
  for (const block of blocks) {
    const gap = rest.cloneRange()
    gap.setEndBefore(block)
    parts.push(fragmentText(gap.cloneContents()), copySources.get(block)!())
    rest = rest.cloneRange()
    rest.setStartAfter(block)
  }
  parts.push(fragmentText(rest.cloneContents()))
  return joinCopyParts(parts)
}
