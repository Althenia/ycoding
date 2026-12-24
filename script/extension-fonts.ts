import path from "node:path"

export const sources = { sans: "assets/brand/fonts/Geist.woff2", mono: "assets/brand/fonts/GeistMono.woff2" }
export const licenseSource = "assets/brand/fonts/OFL.txt"
export const outputs = { module: "extensions/chrome/fonts.js", stylesheet: "extensions/chrome/popup.css" }

const generator = "script/extension-fonts.ts"
const begin = "/* generated:fonts begin"
const end = "/* generated:fonts end */"

export async function render(input: { directory: string; stylesheet?: string }) {
  const read = (file: string) => Bun.file(path.join(input.directory, file))
  const font = async (file: string) => {
    const bytes = await read(file).bytes()
    if (new TextDecoder().decode(bytes.subarray(0, 4)) !== "wOF2") throw new Error(`${file} is not a WOFF2 font`)
    return Buffer.from(bytes).toString("base64")
  }
  const [sans, mono] = await Promise.all([font(sources.sans), font(sources.mono)])
  const notice = `/*! Geist and Geist Mono font data. Upstream copyright and license, copied verbatim from ${licenseSource}:\n\n${(await read(licenseSource).text()).trim()}\n*/`
  const face = (family: string, data: string) =>
    `@font-face {\n  font-family: "${family}";\n  src: url("data:font/woff2;base64,${data}") format("woff2");\n  font-weight: 100 900;\n  font-style: normal;\n  font-display: block;\n}`
  const block = [`${begin} - regenerate with bun ${generator}; do not edit */`, notice, face("Geist", sans), face("Geist Mono", mono), end].join("\n")
  const stylesheet = input.stylesheet ?? (await read(outputs.stylesheet).text())
  const start = stylesheet.indexOf(begin)
  const finish = stylesheet.indexOf(end)
  if (start >= 0 && finish < start) throw new Error("The generated font block is unterminated")
  return {
    module: `${notice}\n// Generated from ${sources.sans} by bun ${generator}.\nexport const geistSans = "${sans}"\n`,
    stylesheet:
      start >= 0 ? stylesheet.slice(0, start) + block + stylesheet.slice(finish + end.length) : `${stylesheet}\n${block}\n`,
  }
}

if (import.meta.main) {
  const directory = path.resolve(import.meta.dir, "..")
  const rendered = await render({ directory })
  await Bun.write(path.join(directory, outputs.module), rendered.module)
  await Bun.write(path.join(directory, outputs.stylesheet), rendered.stylesheet)
}
