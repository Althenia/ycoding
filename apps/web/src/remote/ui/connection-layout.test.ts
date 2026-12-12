import { expect, test } from "bun:test"
import { declarationsWhere, readStylesheet } from "../../styles/css-rules"

const declarations = async (file: string, selector: string) =>
  declarationsWhere(await readStylesheet(`../remote/ui/${file}.css`), (rule) => rule.header === selector && rule.conditions.length === 0)

test("Atelier gap: connection dialogs inherit the shared serif title and use mono field labels", async () => {
  const modal = await readStylesheet("../ui/modal.css")
  expect(declarationsWhere(modal, (rule) => rule.header === ".overlay__title")["font-family"]).toBe("var(--yc-font-serif)")
  for (const [file, variant, label] of [
    ["provider-connect", "provider-connect", ".overlay--provider-connect .field__label"],
    ["dots-connection", "dots", ".dots-connection__facts dt"],
  ] as const) {
    expect(await declarations(file, `.overlay--${variant} .overlay__title`)).toEqual({})
    expect((await declarations(file, label)).font ?? "").toContain("var(--yc-font-mono)")
  }
})

test("Atelier gap: provider profile entries have no nested paper frame", async () => {
  const row = await declarations("provider-connect", ".provider-profile")
  expect(row.background).toBeUndefined()
  expect(row["border-radius"]).toBeUndefined()
  expect(row["box-shadow"]).toBeUndefined()
  expect(row["padding-block"]).toBe("var(--yc-space-2)")
})
