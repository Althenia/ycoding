#!/usr/bin/env python3
"""Render allowlisted numerical geometry from the synthetic AppKit scenes."""

import json
import math
from pathlib import Path
import sys


SCENES = (
    ("streaming", 1440, 900),
    ("settings", 1440, 900),
    ("new-chat", 1440, 900),
    ("streaming", 1000, 600),
    ("streaming", 1180, 900),
    ("streaming", 1181, 900),
    ("streaming", 1180, 645),
    ("streaming", 1181, 645),
    ("streaming", 1440, 645),
    ("settings", 1440, 645),
    ("new-chat", 1440, 645),
    ("context-meter", 1000, 600),
    ("context-meter", 1440, 645),
    ("context-breakdown", 1000, 600),
    ("context-breakdown", 1440, 645),
)
RECTANGLES = (
    "activity-rail",
    "session-list",
    "resize-session-list",
    "main-header",
    "toggle-rail",
    "commands",
    "reading-track",
    "conversation-track",
    "transcript-scroll",
    "settings-body",
    "composer-dock",
    "composer-input",
    "companion",
    "companion-tabs",
    "companion-activity-heading",
    "companion-close",
    "companion-context",
    "companion-context-ring",
    "companion-context-values",
    "companion-context-category-chart",
    "companion-context-category-legend",
)
# Streaming layout measurements from the pinned Bun captures retained as
# bun-responsive-frames and bun-realized-frames in the parity audit.
BUN_HEAD = "2ccc5801a0b6c705fbb3cc2a975b1a12138aa5e1"
BUN_AXES = (
    ("activity-rail", "width", 2),
    ("session-list", "width", 2),
    ("main-header", "height", 3),
    ("companion", "width", 2),
    ("conversation-track", "width", 2),
    ("composer-dock", "width", 2),
)
BUN_STREAMING = {
    (1000, 600): (80, 256, 40, 320, 562, 562),
    (1180, 900): (80, 256, 40, 320, 742, 742),
    (1181, 900): (80, 280, 40, 320, 399, 399),
    (1180, 645): (80, 256, 40, 320, 742, 742),
    (1181, 645): (80, 280, 40, 320, 399, 399),
    (1440, 645): (80, 280, 40, 320, 658, 658),
}


def numeric(value, minimum=0, maximum=65536):
    return type(value) in (int, float) and minimum <= value <= maximum and math.isfinite(value)


def vector(value, length, minimum=0):
    return (
        isinstance(value, list)
        and len(value) == length
        and all(numeric(number, minimum) for number in value)
    )


def measurements(values, separator):
    return separator.join(format(number, ".2f").rstrip("0").rstrip(".") for number in values)


def synthetic_manifest(root, scene, width, height):
    default = (width, height) == (1440, 900)
    stem = f"stitch-{scene}" if default else f"stitch-{scene}-{width}x{height}"
    path = root / f"{stem}.json"
    try:
        if path.is_symlink():
            return None, "Invalid manifest"
        if not path.is_file():
            return None, "Missing manifest"
        if path.stat().st_size > 256_000:
            return None, "Invalid manifest"
        with path.open(encoding="utf-8") as manifest:
            data = json.load(manifest)
    except (OSError, ValueError, RecursionError):
        return None, "Invalid manifest"
    if (
        not isinstance(data, dict)
        or data.get("scene") != scene
        or data.get("capture") != "metal-content"
        or data.get("appearance") != "dark"
        or data.get("animations") is not False
        or not vector(data.get("requestedViewport"), 2)
        or data["requestedViewport"] != [width, height]
        or not vector(data.get("viewport"), 2, 1)
    ):
        return None, "Invalid manifest"
    return data, "Matched viewport" if data["viewport"] == [width, height] else "Different viewport"


