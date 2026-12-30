---
name: computer-use
description: "Use when a task needs the interaction tool to operate a macOS application window in the background: reading or clicking its controls on the user's Mac. Do not use for web pages in Chrome, shell work, or coding tasks."
metadata:
  version: "1.1"
  display-name: "Computer use"
  purpose: "Operate one macOS application window through the interaction tool."
  applicability: "Native macOS application windows; not for web pages in Chrome or shell work."
  triggers: "operate a Mac app, click a window control, read an application window"
  capabilities: "window discovery, nonactivating launch, observation, clicking, typing, stop control"
  prerequisites: "macOS, the signed YCoding Interaction helper, Accessibility access and Session authority"
  related: "browser-use"
---
# Computer use

Use `interaction` for one exact Mac window. The Session's permissions, guardrails and macOS access checks apply. Never use a shell, global input, the clipboard or a focus workaround to operate the app.

## Select the window

1. Use `operation: "request"`, `selection.platform: "macos"` and the app's exact `selection.bundleID`. Discovery does not launch the app. Add `selection.launch: true` only when asked to open the app, without a target ID. The helper checks for an existing window first. Do not repeat an uncertain launch.
2. A single eligible window attaches directly. For a `windows` result, select only an exact returned `selection.targetID` for the same bundle. Never guess which window the person meant. If no match is safe, report what is missing.
3. Check `operation: "status"`. Wait for `active` and use its `generation`. Pending is not active. A new grant or Stop invalidates the previous generation.

## Observe and act

- Call `observe` at the active generation. Use only current element IDs and the fresh `revision`. Rows without actions provide context, not input targets. If only a title or inspection limit appears, report what is readable; do not invent a control.
- Call `perform` with the generation, revision and one action. For an irreversible action or `confirmation_required`, use `confirm` on that exact action and revision. Perform it once only if confirmed. Observe again after each action or `stale` result, and verify the outcome.
- Work in the background. Do not raise a window, switch Spaces, activate an app, move the person's pointer or take keyboard focus. Stop on sensitive fields, payments and CAPTCHAs. Never enter secrets, solve challenges or ask for private values in chat.

## Pause and stop

A `paused` result or status stops all work on the target. Do not retry, observe or work around the pause. Report the reason and end the turn. For `foreground_required`, explain that background control is blocked, not that the person took over. They can finish the step manually and switch away from the app before Resume. A dialog, file picker, CAPTCHA or sensitive field requires the person. Respect `user_takeover`. Only after status returns to `active`, observe again before acting.

On an uncertain result, stop and report the uncertainty; never replay the action. To end this Session's own active or paused background Mac grant, use `operation: "stop"` with its exact `generation`. This does not quit the app. A stopped grant cannot be reused. Report unconfirmed cleanup separately. After a person stops control, do not request it again unless asked.
