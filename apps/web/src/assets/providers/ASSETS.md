# Account usage provider marks

These transparent local vectors identify the three built-in account usage adapters in `apps/core/src/resources/model/quota/service.rs`. Unknown provider IDs have no mark. Consumers retain the visible provider/account name and distinguish API billing from subscription quotas.

No backgrounds, app tiles, borders, shadows or raster backplates are included. Supplied colored paths retain their original colors. Neutral LobeHub vectors explicitly use `currentColor`; CSS uses their alpha geometry as a mask with semantic text ink for light/dark readability. This paints only the original glyph, not a backing shape. No alpha extraction, redrawing or synthetic color variant is used.

## Sources and attribution

| File | Provider IDs | Source asset | Treatment |
| --- | --- | --- | --- |
| `claude.svg` | `anthropic` | [LobeHub Claude color](https://raw.githubusercontent.com/lobehub/lobe-icons/master/packages/static-svg/icons/claude-color.svg) | Supplied peach Claude product star (`#D97757`) for the Claude subscription adapter, not the Anthropic corporate wordmark. |
| `openrouter.svg` | `openrouter` | [LobeHub OpenRouter color](https://raw.githubusercontent.com/lobehub/lobe-icons/master/packages/static-svg/icons/openrouter-color.svg) | Supplied lime glyph (`#C8FF00`), without the official app icon's dark tile. |
| `openai.svg` | `openai` | [LobeHub OpenAI](https://raw.githubusercontent.com/lobehub/lobe-icons/master/packages/static-svg/icons/openai.svg) | Transparent OpenAI knot; no ChatGPT app tile or invented green tint. The adapter covers ChatGPT/Codex and API usage; the mark does not merge those account types. |

LobeHub source files are unmodified, except for their descriptive local filenames. The complete MIT notice is retained in `LICENSE.lobehub`. Collection source: [lobehub/lobe-icons](https://github.com/lobehub/lobe-icons). Trademark rights remain with each brand owner; the collection license does not transfer them.
