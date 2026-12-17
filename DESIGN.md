---
version: alpha
name: YCoding Atelier
description: Shared identity and interaction contract for the YCoding terminal, web and native macOS apps, plus the brand marks every surface carries.
surface: brand
colors:
  trace: "#67D7A4"
  frost: "#F2F3F5"
  attention: "#F0BE62"
  mark-surface: "#24282F"
  mark-rule: "#3A404A"
  mark-canvas: "#1B1E23"
  glow-pink: "#FF5FA2"
  glow-orange: "#FF9F43"
  glow-yellow: "#FFD66B"
  glow-mint: "#5EF0B5"
  glow-sky: "#6FB7FF"
  glow-violet: "#A98BFF"
---

# YCoding Atelier

## Overview

Optical Signal is the visual system for the Atelier workspace. It presents a Session as a drafting desk. Its primary workspace is a spatial map of prompts and their work, called **Board** on every client. **Focus** is a continuous conversation for the same work. **Timeline** puts resident prompt units in recorded order and provides entry to older history.

## Principles

- **Output first.** A unit shows the prompt, the final answer, what changed and anything that needs you. Web and Desktop keep progress inline in Focus. The terminal puts it behind Details.
- **Structure, not transcript.** The Board shows relationships: who launched whom, what changed where, what waits on you. Reading happens in Focus.
- **Calm by default, loud only when it matters.** Paper and ink carry the page. Color is reserved for state: cobalt for where you are, terracotta for what needs you, sage for what is done.
- **Truthful.** Show only what the runtime reports. Unknown is shown as unknown, never as zero, and failures carry their observed cause.
- **The host decides.** Clients present runtime state and send typed operations. They never execute, store records or settle a decision on their own.

## Rules

