import { createEffect, onCleanup, onMount } from "solid-js"

const LINE_COUNT = 38
const STEPS = 240
const FRAME_INTERVAL_MS = 32

export function MeetingRibbon(props: { paused?: boolean; class?: string }) {
  let canvas: HTMLCanvasElement | undefined

  onMount(() => {
    const element = canvas
    if (!element) return
    const ctx = element.getContext("2d")
    if (!ctx) return
    const reduced = window.matchMedia("(prefers-reduced-motion: reduce)")
    let frameID = 0
    let last = -FRAME_INTERVAL_MS
    let aim = 0
    let tilt = 0
    let visible = true
    const still = () => reduced.matches || props.paused || !!element.closest('[data-animations="off"]')

    const styles = getComputedStyle(element)
    const accent = styles.getPropertyValue("--yc-glow-mint").trim() || styles.getPropertyValue("--yc-accent-graphic").trim()
    const sky = styles.getPropertyValue("--yc-glow-sky").trim() || styles.getPropertyValue("--yc-info-graphic").trim()

    const onMove = (event: PointerEvent) => {
      if (element.clientWidth <= 0) return
      aim = event.offsetX / element.clientWidth - 0.5
    }
    const onLeave = () => {
      aim = 0
    }
    element.addEventListener("pointermove", onMove)
    element.addEventListener("pointerleave", onLeave)

    const draw = (now: number) => {
      if (!visible || document.hidden || !element.isConnected) return
      if (!still()) frameID = window.requestAnimationFrame(draw)
      if (now - last < FRAME_INTERVAL_MS) return
      last = now
      const width = element.clientWidth
      const height = element.clientHeight
      if (width <= 0 || height <= 0) return
      const dpr = Math.min(2, window.devicePixelRatio || 1)
      const targetW = Math.floor(width * dpr)
      const targetH = Math.floor(height * dpr)
      if (element.width !== targetW || element.height !== targetH) {
        element.width = targetW
        element.height = targetH
      }
      ctx.setTransform(dpr, 0, 0, dpr, 0, 0)
      ctx.clearRect(0, 0, width, height)
      tilt = still() ? 0 : tilt + (aim - tilt) * 0.06
      const phase = still() ? 0 : now * 0.00085
      const pi = Math.PI
      const gradient = ctx.createLinearGradient(0, 0, width, 0)
      gradient.addColorStop(0, accent)
      gradient.addColorStop(1, sky)
      ctx.strokeStyle = gradient
      ctx.lineWidth = 0.85

      for (let j = 0; j < LINE_COUNT; j++) {
        const k = j / (LINE_COUNT - 1)
        const t = k * 2 - 1
        ctx.beginPath()
        for (let i = 0; i <= STEPS; i++) {
          const z = i / STEPS
          const env = Math.sin(pi * z) ** 1.65
          const v =
            0.54 * Math.sin((z * 4.2 + t * 0.46) * pi - 1.35 + 0.58 * Math.sin(phase) + tilt * 2.1) +
            0.22 * Math.sin((z * 7.3 - t * 0.65) * pi + 0.2 + phase * 1.3) +
            0.27 * Math.cos(z * 2.2 * pi + t * 1.9 - phase * 0.83)
          const x = 7 + z * (width - 14)
          const y = height * 0.52 + height * 0.46 * env * v
          if (i === 0) ctx.moveTo(x, y)
          if (i > 0) ctx.lineTo(x, y)
        }
        ctx.globalAlpha = 0.29 + 0.61 * (0.5 + 0.5 * Math.cos(t * pi * 1.7 + 0.9 + phase)) ** 2
        ctx.stroke()
      }
      ctx.globalAlpha = 1
    }

    const restart = () => {
      window.cancelAnimationFrame(frameID)
      last = -FRAME_INTERVAL_MS
      draw(performance.now())
    }
    const visibility = new IntersectionObserver(entries => {
      visible = entries.some(entry => entry.isIntersecting)
      restart()
    })
    const size = new ResizeObserver(restart)
    const preference = new MutationObserver(restart)
    preference.observe(document.documentElement, { attributes: true, attributeFilter: ["data-animations"] })
    visibility.observe(element)
    size.observe(element)
    reduced.addEventListener("change", restart)
    document.addEventListener("visibilitychange", restart)
    createEffect(restart)
    onCleanup(() => {
      visibility.disconnect()
      size.disconnect()
      preference.disconnect()
      document.removeEventListener("visibilitychange", restart)
      reduced.removeEventListener("change", restart)
      if (frameID) window.cancelAnimationFrame(frameID)
      element.removeEventListener("pointermove", onMove)
      element.removeEventListener("pointerleave", onLeave)
    })
  })

  return <canvas ref={canvas} class={props.class ? `meeting-ribbon ${props.class}` : "meeting-ribbon"} aria-hidden="true" />
}
