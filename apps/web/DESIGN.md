---
version: alpha
name: YCoding Signal for the Web
description: Signal on the Web, for the public site and the remote workspace of an enrolled machine.
surface: web
extends: ../../DESIGN.md
colors:
  plane-chrome: "#f5f3ee"
  plane-canvas: "#fbf9f4"
  plane-sheet: "#ffffff"
  plane-recess: "#eae8e3"
  plane-hover: "#efeee9"
  plane-selected: "#e4e2dd"
  plane-inverse: "#1b1c19"
  line-dot: "#d0d2da"
  line-divider: "#c3c6d7"
  line-subtle: "#737686"
  line-field: "#696d7d"
  ink: "#1b1c19"
  ink-secondary: "#434655"
  ink-tertiary: "#595d6c"
  ink-inverse: "#ffffff"
  focus: "#004ac6"
  scrim: "rgba(27, 28, 25, 0.42)"
  selection: "rgba(0, 74, 198, 0.22)"
  accent-tonal: "#e7edff"
  accent-tonal-hover: "#dbe1ff"
  accent-line: "#91a8e7"
  accent-graphic: "#004ac6"
  accent-solid: "#004ac6"
  accent-solid-hover: "#003ea8"
  accent-ink: "#004ac6"
  on-accent: "#ffffff"
  success-tonal: "#e4f2ea"
  success-tonal-hover: "#d4e9dc"
  success-line: "#86b79a"
  success-graphic: "#2e7650"
  success-solid: "#245c3e"
  success-solid-hover: "#1c4a31"
  success-ink: "#245c3e"
  on-success: "#ffffff"
  note-tonal: "#eee8f5"
  note-tonal-hover: "#e3daef"
  note-line: "#b39cd0"
  note-graphic: "#6e4f98"
  note-solid: "#5d4384"
  note-solid-hover: "#4d376e"
  note-ink: "#5d4384"
  on-note: "#ffffff"
  tool-tonal: "#e1efec"
  tool-tonal-hover: "#d1e6e2"
  tool-line: "#7fb5ad"
  tool-graphic: "#2a6f68"
  tool-solid: "#1f6059"
  tool-solid-hover: "#194f49"
  tool-ink: "#1f6059"
  on-tool: "#ffffff"
  info-tonal: "#e5edf4"
  info-tonal-hover: "#d6e3ee"
  info-line: "#8eafcb"
  info-graphic: "#3a6a92"
  info-solid: "#2b5a84"
  info-solid-hover: "#234b6e"
  info-ink: "#2b5a84"
  on-info: "#ffffff"
  warning-tonal: "#fbf1db"
  warning-tonal-hover: "#f5e5c1"
  warning-line: "#d7a65a"
  warning-graphic: "#9a520c"
  warning-solid: "#92400e"
  warning-solid-hover: "#7a350b"
  warning-ink: "#92400e"
  on-warning: "#ffffff"
  danger-tonal: "#fceae4"
  danger-tonal-hover: "#f8dcd2"
  danger-line: "#e0957f"
  danger-graphic: "#bc4800"
  danger-solid: "#943700"
  danger-solid-hover: "#7d2d00"
  danger-ink: "#943700"
  on-danger: "#ffffff"
  terminal-bg: "#0b0e15"
  terminal-fg: "#e0e2ed"
  terminal-dim: "#c2c6d6"
  terminal-accent: "#adc6ff"
  glow-pink: "#ff5fa2"
  glow-orange: "#ff9f43"
  glow-yellow: "#ffd66b"
  glow-mint: "#5ef0b5"
  glow-sky: "#6fb7ff"
  glow-violet: "#a98bff"
  code-ink: "#1b1c19"
  code-keyword: "#5d4384"
  code-string: "#245c3e"
  code-number: "#943700"
  code-comment: "#595d6c"
  code-function: "#004ac6"
  code-type: "#92400e"
  code-property: "#1f6059"
  code-meta: "#434655"
typography:
  font-app: '"Geist Pixel Square", var(--yc-font-sans)'
  font-app-heading: '"Geist Pixel Square", var(--yc-font-serif)'
  font-sans: '"Geist", system-ui, -apple-system, "Segoe UI", Roboto, "Helvetica Neue", sans-serif'
  font-mono: '"JetBrains Mono", ui-monospace, "SFMono-Regular", Menlo, monospace'
  font-serif: '"Newsreader", "Iowan Old Style", Charter, Georgia, serif'
  size-2xs: 12px
  leading-2xs: 16px
  size-xs: 13px
  leading-xs: 20px
  size-sm: 14px
  leading-sm: 22px
  size-md: 16px
  leading-md: 26px
  size-lg: 18px
  leading-lg: 28px
  size-xl: 20px
  leading-xl: 30px
  size-2xl: 24px
  leading-2xl: 32px
  size-3xl: 30px
  leading-3xl: 38px
  size-4xl: 36px
  leading-4xl: 42px
  size-display: 40px
  leading-display: 44px
  weight-regular: 400
  weight-medium: 500
  weight-semibold: 600
  weight-bold: 700
  tracking-tight: -0.02em
  tracking-wide: 0.06em
spacing:
  "1": 4px
  "2": 8px
  "3": 12px
  "4": 16px
  "5": 20px
  "6": 24px
  "8": 32px
  "10": 40px
  "12": 48px
  "16": 64px
  "20": 80px
rounded:
  detail: 4px
  control: 6px
  card: 8px
  composer: 12px
  sheet: 8px
  pill: 999px
elevation:
  float: "0 1px 3px rgba(27, 28, 25, 0.12), 0 20px 48px -12px rgba(27, 28, 25, 0.24), inset 0 1px 0 rgba(255, 255, 255, 0.9)"
  sheet: "0 1px 2px rgba(27, 28, 25, 0.08), 0 8px 20px -6px rgba(27, 28, 25, 0.12), inset 0 1px 0 rgba(255, 255, 255, 0.8)"
  raised: "0 1px 1px rgba(24, 22, 19, 0.06), 0 2px 6px rgba(24, 22, 19, 0.08), 0 14px 30px -14px rgba(24, 22, 19, 0.2), inset 0 1px 0 rgba(255, 255, 255, 0.72)"
  lifted: "0 1px 1px rgba(24, 22, 19, 0.08), 0 4px 10px rgba(24, 22, 19, 0.1), 0 22px 40px -16px rgba(24, 22, 19, 0.28), inset 0 1px 0 rgba(255, 255, 255, 0.85)"
  gate-glow: "0 0 0 1px color-mix(in srgb, var(--yc-warning-graphic) 85%, transparent), 0 0 12px 1px color-mix(in srgb, var(--yc-warning-graphic) 58%, transparent), 0 0 28px 4px color-mix(in srgb, var(--yc-warning-graphic) 36%, transparent)"
  gate-glow-peak: "0 0 0 1px color-mix(in srgb, var(--yc-warning-graphic) 100%, transparent), 0 0 12px 1px color-mix(in srgb, var(--yc-warning-graphic) 74%, transparent), 0 0 28px 4px color-mix(in srgb, var(--yc-warning-graphic) 50%, transparent)"
  gate-glow-low: "0 0 0 1px color-mix(in srgb, var(--yc-warning-graphic) 60%, transparent), 0 0 12px 1px color-mix(in srgb, var(--yc-warning-graphic) 40%, transparent), 0 0 28px 4px color-mix(in srgb, var(--yc-warning-graphic) 22%, transparent)"
  glass: "0 1px 1px rgba(24, 22, 19, 0.05), 0 10px 28px -8px rgba(24, 22, 19, 0.18), 0 28px 56px -24px rgba(24, 22, 19, 0.3), inset 0 1px 0 rgba(255, 255, 255, 0.7)"
  focus-ring: "0 0 0 2px var(--yc-plane-canvas), 0 0 0 4px var(--yc-focus)"
  focus-glow: "0 0 0 1px var(--yc-focus), 0 0 0 4px color-mix(in srgb, var(--yc-focus) 22%, transparent), 0 0 18px 2px color-mix(in srgb, var(--yc-focus) 30%, transparent)"
controls:
  control-h: 44px
  control-h-dense: 36px
  hit-min: 44px
  control-pad-x: 16px
  border-width: 1px
  scrollbar-size: 12px
  icon-xs: 14px
  icon-sm: 16px
  icon-md: 20px
cursors:
  surface: default
  action: pointer
  text: text
  disabled: not-allowed
  busy: progress
  pan: grab
  panning: grabbing
  zoom-in: zoom-in
  adjust-x: ew-resize
  resize-y: ns-resize
  resize-nesw: nesw-resize
  resize-nwse: nwse-resize
layout:
  measure: 68ch
  measure-narrow: 54ch
  measure-wide: 120ch
  header-h: 60px
  header-public-h: 56px
  content-max: 1200px
  public-max: 1440px
  rail-w: 256px
  rail-min-w: 232px
  rail-max-w: 360px
  companion-w: 448px
  docs-nav-w: 248px
  docs-toc-w: 200px
  device-max: 180px
  gutter: 16px
  timeline-h: 40px
motion:
  duration:
    instant: 80ms
    quick: 140ms
    base: 220ms
    trace: 1760ms
    spin: 660ms
    breathe: 2400ms
    halo: 2000ms
    flow: 1600ms
    spatial-slow: 420ms
    stagger: 30ms
    toast: 6000ms
    cycle: 12000ms
    drift: 26000ms
  easing:
    standard: "cubic-bezier(0.2, 0, 0, 1)"
    entrance: "cubic-bezier(0, 0, 0.2, 1)"
    exit: "cubic-bezier(0.4, 0, 1, 1)"
    linear: linear
    caret: "steps(2, jump-none)"
    expo-out: "cubic-bezier(0.16, 1, 0.3, 1)"
    quint-out: "cubic-bezier(0.22, 1, 0.36, 1)"
    settle: "cubic-bezier(0.34, 1.18, 0.64, 1)"
  semantic:
    spatial-dur: "var(--yc-dur-base)"
    effect-dur: "var(--yc-dur-quick)"
    exit-dur: "var(--yc-dur-quick)"
    feedback-dur: "var(--yc-dur-instant)"
    travel: "1"
    ease: "var(--yc-ease-standard)"
  reduced:
    spatial-dur: 0s
    effect-dur: "var(--yc-dur-instant)"
    exit-dur: 0s
    travel: "0"
layers:
  header: 30
  nav: 20
  scrim: 90
  overlay: 100
  toast: 110
breakpoints:
  compact: 360
  phone: 480
  small: 640
  tablet: 768
  desktop: 1024
  workspace-header: 1100
  living-canvas: 1200
  wide: 1280
  expansive: 1600
devices:
  phone:
    width: 390
    height: 844
    pointer: coarse
    hover: false
    dpr: 3
  desktop:
    width: 1440
    height: 900
    pointer: fine
    hover: true
    dpr: 1
themes:
  dark:
    colors:
      plane-chrome: "#181b23"
      plane-canvas: "#0b0e15"
      plane-sheet: "#1d2027"
      plane-recess: "#10131b"
      plane-hover: "#272a32"
      plane-selected: "#32353d"
      plane-inverse: "#e0e2ed"
      line-dot: "#2e3749"
      line-divider: "#424754"
      line-subtle: "#757c90"
      line-field: "#8c909f"
      ink: "#e0e2ed"
      ink-secondary: "#c2c6d6"
      ink-tertiary: "#a9afc1"
      ink-inverse: "#0b0e15"
      focus: "#4d8eff"
      scrim: "rgba(4, 6, 11, 0.72)"
      selection: "rgba(77, 142, 255, 0.28)"
      accent-tonal: "#192b4d"
      accent-tonal-hover: "#203963"
      accent-line: "#416aa9"
      accent-graphic: "#4d8eff"
      accent-solid: "#4d8eff"
      accent-solid-hover: "#78a9ff"
      accent-ink: "#adc6ff"
      on-accent: "#0b0e15"
      success-tonal: "#10302a"
      success-tonal-hover: "#153d32"
      success-line: "#2f6b4f"
      success-graphic: "#62dcad"
      success-solid: "#62dcad"
      success-solid-hover: "#80f9c8"
      success-ink: "#62dcad"
      on-success: "#0b0e15"
      note-tonal: "#2a2140"
      note-tonal-hover: "#34294f"
      note-line: "#614e89"
      note-graphic: "#c4a8f2"
      note-solid: "#c4a8f2"
      note-solid-hover: "#d3bef6"
      note-ink: "#cdb5f4"
      on-note: "#0b0e15"
      tool-tonal: "#15302f"
      tool-tonal-hover: "#1b3b39"
      tool-line: "#2f6b65"
      tool-graphic: "#7fd3c8"
      tool-solid: "#7fd3c8"
      tool-solid-hover: "#9addd4"
      tool-ink: "#8adad0"
      on-tool: "#0b0e15"
      info-tonal: "#1a2b3f"
      info-tonal-hover: "#21354c"
      info-line: "#3d6185"
      info-graphic: "#8dbbe3"
      info-solid: "#8dbbe3"
      info-solid-hover: "#a8cbeb"
      info-ink: "#9cc5e8"
      on-info: "#0b0e15"
      warning-tonal: "#382b14"
      warning-tonal-hover: "#45351a"
      warning-line: "#7f6228"
      warning-graphic: "#f6c36b"
      warning-solid: "#f6c36b"
      warning-solid-hover: "#f8d28f"
      warning-ink: "#f6c36b"
      on-warning: "#0b0e15"
      danger-tonal: "#381e1b"
      danger-tonal-hover: "#4a2722"
      danger-line: "#8f4836"
      danger-graphic: "#ffb4a1"
      danger-solid: "#ffb4a1"
      danger-solid-hover: "#ffdbd2"
      danger-ink: "#ffb4a1"
      on-danger: "#0b0e15"
      code-ink: "#e0e2ed"
      code-keyword: "#cdb5f4"
      code-string: "#62dcad"
      code-number: "#ffb4a1"
      code-comment: "#a9afc1"
      code-function: "#adc6ff"
      code-type: "#f6c36b"
      code-property: "#8adad0"
      code-meta: "#c2c6d6"
    elevation:
      float: "0 2px 4px rgba(4, 6, 11, 0.5), 0 24px 56px -10px rgba(4, 6, 11, 0.8), inset 0 1px 0 rgba(224, 226, 237, 0.12)"
      sheet: "0 1px 2px rgba(4, 6, 11, 0.42), 0 10px 24px -6px rgba(4, 6, 11, 0.56), inset 0 1px 0 rgba(224, 226, 237, 0.08)"
      raised: "0 1px 1px rgba(5, 8, 16, 0.5), 0 2px 6px rgba(5, 8, 16, 0.42), 0 14px 30px -12px rgba(5, 8, 16, 0.68), inset 0 1px 0 rgba(255, 255, 255, 0.06)"
      lifted: "0 1px 1px rgba(5, 8, 16, 0.55), 0 4px 10px rgba(5, 8, 16, 0.5), 0 22px 40px -14px rgba(5, 8, 16, 0.78), inset 0 1px 0 rgba(255, 255, 255, 0.1)"
      glass: "0 1px 1px rgba(5, 8, 16, 0.5), 0 12px 32px -8px rgba(5, 8, 16, 0.6), 0 32px 64px -24px rgba(5, 8, 16, 0.8), inset 0 1px 0 rgba(255, 255, 255, 0.08)"
      gate-glow: "0 0 0 1px color-mix(in srgb, var(--yc-warning-graphic) 75%, transparent), 0 0 12px 1px color-mix(in srgb, var(--yc-warning-graphic) 48%, transparent), 0 0 28px 4px color-mix(in srgb, var(--yc-warning-graphic) 28%, transparent)"
      gate-glow-peak: "0 0 0 1px color-mix(in srgb, var(--yc-warning-graphic) 100%, transparent), 0 0 12px 1px color-mix(in srgb, var(--yc-warning-graphic) 64%, transparent), 0 0 28px 4px color-mix(in srgb, var(--yc-warning-graphic) 40%, transparent)"
      gate-glow-low: "0 0 0 1px color-mix(in srgb, var(--yc-warning-graphic) 50%, transparent), 0 0 12px 1px color-mix(in srgb, var(--yc-warning-graphic) 30%, transparent), 0 0 28px 4px color-mix(in srgb, var(--yc-warning-graphic) 16%, transparent)"
  onedark-light:
    colors:
      plane-chrome: "#f3f6f9"
      plane-canvas: "#fafcfe"
      plane-sheet: "#ffffff"
      plane-recess: "#e6eaee"
      plane-hover: "#dee2e6"
      plane-selected: "#d4d8dd"
      plane-inverse: "#1a1b1c"
      line-dot: "#cdd2d8"
      line-divider: "#c5c9ce"
      line-subtle: "#818589"
      line-field: "#6e7276"
      ink: "#1a1b1c"
      ink-secondary: "#414447"
      ink-tertiary: "#55585c"
      ink-inverse: "#f3f6f9"
      focus: "#088955"
      scrim: "rgba(243, 246, 249, 0.5)"
      selection: "rgba(47, 112, 242, 0.32)"
      accent-tonal: "#e4efe8"
      accent-tonal-hover: "#d6e7dc"
      accent-line: "#85bd9c"
      accent-graphic: "#088955"
      accent-solid: "#007547"
      accent-solid-hover: "#00653d"
      accent-ink: "#045e39"
      on-accent: "#fbfcfb"
      success-tonal: "#d1f8e1"
      success-tonal-hover: "#bef1d4"
      success-line: "#5fc995"
      success-graphic: "#06915f"
      success-solid: "#027d51"
      success-solid-hover: "#046c46"
      success-ink: "#026641"
      on-success: "#fafcfe"
      note-tonal: "#eee9fe"
      note-tonal-hover: "#e5ddff"
      note-line: "#b99efe"
      note-graphic: "#8759dd"
      note-solid: "#7743cc"
      note-solid-hover: "#6932bb"
      note-ink: "#642bb4"
      on-note: "#fafcfe"
      tool-tonal: "#d2f5f5"
      tool-tonal-hover: "#bfeeed"
      tool-line: "#63c3c4"
      tool-graphic: "#0b8c8d"
      tool-solid: "#037879"
      tool-solid-hover: "#006869"
      tool-ink: "#026263"
      on-tool: "#fafcfe"
      info-tonal: "#dbf1ff"
      info-tonal-hover: "#c7e8fe"
      info-line: "#69bbeb"
      info-graphic: "#0484b9"
      info-solid: "#0071a0"
      info-solid-hover: "#03628b"
      info-ink: "#025c83"
      on-info: "#fafcfe"
      warning-tonal: "#ffe9ce"
      warning-tonal-hover: "#ffddb1"
      warning-line: "#e2a449"
      warning-graphic: "#a56d00"
      warning-solid: "#f9a80a"
      warning-solid-hover: "#e49905"
      warning-ink: "#744c00"
      on-warning: "#1a1b1c"
      danger-tonal: "#ffe6e4"
      danger-tonal-hover: "#fed9d5"
      danger-line: "#ff8a84"
      danger-graphic: "#d03f41"
      danger-solid: "#be222d"
      danger-solid-hover: "#ac001e"
      danger-ink: "#a2001b"
      on-danger: "#fafcfe"
  onedark-dark:
    colors:
      plane-chrome: "#1c1f26"
      plane-canvas: "#23262e"
      plane-sheet: "#272a33"
      plane-recess: "#2a2f39"
      plane-hover: "#313741"
      plane-selected: "#393f4a"
      plane-inverse: "#f0f3fa"
      line-dot: "#3a404c"
      line-divider: "#444a57"
      line-subtle: "#727986"
      line-field: "#8b92a0"
      ink: "#f0f3fa"
      ink-secondary: "#c5cbd7"
      ink-tertiary: "#a4abb9"
      ink-inverse: "#1c1f26"
      focus: "#63ac83"
      scrim: "rgba(28, 31, 38, 0.72)"
      selection: "rgba(103, 156, 255, 0.32)"
      accent-tonal: "#223e2e"
      accent-tonal-hover: "#254935"
      accent-line: "#2d7852"
      accent-graphic: "#63ac83"
      accent-solid: "#027e4d"
      accent-solid-hover: "#056b41"
      accent-ink: "#b9d8c5"
      on-accent: "#f0f4f1"
      success-tonal: "#1b422f"
      success-tonal-hover: "#1a4d35"
      success-line: "#038053"
      success-graphic: "#1eba7d"
      success-solid: "#23d08c"
      success-solid-hover: "#40dd99"
      success-ink: "#66efae"
      on-success: "#1c1f26"
      note-tonal: "#3d3158"
      note-tonal-hover: "#47386a"
      note-line: "#7556b4"
      note-graphic: "#aa83ff"
      note-solid: "#b99efe"
      note-solid-hover: "#c4afff"
      note-ink: "#d5c7fe"
      on-note: "#1c1f26"
      tool-tonal: "#1c4040"
      tool-tonal-hover: "#1c4b4b"
      tool-line: "#137b7c"
      tool-graphic: "#2cb3b5"
      tool-solid: "#31c8ca"
      tool-solid-hover: "#48d5d6"
      tool-ink: "#6ce7e8"
      on-tool: "#1c1f26"
      info-tonal: "#1e3d4f"
      info-tonal-hover: "#1f475e"
      info-line: "#21749e"
      info-graphic: "#3baae3"
      info-solid: "#43befd"
      info-solid-hover: "#6cc9ff"
      info-ink: "#9fdafe"
      on-info: "#1c1f26"
      warning-tonal: "#4b3413"
      warning-tonal-hover: "#593c0f"
      warning-line: "#926001"
      warning-graphic: "#d48e02"
      warning-solid: "#ec9f07"
      warning-solid-hover: "#fcab11"
      warning-ink: "#ffc577"
      on-warning: "#1c1f26"
      danger-tonal: "#562b28"
      danger-tonal-hover: "#662f2d"
      danger-line: "#ad4543"
      danger-graphic: "#f86a67"
      danger-solid: "#ff8a84"
      danger-solid-hover: "#ffa09a"
      danger-ink: "#ffbeb9"
      on-danger: "#1c1f26"
  onedark-pro-dark:
    colors:
      plane-chrome: "#14171f"
      plane-canvas: "#1a1e27"
      plane-sheet: "#1e222c"
      plane-recess: "#222631"
      plane-hover: "#292e3a"
      plane-selected: "#303543"
      plane-inverse: "#eff2f9"
      line-dot: "#333947"
      line-divider: "#3b414f"
      line-subtle: "#6b7181"
      line-field: "#858c9d"
      ink: "#eff2f9"
      ink-secondary: "#c1c7d5"
      ink-tertiary: "#a1a8b9"
      ink-inverse: "#14171f"
      focus: "#55a67a"
      scrim: "rgba(20, 23, 31, 0.72)"
      selection: "rgba(93, 148, 255, 0.32)"
      accent-tonal: "#1a3627"
      accent-tonal-hover: "#1d412e"
      accent-line: "#26724c"
      accent-graphic: "#55a67a"
      accent-solid: "#027e4d"
      accent-solid-hover: "#056b41"
      accent-ink: "#b4d6c1"
      on-accent: "#eff3f0"
      success-tonal: "#133a28"
      success-tonal-hover: "#10452e"
      success-line: "#017a4f"
      success-graphic: "#0cb477"
      success-solid: "#1bcd89"
      success-solid-hover: "#3bda96"
      success-ink: "#62ecab"
      on-success: "#14171f"
      note-tonal: "#352950"
      note-tonal-hover: "#3f3061"
      note-line: "#6f50ae"
      note-graphic: "#a47bfb"
      note-solid: "#b699fe"
      note-solid-hover: "#c1aaff"
      note-ink: "#d2c3fe"
      on-note: "#14171f"
      tool-tonal: "#143838"
      tool-tonal-hover: "#134343"
      tool-line: "#047576"
      tool-graphic: "#21adae"
      tool-solid: "#2bc5c7"
      tool-solid-hover: "#44d2d3"
      tool-ink: "#69e4e5"
      on-tool: "#14171f"
      info-tonal: "#173547"
      info-tonal-hover: "#173f55"
      info-line: "#186e98"
      info-graphic: "#33a3dd"
      info-solid: "#3fbafa"
      info-solid-hover: "#63c6ff"
      info-ink: "#97d7fe"
      on-info: "#14171f"
      warning-tonal: "#432d0a"
      warning-tonal-hover: "#503404"
      warning-line: "#8a5b00"
      warning-graphic: "#cc8801"
      warning-solid: "#e89c06"
      warning-solid-hover: "#f9a703"
      warning-ink: "#ffc16a"
      on-warning: "#14171f"
      danger-tonal: "#4e2321"
      danger-tonal-hover: "#5d2725"
      danger-line: "#a63f3e"
      danger-graphic: "#f16461"
      danger-solid: "#ff847f"
      danger-solid-hover: "#fe9b95"
      danger-ink: "#ffbab4"
      on-danger: "#14171f"
  high-contrast-light:
    colors:
      plane-chrome: "#f6f9fd"
      plane-canvas: "#fefeff"
      plane-sheet: "#ffffff"
      plane-recess: "#e9edf3"
      plane-hover: "#dfe3e9"
      plane-selected: "#d5d9df"
      plane-inverse: "#050607"
      line-dot: "#b8bcc3"
      line-divider: "#6a6d73"
      line-subtle: "#4a4d53"
      line-field: "#32363b"
      ink: "#050607"
      ink-secondary: "#26292d"
      ink-tertiary: "#3f4348"
      ink-inverse: "#f6f9fd"
      focus: "#045534"
      scrim: "rgba(246, 249, 253, 0.5)"
      selection: "rgba(0, 62, 181, 0.32)"
      accent-tonal: "#e7f1eb"
      accent-tonal-hover: "#d7e9dd"
      accent-line: "#2d7e55"
      accent-graphic: "#045534"
      accent-solid: "#034f2f"
      accent-solid-hover: "#024428"
      accent-ink: "#024428"
      on-accent: "#fefefe"
      success-tonal: "#d3f9e3"
      success-tonal-hover: "#bff3d6"
      success-line: "#068758"
      success-graphic: "#025c3b"
      success-solid: "#005636"
      success-solid-hover: "#014a2e"
      success-ink: "#014a2e"
      on-success: "#fefeff"
      note-tonal: "#f0ebff"
      note-tonal-hover: "#e6dffe"
      note-line: "#7b5abf"
      note-graphic: "#5b24a7"
      note-solid: "#5616a4"
      note-solid-hover: "#4c0195"
      note-ink: "#4c0195"
      on-note: "#fefeff"
      tool-tonal: "#d4f7f6"
      tool-tonal-hover: "#c0efef"
      tool-line: "#0e8283"
      tool-graphic: "#02595a"
      tool-solid: "#005354"
      tool-solid-hover: "#004748"
      tool-ink: "#004748"
      on-tool: "#fefeff"
      info-tonal: "#dff2fe"
      info-tonal-hover: "#caeafe"
      info-line: "#217aa7"
      info-graphic: "#015477"
      info-solid: "#004e6f"
      info-solid-hover: "#004260"
      info-ink: "#004260"
      on-info: "#fefeff"
      warning-tonal: "#ffebd2"
      warning-tonal-hover: "#ffdfb6"
      warning-line: "#996605"
      warning-graphic: "#694400"
      warning-solid: "#624001"
      warning-solid-hover: "#543600"
      warning-ink: "#543600"
      on-warning: "#fefeff"
      danger-tonal: "#fee9e7"
      danger-tonal-hover: "#ffdbd8"
      danger-line: "#b74846"
      danger-graphic: "#940018"
      danger-solid: "#8a0016"
      danger-solid-hover: "#780011"
      danger-ink: "#780011"
      on-danger: "#fefeff"
      terminal-bg: "#f5f5f5"
      terminal-fg: "#000000"
      terminal-dim: "#404040"
      terminal-accent: "#00632f"
  high-contrast-dark:
    colors:
      plane-chrome: "#020204"
      plane-canvas: "#050608"
      plane-sheet: "#08090c"
      plane-recess: "#0b0d11"
      plane-hover: "#14161a"
      plane-selected: "#1d1f24"
      plane-inverse: "#fdfdff"
      line-dot: "#3a3d44"
      line-divider: "#606369"
      line-subtle: "#9b9fa5"
      line-field: "#b3b8be"
      ink: "#fdfdff"
      ink-secondary: "#dbdee3"
      ink-tertiary: "#c0c4cb"
      ink-inverse: "#020204"
      focus: "#a5cdb5"
      scrim: "rgba(2, 2, 4, 0.72)"
      selection: "rgba(165, 197, 254, 0.32)"
      accent-tonal: "#021f10"
      accent-tonal-hover: "#022a17"
      accent-line: "#428d65"
      accent-graphic: "#a5cdb5"
      accent-solid: "#aed3bc"
      accent-solid-hover: "#c3ddcd"
      accent-ink: "#cee3d6"
      on-accent: "#010202"
      success-tonal: "#002212"
      success-tonal-hover: "#002c1a"
      success-line: "#2c9667"
      success-graphic: "#57e2a2"
      success-solid: "#4deba5"
      success-solid-hover: "#62f8b2"
      success-ink: "#75fdbb"
      on-success: "#020204"
      note-tonal: "#1e1236"
      note-tonal-hover: "#291847"
      note-line: "#896bcb"
      note-graphic: "#c9b7fe"
      note-solid: "#cfbffe"
      note-solid-hover: "#dbcfff"
      note-ink: "#e1d7ff"
      on-note: "#020204"
      tool-tonal: "#002020"
      tool-tonal-hover: "#002a2b"
      tool-line: "#329091"
      tool-graphic: "#5edadb"
      tool-solid: "#55e3e4"
      tool-solid-hover: "#68f0f1"
      tool-ink: "#7bf5f6"
      on-tool: "#020204"
      info-tonal: "#001d2e"
      info-tonal-hover: "#00283c"
      info-line: "#3a89b4"
      info-graphic: "#7fcffe"
      info-solid: "#8ed4ff"
      info-solid-hover: "#aedffe"
      info-ink: "#bce5fe"
      on-info: "#020204"
      warning-tonal: "#281700"
      warning-tonal-hover: "#341f00"
      warning-line: "#ab7312"
      warning-graphic: "#ffb33c"
      warning-solid: "#febd5e"
      warning-solid-hover: "#ffce8d"
      warning-ink: "#fed7a3"
      on-warning: "#020204"
      danger-tonal: "#330b0b"
      danger-tonal-hover: "#430f10"
      danger-line: "#c55a57"
      danger-graphic: "#feaba5"
      danger-solid: "#feb5af"
      danger-solid-hover: "#fec8c4"
      danger-ink: "#fed2ce"
      on-danger: "#020204"