| ID | Status | Binding statement | Enforcing check |
| --- | --- | --- | --- |
| R1 | approved | Every surface MUST present runtime state and send typed operations only. It NEVER executes work, keeps a record of its own, or infers a decision from a mode, a default or prompt text. | review-only (`AGENTS.md` client boundaries) |
| R2 | approved | A prompt unit MUST show by default: its prompt, its final assistant answer, its outcomes (file changes, subagent results, reported shell results, end state) and every item that needs the user (approval gates, questions, errors). Web and Desktop Focus MUST show recorded reasoning, exploration tools, interim text and step progression inline without a Details switch. The terminal MUST keep these behind unit and global Details controls and show a live status line in place of streamed process. The output/process split MUST come from durable part and tool kinds, never from text heuristics, and MUST render the same after a reconnect. | `apps/web/src/remote/ui/prompt-units.test.ts`; TUI output-first model and render tests |
| R3 | approved | The wide Board MUST arrange each prompt's real sheets by role, with the prompt at the left, its agents next, their artifacts next, and approval gates at the right. Dependency wires MUST join only recorded relationships. Web and Desktop MUST connect successive prompt groups with a distinct chronological line that never implies a dependency. Position is deterministic and is never stored. | `apps/web/src/remote/ui/board-model.test.ts`; TUI board model and render tests |
| R4 | approved | On Web and Desktop, the Board MUST lay out the resident units on one continuous canvas, without a prompt pager. The wide canvas supports pan and zoom. On phones the groups reflow for touch. The terminal Board MUST render only the selected resident unit. Web and Desktop MUST show a single vertical Timeline and continuous Focus history, without numbered prompt separators, tabs or pagers. Older history loads through the snapshot cursor. Compaction remains visible; deliberate navigation pauses follow until the user returns to the end or chooses Follow latest. | `apps/web/src/remote/ui/board-model.test.ts`; TUI board model tests |
| R5 | approved | A pending permission, guardrail or question MUST render as an approval-gate sheet that names the request and its target. It offers exactly the request's authorized typed actions, each labeled with its key. It NEVER assigns authority by person category or labels a request human-only, and it NEVER invents a choice, confidence or risk tier. Reject, Cancel, timeout and Dismiss are request-local; Stop and Interrupt are separate Session operations. | review-only; decision tests in `apps/web` and `apps/tui` |
| R6 | approved | Unreported usage, cost, cache or quota MUST display as unreported, never as zero. A partially priced total is qualified `incomplete`. Pending, failed, unknown and settled MUST look different, and a failure MUST show its observed cause. | review-only (`AGENTS.md` providers and usage) |
| R7 | approved | Terminal, Web and Desktop MUST share the Board, Focus and Timeline model, the output-first rule, the gate grammar and the color roles. Use terminal cells and keyboard commands in the TUI, native window and menu conventions on macOS, keyboard and pointer controls in browsers, and touch targets and vertical reflow on phones. Each surface owns its geometry and input details. | `apps/web/DESIGN.md`, `apps/tui/DESIGN.md`, `apps/desktop/DESIGN.md` |
| R8 | approved | Every visible element MUST map to a documented token or component. No user-agent or library default may show, except forced-colors system rendering. | `apps/web/src/styles/composition.test.ts` |
| R9 | approved | Desktop and the Web app MUST use locally bundled Geist Pixel Square for interface text, prose and headings. Use Geist Pixel Square for public navigation, controls and headings, with Newsreader for the editorial hero and Geist as a fallback. Web code and compact metadata MUST use self-hosted JetBrains Mono. Extension fonts MUST be embedded without external requests. The terminal uses the host's font without changing the user's terminal font settings. | `apps/web/src/styles/typography.test.ts`, `extensions/chrome/test/design-md.test.js` |
| R10 | approved | Marks MUST carry the canonical Y. Raster derivatives MUST come from the canonical SVG generator. | `apps/web/src/brand-assets.test.ts` |
| R11 | approved | README and showcase images MUST be captures of the real product with sample data, never redrawn, mocked or retouched. | review-only (`assets/showcase`) |
| R12 | approved | The installed Web app MUST lock page zoom. Browser tabs keep browser zoom. | `apps/web/verify/pwa-shell.integration.test.ts` |
| R13 | approved | Sheets MUST read as raised paper: a layered shadow (a tight contact shadow plus a wide ambient one) with a 1px top highlight on the sheet edge. A pointer hover lifts an interactive sheet by 1px with the deeper shadow and a press settles it back. Keyboard focus MUST show a cobalt glow ring (a crisp 1px edge plus a soft outer glow), never a bare outline. Web and Desktop MUST present a pending gate on the Board as a raised, rounded sheet with a full terracotta edge and soft outer halo, a header separated from the request and keyed actions by a hairline, and a cobalt focus mark. It cools to the settled color when resolved. The terminal uses its state bar instead. The desk MUST carry a faint radial vignette behind the active lanes. | `apps/web/src/styles/atelier-polish.test.ts`; TUI and desktop render tests |
| R14 | approved | Motion MUST be functional and quiet: the active view tab's indicator slides between tabs, a view's sheets fade and rise 4-6px once on entry (150ms at most), pending wires flow a slow dash, live terminal links indicate the running card, running status marks breathe, and the send action morphs into stop while a Session runs. Streaming updates NEVER animate layout. Looping animation MUST run only for the active, visible view while something is pending or running; nothing ticks when idle or hidden, and an unmounted view runs nothing. Reduced motion removes travel and loops and leaves at most a 150ms opacity change. The terminal animates at most 4 frames per second and only while something runs. | `apps/web/src/styles/atelier-polish.test.ts`; TUI and desktop idle-timer tests |
| R15 | approved | Page titles, the landing headline and prompt sheet titles MUST use the display face of their surface. Sheet kind labels and section labels MUST be small letter-spaced uppercase mono. Costs, tokens, counts and timers MUST use tabular numerals. Each sheet MUST show three steps in order: kind label, title, meta line. The terminal builds the same hierarchy from bold bright ink, dim meta and uppercase labels. | `apps/web/src/styles/atelier-polish.test.ts`; `apps/web/src/styles/typography.test.ts` |
| R16 | approved | A status, mode or state label MUST render as plain text in its role color, bold where it leads a row, with a dot or glyph where space allows. NEVER turn state, mode, tabs or footer items into filled chips. Web and Desktop may fill the primary Send or Allow once button in cobalt, distinguish Stop with the danger role and outline secondary actions. A filled action never implies a preselected decision. Running is cobalt, waiting amber, done sage and failed terracotta; the word always accompanies the color. | `apps/web/src/styles/atelier-polish.test.ts`; `apps/web/src/remote/ui/board-model.test.ts`; TUI and desktop render tests |
| R17 | approved | With no Session selected, the landing MUST open on the desk with a centred prompt track: workspace identity, a display question or terminal wordmark, composer, four equal starters and a recent Sessions shelf. Use icon-led starter cards on Web, keyed actions on the terminal and a workspace shelf when available. Stack or wrap the shelves on phones. A starter fills the draft and focuses it and never sends. A recent row shows the Session title, workspace and time and opens that Session. The landing has no view tabs. | `apps/web/src/remote/ui/landing.test.ts`; TUI and desktop landing render tests |
| R18 | approved | Async regions MUST reserve their final geometry and NEVER move the content that follows them when data resolves. | `apps/web/verify/loading.integration.test.ts`, `apps/web/verify/running-sessions.integration.test.ts` |
| R19 | approved | Popovers MUST anchor beside their invoking control, including portalled overlays. | `apps/web/verify/status-panel-motion.integration.test.ts`, `apps/web/verify/composer-controls.integration.test.ts` |
| R20 | approved | Token values a surface document records MUST match that surface's executable tokens in both themes, in both directions. | `apps/web/src/styles/design-md.test.ts` |
| R21 | approved | Interactive states MUST stay distinguishable without color alone; focus MUST remain visible and every control keyboard operable. | review-only; `apps/web/verify/design-contract.integration.test.ts` samples rendered states |
| R22 | approved | Decision copy MUST NOT display source provenance lines on settled questions. A request stays pending until a valid authorized client decision or configured automation settles it; clients never infer a Session-wide rejection default. Configured defaults, capability-scoped grants, explicit denies, permission ceilings and native spending gates hold in every mode, Project coordinator separation stays enforced, and Defer is a persistent toggle that prompts do not disable. | review-only (`apps/web/DESIGN.md`, `docs/runtime.md`) |
| R23 | approved | A new client release MUST be announced inside the app with a user-triggered update action. Checking MUST NOT install, relaunch or reload. Shared chrome MUST have a header and a status footer. The terminal aligns its switch at the left beside the wordmark, with a separate Session strip below when space permits. On wide Web and Desktop the top row carries the canonical Y mark beside `YCoding`, the Session title and workspace with `▾`, the centred `BOARD FOCUS TIMELINE` switch (the active view in bold cobalt with a thin cobalt underline) and, at the right, the activity word with its dot, the reported cost and the execution mode in sage. Management pages show the mark and the page name with no view switch. Group agent, model and effort, approval and execution mode with context and cache at the left of the wide status footer. Group Goal, defer, active subagents and running shells with Usage and Commands at the right. On Web and Desktop use the reported active total for the current parent, not the number of loaded tasks. Qualify incomplete counts independently as lower bounds. Show zero only when the count is known. Omit unavailable controls, never invent a measurement or a shortcut. The composer sits on a centred track with text entry and the available send and stop actions. The terminal keeps the leading cobalt bar and key hints. Web can expose model, approval and attachment actions on the composer and use a navigation rail with grouped lists. Phone chrome reflows the switch below the title and moves navigation into a drawer. | `apps/web/src/remote/ui/status-footer-model.test.ts`; `apps/web/src/styles/atelier-polish.test.ts`; TUI and desktop chrome render tests |
| R24 | approved | The composer MUST show a soft exterior halo only while the active, visible Session runs without a pending gate (R24). Keep the wrapper and decorative layer transparent so each view’s background and dots remain visible through the soft falloff. Light the full rounded perimeter. Extend the color source 10 logical units past both ends in paint only. The aura MUST remain visible 24 logical units out on the dark canvas wherever space permits, then fade smoothly without a hard cutoff. Anchor pink, orange and yellow across the top and violet, sky and mint across the bottom. Breathe the full blur radius from 16 to 24 logical units and back over 4000ms without rotating, chasing, painting a ring or changing layout. Keep daylight softer, input and focus contrast intact, and Stop fully clickable. With reduced motion or animations off hold a static radius of 20. Remove the glow at idle or when gated. Keep the separate Working label readable. The terminal keeps its cobalt bar without a halo. | `apps/web/src/remote/ui/processing-glow.test.ts`; desktop glow render tests; TUI composer render tests |
| R25 | approved | Focus MUST distinguish authors by layout as well as color. Align the user bubble to the right with accessible user attribution and no visible author badge or reserved badge space. Put its delivery mark on the canvas below the trailing edge, never inside the bubble. Start YCoding replies on the left, with the answer on the canvas and process shown according to R2. Web and Desktop prose, lists and code MUST share the available reply width. | Focus render tests in `apps/tui`, `apps/desktop` and `apps/web` |
| R26 | approved | Sessions and Changes MUST start closed and open independently where space permits. Group the labeled controls at the right of the wide Desktop and Web header, after status. Timeline uses Inspector for the selected event. Indicate open panels without color alone and provide a collapse action in each panel. Use a Panels menu on phones and text controls in the terminal. Opening a panel MUST NOT change the active view, send a draft or settle a request. | Session panel tests in `apps/tui`, `apps/desktop` and `apps/web` |
| R27 | approved | Desktop and Web MUST update idle, loading, empty, error, streaming and counter states in place. Reserve space for changing labels, icons and values. Show and hide overlays outside document flow. Never move unrelated controls, flash away retained content, steal focus or lose the visible scroll anchor. Keep intentional navigation and live-tail following distinct from background refresh. Use accessible named icons for frequent Web and Desktop actions and keep visible labels for consequential choices. Use existing type, sizing, padding and gaps to align icon and label centers and adjacent controls. At narrow widths, zoom and increased text sizes, wrap long labels and unbroken content, or provide local scrolling or an accessible disclosure of the full value. Keep important text and actions visible. Use purposeful motion only and respect reduced motion. | `apps/web/verify/reading-room.integration.test.ts`, `apps/desktop/tests/gpui_atelier.rs` |
| R28 | approved | Living Atelier on Web and Desktop MUST keep one Session and one reading position across Board, Focus and Timeline. Change the Board's detail with zoom; filter or select several items without hiding a gate. Distinguish recorded relationships from chronology. Inspect the exact attempt, its output and matching changes, compare with a recorded success, and offer a way back to the origin. History range and return to live MUST NOT execute work. | `apps/web/verify/connected-evidence.integration.test.ts`, `apps/desktop/tests/gpui_atelier.rs` |
| R29 | approved | Intelligent UI MUST distinguish model composition from recorded evidence. Use existing sheet, type, state, focus and motion roles. Make values and relationships readable without graphics. Keep parameter changes, calculation and expansion local to the artifact. Render only validated components, never run model code or grant access. Retain readable evidence and explain partial, unsupported, malformed or stale data in place. | `apps/shared/test/atelier.test.ts`, `apps/schema/tests/atelier.rs`, review-only |
| R30 | approved | Connected Context MUST leave the editor, its actions and its R24 halo intact. Put individually removable, revision-bound references beside the draft. Recheck them in the same Session on explicit Send; never replace a missing or changed item by position or title. Inspection, attachment and recovery MUST NOT submit a draft, replay an action or answer a gate. | `apps/web/verify/connected-evidence.integration.test.ts`, `apps/desktop/tests/gpui_atelier.rs` |
| R31 | approved | Web and Desktop MUST agree on the subject, observed outcome and next action for the same record. Show the selected attempt before its comparison. Keep the outcome and output ahead of long patches. A finished invocation is not a passing check. Never present a failed check as successful or mistake it for a failed Session. Keep Project roles and full participant titles readable; membership is not activity. The Activity entry must remain reachable when counts collapse. | `apps/shared/test/atelier.test.ts`, `apps/web/src/styles/design-md.test.ts`, `apps/desktop/tests/gpui_atelier.rs`, paired review below |
| R32 | approved | Expressive state: on Web and Desktop every interactive component MUST make rest, hover, press, keyboard focus, selected, disabled, loading, success and failure look and move differently, never by color alone. Hover lifts or brightens within 100ms (1-2 units of travel, a sheen on raised paper, an accent glow on primary and selected items); press settles back with a brief spring (scale no smaller than 0.96); focus keeps the R13 glow ring; disabled flattens to no shadow, no travel and lowered contrast. Entering content rises and fades once on a spring, lists stagger by 30ms for at most the first 8 items, and floating layers grow from their invoking control. Loading regions shimmer while they wait and are visible. A settled success pops once with a sage check or ring, a failure shakes at most 4 units twice with terracotta ink and its cause, and something newly needing the user nudges once with an amber halo; none of these repeat until the state changes again. Layered surfaces use the elevation tokens, a faint top sheen and glass only on floating layers. Copy speaks as YCoding: short, warm, active and specific ("Nothing waiting on you", "Copied", "Couldn't reach your machine"), never bare system-speak such as "No data", "Loading..." or "An error occurred", and never at the expense of R6 truthfulness. Reduced motion and Animations off MUST keep every state distinguishable by a static equivalent (shade, edge, glyph and word) with no travel, scale, shake or loop and at most a 150ms opacity change. Streaming updates NEVER animate layout (R14, R27). | `apps/web/src/styles/expressive.test.ts`, `apps/web/verify/expressive.integration.test.ts`; desktop expressive render tests |

