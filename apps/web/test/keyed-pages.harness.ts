import { createSignal } from "solid-js"
import { createRenderer } from "solid-js/universal"

export type TestNode = {
  readonly tag: string
  text: string
  readonly props: Record<string, unknown>
  readonly children: TestNode[]
  parent: TestNode | null
}

const node = (tag: string, text = ""): TestNode => ({ tag, text, props: {}, children: [], parent: null })

let focused: TestNode | null = null
export const focus = (target: TestNode) => {
  focused = target
}
export const focusedNode = () => focused

const within = (target: TestNode | null, ancestor: TestNode): boolean =>
  target !== null && (target === ancestor || within(target.parent, ancestor))

const detach = (child: TestNode) => {
  if (within(focused, child)) focused = null
  child.parent?.children.splice(child.parent.children.indexOf(child), 1)
  child.parent = null
}

export const { render, effect, memo, createComponent, createElement, createTextNode, insertNode, insert, spread, setProp, mergeProps, use } =
  createRenderer<TestNode>({
    createElement: (tag) => node(tag),
    createTextNode: (value) => node("#text", String(value)),
    replaceText: (target, value) => {
      target.text = String(value)
    },
    isTextNode: (target) => target.tag === "#text",
    setProperty: (target, name, value) => {
      target.props[name] = value
    },
    insertNode: (parent, child, anchor) => {
      detach(child)
      parent.children.splice(anchor ? parent.children.indexOf(anchor) : parent.children.length, 0, child)
      child.parent = parent
    },
    removeNode: (_, child) => detach(child),
    getParentNode: (target) => target.parent ?? undefined,
    getFirstChild: (target) => target.children[0],
    getNextSibling: (target) => target.parent?.children[target.parent.children.indexOf(target) + 1],
  })

export const createRoot = () => node("root")

const [state, setState] = createSignal<Record<string, unknown>>({})
export const update = (next: Record<string, unknown>) => {
  setState(() => next)
}
export const useRemote = () => ({ state, store: {} })
export const Icon = () => null
export const FocusScenery = () => null