---

# YCoding Signal for the Web

## Overview

The Web carries Signal in two places. The public site is one studio page: a daylight desk, a Newsreader headline, the real install command on a layered luminous terminal plate, and paper sheets that describe the product. The remote workspace shows the Sessions running on an enrolled machine. It presents each one on the desk in three views of one model: the Board lays out prompt groups as lanes of sheets, Focus reads one continuous chat with a floating prompt map, and Timeline joins all resident prompts and their events on one vertical thread. One top row and one status footer frame every route, and while a Session runs its composer carries the processing glow ([root R23, R24](../../DESIGN.md)).

Everything here inherits the identity, truthfulness, decision and accessibility rules in [the root design](../../DESIGN.md). This file owns Web values, geometry, breakpoints and input details.

## Principles

- **Answer first.** A unit opens on its prompt, its answer and what changed. Recorded Steps appear inline in order.
- **Paper means an entity.** A sheet stands for something the runtime reports. The dot grid fades into a low-contrast pool of light behind the working area.
- **Ink for reading, color for state.** Text and hairlines carry the page. Cobalt marks where you are, amber what needs you, terracotta what failed, sage what is done.
- **Same model, any width.** Board, Focus and Timeline read the same resident Session state, so a reload, a reconnect or a narrow screen never changes what is true.

## Rules