## Colors

The brand mark keeps its own palette (`trace`, `frost`, `attention`, `mark-surface`, `mark-rule`, `mark-canvas`).

The `glow` set (`glow-pink`, `glow-orange`, `glow-yellow`, `glow-mint`, `glow-sky`, `glow-violet`) belongs to the processing glow only (R24). It never marks state, selection or focus, and it is never used for text other than the shimmering `Working` label. Web and Desktop reference these six values from their own documents; the terminal does not use them.

Optical Signal pairs a daylight linen desk and white sheets with a midnight blueprint desk and graphite sheets. In both modes, edges define the depth of a surface and fine paths trace a relationship. Use the same hierarchy for a tab, inspector, drawer or temporary dialog as for the workspace behind it. Each surface document owns the exact values, which follow these roles:

- **Desk, sheet, recess**: the three planes. The desk is the ground, a sheet is an entity, and a recess holds code, diffs and tool output inside a sheet.
- **Ink, muted ink, hairline**: text, secondary text and sheet edges.
- **Cobalt**: where you are. Primary action, focus, the selected sheet and structural wires.
- **Terracotta**: what needs you. Approval gates, destructive actions and errors.
- **Sage**: what is done. Completed work, success and added lines.
- **Amber**: warnings.

Never show state by color alone; pair it with a mark or a word.