def summary(root):
    lines = [
        "## Synthetic AppKit geometry",
        "",
        "Viewport and bounds use logical points. Raster dimensions use pixels.",
        "",
        "| Scene | Requested | Realized | Raster | Scale | Docked | Geometry status |",
        "| --- | --- | --- | --- | --- | --- | --- |",
    ]
    bounds = []
    differences = []
    valid = matched = exact = within_two = 0
    for scene, width, height in SCENES:
        data, status = synthetic_manifest(root, scene, width, height)
        requested = f"{width} × {height}"
        if data is None:
            lines.append(f"| {scene} | {requested} | — | — | — | — | {status} |")
            continue
        valid += 1
        if data["viewport"] == [width, height]:
            matched += 1
        realized = measurements(data["viewport"], " × ")
        raster = data.get("rasterSize")
        raster_label = measurements(raster, " × ") if vector(raster, 2, 1) else "—"
        scale = data.get("backingScale")
        scale_label = measurements([scale], "") if numeric(scale, 0.01, 16) else "—"
        docked = data.get("companionDocked")
        docked_label = "Yes" if docked is True else "No" if docked is False else "—"
        lines.append(
            f"| {scene} | {requested} | {realized} | {raster_label} | {scale_label} | "
            f"{docked_label} | {status} |"
        )
        geometry = data.get("geometry")
        if not isinstance(geometry, dict):
            continue
        for name in RECTANGLES:
            rectangle = geometry.get(name)
            if vector(rectangle, 4, -65536) and rectangle[2] >= 0 and rectangle[3] >= 0:
                bounds.append(
                    f"| {scene} | {requested} | `{name}` | {measurements(rectangle, ', ')} |"
                )
        reference = BUN_STREAMING.get((width, height))
        if scene == "streaming" and reference and data["viewport"] == [width, height]:
            for (name, axis, index), bun in zip(BUN_AXES, reference):
                rectangle = geometry.get(name)
                if not vector(rectangle, 4, -65536) or rectangle[2] < 0 or rectangle[3] < 0:
                    continue
                actual = rectangle[index]
                delta = actual - bun
                exact += delta == 0
                within_two += abs(delta) <= 2
                differences.append(
                    f"| {requested} | `{name}` | {axis} | {bun} | "
                    f"{measurements([actual], '')} | {measurements([delta], '')} |"
                )
    if bounds:
        lines.extend([
            "",
            "<details>",
            "<summary>Measured element bounds</summary>",
            "",
            "| Scene | Requested | Element | x, y, width, height |",
            "| --- | --- | --- | --- |",
            *bounds,
            "",
            "</details>",
        ])
    pairs = len(differences)
    possible = len(BUN_AXES) * len(BUN_STREAMING)
    lines.extend([
        "",
        f"### Streaming geometry against Bun `{BUN_HEAD}`",
        "",
        f"Comparable measurements: {pairs}/{possible}. Exact: {exact}/{pairs}. "
        f"Within two points: {within_two}/{pairs}. Only identical realized viewports are paired.",
        "",
        "These measurements compare layout only. Pixel differences require the synthetic PNGs.",
    ])
    if differences:
        lines.extend([
            "",
            "| Viewport | Element | Axis | Bun | GPUI | GPUI minus Bun |",
            "| --- | --- | --- | --- | --- | --- |",
            *differences,
        ])
    counts = (
        f"AppKit geometry: valid={valid}/{len(SCENES)} viewport_matches={matched}/{valid} "
        f"bun_pairs={pairs}/{possible} exact={exact}/{pairs} within_two_points={within_two}/{pairs}"
    )
    return "\n".join(lines) + "\n", counts


if __name__ == "__main__":
    if len(sys.argv) not in (2, 3):
        raise SystemExit("usage: appkit-scene-summary.py <synthetic scene directory> [job summary]")
    markdown, counts = summary(Path(sys.argv[1]))
    if len(sys.argv) == 3:
        with Path(sys.argv[2]).open("a", encoding="utf-8") as output:
            output.write(markdown)
        print(counts)
    else:
        print(markdown, end="")
