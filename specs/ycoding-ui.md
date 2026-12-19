# Assistant UI composition (`ycoding-ui`)

Assistant replies can carry interactive views inside ordinary assistant text. This contract defines the record format, its limits, the expression graph, the scene, the incremental compiler and what clients may do with the result. Rust owns it in [`apps/schema/src/atelier`](../apps/schema/src/atelier) and TypeScript mirrors it in [`apps/shared/src/remote/atelier`](../apps/shared/src/remote/atelier). Both read the same golden corpus in [`apps/schema/tests/fixtures/ui-v2`](../apps/schema/tests/fixtures/ui-v2) and must produce the same segments, issues, blocks and formatted values.

## Fence and versions

A line that is exactly three backticks followed by `ycoding-ui` opens a view fence; a line of exactly three backticks closes it. LF and CRLF line endings are equivalent. Fences inside other backtick or tilde code fences are examples and stay prose. Each nonblank line inside a view fence is one JSON record.

- `v: 1` records keep the nine-kind format specified in the [schema guide](../apps/schema/README.md#assistant-ui-composition). `atelier::composition` reads only these.
- `v: 2` records describe blocks. `atelier::compile` and `atelier::Compiler` read both versions and return v1 records as `legacy` components in place.
- Any other version is `unsupported`; the surrounding prose stays readable.

The runner teaches v2 through [`composition.md`](../apps/core/src/session/runner/composition.md), which every selectable agent receives on every provider route. Its examples must compile without issues in both implementations.

## Records

Every v2 record has `v`, `op` and a block `id` matching `[A-Za-z0-9._-]{1,64}`. Unknown fields anywhere are `malformed`, so a record cannot add code, markup, URLs, file paths, actions or provenance.

| `op` | Fields | Effect |
| --- | --- | --- |
| `create` | `kind`, `title` (≤ 160 bytes), `fallback` (≤ 2048 bytes), optional `layout`, `inputs`, `nodes`, `checks`, `views`, `scenarios`, `scene`, `bindings` | Creates revision 1 in state `open`. The block's segment sits where the record appears. |
| `patch` | `base`, optional `title`, `fallback`, `layout`, `inputs`, `nodes`, `checks`, `views`, `scenarios`, `scene` (`units`, `parts`), `bindings`, `remove` | Upserts list elements by `id`, replaces `bindings`, removes listed element ids from every section, then validates the whole result. Success increments the revision. |
| `finalize` | `base` | `open` becomes `final`. |
| `invalidate` | `base`, `reason` (≤ 512 bytes) | `open` or `final` becomes `invalid`; clients show the fallback and the reason. |

A record whose `base` differs from the current revision is `revision`. A second `create` for an existing id is `duplicate`. An operation on an unknown block is `reference`. A patch or finalize after `final`, or any operation after `invalid`, is `transition`. A rejected operation leaves the last valid block unchanged and records the issue on the block.

`kind` is `assembly`, `simulator`, `diagram`, `comparison`, `process` or `tool`. `layout` is `inline` (default), `wide` or `split`.

## Inputs and scenarios

Inputs and nodes share one id namespace. Checks, views, scenarios and scene parts each have their own.

| Input | Fields | Value |
| --- | --- | --- |
| `slider` | `label`, `min` < `max`, `step` > 0, `default` in range, optional `unit` | A number snapped to `min(max, min + round((clamp(v) − min) / step) · step)`, rounding half away from zero; at most 100,000 steps. |
| `toggle` | `label`, `default` | A boolean. |
| `segmented` | `label`, 2–12 `options` with distinct numeric `value` and a `label`, `default` among them | A number. |
| `scenario` | `label`, 2–8 `scenarios` ids, `default` position in `[0, n − 1]` | A continuous position. Expressions cannot reference it. |

A block `scenario` is `{id, label, values}`; each value targets a slider, toggle or segmented input and must be valid for it. Moving a scenario input to position *p* between neighbours *i* and *i* + 1 with fraction *f* sets sliders to the snapped linear interpolation and toggles and segmented inputs to the lower neighbour while *f* < 0.5, otherwise the upper. Inputs a neighbour omits use their default. The nearest label is that of `round(p)`. Defaults apply input defaults first, then each scenario input's default position.

## Expression graph

A node is `{id, label, unit?, round? (0–6, default 2), expr}`; a check is `{id, input, expr, message}` and fails when its boolean is not true.

An expression is a finite number, `true`, `false`, `{"ref": id}`, `{"op": name, "args": [...]}`, `{"op": "interp", "x", "points"}` (2–64 points with strictly increasing x, clamped at both ends) or `{"op": "lookup", "key", "table", "default"?}` (exact match). Operators and arities: `add`, `mul` (2–16); `sub`, `div`, `pow` (2); `neg`, `abs`, `floor`, `ceil`, `round`, `sqrt`, `exp`, `ln`, `log10`, `sin`, `cos` (1); `min`, `max` (1–16); `sum`, `mean` (1–64); `clamp` (3); `lt`, `le`, `gt`, `ge`, `eq`, `ne` (2); `and`, `or` (2–16, left to right, short-circuit); `not` (1); `if` (3, evaluates only the chosen branch).

Validation runs before evaluation and reports the first failure: missing references (`reference`), cycles (`cycle`), number and boolean mismatches (`type`), unit conflicts (`unit`) and work limits (`limit`). Units are labels: operands of `add`, `sub`, `min`, `max`, `sum`, `mean`, `clamp`, comparisons and the branches of `if` must agree where declared, and a node's declared unit must match a unit inferred from its operands.

Evaluation is deterministic and local. Division by zero, `sqrt` of a negative number, `ln` or `log10` of a non-positive number, a lookup miss without a default and any non-finite result are domain failures. A node that reads a failed node fails upstream. Clients show such values as unavailable and never substitute a number. A change recomputes only the nodes downstream of the changed inputs. Displayed numbers use `round` decimals, half away from zero, with comma thousands separators; slider values use the decimals of their step. A relative difference against a zero baseline is undefined.

## Views

| View | Fields |
| --- | --- |
| `scene` | Optional `yaw`, `pitch` in degrees and `selected`, the id of a part of `scene`. An unknown part fails with a `reference` issue and a malformed id with `malformed`; absent leaves the view unchanged. No other view accepts `selected`. Requires `scene`. |
| `chart` | `x` (a slider id), `points` 2–241, 1–6 `series` of number nodes. Samples are evenly spaced from the slider's minimum to maximum. |
| `values` | 1–16 input or node ids. |
| `text` | `template` with `{id}` placeholders for inputs and nodes. |
| `table` | 1–8 `columns` and 1–64 rows of strings. |
| `diagram` | 1–64 `nodes` (`id`, `label`, optional scene `part`), up to 128 `edges` (`from`, `to`, optional `label`). |
| `steps` | 1–32 `steps` (`id`, `title`, `text`, optional scene `parts`). |
| `blur` | `node` (a number node) and optional `label` (≤ 80 characters, default `Background blur · illustration`). An illustrated background-blur preview driven by the node's value, clamped to 0–1 for display. It is generic: any 0–1 quantity may drive it. A missing or non-node `node` is a `reference` failure and a boolean node a `type` failure. |

The blur preview is an illustration, never a measurement. Its label always says so, and its alternative text is `"<label>: <n>% of maximum blur strength. Illustration, not a photograph."` with `n` the clamped level × 100 rounded half away from zero, or `"<label>: unavailable."` when the node failed. Clients show no level for an unavailable node.

## Scene

`scene` has `units` (`mm`, `cm` or `m`, default `m`) and 1–128 `parts`. A part has `id`, `label`, `shape`, optional `group`, `parent` (an acyclic transform parent), `tone` (`frame`, `metal`, `rubber`, `accent`, `muted`, `glass`, `warm`, `cool`), `position`, `rotation` (XYZ degrees), `scale` (positive), `pivot`, `axis` (local spin axis, default Y), `explode` (offset at full explosion), `anchor` (callout point), `text`, up to 16 `connects` and `instances` (radial `count`, `radius`, `axis`, or up to 64 `offsets`). Coordinates are bounded to ±100,000.

Shapes are `box` (`size`), `cylinder` and `cone` (`radius`, `height`, along local Y), `sphere` (`radius`), `torus` (`radius`, `tube`, in the local XZ plane), `tube` (2–64 `points`, `radius`, `closed`), `extrude` (3–64 `outline` points, `depth` along local Z) and `mesh` (an opaque artifact id resolved only through the runtime artifact service, at most 8 per block). The estimated triangle count, from `spec::triangle_estimate` multiplied by instances, is at most 200,000. Scenes carry no textures, colours, shaders, scripts, URLs or paths, and generated scenes are illustrative.

`bindings` link a part to a node: `highlight` and `visible` take a boolean node; `rotation`, `spin` and `label` take a number node. Exploding a scene changes no value.

## Limits

v1 keeps 16 records, 16 KiB per line and 64 KiB in total. v2 allows a 48 KiB record line, 64 records and 192 KiB of records per message, 16 blocks, JSON nesting depth 32, 24 inputs, 128 nodes, 24 checks, 12 views, 8 scenarios, 64 bindings, 128 parts, expression depth 12, 256 terms per node, 2048 terms per block and chart work (points × terms) of 1,000,000 per block. Text longer than 256 KiB stops record processing with one `limit` issue. String limits apply after JSON decoding. Control and bidirectional formatting characters and lone surrogates are rejected.

## Incremental compilation

`Compiler` accepts text or bytes split at any boundary, including inside a UTF-8 sequence, and processes only complete lines. `snapshot` returns the ordered segments so far: prose, blocks at their creation point, legacy components, in-place issues and a trailing `pending` segment while a view fence is still arriving. A partial prose line appears unless it could open a fence. `finish` closes the stream; an unterminated view fence adds one `partial` issue. For every split, `finish` equals `compile` of the whole text. A completed block is available before the end of the reply, and later text never moves it.

## Identity, state and authority

- The runtime stores only the assistant text. Blocks are derived from the text part that already flows through durable message events, transcript projection, snapshots and reconnects, so replay, reconnect and older history recompile to the same order. No other event or history exists for views.
- Clients key block state by Session, message, part and block id (`atelier::BlockKey` in Rust) plus element ids, never by array position, title, serialized JSON or DOM order. Values for an input survive a patch while its id and control type are unchanged; re-apply them through `eval::set`.
- Every v2 block is generated by the assistant. It is never recorded evidence, and its values are hypothetical.
- Interaction is client-local: selecting, calculating, comparing, attaching context and exporting. A view never issues a tool call, permission or guardrail answer, and pointer movement, sliders, camera and hover cause no request, event or storage write. The only runtime operations a view issues are the explicit Save, Fork and Restore controls, each one `session.scenario.save`, plus a `session.scenario.list` read of the Session's saved entries when the view opens and after a reconnect ([saved scenarios](./session.md#saved-scenarios)).