Web and Desktop share the default canvas, chrome and sheet colors. In each matching scheme, use the same primary and secondary inks, accent, warning, success and danger inks. Native focus treatment, inset contrast and platform selection tint can differ. Do not use the processing colors to emphasize inspection or attachment.

## Typography

Geist Pixel Square sets the Desktop and Web app interface, prose and headings. The public interface and wordmark use the same pixel face, with Newsreader reserved for the editorial hero. Web code, paths and compact metadata use JetBrains Mono. The terminal uses the host's monospace font and builds hierarchy from weight, case and spacing.

## Layout

The header holds the workspace identity, the Session title and repository, the three-view switch, the activity word, reported cost and execution mode (R23). The status footer sits at the very bottom, and the composer card sits directly above it. A newly created chat opens in Focus with only Board, Focus and Timeline available. On wide screens an existing Session without a chosen view starts on the spatial Board. The landing shows the current model when reported and omits Session context and cache. Draft thumbnails sit above the card, and completions align with both card edges. The Board’s borderless filled cards sit on an open dotted desk, with role headings and state marks, joined by thin coloured wires: prompts at the left, agents next, artifacts next, and the approval gate at the right as a terracotta-edged decision card with keyed actions (R5, R13). A minimap sits at the lower right. The everyday view has no permanent transcript or context rail.

