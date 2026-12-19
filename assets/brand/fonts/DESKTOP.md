# Desktop native TTF assets

Native macOS GPUI (`gpui_apple` + `font_kit`) and AppKit (`CoreText`) load SFNT (TTF/OTF) bytes directly; they cannot decode WOFF2 files, and `gpui_apple` selects static weights through `kCTFontWeightTrait` rather than `kCTFontVariationAttribute`. The files listed here are additive companions to the unmodified WOFF2 and Square TTF files described in [`README.md`](./README.md).

## Provenance and licenses

- **Geist** (`Geist-*.ttf`): [Geist v1.7.2 release](https://github.com/vercel/geist-font/releases/tag/v1.7.2) (`geist-font-v1.7.2.zip`, SHA-256 `7fc800d2ac6b92844895196e5041aca55d814c15db70c44f79b3b83ab82b04e2`). Licensed under SIL Open Font License 1.1 ([`OFL.txt`](./OFL.txt)); no Reserved Font Name is declared.
- **Geist Pixel Square** (`GeistPixel-Square.ttf`): unmodified member from `geist-font-v1.7.2.zip` (`c1fbf7316997c1749857708998958e8ca0343416b3f8d2c7156d634a9520e997`), already listed in [`README.md`](./README.md).
- **JetBrains Mono** (`JetBrainsMono-*.ttf`): [JetBrains Mono v2.304 release](https://github.com/JetBrains/JetBrainsMono/releases/tag/v2.304) (`JetBrainsMono-2.304.zip`, SHA-256 `6f6376c6ed2960ea8a963cd7387ec9d76e3f629125bc33d1fdcd7eb7012f7bbf`). Licensed under SIL Open Font License 1.1 ([`JetBrainsMono-OFL.txt`](./JetBrainsMono-OFL.txt)); trailing whitespace is trimmed from license lines without changing the text. No Reserved Font Name is declared.

## Bundled files

| File | Source member | PostScript name | Family | Weight | Style | SHA-256 |
| --- | --- | --- | --- | ---: | --- | --- |
| `Geist-Regular.ttf` | `geist-font/Geist/ttf/Geist-Regular.ttf` | `Geist-Regular` | `Geist` | 400 | Regular | `5c8968eafb98a4c4f47033daf29e38e284a6f2a82eb017d171ab040fe7c4b615` |
| `Geist-450.ttf` | Instantiated from `geist-font/Geist/variable/Geist[wght].ttf` (`wght=450.0`) | `Geist-450` | `Geist` | 450 | Book | `6e09ca361480a330e51a9770091aacf4a3087b1c6c504f58db6b126b36e29b87` |
| `Geist-Medium.ttf` | `geist-font/Geist/ttf/Geist-Medium.ttf` | `Geist-Medium` | `Geist` | 500 | Medium | `0090e004725f6f64b841715b4167920580f883fcf9b67fc6d744089103fec101` |
| `Geist-SemiBold.ttf` | `geist-font/Geist/ttf/Geist-SemiBold.ttf` | `Geist-SemiBold` | `Geist` | 600 | SemiBold | `612ec98df33935354f39e81e54101656961ab6e5549f64b63eb57868ba7bab8d` |
| `Geist-Bold.ttf` | `geist-font/Geist/ttf/Geist-Bold.ttf` | `Geist-Bold` | `Geist` | 700 | Bold | `e866b423b755233cae8bce6a37519f6fe630be9772fa08fc3114bff15bc8580f` |
| `Geist-Italic.ttf` | `geist-font/Geist/ttf/Geist-Italic.ttf` | `Geist-Italic` | `Geist` | 400 | Italic | `d4b95dddb27051775acefc49a6c25122d748400316b651e3cb85f0afd121a1f8` |
| `Geist-BoldItalic.ttf` | `geist-font/Geist/ttf/Geist-BoldItalic.ttf` | `Geist-BoldItalic` | `Geist` | 700 | Bold Italic | `d0420f50612a7e8c2b697834555fbd5f92abc6f20b9ba6d96c0ffd5ab23b1a90` |
| `GeistPixel-Square.ttf` | `geist-font/GeistPixel/ttf/GeistPixel-Square.ttf` | `GeistPixel-Square` | `Geist Pixel` | 400 | Square | `c1fbf7316997c1749857708998958e8ca0343416b3f8d2c7156d634a9520e997` |
| `JetBrainsMono-Regular.ttf` | `fonts/ttf/JetBrainsMono-Regular.ttf` | `JetBrainsMono-Regular` | `JetBrains Mono` | 400 | Regular | `a0bf60ef0f83c5ed4d7a75d45838548b1f6873372dfac88f71804491898d138f` |
| `JetBrainsMono-Medium.ttf` | `fonts/ttf/JetBrainsMono-Medium.ttf` | `JetBrainsMono-Medium` | `JetBrains Mono` | 500 | Medium | `31c92d01a8a08528b718a43addf0ad3df0af2ca4b7b3290a452f70f358e14d3d` |
| `JetBrainsMono-SemiBold.ttf` | `fonts/ttf/JetBrainsMono-SemiBold.ttf` | `JetBrainsMono-SemiBold` | `JetBrains Mono` | 600 | SemiBold | `1b3bfa1ed5665a4ce3f9feb68d2d4e40e70bf8b4b7d9a3edd418f321b4e166a0` |
| `JetBrainsMono-Bold.ttf` | `fonts/ttf/JetBrainsMono-Bold.ttf` | `JetBrainsMono-Bold` | `JetBrains Mono` | 700 | Bold | `5590990c82e097397517f275f430af4546e1c45cff408bde4255dad142479dcb` |
| `JetBrainsMono-Italic.ttf` | `fonts/ttf/JetBrainsMono-Italic.ttf` | `JetBrainsMono-Italic` | `JetBrains Mono` | 400 | Italic | `9d0a1f7a708e6af183f1193b7e81d40da294f5c67682c085d8401c60aac8ded4` |
| `JetBrainsMono-BoldItalic.ttf` | `fonts/ttf/JetBrainsMono-BoldItalic.ttf` | `JetBrainsMono-BoldItalic` | `JetBrains Mono` | 700 | Bold Italic | `4039d5ce0ed225bf9c8b2c8c6436290ae2f356b7e90d70fa666227238324aa3b` |
| `JetBrainsMono-OFL.txt` | `OFL.txt` (trailing whitespace trimmed) | — | — | — | License | `60d55f23c6ce05a81099a762cb67ca2c9b6ea251c7912720998b4c89ebfd4faa` |

All WOFF2 binaries bundled inside the v3 preview (`Geist`, `Pixel`, `JB`) are byte-identical to existing repository assets (`assets/brand/fonts/Geist.woff2`, `assets/brand/fonts/GeistPixel-Square.woff2`, `apps/web/src/assets/fonts/JetBrainsMono.woff2`).

## Reproducing `Geist-450.ttf`

Because `gpui_apple` resolves font weights exclusively through `font_kit`'s `kCTFontWeightTrait` lookup without applying `kCTFontVariationAttribute`, a static `wght=450` instance is required for `FontWeight(450.0)` to resolve distinctly between `Geist-Regular` (`+0.0000`) and `Geist-Medium` (`+0.2000`). `Geist-450.ttf` is generated deterministically from the unmodified `geist-font-v1.7.2.zip` variable font with `fontTools` (no glyph subsetting; all 975 glyphs, 728 cmap entries, and 29 OpenType features including `tnum`, `kern`, `liga`, and `ss01`–`ss11` are preserved):

```python
import io, zipfile
from fontTools.ttLib import TTFont
from fontTools.varLib import instancer

with zipfile.ZipFile("geist-font-v1.7.2.zip") as z:
    vf = TTFont(io.BytesIO(z.read("geist-font/Geist/variable/Geist[wght].ttf")))

inst = instancer.instantiateVariableFont(vf, {"wght": 450.0}, inplace=False)
if "STAT" in inst:
    del inst["STAT"]
inst["OS/2"].usWeightClass = 450
name_tbl = inst["name"]
for nid, val in [
    (1, "Geist 450"),
    (2, "Regular"),
    (3, "1.702;VRCL;Geist-450"),
    (4, "Geist 450"),
    (6, "Geist-450"),
    (16, "Geist"),
    (17, "Book"),
]:
    for rec in [r for r in name_tbl.names if r.nameID == nid]:
        name_tbl.removeNames(nameID=nid, platformID=rec.platformID, platEncID=rec.platEncID, langID=rec.langID)
    name_tbl.setName(val, nid, 3, 1, 0x409)
    name_tbl.setName(val, nid, 1, 0, 0)
inst.save("Geist-450.ttf", reorderTables=True)
```

## Measured metrics (macOS CoreText & SFNT)

- `Geist` (`unitsPerEm = 1000`): `hhea` / `OS/2` typo `1005 / -295 / 0`. At 13pt `NSLayoutManager.defaultLineHeightForFont = 17.000` (asc `13.065`, desc `3.835`); at 16pt `21.000` (asc `16.080`, desc `4.720`).
- `Geist-450.ttf`: CoreText `kCTFontWeightTrait = +0.1000` (strict midpoint between Regular `+0.0000` and Medium `+0.2000`). Advance widths are exact midpoints (e.g. `a`: 551/558/565, `e`: 561/568/576, `M`: 877/883/890, `0`: 663/668/673).
- `GeistPixel-Square.ttf` (`unitsPerEm = 1000`): `1005 / -295 / 0`. Identical line heights to `Geist` at 13–16pt.
- `JetBrains Mono` (`unitsPerEm = 1000`): `1020 / -300 / 0`, fixed advance `600` across all weights (`kCTFontMonoSpaceTrait = 1`). At 13pt `defaultLineHeightForFont = 17.000`; at 16pt `21.000`.

## v3 preview measurements

From `source/rebuild/dist/index.html`, `source/settings.css`, and `source/suite.css` (excluding `.tty` terminal styles):

- Body: `font: 450 16px/1.45 Geist, system-ui, sans-serif`
- Composer textarea: `font-size: 17px; line-height: 1.5; min-height: 26px` (responsive `16px`)
- Pixel Square accents (`var(--pix)` = `Pixel, Geist, sans-serif`): `#top` base `400 17px/1.2` (`#top .brand` `20px`; `#top .tabs button` overrides to `510 15px Geist`, `#top .tour-launch` to `550 14px Geist`) and `.by` speaker byline `18px`
- Monospace (`var(--mono)` = `JB, monospace`): `.mono, time` (`400`, `tabular-nums`), `.eyebrow` (`550 11px`, tracking `.085em`), `.diff code` (`13px/1.5`), `#lineNums, #editorText` (`15px/27px`), `#previewBody pre` (`14px/1.55`), `.prefNav h3, .prefKicker` (`500 12px/1.4`, tracking `.095em`), `.prefVal, .prefKey` (`14px`), `.prefShell kbd` (`13px`), `.logs` (`12px/1.9`), `.usage-bars small` (`10px`)
- Headings: `.prefHeading h1` (`530 clamp(27px, 2.4vw, 34px)/1.2 Geist`, tracking `-.04em`), `.prefGroup h2` (`600 18px/1.3 Geist`, tracking `-.018em`), `.su-band strong, .su-big` (`540 clamp(24px, 4.5cqw, 36px)/1.14 Geist`, tracking `-.046em`)