| ID | Status | Binding statement | Enforcing check |
| --- | --- | --- | --- |
| W1 | approved | Web CSS MUST use the declared `--yc-*` roles and only the declared breakpoints. Every base, dark and scheme value in this front matter MUST match `tokens.css` and `schemeStylesheet()`. | `src/styles/design-md.test.ts`, `src/styles/tokens.test.ts`, `src/styles/composition.test.ts` |
| W2 | approved | Every surface MUST sit on one of three planes: the desk (`plane-canvas`, with the `line-dot` grid in the workspace), a sheet (`plane-sheet` with a hairline edge, raised by `elevation-sheet` or `elevation-float` when it floats) or a recess (`plane-recess`) inside a sheet. Each plane MUST have its own value, and in light themes the recess MUST sit at least 1.15:1 below the sheet. | `src/styles/contrast.test.ts`, `src/styles/tokens.test.ts` |
| W3 | approved | Color MUST carry state only: accent (cobalt) for selection, focus and structure, danger (terracotta) for destructive actions and errors, success (sage) for completed work, warning (amber, the shared attention role of root R7) for pending decisions and caution. Text MUST reach 4.5:1, and edges, wires that carry meaning and focus MUST reach 3:1 on every plane in every scheme. State NEVER relies on color alone. | `src/styles/contrast.test.ts`, `src/styles/tokens.test.ts` |
| W4 | approved | The Web app MUST use self-hosted Geist Pixel Square for its interface, transcript prose, composer, sheet titles, headings and question legends, including the landing, sign-in and portalled dialogs. Public interface, wordmark, prose and headings use Geist Pixel Square; the editorial hero uses Newsreader. Code, paths and compact metadata MUST retain self-hosted JetBrains Mono. No text is set below 12px. | `src/styles/typography.test.ts` |
| W5 | approved | Focus MUST show recorded Steps in order, including interim text, reasoning, tool activity, retries and lifecycle notes, alongside outcomes and decisions. Presentation uses durable part and tool kinds and stays consistent after reconnect. | `verify/atelier-board.integration.test.ts`, `src/remote/ui/transcript-rows.test.ts` |
| W6 | approved | Focus MUST NOT gate Steps behind a global or per-prompt Details control. Individual evidence controls such as tool output and artifact previews keep their own disclosure. | `verify/atelier-board.integration.test.ts` |
| W7 | approved | A running prompt unit MUST show one live status line with elapsed time, Step count and current activity; it keeps reported in-flight tool rows visible. | `src/remote/ui/prompt-units.test.ts` |
| W8 | approved | The top row MUST offer one `BOARD FOCUS TIMELINE` tab control (`role="tablist"`, `.atelier-tabs`) on every Session screen: spaced uppercase mono text with no fill, the active view in semibold `accent-ink` over a 1.5px `accent-graphic` underline (`aria-selected`), the others in tertiary ink and reachable by click; its stored keys stay `board`, `focus` and `timeline`. The choice MUST be stored per browser. New chats MUST open in Focus without an additional presentation switch or changing stored choices. Existing chats without a stored choice open the Board from 768px and Focus below it. Management pages and the landing show no view tabs (W37). | `src/remote/ui/atelier-view.test.ts`, `src/remote/ui/atelier-views.test.tsx`, `verify/new-session.integration.test.ts` |
| W9 | approved | The Board MUST show every resident prompt unit on one continuous desk, oldest at the top. Each unit is laid out as role lanes, left to right: the prompt sheet, the agent sheet with the subagents it delegated to, the artifacts (edited files, terminal commands) and the gate. The prompt sheet MUST show the prompt's real attachments: a supported image goes through the transcript's managed image read and preview with its permission, error and retry behavior, any other file is named, and nothing is ever drawn that the Session did not report. An artifact MUST show only reported diff or command state. Terminal previews MUST include recorded shell tools and standalone shell messages, show the command with bounded wrapping, and label unreported input explicitly. Positions MUST be derived from Session state and NEVER stored. At 1280px and wider the lanes sit in columns joined by wires that run between the sheets as they render: cobalt for structure, dashed amber while pending from the gate to the sheet that raised it, sage once settled. Between 768px and 1279px the lanes reflow into two columns and below 768px into one stack, with no dependency wires. At every width a dotted `line-field` chronological connector joins each prompt sheet to the next, straight down when nothing stands between them and through the gutter otherwise. There is no pager. The Board opens on the newest unit and follows it until the reader scrolls, pans or zooms. It then keeps the unit in view where the reader left it while sheets change and offers **Newest prompt**. A live update MUST NOT remount a sheet or its media. Older history appears only through an explicit **Load older history** at the top. A mouse drag on the desk pans, a pinch or Ctrl/⌘-wheel zooms around the pointer, and the minimap shows a window of the desk with the viewport marked. | `src/remote/ui/board-model.test.ts`, `src/remote/ui/board-sheet.test.tsx`, `verify/atelier-board.integration.test.ts` |
| W10 | approved | The Board MUST cap the subagents it draws and say how many more exist, opening the Team companion for the rest. Older history behind the snapshot cursor MUST page in only through Load older history, offered when the first resident unit is shown. Zoom MUST stay view state of the Board. | `src/remote/ui/board-model.test.ts`, `verify/atelier-board.integration.test.ts` |
| W11 | approved | Enter or a click on a sheet MUST open the Focus at that unit's prompt, and Escape in the Focus MUST return to the originating sheet while it remains resident. Arrow keys MUST move focus sheet to sheet across lanes and within a lane. Board keys NEVER act while a text field, dialog or open decision holds focus. | `verify/atelier-board.integration.test.ts` |
| W12 | approved | Every automatically eligible decision (W116) of the newest unit (permission, guardrail, question or form, a subagent's question, review item) MUST render once: each as its own amber (`warning`) gate sheet in the gate lane of the Board in arrival order, wired to the sheet that raised it (the subagent sheet, else the agent sheet, else the prompt sheet), or, in the Focus, the first in the docked decision area, or, in the Timeline, inline at the end of the graph on each gate node’s row. Every view MUST draw it as the same decision card: a 2px amber edge with the gate glow on paper, a one-line mono amber kicker naming the request in its own case, and its typed actions as keyed plain-text actions (`[y]`, `[a]`, `[n]`) left-aligned with no fill, Allow once marked by a solid cobalt action and Deny in terracotta ink. It offers exactly the request's typed actions. While any of those actions sits outside the open workspace (under the composer or off the stage), a Needs you control MUST appear in the Board or Timeline bar as amber text with no frame or fill, show the count as text when more than one decision is pending, and bring the first unreachable request into reach and focus without touching the composer draft; it MUST NOT render a second copy of the request. `y`, `a` and `n` MUST act only while the focused gate has focus and only for actions that gate offers. A pending wire MUST be a short direct curve, never a loop or an orthogonal route: the wires of one raiser share one origin on its right edge at the title row and fan out across the Board to each gate's left edge at its header row, leaving and arriving horizontally with a mild bow and glide from a hash of the decision key, straight over any sheets between. Pending wires MUST draw below every sheet: an intervening sheet's opaque surface covers the wire completely, with no dimming or mask, and the wire reappears on the far side, while origin dots, arrowheads and glow stay visible at the sheet edges. Each wire's body MUST be a tapered ribbon, thick at the raiser and thin at the gate, ending in a tangent-aligned arrowhead, with dashes flowing toward it and a spark travelling on its own phase. A pending wire MUST be alive: dashes marching toward the gate, a translucent warning underlay and endpoint halos that breathe over `dur-breathe`, and a gate halo breathing in step. They loop only while a pending wire is on screen, the Board is mounted and the page is visible; a settled decision's wire fades over `motion-effect-dur` and goes. With `data-animations="off"` or reduced motion the wire is a static dashed line with a static halo. | `src/remote/ui/board-model.test.ts`, `src/remote/ui/board-gates.test.ts`, `src/styles/atelier-polish.test.ts`, `verify/atelier-board.integration.test.ts` |
| W13 | approved | All three Session views MUST present resident prompts in recorded order without numbered dividers, prompt numbers, per-prompt tabs or a pager. On the Board at 1280px and wider and 640px high or more, a minimap of the displayed sheets with the zoom control MUST sit at the bottom end of the stage. Preserve separate targets of at least 24px (44px coarse), bringing the focused prompt into the map window without moving the desk. The wide Board MUST leave open desk above the lanes, stagger the prompt and gate below the agents and artifacts, and preserve lane positions when a role is absent. Timeline MUST follow the newest event until the reader scrolls away. Keep the reading position stable on updates, offer Newest prompt to resume following, and load older history only on explicit request at the top (W36). | `src/remote/ui/board-model.test.ts`, `src/remote/ui/timeline-model.test.ts`, `verify/atelier-board.integration.test.ts` |
| W14 | approved | In a selected conversation the composer MUST be one raised draft card (`radius-composer`, `line-field` edge, a 3px `accent-graphic` leading bar) on a centered track with a paperclip, Steer or Queue, and a cobalt Send action at the end of the draft line; the agent, model and autonomy controls live in the status footer below it (W38). Focus raises the card edge to `accent-line` with `focus-glow`. One stable action slot MUST offer Stop (in terracotta ink) while a Session is running and the draft is empty, or Send when there is a draft. On compact screens actions can wrap below the draft; the attach icon retains its accessible name. The command palette still offers Interrupt session during a run. | `src/remote/ui/composer-layout.test.ts`, `verify/mobile-composer.integration.test.ts` |
| W15 | approved | Sending MUST accept a prompt while disconnected, reconnecting or waiting for placement, release the draft at once and deliver it under its stable ID on reconnect. | `test/remote-session-send.test.ts` |
| W16 | approved | A selected Session's transcript MUST state only what a snapshot verified: `No messages yet` only for a verified empty history, and the observed cause when history is unavailable. | `src/remote/recovery.test.ts` |
| W17 | approved | The transcript and both Session lists MUST be windowed, keeping every row that holds a native selection mounted while the selection exists. The switcher uses one scrolling list on every viewport so opening it again restores its position and paging listens to the same element that scrolls. | `src/remote/ui/virtual-rows.test.ts`, `src/remote/ui/transcript-copy.test.ts`, `verify/conversation-reading.integration.test.ts`, `verify/scrollbar.integration.test.ts` |
| W18 | approved | `http(s)`, `mailto`, Markdown links, `file://` URLs, absolute, `~/` and relative file paths and `path:line:column` references MUST be links in messages, tool input, tool output and tool errors. Web links open in a new tab with `noopener noreferrer`. A file reference resolves against the Session's directory and is a button with hover underline and keyboard focus. File links with a line number retain their source behavior. Whole-file Session HTML, image, PDF, media, Markdown and delimited data links open a browser preview over the inline end of the workspace without moving the reading anchor or composer. Use `plane-sheet`, `line-subtle`, `elevation-float`, the existing icon buttons, native media and PDF controls, full width below 768px, and a full-window option. Render HTML only in an opaque script sandbox with scoped static companions; never open the native application automatically. Keep refresh, new tab, download, close with focus return and an explicit HTML handoff warning about the other machine and normal application access. Outside HTML keeps that warning without a browser read. Captured changes remain available; ordinary source links open Changes when captured, otherwise a bounded text or safe raster preview on an inline `plane-sheet` with `line-subtle` and Close. Other binary files offer a download; HTML selected on the browser device is download-only and states that companion files are not included. Ordinary source read failures show their cause and offer explicit device file selection, labeled by source. Managed artifacts use the originating runtime and never offer the browser file picker. Open an identified report first with Browse files available. Folder rows keep a fixed icon slot for on-demand thumbnails, retain the listing position on return and offer search and kind filters. Reads stay inside the Session directory or an authorized publication and reject symlinks. Link text is never run as a command, a bare slash command such as `/help` or a version such as `1/2.5` is not a file reference, and activating a link never opens the message overlay. Tool rows show the provider-executed or MCP source (`Provider`, `MCP · <label>`) only from the durable `executed` flag or the connector identity, the real status (`Preparing input`, `Running`, `Completed`, `Failed`, or the unrecognized reported word with an attention tone, never `Completed`), and a duration only after the call settled. | `src/remote/ui/markdown.test.ts`, `src/remote/ui/transcript-improvements.test.ts` |
| W19 | approved | A settled automatic guardrail decision MUST become a transcript row only when it rejected the operation. | `src/remote/ui/transcript-rows.test.ts` |
| W20 | approved | Missing usage, cost, cache or quota MUST read as unreported, and a partially priced total MUST be qualified `incomplete`. | `src/remote/ui/usage-model.test.ts` |
| W21 | approved | Color schemes MUST layer on the light, dark and system preference as a second stored choice: Default (Signal), One Dark, One Dark Pro and High contrast. A scheme without a palette for the active mode MUST keep the default palette. | `src/theme/schemes.test.ts` |
| W22 | approved | Loading placeholders MUST wait 140ms, reserve the geometry of the region they stand in for, and stay static under reduced motion. | `verify/loading.integration.test.ts` |
| W23 | approved | Focus MUST be a visible 2px `--yc-focus` ring. Dense controls MUST grow to 44px on coarse pointers. The shared foundation MUST own every scrollbar and native control reset. | `src/styles/tokens.test.ts`, `src/styles/composition.test.ts`, `src/styles/contrast.test.ts` |
| W24 | approved | Motion MUST use the motion tokens. Reduced motion MUST remove travel and loops. A running main or subagent sheet and a running recent Session card MUST show a subtle accent border glow without shifting. Wires into working agents MUST travel toward their target. These working indicators settle when work stops. The only looping indicators are these borders and wires, a running sheet's status mark, the live typing mark and, while the Session runs, the processing glow and the `Working` shimmer (W39). | `src/styles/composition.test.ts`, `verify/design-contract.integration.test.ts` |
| W25 | approved | Cursor values MUST come from the `cursors` tokens and be assigned only by the shared foundation. | `src/styles/cursors.test.ts` |
| W26 | approved | The public landing MUST keep a neutral hero on the plain desk with a serif display heading, and MUST place the heading and primary actions before the real copyable install command in reading and keyboard order. From 1024px the example Board sits beside the hero with the install plate below the actions. | `verify/public-fidelity.integration.test.ts` |
| W27 | approved | The view tabs MUST follow the WAI-ARIA tabs pattern with automatic activation: one tab stop on the selected tab, Left and Right Arrow moving and wrapping between tabs, Home and End jumping to the first and last, each tab naming its shortcut (`aria-keyshortcuts`, tooltip), and the selected tab owning the one view panel (`aria-controls`, `role="tabpanel"`). Alt+1, Alt+2 and Alt+3 MUST select Board, Focus and Timeline, and Alt+] and Alt+[ MUST step to the next and previous view, wrapping, from any view and while the composer or any other field holds focus. These keys act only while the tabs are shown and no dialog is open, match the physical key so a macOS Option character is never typed, consume the key so the draft never changes, and leave chords with Ctrl, Meta or Shift to the browser. The command palette MUST list Show Board, Show Focus, Show Timeline, Next Session view and Previous Session view with their shortcuts. | `src/remote/ui/atelier-view.test.ts`, `src/remote/ui/command-palette-model.test.ts`, `src/remote/ui/atelier-views.test.tsx`, `verify/atelier-views.integration.test.ts` |
| W28 | approved | Only the active Session view and the active route MUST be mounted. Board, Focus and Timeline, and every inactive route panel including the conversation, MUST be absent from the DOM: never hidden by CSS, offscreen positioning, `inert` or `aria-hidden` copies. The top bar MUST render exactly once. Each Session's Board zoom, Focus reading anchor, Board and Timeline scroll position and Escape origin MUST be kept in the client view memory (`createSignalView`), so returning to a view or route restores them without keeping DOM alive. Surfaces whose closing is animated (companion, notifications, popovers) stay inert only while they exit. The draft-bearing composers (`.composer-resident` and the new-chat composer) are the standing exception: their attachments and mentions are not recoverable, so they stay mounted and inert while another route is shown. Project context retains its section and draft state on desktop while hidden and inert. | `src/remote/ui/atelier-views.test.tsx`, `src/remote/ui/atelier-view.test.ts`, `verify/atelier-views.integration.test.ts` |
| W29 | approved | Board and Timeline sheets MUST rest on `elevation-raised`; landing starter cards and recent rows rest flat on the desk with a `line-divider` hairline and no shadow. All of them lift to `elevation-lifted` with 1px of travel only under a fine hover pointer, and settle on press. The docked decision card MUST carry a 2px amber border and the layered `elevation-gate-glow` (1px edge, 12px and 28px halos), which breathes between `elevation-gate-glow-low` and `elevation-gate-glow-peak` on `dur-breathe` in phase with its wire and is clearly visible in both themes; static it holds the mid value; a settled sheet MUST take the success line. Keyboard focus on sheets, tabs, event cards, starter cards and Session cards MUST show `focus-glow` and no bare outline. Status MUST render as a `.sheet-status` word in its role ink with a dot, never a pill (root R16); Board sheets drop their edge and carry the state hue on a 3px full-height inline-start bar. Running marks and the docked decision card MUST breathe with `dur-breathe`, and a pending wire, the Focus spine's now segment, and a running Timeline lane tip MUST flow with `dur-flow`; the landing living canvas loops on `dur-cycle` (W34). These are the only loops; each runs only in the mounted, visible view while something runs or waits (the living canvas while the landing shows), and `data-animations="off"` and reduced motion stop them. A view's sheets MUST rise once with `motion-travel` scaled travel while it mounts and never again during streaming. The tab indicator MUST slide with `motion-effect-dur` once measured. | `src/styles/atelier-polish.test.ts`, `src/styles/design-md.test.ts` |
| W30 | approved | The new-chat landing MUST open with a real device or Remote workspace label, a local-clock greeting (`Good morning.`, `Good afternoon.`, `Good evening.`) in secondary ink over `What shall we build?` in Geist Pixel Square, a repository count and chooser, then a large drafting card with model controls and the Attach and Send actions in a shared toolbar, followed by its helper, a labeled starter section with four equal icon sheets (role, title, hint) that become a horizontal touch strip on phones, and a `Recent` list of Session rows on hairline dividers with its count, and an empty state when there are none. Phones additionally present the reported repositories in a horizontal selection shelf below the draft. The landing MUST show the model picker with the available workspace catalog, letting the user choose before selecting a repository without selecting one for them. The selected repository validates that choice. The landing never shows a previous Session’s identity, context or cache. A starter fills the composer draft, focuses it with the caret at the end and never sends; it is disabled while a Session is being created. A row shows the Session title, its workspace in `accent-ink`, a `.sheet-status` word that says `Status unreported` when the machine reports none, and a relative time, and opens that Session; a waiting row titles in amber. Arrow keys move between starters and between rows; Tab and Enter keep their roles. The command palette MUST underline the letters a query matches and show a shortcut chord at the row end. | `src/remote/ui/landing.test.ts`, `verify/new-session.integration.test.ts`, `src/remote/ui/command-palette-model.test.ts`, `src/styles/atelier-polish.test.ts` |
| W31 | approved | The top row MUST rank its content: the Session title keeps at least 12 characters, a label never shrinks below its text, and nothing overlaps: the start and end columns never shrink below their content. Below 1600px the connection label drops to its icon control with its accessible name and a tooltip, and below 1100px the view tabs move to a second row on a hairline. With Reading Room controls the second row starts below 1200px, with the paired panel switches beside the tabs down to 768px. On phones the brand, Session title and Panels share the first row; the execution shield, connection and notifications flank the tabs. Below 768px the workspace label, and its separator drop so the title keeps its room beside the end controls, an unreported execution mode is omitted, and while the on-screen keyboard is open the view-tab row folds away so the composer clears the keyboard. | `src/styles/atelier-polish.test.ts` |
| W32 | approved | A sheet kicker MUST ellipsize as one block and never clip mid-word, and its secondary part (ordinal, model, agent, file count) MUST drop when the sheet is narrower than 22rem, and the gate column MUST be at least 20rem. A gate MUST stay compact: the decision card's kicker as its only header, the decision keys and recovery in one wrapping row of keyed buttons, resources capped at two lines with a Show more control, and the identifier rows (Operation, Session, Request) left to the Focus's full card. Three gates MUST fit above the composer at 1440×960. On Board and Timeline the scroll area MUST end at the top of the composer, so no sheet rests beneath it, and the minimap and zoom dock sits beside the composer inside its band. | `src/styles/atelier-polish.test.ts`, `verify/atelier-board.integration.test.ts` |
| W33 | approved | The Board dock (minimap and zoom) MUST float as glass: `plane-sheet` at 72% under an 18px backdrop blur, a 90% `plane-sheet` fallback without backdrop support, an opaque sheet under reduced transparency, `elevation-glass`, and system colors in forced colors. The Session and landing composers are opaque raised cards (W14). Content scrolls beneath the dock to the viewport floor. The gutters around the Session and landing composers MUST be transparent, without a floor fade. Attachments, upload progress and feedback MUST clear its leading bar. | `src/styles/atelier-polish.test.ts`, `verify/composer-dock.integration.test.ts` |
| W34 | approved | The landing MUST play the living canvas: an `aria-hidden` ghost board of skeleton sheets with no titles, numbers or names (prompt, agent, two subagents, diff, terminal, gate) whose wires draw, fork and flow into a breathing amber gate that settles to sage, under a camera that zooms in and crossfades back on a `dur-cycle` loop. At 1200px and wider it fills the right column beside the hero; narrower it sits behind the composer at low opacity, vignetted. It runs only while the landing is shown, the document is visible and animations are on; otherwise it holds one composed mid-sequence frame with the gate glowing. | `src/remote/ui/landing.test.ts`, `verify/composer-controls.integration.test.ts` |
| W35 | approved | The Focus MUST reserve the spine for recorded process, errors and live work; the resting conversation hides the rail without changing the text inset or rewrapping history. When shown, draw the spine down the reading column's left gutter with one node per event row from durable part and tool kinds: a filled accent disc for a prompt, an ink dot for a reply, a ring holding a glyph for a tool, a ring with a curved twig for a subagent, a terracotta-ringed glyph for an error and an amber diamond for a gate; Notices carry the thread without a node. Finished segments are a muted line. While the Session runs or waits, the segment from the last node flows in dashes (cobalt running, amber waiting) and, while a decision is pending, ends in a breathing amber diamond above the docked request, which carries the gate glow. Prompts stay in bounded, right-aligned bubbles (W104). At every viewport, assistant paragraphs, unordered and ordered lists, blockquotes, dividers, table and code blocks and tool rows MUST share both edges of the available reply column inside the centered Focus track. Long words wrap, and code and tables scroll within the row without widening the transcript. From 1024px the prompt map floats at its top-right without taking any transcript width: at rest it is a column of short prompt marks in the right gutter, and on hover or keyboard focus it opens leftward over the transcript as a floating sheet with one titled row per prompt in mono, the prompt in view in `accent-ink` (`aria-current="location"`), the last prompt in secondary ink while running and amber while waiting even when in view, with a tooltip of the full prompt; a row jumps to its prompt. A settled tool with a reported start and end draws a hairline under its row scaled to the longest timed tool of its message. The live row reads `Working` in the glow shimmer (W39), and the reply that is still streaming ends in a shimmering cobalt caret that animates only while the spine is live and motion is on. | `src/remote/ui/focus-spine.test.ts`, `src/styles/atelier-polish.test.ts`, `src/remote/ui/transcript-layout.test.ts`, `verify/transcript.integration.test.ts` |
| W36 | approved | The Timeline body MUST be one vertical graph of every resident prompt and its events: a mono gutter of times relative to the unit start (blank when unreported), the root agent's thread, and one lane per subagent that forks off with a curve at its delegation, runs while active and merges back with a curve when it settles; a freed column is reused by the next fork, and a failed lane ends in a terracotta cap. Cobalt prompt dots, tool rings, artifact squares, gate diamonds (breathing amber) and reply dots sit on their lane, each with a compact card (title, one-line summary, status word) hung off a dotted leader. Exploration calls stay out. Prompt attachments use the Board preview and file treatment (W9), outside the button that opens Focus. With Inspector closed, activating a card opens Focus at that message. With Inspector open, activation selects its event and Open in Focus provides the same jump; the gate row opens into the pending decision card level with its diamond, and the scroll area leaves room to bring the whole card above the composer. | `src/remote/ui/timeline-model.test.ts`, `verify/atelier-views.integration.test.ts` |
| W37 | approved | The top row MUST be one full-width strip on the desk at `control-h`, opaque `plane-chrome` without blur, with a `line-divider` hairline below and no frame, radius or pill. Its start holds the Y mark and `YCoding` wordmark, then on Session routes `/`, the workspace in tertiary ink and Session title in ink as one Session switcher control; its panel enters from above and exits upward, without travel under reduced motion; its center holds the view tabs (W8); its end holds the activity word with its dot (`processing` cobalt, `waiting` terracotta, `idle` sage, `interrupted` amber, `failed` terracotta), the open Session's own cost in secondary mono ink from its `session.usageReport` Session-scope total, the execution mode as plain text, connection and Notifications; Review follows the view tabs as plain text, and Team opens from the status footer (W38), never from the top row. Below 480px the row drops rather than wraps: the reader keeps its Y mark, wordmark where space permits and Panels control and the activity word and the Session cost leave the row while still announcing; the Session switcher never shrinks below the hit-target floor. Management pages (Settings, Usage, Providers, Dots, Projects, Workspaces, Team, Skills, MCP, System, Memory) show the brand and the page name only, with no repository and no tabs. Missing figures are omitted, never zero: the cost hides without cost coverage or when the connector lacks the read, a partially priced total shows its known subtotal qualified `incomplete` (`$0.00 · incomplete` when nothing is priced), and a failed reread keeps the last amount qualified `incomplete` (R6). | `src/remote/ui/status-footer-model.test.ts`, `src/remote/usage-read.test.ts`, `test/remote-accounting.test.ts`, `src/styles/atelier-polish.test.ts` |
| W38 | approved | Every workspace route MUST end in one status footer: a mono `--yc-size-2xs` row on a `line-divider` hairline with plain-text items and no chips. For a Session, at the start: the agent in semibold ink, `ϟ provider/model effort` with catalog display names and the bolt in the active speed-tier ink, `Approval: <mode>`, the execution mode (sage sandboxed, amber full access), `ctx N%`, `cache N%` or `cache unreported`; at the end: `Goal off` or the goal, defer when reported, active direct subagents and running family shells while their reads are ready (W166), Usage and Commands. Each control keeps its existing dialog, picker or destination, and Commands opens the command palette and returns focus to itself. On Session routes the composer hosts the footer as its last row; elsewhere the shell renders it standalone. When the row narrows, items drop from the middle (speed and Team counts, then goal, modes and defer, then approval, execution, cache and Usage) and never wrap; below 768px the agent and model collapse into one summary control. Fit both footer hosts to the rendered label widths before focus. Keep Commands visible at the end, shorten Team counts to Activity when necessary and use the more icon for Controls at a tight fit. If context still crowds the row, retain its percentage and use the named Team, Usage and Commands icons at full target size. A collapsed composer shows no footer. | `src/remote/ui/status-footer-model.test.ts`, `src/remote/ui/composer-layout.test.ts` |
| W39 | approved | The composer MUST show a soft exterior halo only while the active, visible Session runs without a pending gate (R24). Keep the halo paint inside a card-sized layout box. The radius animation is a paint-only exception: an oversized element creates horizontal scroll. Keep the wrapper and decorative layer transparent so each view’s background and dots remain visible through the soft falloff. Light the full rounded perimeter. Extend the color source 10 CSS pixels past both ends in paint only. The aura MUST remain visible 24 CSS pixels out on the dark canvas wherever space permits, then fade smoothly without a hard cutoff. Anchor pink, orange and yellow across the top and violet, sky and mint across the bottom. Breathe the full blur radius from 16 to 24 CSS pixels and back over 4000ms without rotating, chasing, painting a ring or changing layout. Keep daylight softer, input and focus contrast intact, and Stop fully clickable. With reduced motion or animations off hold a static radius of 20. Remove the glow at idle or when gated. Keep the separate Working label readable. The layer is aria-hidden, ignores pointer input and disappears in forced colors. | `src/remote/ui/processing-glow.test.ts`, `src/remote/ui/status-footer-model.test.ts`, `verify/transcript-stability.integration.test.ts` |
| W40 | approved | The Running and recent carousel MUST reserve its initial height and show at most ten roots; it and the Session list MUST order waiting families first, then running families, then the rest, with descending reported activity time within each group, using updated time only when activity is unreported and a stable Session ID tie-break. Waiting means attention outside the failure-only and loss-only subsets; Running excludes Waiting, and Idle excludes both and archived Sessions. The Session filters MUST read All, Waiting, Running, Idle in that order. Waiting carousel cards MUST say Waiting for you using the attention ink and dot, and each card MUST expose its status as an accessible description. A failed Waiting read MUST report its unavailability without blocking Running and recent cards. Pins MUST NOT override that activity order. Status and activity updates MUST refresh order without clearing resident rows, and a refresh of a ready Session list MUST NOT show it as loading. Active cursors MUST bind to an ordering epoch and reject changed membership or sort keys instead of silently skipping or repeating roots. The browser MUST retain its rows until a complete bounded window around the visible anchor settles, then replace that window atomically; previous and next cursors MUST keep roots moved outside that window reachable. Restoration MUST resolve an interior anchor through the virtualizer's key and measurement, render it outside overscan when needed, then correct its viewport offset without changing focus. A failed anchored refresh MUST preserve the ready list, connection, and cursors and report its failure in a named Session list status region using the existing panel-note treatment; an unsupported anchor-field rejection MUST identify the machine update required, without an alternate request path. A missing anchor starts at the first page. Pagination MUST follow the same sort keys; carousel pagination appears only on overflow and is one `Session carousel pages` group of a `Previous Session` button, an `n of N` position and a `Next Session` button, each button at least `--yc-hit-min` square on coarse pointers and never one control per card. Without overflow the carousel reserves no pager row. A mouse MUST be able to drag the rail (pan cursor at rest, panning cursor and no snapping mid-drag, a press that travels under 6px stays a click, and a drag release MUST NOT open the card under the pointer); a pointer click MUST NOT leave a focus ring on the opened card while keyboard focus keeps the ring. | `verify/running-sessions.integration.test.ts`, `verify/remote-inventory-feed.integration.test.ts`, `test/remote-activity-order.test.ts`, `test/remote-carousel.test.ts`, `test/remote-session.test.ts`, `test/remote-speed.test.ts`, `src/remote/view-model.test.ts`, `src/remote/ui/remote-redesign.test.ts` |
| W41 | approved | In Focus, prompt cards MUST be inset from the left, aligned to the reading track’s right edge with the author label inside; assistant content MUST remain left-aligned, and history paging MUST preserve the visible row. Streaming Markdown MUST retain blocks and inline nodes while their position and semantic kind stay unchanged; growing content MUST remain live without remounting code controls or losing focus. Background snapshots, unchanged todos, and captured-file rereads MUST preserve the reader's message anchor and deliberate scroll-up; captured paths MUST retain their row, expansion, and focused control while refreshed counts and patches remain live. Latest-follow MUST still track real content growth. | `verify/transcript.integration.test.ts`, `verify/transcript-stability.integration.test.ts` |
| W42 | approved | Popovers MUST appear beside their triggers without losing focus return, including portalled ones; sheets/dialogs MUST keep keyboard focus contained. | `verify/status-panel-motion.integration.test.ts`, `verify/composer-controls.integration.test.ts` |
| W43 | approved | On a tall viewport, the landing hero MUST absorb spare vertical space while keeping its content centered; the capabilities section MUST meet the footer without a blank band in either theme. On short viewports, content MUST keep its natural height and remain scrollable. | `verify/light-office.integration.test.ts` |
| W44 | approved | Settings MUST show the browser or installed-app mode in an App section; show Install App only when native install is offered or supported Apple manual steps apply. Manual instructions MUST use the shared modal as a compact dialog on desktop and sheet on phones, without mimicking platform UI; closing MUST return keyboard focus to the action. | `src/pwa/install.test.ts`, `verify/pwa-install.integration.test.ts` |
| W45 | approved | The Sessions page MUST own its repository filter through the Workspace selector at every width. Its options MUST remain within the visual viewport, scroll when necessary and keep the keyboard-selected option visible. Choosing a repository MUST retain the existing filter operation, loading/error states and focus return. | `verify/workspace-scroll-cue.integration.test.ts` |
| W46 | approved | Every modal sheet or dialog MUST have exactly one named close control at the end of its owning header; the shared `Modal` owns that control in `.overlay__head`, so embedded panel headers MUST NOT repeat the title or close. A standalone panel owns its own title and close. Team places its active count beside that sole title, pads the sheet body by `--yc-space-4`, and scrolls the body with Load older after the task cards in flow. The close target MUST be at least `--yc-hit-min`, and Escape MUST dismiss with focus returned to the trigger. Pointer-opened selector sheets MUST keep the close icon free of an automatic focus outline without blurring it; keyboard activation and subsequent keyboard navigation MUST retain the existing visible focus treatment. Unknown activation and forced-colors rendering MUST retain visible focus. | `verify/team.integration.test.ts`, `verify/modal-close.integration.test.ts` |
| W47 | approved | Settings → Office MUST render only when the shell can show Office, using its phone-layout state. The Notifications table MUST keep channel headers on one line at phone width, center switches under their headers, and contain any horizontal overflow within its own scroll region. | `verify/remote-fidelity.integration.test.ts`, `verify/remote-shell-layout.integration.test.ts` |
| W48 | approved | Office MUST allocate height after visible shell notices, keep its controls and roster reachable, and fit the entire floor. Zoomed views MUST support drag, two-axis wheel/trackpad and focused arrow-key panning within floor bounds. Manual panning MUST suspend following without changing Session selection; browser zoom gestures MUST retain their ordinary behavior. | `verify/office.integration.test.ts`, `verify/office-engine.integration.test.ts` |
| W49 | approved | Setting a goal MUST NOT disable or block the composer: submitting releases the draft at once, one goal request per Session is in flight, and a second `/goal` is refused with its text kept. The Goal control MUST show one Setting goal indicator — a compact `Goal…` label and dot trail centered together in one line inside the existing Goal control, which keeps its idle box and hides its idle label while busy — together with the Goal control marked busy and named Setting goal and an always-mounted polite live region announcing it. The indicator MUST be contained in the Goal control's unchanged box at every width, so no other control, word, or row changes size or position between idle and busy. Mode words MUST retain readable full words under W89, never clipped bars or category codes. Reduced motion MUST remove its entrance and dot animation. The goal details show the accepted or generating objective, `Pending acceptance` while the goal request is in flight and the runtime-accepted time (`goal.accepted`) once accepted, and the failure reason when generation fails. Restart continuation inputs (`msg_goal_`) render cleanly as `Goal · restart` notices. A failed or uncertain command MUST return `/goal <text>` to an empty draft with its outcome toast. | `verify/composer-controls.integration.test.ts`, `test/remote-session.test.ts`, `src/remote/projection.test.ts`, `src/remote/ui/conversation-folio.test.tsx` |
| W50 | approved | The monthly provider distribution MUST expose one accessible legend list whose entries each show the provider, its share, and its exact value in the selected Spend or Tokens metric; it MUST NOT add a second visible table or a View table control. The total and its metric unit MUST sit inside the donut's hole, with their combined rendered text width and height contained by the hole's inscribed circle so neither text overlaps the ring. Keep the exact total in the total's accessible name and title for assistive technology, hover, and keyboard focus; when its rendered width does not fit the hole at the actual chart size, display one decimal with a lowercase k, m, or b suffix (preserving the `$` prefix for money), while values that fit remain exact. Re-evaluate fit when the value, metric, font, or chart size changes. The total, provider names, and exact legend amounts MUST stay inside their card at phone, tablet, and desktop widths. Missing values MUST render empty (never zero or a placeholder), each metric MUST keep its own unit, and switching Spend and Tokens MUST keep the selection and its unit. It uses the existing chart, text, and border tokens with no palette change; the daily chart keeps its own table. While the monthly distribution loads below 1280px, where its body is stacked, its placeholder MUST reserve 400px for the chart, total, and legend; from 1280px, where the body is side by side, it keeps the 280px reserve, and no other chart or the shared loading placeholder changes. | `verify/usage-page.integration.test.ts`, `src/remote/ui/usage-model.test.ts` |
| W51 | approved | Composer suggestions MUST use one anatomy at every width: a panel anchored above the composer field, flush with both edges of the visible card on the landing and in a Session, with a visible header titled Suggestions and a named Close control, over one scrolling listbox of options. The panel MUST be bounded by the visual viewport: never taller than the space between the field and the top of the workspace scroll region or visual viewport, and below 768px never taller than 75% of the visual viewport height (above 768px, 40% of it or 360px), and never shorter than its 54px header, so Close stays reachable, while an on-screen keyboard cannot leave the panel covering the app or the field. The panel MUST be measured again when the visual viewport resizes or scrolls and when the draft changes, and Arrow-key and typing changes MUST keep the active option visible inside the list. Close and Escape MUST dismiss it and return focus to the field; an outside press MUST dismiss it without taking focus, so the pressed control keeps its focus and its action. Every dismissal MUST leave the draft unchanged, and a dismissed token MUST NOT reopen until its text changes or the cursor moves to another token. A failed file search MUST show the same panel with its error and no options, and MUST dismiss the same way. While the catalog is unavailable, keep local slash suggestions and returned workspace file matches available, never stale catalog commands or agents. | `verify/composer-controls.integration.test.ts`, `src/remote/ui/composer-logic.test.ts` |
| W52 | approved | Jump to top and Jump to latest MUST share one anchored pill at the conversation column's end edge. Below 768px reserve a row for the pill; at wider widths it floats without a layout row. The pill MUST sit above the Todo panel, composer, and pending decisions without covering them, MUST leave the last transcript content reachable by scroll clearance, MUST appear only while a jump is possible, and its targets MUST be at least 36px, 44px on coarse pointers. Follow and jump behavior MUST be unchanged; reduced motion MUST remove its transition. The Sessions screen MUST show the same pill with only Jump to top, at the Sessions content's end edge, while that screen is scrolled from its top; the pill MUST NOT show a Jump to latest there, and a Conversation pill MUST NOT show while another screen is active. | `verify/transcript.integration.test.ts`, `verify/remote-navigation.integration.test.ts`, `src/styles/composition.test.ts` |
| W53 | approved | The Edited files card MUST be one collapsible summary at every width: a single header control with icon, title, totals, and chevron, named with its full counts, collapsed by default in one row. Expanding MUST list every file with its counts and its full path as the accessible name, each file expanding to its own diffs, side by side from 768px and unified below. Each prompt-to-next-prompt unit with completed edits MUST have its own card after that unit's last assistant message, with one row per path whose counts sum only that unit's recorded patches and its exactly claimed child stretches; totals MUST NOT carry into a later unit's card, and a card MUST NOT be replaced by a ledger or recovery summary. While the Session runs, only the latest unit's card MUST be hidden. Counts, provenance, and empty or unavailable states MUST match the diffs shown. | `verify/file-change-card.integration.test.ts` |
| W54 | approved | Selecting Sessions, Usage, or Settings from another screen MUST show that screen at its top; entering Conversation MUST show the latest message and resume following. Each position MUST be in place before the entering screen is first painted visibly. Streaming text or progress MUST NOT override a reader's deliberate wheel, touch, or keyboard scroll-away, including small gestures near the bottom; resume following only at the actual bottom or through Jump to latest. Filters, paging, and switching the selected Session inside a screen MUST NOT arbitrarily reset its scroll. | `verify/remote-navigation.integration.test.ts`, `verify/conversation-reading.integration.test.ts`, `verify/reader-keyboard.integration.test.ts` |
| W55 | approved | Office MUST NOT show an unexplained empty floor while the selected family's team and activity inputs load: an initial-loading indication MUST be visible and named, a selected Session whose team has not been read yet counts as loading, and unsupported, error, and offline states MUST settle explicitly. The loading placeholder MUST reserve its geometry immediately and show its notice only after 140 ms measured from renderer readiness. Once the initial reads settle, existing members MUST appear directly at their reported workstation or lounge spot with no entrance animation; only a genuinely new arrival on an already-ready floor uses the entrance. Background refreshes MUST preserve the current actors and positions, and after first hydration a background snapshot whose required inputs are still loading MUST be ignored rather than retarget seated members. Backend-confirmed idle members MAY use finite desk-rest, pantry-stop, seated-rest and table-play sequences with identity-varied dwell times and existing poses, with no new art asset. Each destination MUST have one claim; agents MUST perform only after arrival and return or choose another free rest after a bounded dwell. Decorative actions MUST create no tool, task, speech or schedule labels and MUST NOT persist. Reduced motion MUST stop every sprite animation and show one fixed state-appropriate frame. A backend non-idle, attention or unavailable fact MUST clear decorative trips and gestures on the next applied snapshot; corroborated handoff feedback MUST retain its separate ownership. | `verify/office.integration.test.ts`, `verify/office-engine.integration.test.ts`, `src/remote/office/director.test.ts`, `src/remote/office/model.test.ts` |
| W56 | approved | Transient popups MUST appear only for failed or unknown non-prompt mutations and for notices that carry actual failure evidence; a prompt, command, or skill send, ordinary status, approval, and offline change MUST NOT raise a popup. The notification center, its unread badge, actionable cards, and OS channels remain separate and unchanged by this rule. A failed or unknown popup keeps its safe retry, manual dismiss, six-second expiry, hover and focus pause, and MUST NOT cover the header. A mutation popup MUST keep Retry and Close visible without covering its text. If the row has no room at its current text size, Retry wraps below the text while Close stays at the trailing edge. A model-selection `outcome_unknown` MUST remain unknown rather than failed. A fresh read from the same connection and selected Session MAY confirm the exact provider, model, variant, and profile without replaying the switch; an unchanged explicit profile selection MUST NOT prove a profile rebind. If a switch required by a prompt or command remains unconfirmed, its receipt MUST say `Model switch unconfirmed` in warning ink. If the machine refuses the switch, its receipt MUST say `Model switch refused` in danger ink and the composer MUST show the reason. Transient switch failures continue to retry. In both held cases, keep the submitted draft and files separate from later edits and offer manual retry of the switch and send, or discard, beside the Session composer using secondary and ghost buttons. Neither reconnect nor automatic delivery may repeat that switch or admit its input. A submitted prompt MUST show one named receipt beneath its bubble for sending, queued, processing, sent, or read state, and MUST NEVER render red send-error text or a Retry send strip. Sending covers an optimistic local submission until admission, displaying the bouncing three-dot `.delivery-status__dots` loading indicator (static under `prefers-reduced-motion: reduce` and `[data-motion="off"]`) while background delivery retries automatically using the same idempotent message ID; an admitted steer and the latest user prompt while the Session is running show Processing, including after promotion or consumption; a queued input stays Queued until promotion; idle, failed, and interrupted Sessions show Sent (`✓`) or Read (`✓✓`). The receipt MUST retain its bubble geometry and composer focus. An older pending-input read MUST NOT remove a submission outstanding at read start or a submission or live admission received during that read, even after acknowledgement. Promotion MUST keep one bubble with the same message identity. Backend consumption takes precedence over a late send acknowledgement. | `verify/prompt-feedback.integration.test.ts`, `verify/pending-input-visibility.integration.test.ts`, `test/remote-session-send.test.ts`, `verify/remote-shell-layout.integration.test.ts`, `verify/notifications.integration.test.ts`, `verify/composer-controls.integration.test.ts`, `src/remote/view-model.test.ts` |
| W57 | approved | Session companion Activity MUST show Shell processes, Subagent tasks and Side chats as directly visible headed sections with counts, without a duplicate context summary. Each task row shows a status mark, title, and model, over four usage slots in fixed order — Tokens (inclusive), Cost (inclusive), Context with a meter, and Step cache (the latest Step's provider-cache hit) — where a slot still loading, one reported as unreported, one with a value, and a Tokens or Cost slot on a connector without task costs (stating `Update YCoding`, never a bare dash) are four distinct states and unreported is never shown as zero; the Tokens and Cost labels stay on one line and the slot columns give them the wider tracks; and compact named controls (Open, Cancel, Answer) sized by `--yc-control-h-dense` (36px, and 44px on coarse pointers) with no size outside the declared tokens. Within a section, task rows reserve at least the first-load placeholder's 138px height, keep launch-time order, and MUST NOT reorder or resize when a status, usage value, or count changes. Only the first load shows a placeholder; refreshes and reconnects MUST retain rows, and older pages load through one compact Load older row after the last card. Expanded Team sheets follow W46. | `verify/team.integration.test.ts`, `verify/loading.integration.test.ts`, `verify/modal-close.integration.test.ts`, `test/remote-team.test.ts`, `src/remote/ui/team-model.test.ts` |
| W58 | approved | The selected-subagent context bar MUST use one anatomy across widths and remain compact by default: agent identity, a status mark paired with its status word (unreported states say so), named icon-only Main session, Previous subagent, and Next subagent navigation, and a named Subagent details icon. Navigation and details MUST retain owned focus, keyboard activation, and `--yc-control-h-dense` targets (36px, 44px on coarse pointers); absent siblings stay present but disabled. At narrow widths, whole header groups may wrap, but navigation buttons MUST NOT wrap or shrink their touch targets. The details action MUST lazily mount description, Model, Tokens (inclusive), Step cache (the latest Step's hit share with read and write counts), Cost (inclusive), Context (total over limit), a status line asking for `Update YCoding` when the connector reports no task costs, and the full parent title inside the existing shared Modal: a phone bottom sheet or desktop dialog with one Subagent details title, one owned Close control, Escape, trapped focus, and focus return. Details MUST retain every reported value, wrap without horizontal overflow, and never show an unreported value as zero; they MUST NOT expand inline and consume transcript height. Closed details MUST remain unmounted; the shared Modal owns normal/reduced-motion entry, inert exit, and focus semantics. Selection changes MUST dismiss the previous Session's details. A waiting answer form MUST remain outside the Modal and directly actionable. The closed phone bar MUST leave a usable transcript rather than show all descriptive and usage rows by default. In Office, the Conversation and Office switch MUST pair an icon with each label in one segmented control of at least `--yc-hit-min` height, keep its sliding selection and waiting-decision mark, and stay reachable by arrow keys. Reuse existing tokens and the shared icon set. | `verify/team.integration.test.ts`, `verify/remote-shell-layout.integration.test.ts`, `verify/office.integration.test.ts`, `src/remote/ui/subagent-bar.test.ts` |
| W59 | approved | Settings → Machine MUST show one Keep machine awake row after the picker: a named switch for the manual preference, an effective-state text label (On, Off, Checking, Unavailable, Unsupported, Error), and one polite status region with idle/lid parts, defer hold, and the reported system-sleep control (`system`: off, on, held, setup, unsupported, error; absent from older connectors and then omitted). Keep the full macOS safety explanation visible on wide layouts. On phone layouts, show the battery and heat caution alongside status and keep the same full explanation in a collapsed-by-default, named `Keep-awake safety details` disclosure (W111). Its control MUST expose its expanded state and controlled region, keep keyboard focus, and never change the switch or send a keep-awake request. A deferred family holds effective On even when the switch is unchecked; expose lid errors without claiming lid control; system `on` MUST state that a closed lid on battery stays awake until the battery dies and Sleep does not sleep, `setup` MUST name `ycoding keep-awake setup`, and system `error` MUST use the attention tone with an alert. Keep older connector status readable and label missing lid state unreported. Disable unknown, unsupported, unreachable, older, silent, or failed reads with explicit reason/Retry, never false Off. Disable changes in flight, retain reported state on failure, and reconcile an unknown outcome once without replay. Reread on Settings open or machine change; never remember machine preference or use a browser wake lock. Reuse `.defs__row`, `.switch`, `.field__hint`, `.button--secondary`, and `--yc-danger-ink`/`--yc-warning-ink` tones. | `src/remote/keep-awake.test.ts`, `test/remote-keep-awake.test.ts`, `verify/keep-awake-settings.integration.test.ts` |
| W60 | approved | A guardrail request returned for the selected family MUST be answerable from that view using family authorization, not an owner-Session equality check. Show its owner and escaped inspectable action/targets; missing context disables approval and leaves Deny. Guardrail reviews have one kind: every pending review MUST head `Guardrail · <rule id>` (falling back to `Guardrail · <operation>` when no rule ID is reported) and offer `Deny`, `Allow once`, and `Allow for this Session` (a durable approval of the reviewed rule IDs for the root family) through the W116 decision surface, with Cancel and Retry as secondary recovery. NEVER show a hard or ordinary tier, badge, danger treatment or reduced action set; a stored `hardReview` flag from older history renders like any review. A pending request MUST show only the authorized typed actions available under current policy; the browser MUST NOT infer or synthesize a decision from category mode. An escalated guardrail or permission request MUST identify its handoff in the existing request-note treatment with the canonical decisionReviewText output and the typed actions currently available, beside any queued prompt and without a generic stuck state, while preserving the request's authorized typed actions; a failed, refused, invalid, or unsupported-route decision names its fixed reason and the manual action (an unsupported strict structured-output route also names configuring a supported decision helper) and shows no invented choice or confidence: a recorded decision failure reads Decision unavailable with its fixed diagnostic reason and NEVER as a model escalation, a valid model escalation retains its reported choice and unrounded confidence, and a historical escalation with no recorded reason reads that the diagnostic reason was not recorded without an invented choice or confidence. Its durable escalation notice MUST render chronologically through the existing System-message treatment with that same canonical text; restart retains that notice but no interrupted request or action. Settled guardrail rows MUST use collapsed-by-default `.transcript-notice` disclosures in settlement order before live requests. Expanded rows, graded escalation notices, pending escalated request cards, and review-box guardrail items MUST list Allow, Deny, Approve all, Approve, Reject, and Escalate grades as reported with unrounded confidence and literal, wrapping evidence; mark the reported choice with Selected text and the `accent-ink` border, never color alone. Absent grades MUST retain the reported choice/confidence treatment. Expanded decision-tool blocks MUST render each graded answer without selecting a null choice or hiding other tool output. Disable duplicate pending sends, retain failed/uncertain outcomes without replay, fence obsolete replies, and keep phone jump controls clear of actions. Reuse request-card, token, and focus treatments. | `test/remote-session.test.ts`, `verify/guardrail-family.integration.test.ts`, `src/remote/projection.test.ts`, `src/remote/decision-grades.test.ts`, `src/remote/ui/conversation-folio.test.tsx`, `verify/review-box.integration.test.ts` |
| W61 | approved | Team activity MUST combine reported active subagent tasks and actually running shell rows, while task-tab totals stay separate. Exited, timed-out, memory-limited, or killed shells MUST NOT count as running. Until the relevant shell read settles, activity MUST remain qualified as unreported rather than claim an exact zero; truncated loaded activity MUST NOT be presented as an exact total. Canonical backend root-running state MUST drive Session running filters and carousel placement, including live background work, without inventing model execution, generation speed, or a model elapsed-start time. Preserve known activity during same-family refreshes. | `src/remote/ui/team-model.test.ts`, `test/remote-team.test.ts`, `verify/team.integration.test.ts`, `verify/running-sessions.integration.test.ts` |
| W62 | approved | Icon-bearing action controls MUST NOT use decorative hue borders, outlines, or focus halos. Their focus role MUST be the `--yc-focus` ring (2px, at least 3:1 on every plane) with the existing outline/halo geometry, including shared buttons, Team, navigation, camera, picker and inline actions; it stays distinct from the hover plane and the selected check. Expanded Team and outlined task actions MUST use transparent or neutral borders. Pending agent and model controls MUST retain their pending description and read in `--yc-accent-ink` in the status footer. Preserve semantic hue glyphs, filled primary actions, status marks, and selected-item highlights. Keyboard focus MUST remain visible; forced-colors system rendering remains the accessibility exception. | `verify/modal-close.integration.test.ts`, `verify/mobile-native.integration.test.ts`, `src/styles/contrast.test.ts` |
| W63 | approved | A remote route MUST paint its page frame or its loading placeholder within two frames of navigation and MUST NOT leave the active route panel empty while its reads load; a revisit while its reads are fresh, or after hovering its navigation link, MUST show the cached content on the first frame. While a connection's first Session list loads, the Conversation route MUST show the screen loading placeholder, never the New-session composer. It reuses the existing loading placeholder (W22) with no new token or component. | `verify/remote-transitions.integration.test.ts`, `src/remote/ui/route-panel.test.ts`, `src/remote/queries.test.ts` |
| W64 | approved | The main transcript MUST show human-facing question text and recorded answers without opening a completed tool disclosure; pending, cancelled, and failed questions MUST retain truthful state. A settled Question, Form or child question MUST render only the question and its selected answer(s): NEVER an answer source, actor, mode or settlement path (automatic, client, you, coordinator, Goal agent, Answers mode, native Dots or Dots delegation, unreported source) and NEVER its earlier assessment, recommendation or grades. Only a pending question keeps its assessment, recommendation, grades and awaiting-decision cue. A parent Conversation MUST expose its pending direct child questions with the existing Team answer form and request-card anatomy. Team and Conversation MUST share the owned answer operation, reject duplicate in-flight answers, retain family ownership checks, and NEVER automatically replay uncertain mutations. Reuse request header/body/action classes, Markdown, shared field/button tokens, and existing Team focus treatment; NEVER invent API or durable producer fields. | `verify/conversation-questions.integration.test.ts`, `src/remote/question-history.test.ts`, `src/remote/ui/form-request.test.tsx`, `test/remote-child-question.test.ts` |
| W65 | approved | A submitted attachment upload MUST remain visible for its owning Session after the editor releases that submitted draft, including 0% before the first acknowledgement, reported chunk progress, and Cancel upload. Upload state MUST NOT appear in another Session or an inactive landing. Interrupted or transiently failed upload preparation MUST retain the submitted originals and prompt ID in `sending` state without red send-error text or error toasts, and MUST automatically retry once the connection is ready without replacing newer editor text or attachments. Explicit Cancel upload stops that upload without red send-error text. A locally rejected oversized request MUST explain its limit without releasing the draft. Reuse the existing upload status, progress element, and button tokens. | `verify/upload-flow.integration.test.ts`, `test/remote-session-send.test.ts` |
| W66 | approved | Initial Sessions inventory reads MUST show named loading content in both Running and recent and the shared Session rail, NEVER an unexplained empty reserved region after the 140ms reveal. Reuse session-shaped placeholders and existing card/list tokens; expose one status per region and mark decorative duplicates hidden. Running and recent skeletons MUST follow their cards' typography- and spacing-derived dimensions, border, radius, and surface treatment without changing shared session placeholders. A populated carousel MUST retain its 196px initial reserve through settlement; background refresh MUST retain loaded cards and workspace controls without replacing them with skeletons. Empty settled inventory MUST show the existing truthful empty state. | `verify/conversation-reading.integration.test.ts`, `verify/running-sessions.integration.test.ts` |
| W67 | approved | Settings MUST show a locally held, bounded latency report and an explicitly read, paged report of the selected machine's SQLite samples received within seven days. Both MUST contain only fixed remote operation names, outcome categories, request queue and send-to-settlement durations, and browser long-task durations when supported. The report MUST distinguish queued time from settlement time, state that settlement time includes relay, network, and backend work or a timeout/close, and never imply it measures DOM paint. It MUST omit payloads, identifiers, URLs, errors, and long-task attribution. Local Copy and Clear MUST use the owned `.button`, `.textarea`, and Settings section treatments, remain keyboard operable, and distinguish clearing this tab from persisted rows. Stored reads MUST show loading, empty, unavailable, unsupported, and failure states without claiming unknown values are zero; an earlier machine's result MUST never paint after a switch. | `src/remote/transport.test.ts`, `test/remote-session.test.ts`, `verify/remote-shell-layout.integration.test.ts` |
| W68 | approved | The existing Choose model list MUST put recent valid model choices first, then models from the currently selected provider, followed by remaining provider groups in stable order. Recent choices MUST identify their provider when displayed outside a provider group, omit models unavailable in the current catalog, and never duplicate a model in a provider group. Search MUST retain all matching models and keyboard selection; changing a Session or selected machine MUST NOT silently change its model to match display order. Reuse the existing picker heading, group, option, focus, and selected-row treatments without adding a new token or dialog. | `src/remote/ui/composer-logic.test.ts`, `verify/model-replay.integration.test.ts` |
| W69 | approved | Below 768px the agent picker, the model control, the Agent and model sheet, and other modal sheets and dropdowns MUST open as content-sized sheets: a fixed header with the title and a named Close control, the search field when the picker is searchable, and one list. A sheet MUST use `block-size: auto` and a `max-block-size` of the visual viewport (`offsetTop` and `height`, `100dvh` when unreported) minus safe-area insets, anchored to the visual viewport's block end, and MUST NOT stretch to fill that viewport or use `100vh`. Option and control rows MUST use `--yc-hit-min` and `align-content: start`; they MUST NOT grow to fill leftover space. Content past the maximum MUST scroll inside the list while the header stays put. The sheet MUST follow visual-viewport resize and scroll so it stays above an on-screen keyboard. A sheet MUST be `aria-modal`, move focus inside on open (the search field, else the list or first control), keep Tab and Shift+Tab inside, close on Escape and Close, and return focus to its trigger. Escape MUST close only the innermost sheet. A breakpoint change MUST close an open or closing sheet, clear its search query, and leave the next open clean. Exit motion MUST reuse the existing sheet exit and drop under reduced motion. | `verify/composer-controls.integration.test.ts`, `verify/custom-select-fullscreen.integration.test.ts`, `src/styles/composition.test.ts`, `src/remote/ui/composer-logic.test.ts` |
| W70 | approved | The remote workspace MUST offer one command palette through the named `Commands` control at the end of the status footer, Ctrl+K or Cmd+K, and Ctrl+P outside text fields; Cmd+P MUST retain browser printing. Show supported actions for the current view and connection state, grouped under Session, Commands, Skills, Navigation, Settings, and Account, with a relevance-ranked list during search. Search MUST match slash names and skill IDs. Keep focus in the modal; arrows, Home, End, and Enter navigate and select, and Escape or Close returns focus to the opener. Argument-taking actions MUST preserve the existing draft and focus the composer. Below 768px and on short coarse-pointer screens, size the sheet to its content up to the visual viewport, keep option rows at `--yc-hit-min` without stretching them, and scroll the list inside that maximum; use existing overlay, input, list, focus, and motion tokens. | `verify/command-palette.integration.test.ts`, `src/remote/ui/command-palette-model.test.ts`, `src/styles/command-palette.test.ts` |
| W71 | approved | Shared dropdown selectors below 768px MUST open as content-sized bottom sheets: `block-size: auto`, anchored to the visual viewport's block end, with `max-block-size` of that viewport (`offsetTop` and `height`, `100dvh` when unreported) minus safe-area insets. Lay out the grab handle, fixed-height heading, subtitle, option list, optional footer, and Confirm Selection in that order, with the heading directly below the handle. Option rows MUST use `--yc-hit-min` and `align-content: start` and MUST NOT stretch to fill leftover space. Content past the maximum MUST scroll inside the list while the heading and Confirm Selection stay put. The sheet MUST follow visual-viewport resize and scroll so it stays above an on-screen keyboard. Preserve staged selection, cancellation without changing the value, keyboard navigation, and focus return. Desktop selectors MUST retain anchored popovers. Reuse semantic surface, option, focus, and safe-area tokens; do not change unrelated modal dialogs. | `verify/custom-select-fullscreen.integration.test.ts` |
| W72 | approved | The model control MUST expose a compact `Profile · Default ›` row (or the full selected or unavailable profile name); its full choices MUST replace the body inside the SAME model panel, NEVER open a nested picker. Reuse option, focus, and content-sized mobile sheet treatments; offer a distinct Use provider default action only when eligible. Profile-only changes MUST remain pending until confirmed by the Session operation, preserve drafts on failure, and never activate a provider-wide profile. Unavailable saved profiles MUST remain visible with an actionable warning and block sending instead of silently changing accounts. Model, effort, and speed changes within a provider MUST retain profile identity; provider changes MUST NOT transfer a profile name. Named-profile effort choices MUST use that profile's advertised variant IDs, never another account's list. Keep account-exclusive models selectable with an eligible profile and block an ineligible provider-default selection. | `src/remote/ui/composer-logic.test.ts`, `verify/model-replay.integration.test.ts` |
| W73 | approved | Data and list screens (Sessions, Usage, Projects and Workspaces) MUST fill the workspace between its two gutters at every width, with no maximum width and no start-aligned capped column. Reading and form surfaces keep one centered track: Settings MUST center its heading and all open sections on one track capped at 64rem that shrinks to fit the viewport, and the New project form MUST use that same 64rem track. Align Machine, Keep awake and preference rows to the same edges; use `--yc-measure` for explanatory prose. Keep phone sections stacked without clipping controls or making a page-wide scroller. New chat and public pages retain their own measures. | `src/styles/composition.test.ts`, `src/styles/tokens.test.ts`, `src/remote/ui/settings-layout.test.ts`, `verify/remote-shell-layout.integration.test.ts` |
| W74 | approved | Machine display aliases MUST use canonical account-owned device metadata keyed by stable device ID and shared across browsers. Save through the authenticated same-origin alias endpoint for the owner's nonrevoked device; aliases MUST be trimmed, single-line, and 1–48 characters, with null clearing the alias. The UI MUST send null for empty input or the hostname, retain the draft and reported name on failure, prevent duplicate in-flight saves, and never replay uncertain mutations. Browser-local names MUST NOT be read, imported, or mapped. Apply the canonical alias to every machine display while retaining the real hostname in the Devices table, the Machine row's secondary line, and removal identification; the Machine section MUST state the account-shared scope. | `src/remote/device-alias.test.ts`, `test/remote-device-alias.test.ts`, `verify/remote-shell-layout.integration.test.ts`, `verify/machine-row.integration.test.ts` |
| W75 | approved | Session detail MUST expose one named composer-dock toggle in the dock chrome with a 44px target and owned `.button` treatment, never in the header. Collapsing MUST retain a one-row raised floating handle with the toggle; the textarea, attachments, agent/model controls and send action MUST be hidden and inert. The expanded Hide composer control MUST sit at the end edge directly above the composer card, so the status footer stays the last row (in the coarse landscape phone layout, at the end of the single dock row). At 320px it MUST remain the same 44px control above the card, keeping at least 30% of a 320×700 viewport for the transcript and the composer contained within the viewport without horizontal overflow. It MUST use the existing dock chrome and MUST NOT overlap the draft. Tab MUST reach the toggle; Escape in the collapsed handle MUST do nothing new, and no global shortcut is added. Collapse while the textarea is focused MUST focus the toggle; expansion MUST return focus to the textarea. Store the collapsed preference per browser in `ycoding.remote.composer-collapsed` using guarded localStorage access. A newly selected Session, pending permission or form request, or command-palette draft MUST expand it. The transcript MUST gain the dock's freed height while jump and todo anchoring remain unchanged; there MUST be no horizontal page overflow from 320px through 1440px or in phone layout. Height changes use `--yc-dur-base` and `--yc-ease-standard` except reduced motion, which is immediate. | `src/remote/ui/composer-dock.test.ts`, `verify/composer-controls.integration.test.ts` |
| W76 | approved | The Team Subagents list MUST group pinned direct managed children first under `Pinned`, ordered by durable pin time, then preserve existing active/inactive order for unpinned children. Each child MUST expose a named pin/unpin icon button with a 44px target; actions MUST use the closed remote pin operations and preserve backend ownership checks. | `src/remote/ui/team-model.test.ts`, `verify/team.integration.test.ts` |
| W77 | approved | An undecided connected machine MUST show one non-blocking **Help improve YCoding** card in the remote workspace, using existing surface, border, spacing, and button tokens. Its text and Agree/Not now actions MUST match the consent notice contract; the card MUST hide after a confirmed decision and while consent is unsupported, disconnected, or still unread. Settings → Diagnostics MUST keep a labeled **Save telemetry on this machine** toggle and visible mutation failure feedback. The tab’s Web latency report and its copy and clear actions MUST sit behind a collapsed-by-default disclosure, separate from consent and machine save status. | `src/remote/view-model.test.ts`, `test/remote-session.test.ts`, `verify/remote-shell-layout.integration.test.ts` |
| W78 | approved | Every Office prop MUST have one stable typed entity with a unique ID, kind, readable name, room, walkable interaction spot, capacity, description, and explicit state; the catalog MUST derive from `map.ts` and loaded assets. Runtime activity alone may claim objects: reported research tools use bookshelves, edits use the actor's exclusive workstation, shell/tests use a terminal or monitor, searches use a whiteboard, thinking uses a desk, and attention raises a hand at the desk. Idle leisure remains within the established leisure rules. Capacity MUST prevent simultaneous claims; no inferred work, hidden randomness, or unsown random variation is allowed. Hover and click MUST expose a named inspect card with room, state, user, and description; Escape closes it and an accessible announcement identifies the inspected object. The canvas remains keyboard-focusable for panning, but MUST NOT expose a keyboard object list. Decorative object motion, travel, and time-of-day tint MUST stop under reduced motion; Low rendering quality MUST stop decorative animation. | `src/remote/office/entities.test.ts`, `verify/office.integration.test.ts`, `verify/office-engine.integration.test.ts` |
| W79 | approved | Usage quota refresh MUST be a fixed-size icon-only `Refresh quotas` button using the shared refresh icon, `--yc-hit-min` square target, and existing neutral button surface. It MUST retain its geometry while busy, expose `aria-busy` and stay disabled for the read's full loading state, and visibly rotate the icon; reduced motion MUST keep the busy state visible without rotation. The mobile layout MUST NOT stretch the control. | `verify/usage-page.integration.test.ts`, `src/remote/ui/usage-layout.test.ts` |
| W80 | approved | Confirm dialogs MUST use the named `.overlay--confirm` presentation and inset `.overlay__body` by `--yc-space-4` on every side. Body text and actions MUST share the header's inline inset, and actions MUST remain inside the padded body's inline and block edges. Other Modal consumers keep their owner-specific body spacing. | `verify/remote-fidelity.integration.test.ts` |
| W81 | approved | Below 1280px the workspace shell MUST read `window.visualViewport` on resize and scroll, comparing its offset and height with the layout viewport (`100dvh` when unreported). A covered inset above 80px is an open keyboard. While it is open, the app root (`.app`) MUST set `data-keyboard-open` and `--yc-keyboard-inset` to that occluded height in px; while it is closed the attribute is absent and the variable is `0px`. The shell MUST NOT also shrink its block size by that inset. The bottom Sessions/Usage/Settings bar MUST be hidden and its grid row MUST collapse so it does not sit between the composer and the keyboard. While `data-keyboard-open` is set, the composer MUST drop safe-area block-end padding and use `margin-block-end: var(--yc-keyboard-inset, 0px)` so its border box ends at the visual viewport's block end. The transcript or sheet list MUST remain the scroller; the page MUST NOT jump. At 1280px and above the shell keeps the layout viewport and does not set the attribute. | `src/ui/visual-viewport.test.ts`, `src/styles/composition.test.ts`, `verify/remote-shell-layout.integration.test.ts` |
| W82 | approved | Composer desktop and phone controls MUST show the active request's estimated received-output rate when available and hide the rate while its live sample is insufficient. Without a live request, show the backend's duration-weighted aggregate of up to eight settled output samples for the selected provider/model. Retain model matching across variant/profile changes, output-free Steps and compaction, and restore earlier samples on model reselection and reload. Prefix `≈` for estimated rates. Keep existing metadata tokens and provider-counted trends. Usage labels MUST distinguish variant from profile. | `src/remote/projection.test.ts`, `src/remote/ui/usage-model.test.ts`, `verify/composer-controls.integration.test.ts` |
| W83 | approved | Usage MUST expose provider-qualified profile and model grouping, range, and selected-effort filtering without changing typed model-group identity. Use the shared named Group select for the complete grouping choice, with its contained phone sheet. Usage MUST NOT print the missing-value placeholders `unreported`, `Unknown`, `Known`, `?`, `N/A`, `Waiting`, or `Measuring`: a table cell or value with no data renders empty, a line or note whose values are all missing is omitted, a mixed line keeps only its known parts, a partial cost shows the known amount beside its priced/unpriced counts, an accessible name drops the missing phrase, and live speed shows the latest history rate (else nothing) while requests are active, keeping `Idle` when none is. Label measured generation median/p90 in tok/s with sample count and provider-timed/observed coverage; distinguish weighted throughput from request-rate percentiles and first-output latency samples. Show cache writes and priced/unpriced coverage. Usage report details and totals identify the request population when no requests or only some requests reported tokens; leave unknown token cells empty and retain an explicitly reported zero. Preserve sorting/paging; narrow layouts MUST use wrapping details rather than clipped metric columns. An older connector's `invalid_message` for a new group, filter or time zone MUST show the `Update YCoding` state, never a generic error with Retry. W82 remains unchanged. Report token subtotals as lower bounds when some requests did not supply token data. Keep a measured zero distinct from an empty measurement, and retain legacy presentation when coverage is omitted. | `src/remote/ui/usage-accounting.test.ts`, `src/remote/ui/usage-model.test.ts`, `verify/usage-accounting.integration.test.ts`, `verify/usage-page.integration.test.ts` |
| W84 | approved | The conversation transcript MUST NOT render or fetch per-prompt cost blocks, loading lines, unreported lines, or cost breakdowns beneath user messages; preserve delivery receipts, attachments, and send recovery. Prompt costs belong in Usage. Usage Prompts and Tasks views show main, children, and helpers separately, `so far` for unsettled contributors, and partial pricing (known cost plus priced/unpriced counts), unattributed, or retained-history gaps. Missing cost MUST NOT appear as a bare zero or as complete: a partial cost shows its known subtotal qualified `incomplete`, `$0.00 · incomplete` when nothing is priced. Never transfer a pruned anchor's cost to a newer prompt. Prompts, Tasks, Team and Subagent details MUST agree for identical scopes. Recursive task rows are inclusive, not additive totals; retain W57/W58 anatomy and distinct loading/unreported/value states. Recursive task rows are labeled `inclusive` on Team cards and in Subagent details alike; a connector without task costs states `Update YCoding` there. The Usage Breakdown summary names the report's reported `scope` (`Backend · every retained request`, `Session · its own requests`, `Family · root and descendants` or `Subtree · Session and descendants`); Session rows state that each counts only its own requests, Prompt rows that they include dispatched descendant work, and Task rows that they overlap. Model rows keep a variant and a profile with the same name as separate rows. Use existing metadata, details, border, subdued and warning tokens, with no new animation. | `src/remote/ui/conversation-cost.test.tsx`, `src/remote/ui/usage-model.test.ts`, `src/remote/ui/team-model.test.ts`, `test/remote-accounting.test.ts`, `verify/transcript.integration.test.ts`, `verify/team.integration.test.ts` |
| W85 | approved | Quota cards MUST retain account-reported windows or credits and every stale or error observation, while omitting unauthorized or available snapshots that report no quota window and local spend-only records; spend and account diagnostics remain available in their own surfaces. Each quota window MUST show its reported usage and reset plus at most one concise forecast status line; provider, plan, and quota state words (stale, error, unauthorized) stay visible, and the provider header MUST show one freshness. The default status states only the outcome: `Forecast unavailable` (the raw reason lives in Details), `No increase observed` for a flat window (never unlimited), `Forecast stale`, `Forecast expired`, `Exhausted`, `Unlimited`, or `Estimated · <run-out, else projection at reset, else burn> · low or medium evidence`. A run-out at or before the forecast's own `asOf` MUST read `now`. A reported window at 100% or beyond, or with zero remaining, and a forecast in the `exhausted` state MUST take the danger role on the meter fill, used figure, and an `exhausted` label; a missing limit or local spend MUST NOT mark a window exhausted. One keyboard-operable **Details** action per provider, named `<provider> details`, MUST open its diagnostic content in the shared `Modal` without expanding the quota card; it holds the quota source, stability, exact ISO update time, and for each window with a forecast its native-unit burn, projection, method, evidence, observation interval, exact freshness, and raw reason. Recorded consumption MUST be a separate Backend section of aligned rows (provider · model · profile, a whole or compact `tokens/min` rate where a positive rate below 1 reads `<1`, and an `est.` cost rate per hour); a missing cost rate is empty, partial pricing shows the known `est.` cost rate, and neither is shown as zero. Each row's Details action MUST open the shared `Modal` without changing row or page geometry and hold the exact rate, 5m and 60m rates, exact cost rate, priced/unpriced coverage, and observation interval, omitting missing values. The dialog MUST use one named Close control, Escape, contained focus and focus return; at phone widths it MUST be a viewport-bounded sheet and at desktop widths a bounded dialog. Opening and closing MUST preserve the background scroll position, and reduced motion MUST remove transition motion. Recorded consumption MUST NOT be presented as account quota, generation speed, or a bill. A forecast read that omits its quota section MUST read as unavailable (`lookup failed`); one that omits the recorded-consumption section renders no rows or message, while a present empty section keeps `No recorded consumption`. A window that reports a group MUST render that group name once as a heading before its consecutive windows, in reported order, using the existing divider and mono text roles without a nested surface; windows without a group render unchanged. Never infer quota limits or render missing numbers as zero. Reuse the shared modal, existing quota text, danger, and warning roles with no new token or dependency; retain light/dark and narrow wrapping without horizontal overflow. | `src/remote/ui/usage-accounting.test.ts`, `src/remote/ui/usage-model.test.ts`, `src/remote/ui/usage-layout.test.ts`, `verify/usage-page.integration.test.ts`, `verify/usage-accounting.integration.test.ts` |
| W86 | approved | A retained analytics Session row without a title MUST show `Session <id>`, keeping its ID without inferring deletion or borrowing another Session's name. Usage MUST identify configurable request-date retention (default 30 days) without claiming an unknown current period. Transcript/Team cost views MUST remain on Session-owned records and MUST NOT substitute analytics for missing Session history. Reuse existing identity and subdued-detail tokens. | `src/remote/ui/usage-model.test.ts`, `verify/usage-page.integration.test.ts` |
| W87 | approved | The selected-subagent bar MUST show its own Session live or settled generation rate beside its identity and in Subagent details, under W82, and hide it while the live sample is insufficient. Reuse compact metadata ink and the existing wrapping identity group; retain navigation targets, phone transcript space and closed-details lifetime under W58. | `src/remote/ui/subagent-bar.test.ts`, `verify/generation-speed.integration.test.ts` |
| W88 | approved | Team MUST provide a Review tab with the pending count, a bounded list of kind, owner and essential request, and one selected request detail using the W116 decision surface. Wide layouts show list and detail together; narrow layouts show the list or detail with Back, preserving drafts and focus by item identity. Conversation chrome MUST provide a compact Review count when items are waiting, not a separate error action; Team Review contains its own errors and Retry. The Review count opens this exact tab, and only automatically eligible items dock in conversation (W116). The open family's Session list entry and Session companion header retain a matching review N badge. The rail status retains its primary state word and any `.chip--attention` review label. Items MUST show the owning Session or child · agent · description with a jump link, the reason (including `Automatic decisions are disabled` when automatic answers or model decisions are off, which MUST NOT imply a model decided), and the reported choice and unrounded confidence. Forms reuse form controls with Submit and Dismiss; subagent questions reuse the child-answer field with Dismiss; guardrail items offer Deny, Allow once, and Allow for this Session; permission items offer Deny, Allow once, and Allow for this Session when the request carries a save scope (W116). The browser MUST NEVER decide on its own; duplicate sends MUST be disabled and failed or uncertain outcomes MUST stay visible without replay. | `src/remote/projection.test.ts`, `test/remote-session.test.ts`, `verify/review-box.integration.test.ts` |
| W89 | approved | Composer controls, Session companion and Session list MUST show one approval state: Always Ask, Approve for me, Auto, Mixed, or Unknown, based on effective modes, plus the effective execution mode (`Sandboxed` default or `Full Access`). The summary exposes the individual effective modes in its accessible name and the next mode in its accessible description and tooltip. Clicking the status footer execution control or the companion execution control toggles the Session family's execution mode directly via `session.autonomy.set` (`{ execution }` set to `sandboxed` or `full_access`), and `/sandbox` is available in the Session composer and command palette. Goal, deferred, machine may sleep and review count use readable wrapping state words (root R16). Clicking the status footer approval control or the companion approval control sets the three local modes together to the next mode in the cycle: Always Ask to Approve for me, Approve for me to Auto, Auto to Always Ask; Mixed and Unknown step to Always Ask; no settings or confirmation dialog opens, every change persists directly and focus stays on the control. The control disables while disconnected or unreported; a change that is still sending refuses another, and failed or unconfirmed changes surface as mutation toasts and are never replayed automatically. Inherited authority stays in the effective state the control shows; a cycle writes only the Session's own modes. Session badges keep the Session's actual mode. `/always-ask`, `/approve-for-me`, and `/auto` are available in the Session composer and command palette and set the three local modes together. `/defer` toggles persistent family deferral, holds keep-awake and leaves unresolved manual decisions in Review. Prompts and commands do not clear defer. `/keep-awake` operates on the machine. Hidden evaluator agents remain absent from pickers and command lists. Preserve focus and phone targets. | `src/remote/autonomy.test.ts`, `src/remote/autonomy-source.test.ts`, `src/remote/projection.test.ts`, `src/remote/ui/composer-action.test.ts`, `src/remote/ui/command-palette-model.test.ts`, `verify/composer-controls.integration.test.ts` |
| W90 | approved | Keep-awake state and diagnostics belong in Settings → Machine (W59), not in the top row. The command palette and Settings MUST share the settled machine state. | `verify/review-box.integration.test.ts`, `verify/settings-machine.integration.test.ts` |
| W91 | approved | Review list failures MUST remain visible with Retry, preserving resident items and answer drafts. Review changes in any family member MUST invalidate the selected family's list through the connector's coalesced Session-list invalidation, including changes made by another client; NEVER substitute a child event's sequence for the selected Session's watermark. | `test/remote-session.test.ts`, `verify/review-box.integration.test.ts` |
| W92 | approved | The Team Shell tab MUST show only the selected root family's shells, grouped under their owning Session using the existing owner heading, status mark, and mono title treatments; an unknown-owner group MUST NOT appear. A shell owned by a completed child or deeper descendant MUST appear under that member, labelled from the owner identity the backend reports when its task row is not in the loaded page. List commands MUST be previews of at most 256 characters, ending in `…` when shortened; a row-count or response-size limit MUST show a qualified list notice. Opening a shell MUST read its complete command on demand with its output page; the shell output section MUST show that exact command unaltered in its own labelled mono block (`.team-view__command`, sunken surface, wrapped anywhere) separate from status and elapsed labels. An opened shell MUST retain its verified identity and catch final output after leaving the live list. Successful kill MUST remove the row, not retain a `killed` row; ID-free inventory invalidations MUST refresh the selected root's authorized family shell list even without a running-status transition. A failed read MUST retain the previous page and visible error, pause automatic polling, and offer `Retry output` using the existing Team button treatment; only an explicit read MAY resume polling. Team and Conversation polling MUST follow the shell's running and terminal status, independently of tool-call settlement, until all reported bytes have been read. Captured output MUST retain only the bounded 256 KiB tail in memory. | `src/remote/ui/team-model.test.ts`, `src/remote/projection.test.ts`, `test/remote-team.test.ts`, `verify/team.integration.test.ts` |
| W93 | approved | Usage MUST show a **Model incidents** section after Breakdown and before the cost note, for the connected backend's retained fallbacks and guardrail escalations/rejections, independent of every other Usage panel. Use the named Incident grouping toggle (`Model`, `Agent`) and Incident range group (`7 days`, `30 days`, `All retained` default, `Custom UTC` with From inclusive and To exclusive dates in the existing field treatment). Show a table of 25 groups per page with `Showing a–b of N groups`, Previous/Next, and exact digit-grouped Fallbacks, Escalated, Rejected, Total, and the last incident as exact `YYYY-MM-DD HH:MM:SS UTC` inside a `time` element; never abbreviate counts or show an absent time as zero. Reuse usage table, toggle, state label, pagination, and message treatments; below 768px each row becomes one labelled card that wraps without horizontal overflow. Loading uses the shared placeholder; empty says `No model incidents in this period.`; an older connector says `Update YCoding on this machine to see model incidents.` without Retry; a failed read shows an alert with Retry and keeps the previous page. | `src/remote/ui/model-incident-model.test.ts`, `verify/incident-usage.integration.test.ts` |
| W94 | approved | Each incident group MUST expose a **Details** button named with its model and agent, with `aria-expanded`, `aria-controls`, and `--yc-hit-min` height, that opens an inline panel below the table (no overlay). The panel lists the 20 newest incidents for that model (and agent in Agent grouping) with the kind word, exact UTC time, category, rule IDs, agent, variant, profile, fallback target, and decider, and shows the model's exact guidance text in a wrapped mono block with an indicator reading `Guidance enabled` or `Guidance disabled` in words (never color alone), taken from the verified Session Location when provided and otherwise the backend default. **Clear guidance** MUST open the shared confirm dialog (`.overlay--confirm`, W80) naming the model, stating that it clears the model's guidance for every agent and Session on this backend and that incident counts are kept; Cancel and Escape return focus to the opener. A pending clear shows `Clearing…` and disables repeats; a failure stays in the dialog as an alert and can be retried; success closes it, announces `Guidance cleared for <model>.` in a status line, shows `Cleared <UTC time>`, and leaves every count unchanged. Detail read failures show an alert with Retry per read. | `src/remote/ui/model-incident-model.test.ts`, `verify/incident-usage.integration.test.ts` |
| W95 | approved | A pending **Restart recovery** item MUST render in Team Review as one existing request card (`.request--review`) headed `Restart recovery`, with the child attribution button, the reason `The service restarted while this subagent was working`, and an explanation that the listed tool calls may or may not have finished so their results are unknown. Show each uncertain tool as its own body line of escaped mono identifiers (tool name, call ID, message ID), never as markup. The card MUST offer only **Continue** (primary) and **Stop** (secondary) as authorized typed client decisions with the existing button treatments, and no dismiss, approval, or text field; the subagent waits for the choice, and Stop states that Continue remains available from Team. Sending disables both controls, an unconfirmed or refused outcome stays on the card as an alert and is never replayed automatically, and a settled item leaves the panel. In Team, a task carrying a stopped recovery MUST read `stopped` and show one **Continue** control in the existing answer-button treatment that submits the same authorized recovery decision once, shows `Continuing…` while in flight, and reports a refused or unconfirmed outcome as the Team alert without replay; the control disappears when the refreshed task no longer carries the stopped recovery. A waiting subagent question marked deferred MUST read `This question is waiting in Review.` instead of offering the Team or Subagent-bar answer form. A `resumed` subagent notification MUST be read as its own outcome (`Subagent <title> resumed.`), never dropped or shown as another outcome. | `src/remote/projection.test.ts`, `src/remote/ui/team-model.test.ts`, `test/remote-session.test.ts`, `test/remote-team.test.ts`, `verify/restart-recovery.integration.test.ts` |
| W96 | approved | A Session whose only attention reason is a lost background-work result MUST show the exact label `Background result lost` in the existing attention tone: the first Session-row and Session-list state word, ahead of Running, and the carousel card status with the attention ink and dot. It MUST NOT read Waiting for you, Failed, or any question or approval wording; MUST NOT draw the Session attention dot, the navigation attention dot, or the `waiting for your decision` navigation labels; MUST NOT match the Waiting filter, join the waiting group, or outrank a Session that is actually waiting; and a running Session with a lost result keeps the Running state but leads with the loss label. A permission, question, or review takes precedence, so the status reports that Session as waiting, not lost. Loss follows the latest status: a live status frame, status read, or Session list status snapshot that omits the Session removes the label, and a reconnect discards the loss flag until the new connection reports it, so a fresh status re-reports loss that persists. A System alert for a lost result titles `YCoding — background result lost` with the body `<subject> has a lost background-work result. Open it to review.`; generic, in-app, and overflow attention copy for an unspecified need says needs attention, and only an explicit permission, question, or review need says waiting. | `verify/remote-navigation.integration.test.ts`, `test/remote-activity-order.test.ts`, `src/remote/view-model.test.ts`, `src/remote/ui/remote-redesign.test.ts`, `src/remote/notifications.test.ts` |
| W97 | approved | The Machine section MUST list every owned active machine, online or offline, plus the selected machine when revoked, as one vertical `.machine-row` list (`role="list"`, accessible name Machines) of `.machine-row__item` cards, with no dropdown, listbox, or separate rename panel. Each row MUST fill the section's inner track and keep its name, state, and action reachable with only Settings' vertical scrolling, including at 320px and 390px in both themes. The list MUST NEVER clip a neighboring machine or widen the page. A card shows a status dot with Online, Offline, or Revoked words, the displayed name, a secondary hostname line whenever the name is an alias or the name is being edited, and one Connect button. Connect is enabled only for an active, online machine that is not current and while no name is being edited; the current machine reads Connected with an `accent-ink` border on `accent-tonal` and `aria-current`, an ineligible one reads its state, and neither connects. Names and hostnames render as literal text, one line with ellipsis, with the hostname in an owned tooltip. Double-clicking an active machine's name or activating its `Edit name of <name>` icon button swaps only that name for an inline field (maximum 48 characters, trimmed; empty or the hostname clears the alias) with visible Save and Cancel buttons; Enter saves, Escape cancels, focus returns to the edit icon, only one card edits at a time, and a card keeps its DOM node across alias saves and store updates. Saving disables the form, says Saving, and preserves the reported name until confirmed; a failure retains the draft and appears beside the field with the existing `.field__hint` alert treatment. Every control is at least 44px. Revoked machines stay in Settings → Devices and a polite note counts them; when no machine is online the note reads No machines online. The section states the account-shared persistence scope beside the row. | `verify/machine-row.integration.test.ts`, `verify/device-picker.integration.test.ts`, `verify/remote-shell-layout.integration.test.ts` |
| W98 | approved | Projects MUST list at `/remote/projects` through the Projects destination. Each Project has one Master and up to 64 members. Open Master conversation MUST open the recorded Master on the ordinary Session route. The Master chat MUST retain the real transcript and composer, with Sessions and Settings behind the Project control (W122). Pin and badge the Master first, preserve member order, give every card its own Open session action, and restrict Remove and Delete… to members. Show reported live-state words, pending summaries, active driver titles, Active/Paused with reported pause reasons, member-only concurrency, and freshness. A failed refresh with last-good data changes the existing freshness text to the warning ink, while its cause and time remain accessible through a focusable or touch-operable detail; keep role and Active/Paused state distinct and do not add a duplicate warning or change connection state. The activity sparkline MUST label the last-activity histogram honestly, not claim event counts. Create MUST accept an existing eligible root Session or create one in a typed absolute (POSIX, drive or UNC) or ~ directory sent unchanged, with known directories as optional quick choices. Settings MUST edit name, Master, membership, concurrency, delegated narrowing and client notification preferences. Changing Master MUST retain the previous Master as a member. Add MUST attach a running root Session from any directory without restarting it through `coordination.attach`, naming that effect in the dialog; a new Session's folder text MUST state that a Git repository is not required. Remove MUST detach through `coordination.detach`, never a member-list update, and MUST retain the Session; Delete Session MUST confirm history deletion; Delete project MUST confirm that all Sessions keep running and keep their histories. Mutations MUST send once with the opened revision, retain refusal reasons and reread unknown outcomes without replaying them. Loading, empty, unavailable and error states MUST name their condition and recovery. Never render lifecycle, receipt, claim, queue-capacity or budget controls. | `src/remote/coordination.test.ts`, `src/remote/queries.test.ts`, `verify/projects.integration.test.ts` |
| W99 | approved | Project Settings MUST offer external notification scopes `All sessions (default)`, `All masters` and `Selected masters` (up to 128 verified Master Sessions), plus question, permission, review, failure and completion categories. Keep the stored/wire scope `coordinators` and `coordinationFilter` names. An absent category set means all; an empty set mutes external alerts. Filter only System alerts and closed-app push, never in-app notices, pending controls or Session-less alerts. Withhold restricted delivery while the Master list is unavailable and say so. Store the filter per browser and report push update, absent subscription or failure. Settings → Notifications MUST link to Projects. | `src/remote/coordination.test.ts`, `src/remote/push.test.ts`, `test/remote-notifications.test.ts`, `verify/projects.integration.test.ts` |
| W100 | approved | A user-role input recorded with coordination provenance (`inputOrigin: "coordination"`) is the person's own first-person instruction channel and MUST render through the same user-message presentation as typed input: no Coordinator, Master, delegated or on-behalf wording, badge, persona or alignment, and never the originating Session's ID or title. Its provenance metadata is audit data only: the web view model MUST NOT carry it into presentation, receipts, ordering or any control, and its text MUST NOT settle, approve or answer a pending permission, guardrail review or question. | `src/remote/projection.test.ts`, `verify/projects.integration.test.ts` |
| W101 | approved | Type MUST use the documented family, size/leading pairs, weights and tracking; radii and durations MUST use their semantic roles at each component owner. Public controls, index links and navigation use the component-specific shapes in W109; remote rows use W103, requests use W116 and the composer uses W14. Source-defined companion geometry is documented under Layout, Typography and W113. Layout switches MUST use the declared breakpoint steps, the phone-layout predicate and its coarse-landscape refinement `(max-height: 599px) and (pointer: coarse) and (orientation: landscape)`. Companion docking, composer caps and visual-viewport ownership MUST agree on the 1280px wide step. The Team inline-size container adapts accounting slots to its actual panel. Do not introduce arbitrary width tiers or container queries in shared surface stylesheets. | `src/styles/tokens.test.ts`, `src/styles/composition.test.ts` |
| W102 | approved | Web surfaces MUST NOT import source-only scaffolding: cursor roles stay with the shared foundation (W25), scrollbars stay with W23, visually hidden text uses `.visually-hidden`, stacking uses `--yc-z-*`, and simulation labels and review chrome stay out. New transitions and animations that do not consume the `--yc-motion-*` tokens (W111) MUST run only inside `@media (prefers-reduced-motion: no-preference)`; those that do are governed by the global token mapping in `tokens.css` and MUST NOT add a per-component `prefers-reduced-motion` block. The production reduced-motion model (travel removed, state preserved) stays, and a blanket `animation: none` or `transition: none !important` kill MUST NOT be added. | `src/styles/cursors.test.ts`, `src/styles/composition.test.ts`, `src/styles/tokens.test.ts`, `verify/overlay-motion.integration.test.ts`, `verify/scrollbar.integration.test.ts` |
| W103 | approved | Session, Settings and Usage records MUST remain open rows separated by whitespace, with semantic hover, focus and current states. Each Settings section MUST be an open group on the page plane with no frame, fill or inset; the `--yc-space-8` gap between sections and the section heading separate it (R12). The Machine cards keep their distinct W97 selection/edit contract. Projects MUST use open Master-first sections without enclosing decorative project frames. Content MUST determine row height, with the existing dense minimum on fine pointers and 44px minimum on coarse pointers and below 768px. Session rail names MUST wrap within measured rows and share a minimum height and end edge; keyed windowing and measured sizes under W17 remain binding. | `src/remote/ui/virtual-rows.test.ts`, `src/remote/ui/settings-layout.test.ts`, `verify/remote-inventory-feed.integration.test.ts`, `verify/projects.integration.test.ts`, `verify/remote-polish.integration.test.ts` |
| W104 | approved | Each assistant turn MUST open with the Y mark, agent, model, effort and response metadata, never an ordinal. Focus user input MUST sit inside a bounded right-aligned bubble with accessible user attribution, no visible author badge or badge inset and an accent edge (W41). Dot authorship remains distinct (W124, W129). Standalone chat bubbles outside the Focus spine keep the bounded capsule. Place the delivery receipt below it. Use normal ink for prose and contrast-checked accents for Markdown headings, links and code. Style annotations as tonal disclosures in the reading column; preserve streaming nodes, virtualizer anchors, W53 card placement and W84. An expanded shell tool card MUST keep its disclosure body, command, results and captured output within the header's inline edges. Long lines MUST stay selectable and scroll within their output blocks without widening the transcript. Session totals and costs MUST NOT render beside messages. | `src/remote/ui/transcript-layout.test.ts`, `src/remote/ui/transcript-rows.test.ts`, `verify/transcript.integration.test.ts`, `verify/conversation-reading.integration.test.ts`, `verify/transcript-stability.integration.test.ts`, `verify/remote-tool-output.integration.test.ts` |
| W105 | approved | Figures in Usage and summary values in Settings MUST be typographic figures: `--yc-font-sans` at an existing `--yc-size-*` step with tabular numerals, labels in uppercase at `--yc-tracking-wide`, and compact metadata in `--yc-font-mono`. Conversation gets no header statistics block, and no figure is derived, estimated or zero-filled beyond W83, W84 and W86. | `src/styles/tokens.test.ts`, `src/remote/ui/usage-layout.test.ts`, `verify/usage-overview.integration.test.ts` |
| W106 | approved | Sign-in and invitation MUST center their existing narrow form composition horizontally and vertically in the available page below the wordmark/theme bar, with natural scrolling when content exceeds the available height. From 768px set the column on one sheet (`plane-sheet`, `radius-sheet`, `elevation-sheet`) under a Geist Pixel Square title, unframed below 768px. Errors read as danger text with the alert icon and alert semantics; Google and access-key controls, loading, invitation validation and the once-only key reveal MUST retain their actual states and operations. Source error examples are separate states, NEVER simultaneous invented errors or account facts. | `verify/invite.integration.test.ts`, `verify/remote-fidelity.integration.test.ts` |
| W107 | approved | Notice and consent strips MUST present as tonal strips: a tone-soft fill, a leading tone icon or dot, `--yc-radius-card`, inset by `--yc-gutter`, with no inline-start bar and no rule. A strip exists only while it has something to say; W77 consent text and actions and the W56 popup rule are unchanged. | `src/remote/ui/remote-redesign.test.ts`, `verify/remote-shell-layout.integration.test.ts` |
| W108 | approved | The remote workspace MUST NOT add source-only elements that have no production owner: a Remote help panel, a machine picker in the Sessions header, Running-and-recent pager dots (the carousel pager is the W40 group), an Office floor drawn as SVG (the Phaser canvas stays and only the surrounding chrome is restyled), a textarea for the access key, success toasts (W56), simulation-only actions, a consolidated workspace-tools menu, a transcript tool-cluster wrapper, or the prototype's surface, viewport, theme and motion switchers. | `verify/office.integration.test.ts`, `verify/notifications.integration.test.ts`, `verify/remote-fidelity.integration.test.ts` |
| W109 | approved | Public routes MUST use one public header with its `1px solid var(--yc-line-subtle)` boundary, 56px height and 1440px outer track; documentation and changelog search belongs to that header, NEVER a second full-width search band. Article navigation and changelog filters MUST remain in their content/rail owners, with content-sized mobile sheets and focus return. Capability entries sit on paper sheets with currentColor icons on a tonal inset, and trust entries retain their tonal strip. The header brand is the Geist Pixel Square `YCoding` wordmark with a single Y mark and no diamond. The workspace link is the primary action; changelog change kinds (`ADDED`, `CHANGED`, `FIXED`) read as coloured mono text, never chips (root R16). Public `.button`, `.input`, `.select`, `.textarea`, index links and code controls use `--yc-radius-control`; article code uses `--yc-radius-card`. Global public navigation MUST use open text links with transparent fills and zero radius; its current state uses cobalt ink, an underline and semibold weight, while routes, aria-current, visible focus and 44px targets remain intact. Keep header contrast in both themes. Shared buttons, fields, custom-select triggers, documentation navigation controls and header search MUST use `--yc-radius-control`. Index topic groups stay open, with icon-led paper links in two columns from 640px and a separate navigation rail from 1024px. Installation jumps to the documented methods and groups the three real steps as sheets. Articles end with adjacent topic links. Search highlights literal matches, reports the count and suggests real pages on a miss. Release filters use a filled current action, a result count and a reset on an empty result. From 1024px changelog releases use two tracks: version and change sheet. Below that they stack. The 404 recovery MUST be an open centered composition with a display-scale heading and genuine documentation, home and workspace links, without a card frame or synthetic diagnostics. Keep registry/release content canonical and prevent horizontal page overflow at 320px. | `verify/public-fidelity.integration.test.ts`, `verify/docs-layout.integration.test.ts`, `verify/light-office.integration.test.ts` |
| W110 | approved | The translucent public site header MUST use a 94% mix of `--yc-plane-canvas` with a 12px backdrop blur, so `--yc-ink-secondary` labels keep 4.5:1 over the worst-case backdrop in both themes, and MUST fall back to the opaque plane under `prefers-reduced-transparency: reduce`, `forced-colors: active`, or where `backdrop-filter` is unsupported. The header and toasts keep the `--yc-z-*` order. | `src/styles/contrast.test.ts`, `src/remote/ui/remote-redesign.test.ts`, `src/styles/composition.test.ts`, `verify/remote-shell-layout.integration.test.ts`, `verify/public-fidelity.integration.test.ts` |
| W111 | approved | Every collapse or expand MUST animate its height (a `grid-template-rows` `0fr`↔`1fr` track) and opacity together, so content below slides with it; the shared `Collapsible` (`src/ui/collapsible.tsx`, `.collapsible` in `base.css`) is the one disclosure primitive and `.motion-enter` the one entrance. Their timing MUST use only the `--yc-motion-*` tokens defined once in `tokens.css`: `--yc-motion-spatial-dur` (220ms, height and position), `--yc-motion-effect-dur` (140ms, opacity and colour crossfades and exits) and `--yc-motion-ease`. Under `prefers-reduced-motion: reduce` that one mapping makes spatial motion instant (0s) and keeps crossfades at `--yc-dur-instant` (80ms, at most 150ms); consumers declare no reduced-motion block of their own. A closed `Collapsible` is `inert` and `aria-hidden`, its content mounts on first open, and its clip keeps focus rings visible. A collapse or expand MUST NOT jump the transcript scroll position, and the scroll anchor MUST stay stable when content above it expands. | `src/styles/tokens.test.ts`, `src/styles/composition.test.ts`, `src/styles/design-md.test.ts`, `src/ui/collapsible.test.tsx`, `verify/motion-collapsible.integration.test.ts` |
| W112 | approved | The selected machine's name MUST appear in Settings → Machine as one `.defs__row` with the `Selected machine` key and the displayed name (the account alias when set, else the connection label while no machine is selected) above the W97 machine row; the workspace rail carries no machine footer. Switching machines stays with the machine row's Connect button (W97). | `verify/settings-machine.integration.test.ts`, `verify/machine-row.integration.test.ts` |
| W113 | approved | Activity, Running, Changes and Context MUST share the Signal companion sheet: a compact `plane-chrome` header and tab strip, Geist Pixel Square hierarchy, plain actions, hairline-separated open rows and aligned tabular metadata, without nested card frames. On non-phone layouts the Session companion MUST float as a sheet over the right of the workspace, inset `space-6` below the top row and `gutter` from the right edge and ending clear of the status footer, leaving the transcript, header, and composer geometry unchanged. The overlay body uses the navigation layer, an opaque `plane-sheet` surface, a `line-divider` boundary, `radius-sheet` corners, and floating elevation. It is at most 448px wide (380px for Activity) and at most half the viewport. Phone layouts keep a separate row below the conversation. Expanded Team uses its separate 320px selected-child inspector. The master summary, direct children and blockers precede the Swarm execution board. Those rows keep their content height when the inspector opens, and the inspector scrolls independently. Header title, policy controls and close MUST fit without wrapping or overflow at wide widths. The approval word shows the full mode name and includes the Approval prefix in its accessible name. These are compositional values, not additional width steps. | `src/styles/tokens.test.ts`, `src/styles/design-md.test.ts`, `verify/shell-polish.integration.test.ts`, `verify/workspace-shell.integration.test.ts` |
| W157 | approved | Focus only: Changes MUST open the right inspector on Changes. A `plane-chrome` tab strip orders Activity, Review with reported queue count, Running only for reported execution, Changes and Context. Use a cobalt underline and stronger ink. At 320px of allocated inspector width use two 32px rows split before Changes; at 440px use one 40px row. Use `hit-min` on touch, `space-3` insets, `plane-sheet` rows with `line-divider` edges, `plane-recess` wells, app text, mono section labels and aligned figures. Preserve width, selection, focus and resident evidence through live updates; return Running to Activity when execution ends. Show scoped decisions, inline captured patches, recorded checks and history, window estimates separate from reported usage, and explicit loading, unavailable, stale, empty and failure states. Keep actions keyboard reachable and motion under W111. | `src/remote/ui/atelier-views.test.tsx`, `verify/focus-inspector.integration.test.ts` |
| W114 | approved | Session activity MUST render once at the live tail inside `.transcript-navigation`, above the composer and aligned with the conversation column. A running Session shows the `Working` label, shimmering in the glow hues (root R24), and concise Thinking, Writing, or Running tool text derived from its current execution. An in-flight send may show Sending. Pending inputs alone MUST NOT imply execution. Idle Sessions and Sessions with a docked pending decision (W116) carry no activity or awaiting-input cue. Disconnected, Reconnecting, and provider errors not already shown on the last assistant retain their explicit status treatment. The composer and its bottom-left dock MUST NOT carry a transient status label. Queued inputs retain their Queued receipt (W56). The shimmer and the typing mark remain still under reduced motion, explicit motion off or Animations off. | `src/remote/transcript-activity.test.ts`, `src/remote/ui/transcript-activity.test.ts`, `src/remote/ui/status-bar.test.ts` |
| W115 | approved | A user prompt's image attachments MUST render as thumbnails inside its bubble, in attachment order, after its text. `[Image N]` tokens that refer to an attached image MUST be removed from the shown text, tokens without a matching image stay as written, an image-only prompt shows a bubble with only its thumbnails, and non-image attachments stay file chips below the bubble. The stored message text MUST NOT change. Each thumbnail opens the lightbox dialog named after the file (W128). | `src/remote/view-model.test.ts`, `verify/transcript-polish.integration.test.ts` |
| W116 | approved | Permission, guardrail, question, Form, subagent-question and restart-recovery cards MUST be one lean decision surface with no hard, ordinary or danger-outlined variant. Ordinary deferred reviews MUST stay counted and explicitly selectable in Review without opening an editor, claiming focus or displacing the draft. Only a current Defer-off policy permits automatic presentation of these reviews. Clear stale open and collapsed docks on policy or scope changes. Live requests and restart recovery remain eligible. Every automatically eligible request in the viewed Session's family (permission asks, guardrail reviews including child-raised, Questions, Forms, subagent questions, open review-box items and restart recovery) MUST dock immediately in `#pending-requests` with no awaiting-input cue, no list or dialog to pick from first, and never stuck syncing while connected. With multiple eligible requests, dock the oldest first with `1 of N` in the header; settling it docks the next one immediately. Escape collapses the dock in place to `<Kind> pending · Enter to review` without answering, preserving the composer draft; Enter or clicking that row reopens it. Header text names the kind and what is asked: `Guardrail · <rule id>`, `Permission · <tool>`, `Question · choose one`, `Question · choose any`, `Question · free text`, `Form · field <n> of <N>`, `Subagent question · free text`, or `Restart recovery`. Sections (header, fields, notes, options/input, footer) are separated by `--yc-space-3` whitespace rather than rules or frames, with no `Impact`, `Details`, `Choice`, or `Options` section labels. Facts render as a `.request__fields` definition list whose labels form one aligned `max-content` column (`--yc-ink-secondary`) and whose values hang-indent in the second column: Guardrail rows `Reason`, `Rule`, `Operation`, `Command` (or `Resources`); Permission rows `Action`, `Resources`, `Always` (for example `python *`). Permission and guardrail actions MUST come from the shared `DecisionActions` component in conversation and Team Review in order `Deny`, `Allow once`, `Allow for this Session` (the third offered for every guardrail review and for permissions with a save scope). Decision actions retain their bracketed key labels (`[y]`, `[n]`) with a cobalt Allow once button, an outlined Deny action and a separate scoped grant when offered; choice options hide native boxes and render as numbered rows on hairline dividers, so the cobalt inset bar (`--yc-accent-graphic`) and the `:focus-visible` ring mark selection. Guardrail `Cancel` and `Retry` lead the footer in `.request__recovery`. Question and Form cards keep `Send answer` and `Cancel` (Team Review: `Submit` and `Dismiss`), and restart recovery keeps `Continue` and `Stop`. A resolved card leaves cleanly before unmounting. | `src/remote/ui/remote-redesign.test.ts`, `src/remote/ui/conversation-folio.test.tsx`, `src/remote/ui/transcript-layout.test.ts`, `src/remote/decision-dock.test.ts`, `verify/shell-polish.integration.test.ts` |
| W117 | approved | Shared Modal and phone agent/model/profile, selector, command and subagent-details sheets MUST remain content-sized within the visual viewport. A downward touch swipe originating on the handle/header MUST dismiss through the same owner as scrim tap, named Close and Escape, without changing staged selection, drafts, cancellation, focus containment/return or uncertain-mutation semantics. Sheet bodies MUST contain overscroll, rows MUST remain at least 44px on coarse pointers, and reduced motion MUST remove travel and exits. Horizontal code, diff and table regions MUST keep native momentum and `overscroll-behavior-x: contain`. Settings Machine MUST use the vertical list in W97, not a snapping region. Page content MUST NOT overflow horizontally from 320px through 1440px. | `verify/mobile-native.integration.test.ts`, `verify/custom-select-fullscreen.integration.test.ts`, `verify/composer-controls.integration.test.ts` |
| W118 | approved | Phone project, member and workspace inspection MUST open a detail view or sheet with explicit Back/Close and restore the retained list's scroll and focus. A selected inspector MUST NOT sit below stacked desktop columns. Open Master conversation and Open session MUST retain their genuine Session navigation; inspection creates no Session or mutation. Usage and Settings MUST retain readable stacked content, provider legend, viewport-bounded quota details and the notification switch matrix at 320px and 390×844, with every genuine control, reported value and state reachable. | `verify/mobile-native.integration.test.ts`, `verify/projects.integration.test.ts`, `verify/usage-page.integration.test.ts` |
| W119 | approved | Phone/coarse-pointer editable text fields, composer and search MUST use at least the existing 16px `--yc-size-md` input size. Visual-viewport resize/offset tracking, `100dvh`, safe-area and keyboard ownership under W81 MUST keep the composer and sheets visible without discarding drafts, hiding capabilities or fabricating viewport state. Streaming MUST preserve deliberate touch scroll-away under W54. | `verify/mobile-native.integration.test.ts`, `src/ui/visual-viewport.test.ts`, `verify/conversation-reading.integration.test.ts` |
| W120 | implemented | Expanded Team MUST discover each selected child's children through bounded `session.subagent.list` reads addressed to that child, with explicit pagination, retryable read failures and no inferred empty success. Descendants MUST remain inspectable to deeper levels with parent navigation, without joining the attached root's direct Team or gaining its answer, cancel, pin or review controls. Open child Session MUST select the discovered Session through the normal Session owner, retaining its actual parent, sibling Team and managed-child read-only state. Connection, family and selection fences, native owner checks and typed confirmations MUST remain intact. | `src/remote/queries.test.ts`, `test/remote-team.test.ts`, `verify/workspace-rail-team.integration.test.ts` |
| W121 | implemented | Web controls MUST retain the 12px text floor and authored link, icon and scrolling affordances. Native control tooltips MUST use the shared owned hover/focus tooltip. A tooltip inside an open native dialog MUST remain in that dialog's top layer, remain hoverable, and retain the trigger's accessible description and focus. Escape MUST dismiss an open tooltip without dismissing its enclosing dialog or immediately reopening within the same hovered or focused trigger; with no tooltip open, normal dialog Escape MUST remain unchanged. | `src/styles/typography.test.ts`, `src/styles/composition.test.ts`, `verify/workspace-rail-team.integration.test.ts`, `verify/scrollbar.integration.test.ts` |
| W122 | approved | A Session with reported Project membership MUST show a compact, named Project users icon in the Session toolbar. Project identity, navigation, role, status, and the Sessions and Settings panel are hidden by default and open together from that control, as a trailing overlay from 1024px and a focus-contained sheet below. The trailing overlay MUST stop above the Session status footer. Its header MUST place Close beside the title, keep status and freshness together, and group navigation and refresh actions on their own row. The standalone coordination action MUST show its label. Opening and dismissing MUST leave the chat and draft geometry unchanged; Escape returns focus to the Project control. Common secondary actions use named shared line icons with tooltips. Primary, destructive and typed decision actions retain labels. | `verify/projects.integration.test.ts`, `verify/mobile-native.integration.test.ts` |
| W123 | approved | Model, profile and speed views share a sheet with Geist Pixel Square headings, aligned open rows and tonal selection. Effort uses a slim rail with a glowing thumb in the effort color, an emphasized selected label and a full hit target. Thumb and fill MUST move together between stops, follow a drag directly and settle without travel under reduced motion. The status footer model control and the model switch within Effort/Profile settings MUST open the same Choose model list. Keep model settings reachable, with a named back action where the list replaces settings and one named close action. Focus the search on entry; ArrowDown and ArrowUp move the active result and Enter in the search chooses it. Escape or selection MUST restore focus to the invoking control; the explicit Close action dismisses the picker and restores the model control. Retain the anchored desktop popover and content-sized phone sheet (W42, W69). The header, search (including its visible focus ring), and compact Recent and provider groups MUST fit without horizontal scrolling, including long provider, profile and model names or IDs. Retain full accessible labels and selection state. Only the bounded result list scrolls vertically. Searching, backing out and dismissing MUST preserve the draft and model settings and MUST NOT submit any changes. | `verify/model-replay.integration.test.ts`, `verify/model-picker-width.integration.test.ts` |
| W124 | implemented | Genuine Dot-originated steer prompts (`kind: "synthetic"` outside internal envelopes, system/review/instruction/history/peer/audit metadata and notices) MUST render with the same right-aligned `--yc-accent-tonal` prompt capsule as user prompts (W104), displaying cleaned user-facing steer text with transport markup stripped while keeping `transcript-message--synthetic` class, `Dot steer prompt` accessible labeling and a `Dot steer` receipt rather than human authorship claims. When steer text is empty or contains only transport markup, NEVER invent text or render an empty bubble. Keep non-steer synthetic notices, `Dots.peer`, `Goal · steer` and side-chat history snapshots unchanged. | `src/remote/projection.test.ts`, `src/remote/view-model.test.ts`, `src/remote/ui/conversation-folio.test.tsx`, `verify/transcript.integration.test.ts` |
| W125 | approved | A Session with admitted, unpromoted queued user input MUST show one compact pending tray directly above the composer field and no tray when there is none. Only real user-authored queued messages count; steer prompts (which promote at the next step boundary and keep their transcript receipt), synthetic, system, compaction, notification and unadmitted optimistic rows are NEVER listed. The collapsed tray shows a stacked edge, the count and a one-line preview of the first message; the expanded tray lists every message in order. Fitting text appears in full, and overflowing text ends in two ASCII dots. Each row reserves space for the Steer now and Delete icon buttons that call the Session's pending operations and then re-read the list; Steer now moves the message out of the tray into the transcript flow; a stale input shows the short status note "That input is no longer pending." and the list refreshes. The tray uses `--yc-plane-sheet`, `--yc-line-subtle` and `--yc-radius-card`. | `src/remote/pending-tray.test.ts`, `test/remote-session.test.ts`, `verify/composer-fixes.integration.test.ts` |
| W126 | approved | An owned, unread sent message MUST offer Delete under Message actions. Read and non-owned messages MUST NOT offer a new Delete menu. If consumption happens while the menu is open, the server MUST refuse the Delete request and the refusal MUST appear beside the unchanged message. | `verify/composer-fixes.integration.test.ts` |
| W127 | approved | Every user, assistant and agent message body MUST render through the shared Markdown component. A fenced code block MUST render as a `transcript-md__code` card on `--yc-plane-recess` with a `--yc-plane-hover` header holding the `code` icon and language label (Markdown, TypeScript, JavaScript, Rust, Python, JSON, Bash, or Code) and the Wrap lines toggle (`aria-pressed`) and Copy code button (Copied with a check). Syntax spans MUST use the `--yc-code-*` roles at 4.5:1 or better on the recess and hover planes in every theme; the span text MUST equal the raw code. Raw HTML stays inert text and unsafe links are dropped. | `src/remote/ui/markdown.test.ts`, `src/remote/ui/code-highlight.test.ts`, `src/styles/contrast.test.ts`, `verify/composer-fixes.integration.test.ts` |
| W128 | implemented | A sent image thumbnail MUST be a button labeled `Open image <name>` that opens one modal `dialog` named `Image: <name>`. The dialog shows the full image at natural size up to 96% of the viewport (full screen below 768px) with `object-fit: contain`, never cropped. Close, a backdrop click and Escape MUST close it and return focus to the thumbnail that opened it, and reopening MUST work after every way of closing. | `verify/transcript-polish.integration.test.ts` |
| W129 | implemented | A user prompt admitted from Dots native input (`metadata.dotsInput.origin` is `dots-native`) MUST carry the 20px ChatGPT origin badge on its bubble's top-leading corner. When its delivery is `steer`, and on every genuine synthetic Dot steer (W124), a `Steer` marker MUST sit 4px after the badge on the same center line: 600 `--yc-size-2xs` mono `--yc-ink` plain text on a 20px line with no fill or border (root R16), without a `title`. Queued Dot input shows the badge only. Ordinary prompts and any other `dotsInput.origin` show neither. | `verify/dot-steer-marker.integration.test.ts`, `src/remote/projection.test.ts` |
| W130 | implemented | A pending guardrail card MUST show `Waiting <age>` from the request's `created` time, refreshed at least every 15 seconds, and a `Stale` label in semibold `--yc-warning-ink` once the wait reaches `Guardrail.staleAfterMs` (15 minutes). A request without `created`, as older backends send, MUST render with its reason, IDs and actions and no age or `Stale` label. The note line MUST name both the owning Session and the request ID. A `Review recovery` group with `Cancel` (secondary) and `Retry` (ghost) MUST lead the card footer, with the decision actions at its end; both send the Session-scoped `session.guardrail.cancel` or `session.guardrail.retry` mutation once and are disabled while a decision for the card is pending. Retry re-presents the same pending review: it reaches only `session.guardrail.retry`, never the reply operation, never approves, rejects or settles the review and never runs its command; the card stays pending with its waiting age unchanged and no did-not-run or approval notice. A `guardrail.cancelled` event MUST drop the card whether or not it carries a reason and add a transcript notice that the review was cancelled, or expired, and that the action did not run; a request the backend no longer lists drops on the next request list read, including after reconnect. | `verify/guardrail-family.integration.test.ts`, `src/remote/guardrail-wait.test.ts`, `src/remote/projection.test.ts` |
| W131 | approved | The work shell MUST mark current destinations with a leading inset and labeled selected state, without changing hit boxes, navigation, or focus. Alternate schemes retain their own token values. | `src/styles/design-md.test.ts`, `src/styles/contrast.test.ts`, `verify/composer-fixes.integration.test.ts` |
| W132 | approved | The Session rail MUST group reported Project membership by Project ID, live status and environment within the selected machine. Unknown Project and environment data remain unreported. Group labels never establish identity, and Session selection stays tied to the selected machine and Session. | `src/remote/ui/shell-model.test.ts`, `verify/composer-controls.integration.test.ts` |
| W133 | implemented | An MCP App MUST come from the exact completed tool call in the selected shared Session. Render static HTML or interactive SEP-1865 MCP Apps in an opaque sandbox (`sandbox="allow-scripts"`, no `allow-same-origin`) with strict CSP and permissions derived from `_meta.ui`, routing `tools/call`, `resources/read`, and `ui/message` through the Session bridge. Keep the original text available when the app cannot load. The Session companion uses the same host and clears it when the selected Session or connection changes. | `verify/mcp-app.integration.test.ts` |
| W134 | implemented | Swarm Board sections MUST be independently collapsible from named, keyboard-operable headings with counts. Project coordination MUST read the Swarm Board on demand for the current device and Project. The Session companion MUST load its Project's Board before showing the Swarm monitor and MUST identify loading or an unavailable Board without inventing a hierarchy. An update on the selected Master's Session stream MUST refresh that Board even if it omits the Master ID or repeats the revision. Board actions MUST open the named Session without settling a request. | `verify/projects.integration.test.ts`, `test/remote-swarm-execution.test.tsx` |
| W135 | approved | A Cue & Recall entry MUST render in the transcript as one `.transcript-notice.transcript-recall` disclosure at its chronological place, built only from the native recall record. The toggle button (`aria-expanded`, `aria-controls`, 44px minimum height) shows the `reset` icon (`undo` for restoration after compaction or recovery), the summary of recalled memories and activated skills, and the elapsed time and estimated injected tokens as the status text. It starts collapsed. The expanded body lists the cue, retrieval methods, then each injected item with relevance, source, digest, OKF type, trust, freshness, lifecycle and token estimate in a label/value list. Rejected, abstained and uninjected candidates stay behind a second collapsed disclosure; an entry with nothing injected or restored renders nothing. An Inspect button appears only when an authorized read is available for the item. Reuse existing notice, collapsible and ink roles; add no color or motion role. | `src/remote/ui/recall-entry.test.tsx`, `src/remote/ui/transcript-rows.test.ts` |
| W136 | approved | A Session lifecycle record MUST render in the transcript as one collapsed `.transcript-notice.transcript-recall` disclosure at its chronological place, built only from the native record. Only retried-for-reply and ended-without-reply (including output-limit) records produce a row. The toggle shows the `reset` icon, the summary title and the step and ending as status text; the expanded body lists step, decision, ending, recovery step and recall injection as a label/value list. Reuse the Cue & Recall notice, collapsible and ink roles; add no color or motion role. | `src/remote/ui/recall-entry.test.tsx`, `src/remote/projection.test.ts` |
| W137 | approved | Usage MUST keep its section headings and staged values visible on entry and refresh. A missing section uses its own W22 placeholder; a failed section retains its last values and shows an inline alert with the shared secondary Retry button. Neither state replaces the page. | `verify/usage-staged-load.integration.test.ts` |
| W138 | approved | Every segmented option (`.filters__option`) in Settings, Projects, Office settings and the public filters MUST show its selected option with the `--yc-accent-tonal` fill, `--yc-accent-ink` text and semibold weight. A variant container MAY change shape, border and gap, and MUST NOT restyle or remove the selected fill; its inactive options MUST differ from the selected one by fill, text color and weight (root R21). The Conversation and Office switch marks selection with its sliding underline. Session filters use a cobalt underline, never a filled chip. Shared overlay titles use the current surface’s heading face and wrap within the header beside Close. Notification panels use `--yc-radius-sheet` and a header hairline, with separators only between adjacent notices. | `src/styles/composition.test.ts`, `verify/remote-polish.integration.test.ts` |
| W139 | approved | The New project form MUST sit on the W73 64rem track, with its heading, steps, notices and actions separated by `--yc-space-8` and no step padding. Each step number MUST be optically centered within 1px in its 28px circle at every width. The empty Session search note MUST use the owned `.project-empty-note` treatment (`--yc-size-sm` secondary ink), never a bare paragraph. | `src/styles/composition.test.ts`, `verify/remote-polish.integration.test.ts` |
| W140 | approved | The Sessions page MUST keep one primary New chat, in the page head, which starts an unscoped chat. The repository toolbar's workspace action MUST be a secondary icon button named `New chat in <workspace>` that keeps the W30 workspace lock. From 1024px the Workspace select (at most 25rem wide) and the search field MUST share one row filling the content width with their bottom edges aligned; below 1024px they stack at full width. Every Session row MUST end in one fixed `--yc-hit-min` pin cell so pins align at the row end edge and never overlap Updated: from 1024px the columns are Title, Status, Updated and Pin; below it the title and pin share the first row and Status and Updated the second. Session titles MUST stay on one line with an ellipsis at every width. | `verify/remote-polish.integration.test.ts`, `verify/remote-shell-layout.integration.test.ts`, `verify/running-sessions.integration.test.ts` |
| W141 | approved | The existing connection indicator MUST carry relay details in its accessible label and tooltip without a full-width banner. The command palette offers Reconnect to machine; Settings → Machine offers Connect for eligible machines. The Session rail MUST NOT repeat the offline reason, and the composer remains editable to accept and queue prompts for automatic delivery on reconnect without red send-error text. | `verify/remote-polish.integration.test.ts`, `verify/remote-navigation.integration.test.ts` |
| W142 | approved | On coarse pointers every focusable control MUST be at least `--yc-hit-min` square, and a status filter MUST keep its `--yc-space-3` inline padding instead of collapsing to a square. The Usage daily bars and donut total are focusable on fine pointers only: a coarse pointer reads a day by tapping the chart (the nearest day shows its tooltip) and reads exact values from the table and legend. | `verify/remote-polish.integration.test.ts` |
| W143 | approved | Rail group headings MUST wrap at word boundaries inside the rail and never clip or end in an ellipsis. Rail status filters wrap onto a second row rather than extend past the rail. The Session title in the top row MUST keep at least 12 characters before anything else shortens, and the workspace label drops below 768px before the title truncates (W37). In the phone Controls sheet the agent and model triggers use the sheet width and never truncate while the sheet has room. | `verify/remote-polish.integration.test.ts` |
| W144 | approved | Normal Web Session pickers (the switcher Session list, Sessions table, and Running and recent carousel) MUST list per-thread `dots-executor` Sessions with a neutral `Dots` origin badge (`data-origin="dots-executor"`) rendered as a plain-text `.chip` label (root R16), while excluding `dots-unattributed` background Sessions from picker lists and open-root reinsertion. Ordinary Sessions without a `dots-executor` origin MUST omit the badge, and the rail MUST NOT add `Running` or `Failed` labels. | `src/remote/session-info.test.ts`, `src/remote/ui/shell-model.test.ts`, `test/remote-background-sessions.test.ts`, `verify/background-session-picker.integration.test.ts` |
| W145 | approved | A pending Question or Form for the selected Session MUST present its answer controls on first render and after every refresh or reconnect, because it is announced once and cannot be recovered from the live stream. A pending-Form read that is unavailable, unconfirmed or failed for a transient reason MUST be read again with bounded backoff until it settles, and MUST NOT retry a refusal that repeats (unsupported operation, invalid message, ownership or authorization). A string or multiselect field with no declared options MUST present its free-form input and accept any non-empty answer whether or not custom answers are enabled; a field with declared options and custom answers disabled MUST accept only those options. A cancelled, replied or timed-out request MUST be inert while it closes and answer at most once. Reuse the existing request-card, `.question__custom` and focus treatments. | `verify/question-input.integration.test.ts`, `src/remote/form-view.test.ts` |
| W146 | implemented | A click (pointer travel at most 5px, collapsed selection, not on a link, button, summary, form control, code block, table or tool card) on a user, assistant, synthetic, system or shell message MUST open one `.message-action-overlay` menu from `--yc-plane-canvas`, `--yc-line-subtle`, `--yc-radius-card` and `--yc-elevation-float` at `--yc-z-overlay`, clamped to the viewport, with 44px (`--yc-hit-min`) actions on coarse pointers and the `--yc-focus` ring. Copy writes the message's canonical Markdown through the browser clipboard (the client device, also for remote Sessions) and reports `Copy failed — clipboard unavailable.` when the write is refused. Edit and Undo appear only for an admitted user message whose state is `pending`; both call the existing `session.pending.remove` operation and close only when the connector reports success, otherwise showing its refusal (`That input is no longer pending.` once dispatched). Edit then puts the text ahead of any unsent composer draft. Escape, an outside press and a successful action dismiss the overlay; Escape MUST NOT also collapse a pending decision. | `src/remote/ui/transcript-improvements.test.ts`, `src/remote/pending-tray.test.ts` |
| W147 | implemented | Management page bodies (Usage, Settings, Projects and the Team views) MUST share one Ledger grammar: a Geist Pixel Square `--yc-size-3xl` regular page title with a secondary lede; section headings in Geist Pixel Square `--yc-size-xl` regular with their decorative icons hidden; sections open on the desk (W103), with Settings sections from 1280px setting their heading and note in a sticky 15rem margin column beside the section body. Range, zone, metric and Team tab choices read as text with the selected option in ink, semibold, over a 1.5px `--yc-accent-graphic` underline, never a sliding or filled plane; Settings `.filters__option` segments keep the W138 tonal fill on `--yc-radius-control`. Controls, meters and actions in these bodies use `--yc-radius-control` or `--yc-radius-detail`; `--yc-radius-pill` stays on status dots and swatches. Usage gives Last 30 days the widest overview column with a full-width trend and sets table heads as open labels over one inset `--yc-line-divider` hairline. Project rows are open with a hairline between them; the Project home fills the detail pane, and Open Master conversation is a secondary action beneath the single primary New project. Capacity figures stay in Execution. | `src/remote/ui/usage-layout.test.ts`, `src/remote/ui/settings-layout.test.ts`, `src/remote/ui/projects.test.tsx`, `src/remote/ui/team-view.test.tsx` |
| W148 | implemented | When a newer web build has installed behind the running page, every route in a browser tab or installed app MUST show one floating update notice at the top end of the viewport. The notice is a `plane-sheet` with `elevation-float` and the `refresh` icon in `accent-ink`, reading **A new version of YCoding is ready.** with **Later** (secondary) and **Update** (primary); on a phone it spans the gutters and its actions are at least `--yc-hit-min` tall. It MUST NOT reload without **Update**. Unsent text, attachments, chosen answers or a message still delivering hold the update with `warning-ink` copy until cleared. **Later** hides it until a newer build. Updating never touches a connected machine. | `src/pwa/update.test.ts`, `src/pwa/update-notice.test.tsx` |
| W149 | approved | On Session view entry the Board sheets and their wires MUST rise together, as MUST Timeline rows and their graph, without stagger or delayed connectors. Focus MUST fade the reading list in place, without replaying individual arrivals for resident rows. Use one effect duration, never delay input or scroll restoration, and never replay the view entrance on streaming updates. Session loading shapes MUST fade in only after W22's delay. Reduced motion and animations off MUST show the settled state without travel or shimmer. | `src/styles/atelier-polish.test.ts`, `verify/atelier-views.integration.test.ts`, `verify/loading.integration.test.ts` |
| W150 | approved | Timeline tool rows MUST pair a semibold action in ink with a tabular mono detail line (tool number, reported duration and shell exit when known). A nonzero shell exit, timeout or memory limit MUST show its cause and Failed even if the tool call completed. Keep the lane, status word and relative time. Use only recognized command categories or the tool name, never raw commands, arguments or output. | `src/remote/ui/timeline-model.test.ts`, `verify/atelier-views.integration.test.ts` |
| W151 | approved | Clicking empty space on an expanded composer capsule MUST focus its editor. Pasting in that composer MUST preserve native textarea editing, replace only the selection for redirected text, and use the existing removable attachment tray and limits for pasted files. Both landing and Session composers MUST accept dropped files through the same attachment limits and show removable thumbnails or named files above the raised card. The tray scrolls vertically within 20dvh (at least one `hit-min` control); resizing the card remeasures open suggestions. A browser File with neither a meaningful type nor a known extension can preview recognized raster bytes; plain text never grants filesystem access. Never submit on paste or drop or edit a hidden draft. | `verify/composer-fixes.integration.test.ts`, `verify/composer-controls.integration.test.ts` |
| W152 | approved | Signal MUST use an illuminated dot field without grain, opaque chrome, edge-lit raised paper, a fine cobalt filament at the selected tab and distinct wells for code. Board, Focus, Timeline, decisions, all management routes and companion panels MUST preserve real states, actions and anchors. Data sections use open rows and aligned headings, selectors and dialogs use layered elevation, and narrow layouts keep 44px touch controls inside the 320px viewport. Feedback uses `motion-feedback-dur`; one-shot entries use `motion-effect-dur` with 4px travel, never on streaming rows. Reduced motion and Animations off remove travel and loops. | `src/styles/signal.test.ts`, `src/styles/contrast.test.ts`, `verify/workspace-shell.integration.test.ts` |
| W153 | approved | The public site MUST pair its editorial hero with the luminous install plate and connected lane diagram. Use brief entrances, an active indicator on documentation navigation, no travel under reduced motion and no decorative loops. The standalone offline fallback MUST match both Signal palettes without requiring network access. | `src/styles/site-signal.test.ts`, `src/styles/signal.test.ts` |
| W154 | approved | The Web Remote composition MUST follow the approved Signal desktop and phone layouts. New chat presents a device-aware heading, a draft with its own toolbar, starter prompts and a recent shelf. Board presents a thread summary from resident groups, staggered role sheets, a titled minimap and separate lower-start zoom controls. On phones, show connected lane sections numbered by role, not fictitious prompt ordinals. Focus pairs the real prompt with its inset author label and opens a titled Prompt map. Timeline uses a leading timestamp, measured graph and typed cards. The Session switcher pairs a destination and host rail with grouped results on desktop and stacks them in a left drawer on phones. Team, Office and management surfaces MUST retain their real state and operations. No reference-only labels, statistics, tests, branches, controls or sample Sessions may stand in for product state. | `src/remote/ui/atelier-views.test.tsx`, `src/styles/signal.test.ts` |
| W155 | approved | Settings and Usage MUST provide a section rail with working jumps to mounted sections and compact horizontal navigation on phones. Commands group links jump to existing results and announce the true count, never synthesized actions. Desktop Team Review MUST lead with its real count when available. On phones, the Session and workspace command actions use an icon over their label; the agent, context and overflow controls keep their real targets. Project creation pairs its real fields with a read-only draft summary, never a simulated configuration or synthetic environment. Sign-in pairs access controls with a separate trust explanation. Use icons only from the owned family. | `src/styles/signal.test.ts`, `src/remote/ui/settings-layout.test.ts`, `src/remote/ui/team-view.test.tsx` |
| W156 | approved | Reading Room: on Focus and Timeline the header MUST group labeled Sessions and Changes (Inspector in Timeline) controls on the right with active underlines. Phones use one Panels menu. Start with both panels closed unless restoring the saved workbench (W169). Keep both panel choices and keyboard focus through live updates and same-Session reconnects. Never open panels automatically, keep independent toggles on wide screens, and provide panel-owned close, Escape and focus return. Float panels over the stationary centered 64rem Focus or 47.75rem Timeline track and matching draft. Anchor the rounded Focus inspector inside the upper right with an 8px gap to header, right edge and footer and independent scrolling. Use 440px from 1200px, otherwise 320px capped to the available width, retaining the narrow header. Use live Session search and selection, captured diffs, recorded checks and activity, and the selected Timeline event only. Focus uses an inset right bubble, no author badge and the real receipt outside below at the right, inline Steps and open left-aligned answers headed by the canonical mark and YCoding. Keep the existing motion tokens, no travel under reduced motion, and the Board and Team controls. | `src/remote/ui/shared-workspace.test.ts`, `verify/reading-room.integration.test.ts` |
| W158 | approved | Board, Focus, Timeline, Sessions, the inspector, transcript, composer, Usage, chrome and dialogs MUST follow R27. Keep the focused node mounted across updates. Measure the visible row relative to its scrollport, not just scrollTop. On entry and dismissal, panels must leave the reading and draft tracks aligned and stationary. Reflow toolbars before labels collide; preserve the full action name and keyboard access. Allow local scroll for code and tables, not page overflow. Verify long strings, zoom, text scaling, coarse targets and reduced motion. | `verify/reading-room.integration.test.ts`, `verify/composer-dock.integration.test.ts` |
| W159 | approved | Projects and Workspaces MUST use viewport-specific practices: from 768px they render as an Atelier two-pane master-detail workspace (left `plane-chrome` register rail, with paths and names wrapping within their row, separated by `line-divider` with 3px `accent-graphic` selection bar on `plane-selected`, right open `plane-canvas` detail view with inline tabs/explorer) and NEVER open a mobile bottom sheet (`overlay--sheet`) for inspection; below 768px they stack as a single-column list with `--yc-hit-min` targets and mount touch bottom sheets with a drag handle and full-width actions. The in-chat `.project-topbar` MUST sit as a flush `plane-chrome` hairline sub-strip rather than a floating rounded card. Web Workspaces, New chat, Projects and Composer MUST support arbitrary connected-machine directory/file browsing and folder creation via `fs.browse` and `workspace.open` in a responsive `RemotePathPicker` (centered modal from 768px, bottom sheet below 768px) plus local folder upload in Composer. | `src/remote/ui/projects.test.tsx`, `src/remote/ui/path-picker.test.tsx`, `verify/projects.integration.test.ts` |
| W160 | approved | The selected coordination Project MUST open the same Home in the desktop detail pane and phone inspection sheet. Lead with Outcome and Next, then explicit navigation to the Master conversation and the Inbox. Follow with Priorities & blocks, Responsibilities, Verified results, Recorded decisions and Context. Use the selected Project and machine IDs, not a title or the currently open Session. Keep the Master conversation a labeled navigation action; the ordinary Session and its draft remain the only place to compose to the Master. Keep Sessions, Execution and Settings available separately. Home MUST display only the authorized runtime projection and reported participant requests in server order. Inbox links navigate without settling requests. Keep verified outcomes, recorded decisions and evidence provenance distinct from completion, live execution and context not reported by the runtime. Scope the read to the selected Project, retain a confirmed snapshot only while its identity and authority remain valid, and state refresh, stale, refusal and missing-data conditions without fabricating a result. | `src/remote/ui/projects.test.tsx`, `verify/projects.integration.test.ts` |
| W161 | approved | Living Atelier: the Board MUST change level of detail with zoom, offer a reversible filter and multiple selection, and distinguish recorded links from chronology. Each recorded attempt has a direct inspection action, separate from W11. Opening evidence MUST preserve its origin and leave decisions untouched. | `verify/connected-evidence.integration.test.ts`, `src/remote/ui/board-model.test.ts` |
| W162 | approved | Connected Context: Focus MUST show the selected attempt, its recorded output and only matching changes. Timeline MUST locate the same event, allow a bounded historical selection, filtering and deliberate comparison, and offer a return to live work. Keep user selection through same-source updates. A missing or superseded revision MUST NOT silently become another attempt. | `verify/connected-evidence.integration.test.ts` |
| W163 | approved | Intelligent UI: native evidence uses a raised paper work surface with an uppercase mono kicker, clear subject and observed state, a recessed code or data area and aligned named actions. Reflow paired readings into labeled sections on phones. Keep code and tables locally scrollable. Native controls MUST act only on reported data and permitted choices. Incomplete, stale, unknown and invalid material retains a readable fallback. Keep interactive artifacts isolated from the application document. | `verify/connected-evidence.integration.test.ts` |
| W164 | approved | Attach places individually removable references above the unchanged W14 editor. Keep the draft editable; navigation, inspection, comparison and attachment NEVER submit, replay work or grant authority. Explicit Send alone submits the reviewed prompt; following its work uses the live transcript. In the sent bubble show the question, then untrusted context in attachment order with a mono kicker, label and wrapping literal excerpt, never serialized metadata or active markup. Prompt previews use the question. Preserve W39 as the only processing halo. Apply W158 to the reading surface and W117 to its expanded sheet. | `verify/connected-evidence.integration.test.ts`, `src/remote/ui/conversation-folio.test.tsx` |
| W165 | approved | Align Atelier with Desktop by subject, evidence and action. Keep the failed attempt and its outcome legible at every zoom, use one terminal glyph and the same status inks and words across views. Show only the shared command preview in evidence, never the arguments or working directory. Keep both comparison headings and measured outputs ahead of long patches. A nonzero shell exit is a failure even when the invocation completed. A reply can successfully explain that failure; a reply with its own error MUST show Failed. A Project roster shows membership, never a work count. Its Activity action MUST open Activity regardless of the last companion tab. Wrap full participant titles and role labels without crowding adjacent controls, including at enlarged type and phone widths. | `src/remote/ui/projects.test.tsx`, `verify/connected-evidence.integration.test.ts` |
| W166 | approved | The W38 Team control MUST open Activity. Show the reported active direct subagent total, not the number of visible tasks, separately from running family shells. Without a total, count active states on a complete read only or mark a positive lower bound with `+` and announce “at least”. Qualify partial shell coverage the same way. Omit unreported counts; only a complete read or an explicit total can show zero. Reserve space for the counters and their qualifiers so a shell update does not move the footer controls. On compact rows keep the Activity destination and accessible count description. Opening it never changes views, sends or resolves a request. | `src/remote/ui/status-footer-model.test.ts`, `src/remote/ui/team-model.test.ts`, `test/remote-team.test.ts`, `verify/connected-evidence.integration.test.ts`, `verify/guardrail-family.integration.test.ts`, `verify/remote-shell-layout.integration.test.ts` |
| W167 | implemented | New Meeting MUST open a named setup sheet from New chat without joining. With valid settings, one explicit Join meeting action requests host admission for the visible Google Meet participant. Starting a private Session alone MUST NOT join. Default to When addressed with speech off; speech is a separate option. Keep private chat, work results, tools and reviews in the ordinary Session. A separate private engineering request in details may include transcript evidence only by explicit choice. Unconfirmed work keeps its request identity for explicit retry, even across audio controls. Display Session activity separately from participant audio, latency and dropped audio. Render timed segments, evidence references, findings, proposals and plans as inert text. A compact chrome strip with named controls opens transcript, notes and speech review independently of the draft. Reuse the shared Modal, form controls and W117 phone sheet, mono labels and wrapping app text. Waiting, live, stale and ended updates must preserve the reader and keyboard focus (W158). Keep public speech text separate and require fresh review after reconnect, policy changes or edits before the user can send it. Mute stops playback, not capture. Admission denial keeps the private Session and notes available. | `src/remote/ui/meeting.test.tsx`, `verify/new-session.integration.test.ts` |
| W168 | implemented | The connected Remote Session composer MUST expose voice only for root Sessions outside Projects or active Project Masters through one microphone toggle: one click starts voice chat with the provider saved under Settings → Voice (Gemini Live by default, stored in this browser), and the next click ends it. NEVER open a panel, popover or provider choice from the composer; voice options live only in Settings. The toggle is labelled Start voice chat or End voice chat with `aria-pressed`, uses `accent-ink` while connecting, `success-ink` while live and `danger-ink` after a failure. Only while voice is live, a Mute microphone or Unmute microphone toggle sits beside it, plus Interrupt playback while a reply plays, and one `field__hint` status line below the draft, aligned with the draft text, names the state in words (errors in `danger-ink`). Keep these separate from text delivery and the Session's Stop action. Ending releases the microphone, removes the inline controls without moving the draft, and never interrupts Session work. | `src/remote/ui/voice-control.test.tsx`, `verify/voice-chat.integration.test.ts` |
| W169 | implemented | The Reading Room panels MUST form one workbench: drag the panel bar to dock left, right or bottom or to float, with a drop preview that Escape cancels; floating panels resize from all four edges and corners and docked panels from their divider, never below 240×160 or over the composer; the grip moves or resizes with arrow keys; the panel layout menu docks, floats, expands, collapses, closes and offers Reset workbench layout. Cursors use the `pan`, `panning`, `adjust-x`, `resize-y`, `resize-nesw` and `resize-nwse` roles. Inspector tabs that no longer fit move into a More menu that keeps the selected tab visible. The layout is versioned in local storage per signed-in profile and machine, restores after closing the tab or browser, keeps the phone sheet layout separate from the wide layout, migrates the earlier panel choice, and falls back to defaults for corrupt, unknown or off-screen entries. Phones use a sheet with a height grip and an Expand or Collapse control. | `src/remote/ui/workbench-layout.test.ts`, `verify/workbench-layout.integration.test.ts`, `verify/focus-inspector.integration.test.ts` |
| W170 | implemented | The Focus Context tab MUST show its sections without a click: Current context (used of limit, remaining and percent, with its measurement source), Estimated input by category across System, Tools, User, Assistant, Reasoning, Tool calls and Other, Context history with gaps and compaction markers, Session usage and Latest response cache. A missing value names what was not received instead of a generic placeholder. | `src/remote/ui/focus-context.test.tsx`, `verify/focus-inspector.integration.test.ts` |

## Colors

The default palette is daylight. The desk (`plane-canvas`) is linen, sheets (`plane-sheet`) are white paper, and recesses (`plane-recess`) are a shade below the sheet for code, diffs and tool output. `plane-chrome` carries the fixed public header and shared list panels; the remote top row sits on the same chrome and the Session switcher on `plane-sheet`. Dark mode keeps the same structure on a midnight blueprint desk with graphite sheets, cobalt actions, amber decisions and mint completion ink.

Each role family has a tonal fill, a line, a graphic and a solid tier, an ink and an on-solid ink: `accent` (cobalt), `danger` (terracotta), `success` (sage in daylight, mint at night), `warning` (amber), `info`, `note` and `tool` for categorical marks. `line-divider` draws hairlines, `line-subtle` draws pane separators, `line-field` draws field and composer edges, and `line-dot` draws the desk grid. The terminal plate (`terminal-*`) stays dark in both modes. The six `glow-*` hues (pink, orange, yellow, mint, sky, violet) come from the root `glow` set and are used only by the processing glow and the `Working` shimmer (W39); they never carry state.

Alternate schemes keep these role names and change only their values.

## Typography

The Web app sets the interface and prose in `font-app` and titles and headings in `font-app-heading`. Both start with Geist Pixel Square (regular, self-hosted WOFF2). For missing glyphs or while the face loads, they fall back to the public site’s Geist and Newsreader stacks respectively. The body maps the interface role to `font-app` across every route. Workspace and sign-in also map the heading role for portalled dialogs. Public headings and the wordmark use `font-app` directly; Newsreader sets the editorial hero. The script-free offline page can fall back to local system faces. JetBrains Mono sets code, paths, kickers and compact metadata, with tabular figures where numbers align. The display step drops from 40px to 30px below 1024px, where the landing headline wraps.

## Layout

The workspace frame stacks one full-width top row (W37), the active view, the composer card and the status footer (W38) over a dotted linen desk. The top row has no backdrop blur, so the mobile notification sheet stays anchored to the viewport. Sessions and Changes or Inspector are optional panels, not a permanent rail (W156). The top row holds the Y mark and `YCoding` wordmark, the Session switcher with the title and workspace, the view tabs, the activity word, the execution mode and the Review, Team, Notifications and connection controls. The switcher opens a sheet with the Session list and the Projects, Sessions, Workspaces, Usage and Settings destinations.

- **Board.** Lanes share the stage width equally with a 56px column gap at 1280px and wider; sheets in a lane stack 16px apart. Wires leave a sheet's right edge and arrive at the next lane's left edge, ending in dots, and the pending wires fan straight across to the gates. The titled minimap sits at the bottom end and horizontal zoom controls (50% to 130%) at the bottom start of the stage, and the stage keeps 176px clear above the floor so sheets clear the composer.
- **Focus.** The continuous conversation stays centered under either overlay. Prompts stay bounded on the right. Paragraphs, lists and blockquotes use the full available reply width, aligned with dividers, tables, tools and code. Keep prose at 14/22, headings at 20/18/16, mono at 13/20 and paragraph, list and cell spacing compact. From 1024px the prompt map floats at the top-right: short prompt marks rest in the right gutter, and hover or focus opens a `clamp(14rem, 18vw, 22rem)` sheet of titled rows over the transcript. No transcript, tool row or table gives up width to it. Show recorded Steps inline in order. Only individual evidence such as tool output and artifact previews has its own disclosure.
- **Timeline.** A leading relative-time gutter abuts the lane graph; individually raised prompt and event cards sit to its right on the open desk.
- Data screens (Sessions, Usage, Projects, Workspaces) fill the space between the gutters. Settings and forms sit on a centered track.

The public site uses the same desk and paper on a 1440px outer track with a 56px header.

## Responsive

The shared breakpoints are 360, 480, 640, 768, 1024, 1280 and 1600px. The workspace header and living canvas have their own fit thresholds at 1100px and 1200px (W31, W34). Below 1100px the view tabs move to a second top row. Below 768px the top row keeps the brand, the Session title and its end controls, the status footer collapses the agent and model into one summary, and the workspace opens the Focus by default. The Board there is one stack. The gutter grows one step at each breakpoint. Coarse pointers raise dense controls to 44px.

## Elevation & Depth

Contact shadows, broad ambient shadows and a fine inset highlight separate planes. `elevation-sheet` lifts a sheet off the desk. `elevation-float` lifts anything that floats over other content: menus, popovers, dialogs, the companion and toasts. The composer card rests on `elevation-raised`; while the Session runs its processing halo replaces any extra lift. Recesses carry no shadow. Dark mode deepens both shadows.

## Shapes

Sheets use `radius-sheet` (8px). The composer uses `radius-composer` (12px). Controls use `radius-control` (6px), detail marks and focus rings on text controls use `radius-detail` (4px), and `radius-pill` is reserved for the composer's leading bar and dots; state never sits in a pill (root R16). Folios stack two offset paper edges behind their sheet.

## Motion

Durations are `instant` 80ms, `quick` 140ms, `base` 220ms and `trace` 1760ms. The toast countdown uses `dur-toast` (6000ms), matching `toastDuration`. A working Board agent, a running Timeline card and the active Session’s processing indicator pair the breathing 6px dot with one small cobalt ring that expands and fades over `trace` without moving the status text (R14, W24). This echo appears only for a visible, active view and stops for idle or waiting marks, reduced motion, Animations off and forced colors. The live typing mark also uses `trace`. Working borders and wires follow the individual agent (W24); the processing glow (4s breath) and the `Working` shimmer (2.4s) run only while the Session runs (W39). Spatial motion explains a change of place: opening and closing disclosures, panels sliding in, and scrolling to a column. Under reduced motion and the animations-off preference, spatial motion becomes instant, loops stop and the glow holds a static gradient.

## Icons

Icons come from the owned 24-unit currentColor set at 14, 16 and 20px. Icon-only controls carry an accessible name. Gates carry the alert mark beside their title. Status marks always sit beside a status word.

## Components

- **Project Home** (W160): The focused Home action keeps its position in the reading pane or phone sheet during publication and connection updates. While Home owns focus, use one scroll anchor rather than applying browser compensation a second time. At enlarged text sizes, move status below the Project name when needed and let line spacing grow with wrapped labels. Opening a Session retires the sheet without navigating back to the list. Work provenance and cancelled outcomes use the shared chevron disclosure, with the indicator turned down when expanded.
- **Desk** (`.desk`): the workspace ground, `plane-canvas` with a `line-dot` grid.
- **Sheet** (`.sheet`, `.board-sheet`): `plane-sheet`, hairline edge, `radius-sheet`, `elevation-sheet`. A mono kicker names the entity, a Geist Pixel Square title states it, and a mono meta line carries status, counts and duration as reported. A sheet is focusable, and Enter opens its unit in Focus.
- **Recess** (`.recess`): `plane-recess` well for code, diffs, file lists and shell commands inside a sheet.
- **Board bar** (`.canvas__bar`): a zero-height sticky strip at the top end of the Board holding **Newest prompt** and Needs you, so neither shifts the desk.
- **Chronological connector** (`.canvas__wire[data-tone="chronology"]`): a 2px dotted `line-field` line with hollow ends from one prompt sheet to the next.
- **Needs you** (`.needs-you`): amber text with the alert seal, the label, the request kind and the count when more than one decision is pending, in the Board or Timeline bar, with no frame or fill. It shows only while a pending request's actions are not all inside the open workspace.
- **Decision card** (`.request`): the one pending-decision card in every view, paper with a 2px amber edge and the gate glow, breathing while the view is live, a mono amber kicker, and keyed plain-text actions (`[y]`, `[a]`, `[n]`).
- **Gate** (`.board-sheet[data-kind="gate"]`): the unframed Board slot that holds the decision card.
- **Swimlanes** (`.swimlanes`): the Timeline graph of lanes, nodes, leaders and event cards.
- **Evidence desk** (`.evidence-desk`): `plane-sheet` and `elevation-raised` on a bounded track above the reader, never over its event cards. Use the shared modal sheet on phones. Distinguish Selected and Comparison with mono labels and explicit outcomes. Changes belong to their recorded message, not necessarily to the command. The two readings stack when they cannot fit side by side. The Timeline history picker narrows its own results without removing graph events or requests.
- **Native composition** (`.native-card`, `.atelier-data`, `.evidence-source`): mark Model composition separately from Recorded tool. Put text, local filters, numbered code, aligned diff lines, measured bars, directed pairs or data cells on a recessed plane with named controls. Preserve the original source. Expand within the shared overlay; local parameter changes never leave the component. Use the existing accent for selection and focus, never the processing glow.
- **Recorded context** (`.evidence-ref`): the existing scrollable attachment tray holds named references with a separate remove control. Show the selected line, diff side or source rows in the evidence footer in `accent-ink` and carry the selection into the reference. Identify model data separately from recorded attempts. Show stale references in warning ink with a written reason. Never substitute another attempt for a stale one. After Send, the bookmark in Reading panels returns to the reviewed evidence without changing the editor. A refused or uncertain ask uses the inline held-send controls, not a popup. Distinguish an unknown outcome from a failed send.
- **Spine** (`.spine-node`, `.spine-tail`): the Focus thread's nodes and live tail.
- **Prompt map** (`.transcript-navigation__rail`): the floating Focus list of prompt titles.
- **Starter card** (`.landing-starter`): a raised paper card with an icon and mono kicker in its role ink, a title and a one-line hint.
- **Living canvas** (`.living-canvas`): the landing's decorative ghost board.
- **Composer card** (`.composer .composer__body`): the raised draft card with a cobalt leading bar, attachment icon and primary action (W14).
- **Processing glow** (`.composer-glow`, `.working-shimmer`): the running Session's stationary six-hue aura around the composer card and the shimmering `Working` label (W39).
- **Top row** (`.top-bar`): the full-width chrome strip (W37).
- **Status footer** (`.status-footer`, `.composer__controls`): the plain-text Session status row (W38).
- **Tabs** (`.atelier-tabs`): the `BOARD FOCUS TIMELINE` tab control in spaced uppercase mono. The selected tab takes semibold accent ink over a thin accent underline.

Machine monitoring uses one open `.defs__row` inside Machine. The heading uses `.defs__key`; a single wrapping `.settings__disclosure` contains the explicit Refresh action and a named, keyboard-scrollable 12rem report. Reserve that report height before it settles so the later Settings sections stay in place. Use `.field__hint` for publication times, last observations, cohorts, units, retained-sample counts and generation-wide drops. Mark comparisons as regression hypotheses and incidents as observations, not causes. Keep unreported counts absent and prevent long build digests from widening the Settings track.

Quota forecasts appear only for a unique provider, profile, window and unit in the same dashboard publication. Previously reported windows shown after a provider error do not receive a forecast from a new publication.

## Content

Name the entity and its state in words: `Prompt sheet`, `Done`, `Failed`, `Running`, `Interrupted`. Lead with the answer. The live line reads like a sentence: `1m02s · 3 steps · Editing apps/web/src/board.ts`. Say `Status unreported` when the runtime has not said, and never show a zero for a missing figure.

## Accessibility

Every sheet is a focusable `article` with a name built from its kind and title. The Board and Timeline are named regions. Timeline prompts and events are buttons that open Focus at the corresponding message. Spine nodes and the living canvas are `aria-hidden`. The live line is a polite status. Focus stays visible on the desk and is never hidden under the floating composer. Forced colors replace wires, edges and marks with system colors.

## Verification

Run the checks named in the Rules table, then `bun run lint` and `bun run typecheck` from the repository root, and strict lint of this file. Browser suites under `verify/` need `YCODING_WEB_CHROME` pointing to Chrome or Chromium 152 or newer.

## Maintenance

Change a rule here first, then the tokens, code and tests in the same change. Keep the front matter and `src/styles/tokens.css` in step: `src/styles/design-md.test.ts` fails on any drift. Run `python3 ~/.agents/skills/daedalus/scripts/design_md.py lint apps/web/DESIGN.md --strict`.

## Do's and Don'ts

- Do put the answer and the changed files on top.
- Do keep recorded Steps visible alongside outcomes.
- Don't draw a sheet, a wire or a figure the runtime did not report.
- Don't add color for decoration. Color means state; the glow hues mean only that the Session is working.
- Don't draw a chip or pill for a state, mode or footer item.
- Don't store Board positions or view choices on the machine.

## Exceptions

| Rule | Scope | Reason | Approval | Review date |
| ---- | ----- | ------ | -------- | ----------- |
| W3 | Alternate schemes | One Dark, One Dark Pro and High contrast keep their own accent hues so users who chose them see no change; the role grammar and contrast floors still apply. | approved | 2027-06-10 |