At widths that cannot fit four lanes, the surfaces may reflow them and suppress crossing wires. On a narrow screen, Focus is the initial view and the Board stacks sheets in reading order. Center the conversation and composer in the space left by open panels. Keep the text column bounded on wide screens and use the available width on narrow ones. The transcript has no permanent prompt list.

The public site shares the desk and the paper but not the workspace chrome. Its landing pairs the install command with an explicitly labeled example of how a prompt flows through agents to a change and a review. Show the example beside the introduction on a wide display and below it on narrow displays. The paths draw once, never implying a live connection.

On Web and Desktop, use the same reading order within the evidence sheet: uppercase mono label, subject with state and exit when reported, then recessed output. At the default scale use a 16-unit subject, 12-unit metadata, 8-unit gaps and 12–16 units of inset. Align the two headings and stack the readings in order when they no longer fit. Keep labeled comparison and attachment actions in reach. A phone sheet can yield to the selected Timeline row; a native inspector can stay open. Neither may cover the selection or take focus from the editor after attachment.

Keep each event's own state. An edit, a failed test and a completed reply describing that failure are three distinct Timeline entries. Show a message-level change summary separately, after the recorded parts. Preserve part order when times are missing or tied. Use the assistant's reported error for a failed reply, even when some text arrived. Never infer it from a tool outcome or from the wording of the reply. In recorded evidence, show only the recognized command prefix. Compare attempts by the original command and working directory, never by that shorter label.

## Motion

Motion explains movement and state: the tab indicator sliding between views, sheets rising into a view, following the latest prompt, opening Focus from a sheet and returning to it. Keep it brief, and remove travel and loops under reduced motion. The only looping indicators are a running status mark's breath, a pending or running wire's flow and spark, the processing glow (R24) and a loading region's shimmer (R32); they run only in the active visible view (R14). Component state motion follows R32: a spring on press and entry, one pop for success, one short shake for failure and one nudge for new attention, each played once per change.

## Icons

GUI actions use one owned 24-unit currentColor SVG family. Icon-only controls carry accessible names. Terminal glyphs always sit beside text or state. Never substitute a generic icon or emoji for the Y.

## Mark

Use `assets/brand/ycoding-mark.svg` for color, `ycoding-mark-mono.svg` for the silhouette and `ycoding-wordmark.svg` for the lockup. Keep the Y centered with at least 17% margin on the rounded-square icon and inside the radius-40% safe circle on the maskable icon. Inside workspace chrome the mark is the text lockup the Y mark and `YCoding` with a terracotta-to-amber gradient.

The showcase uses the 189×69-cell Session specimen at an 8px cell, the 1440×900 Web capture at 2× and the 390×844 phone capture at 3×, framed with the mark palette and Geist. Terminal frames come from the real-route TUI screen harness; Web and phone views come from the remote verification fixture with only its fixture banner and controls hidden. When refreshing the showcase, regenerate all three captures together.

## Content

Name the operation and the next action. Lead with the outcome. Say plainly what is pending, failed, unknown or done. Missing usage is unreported, not zero. Decision copy names the request, the typed actions available and the capability involved.

## Touchpoints

The native Interaction helper's chooser and Stop controls float without activating the helper and can accompany other apps in full screen. Its optional single-window preview shows the agent's last pointer destination as a 12-pixel `trace` ring with a `mark-canvas` outline. The ring belongs only to that window's preview, never to the physical desktop or the user's pointer.

`apps/tui/DESIGN.md`, `apps/web/DESIGN.md` and `apps/desktop/DESIGN.md` own Atelier on their surfaces. `extensions/chrome/DESIGN.md`, `extensions/interaction-chrome/DESIGN.md` and `extensions/meeting/view/DESIGN.md` own their host compositions. Every surface inherits the identity, truthfulness, decision and accessibility rules here.

## Accessibility

Meet WCAG 2.2 AA: 4.5:1 for text, 3:1 for large text, sheet edges, wires that carry meaning, and focus. Focus is always visible and never hidden by a floating sheet. Every action works from the keyboard. Targets are at least 24px, and 44px on coarse pointers. Check reflow at 320 CSS px and zoom at 200%, and respect reduced motion and forced colors.

## Verification

Run the checks named in the Rules table, strict lint on each changed design file, and the token-drift tests of each surface. Captures prove only the engine they ran in.

For R31 compare the actual Web `connected-evidence` and Desktop `--offscreen --evidence-journey` captures side by side at the same step, with the same records and appearance. Use **Keep selection on sort**: inspect the failed check (17 passed, 1 failed), read `src/selection.ts`, locate the same event, compare the earlier success (18 passed), attach both and edit the question. Check the two removable references before Send and one followed reply afterward. Separately compare the **Release train** roster with Activity, including one loaded child out of seven active and incomplete shell coverage. Check narrow reflow, both appearances and larger text on representative steps. Verify R27 with measured anchors and keyboard transitions, not stills alone.

## Maintenance

Read this file and the nearest surface document before changing UI. Change the rule first, then the code and tests in the same change. Run `python3 ~/.agents/skills/daedalus/scripts/design_md.py lint DESIGN.md --strict`.

## Do's and Don'ts

- Do lead with the answer and the outcome.
- Do keep process one key or one click away.
- Don't draw a sheet or a wire for something the runtime does not report.
- Don't use a screenshot, fixture or reference as a source of product capabilities.

## Exceptions

| Rule | Scope | Reason | Approval | Review date |
| ---- | ----- | ------ | -------- | ----------- |
| R12 | Installed-app accessibility | The zoom lock removes page magnification in installed mode; legibility and reflow are verified separately. | approved | 2027-06-10 |
