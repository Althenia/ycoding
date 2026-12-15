const rate = 24_000
const frameBytes = 960
const maxInFlight = 4

class VoiceCapture extends AudioWorkletProcessor {
  generation = 0
  muted = false
  inFlight = 0
  remaining = sampleRate
  sum = 0
  offset = 0
  pcm = new Uint8Array(frameBytes)
  view = new DataView(this.pcm.buffer)

  constructor() {
    super()
    this.port.onmessage = ({ data }) => {
      if (data.consumed) {
        this.inFlight--
        return
      }
      this.generation = data.generation
      this.muted = data.muted
      this.remaining = sampleRate
      this.sum = 0
      this.offset = 0
    }
  }

  process(inputs) {
    const channel = inputs[0]?.[0]
    if (this.muted || !channel) return true
    for (const sample of channel) {
      let ticks = rate
      while (ticks > 0) {
        const overlap = Math.min(ticks, this.remaining)
        this.sum += sample * overlap
        this.remaining -= overlap
        ticks -= overlap
        if (this.remaining) continue

        const mono = Math.max(-1, Math.min(1, this.sum / sampleRate))
        this.view.setInt16(this.offset, Math.round(mono * (mono < 0 ? 32768 : 32767)), true)
        this.remaining = sampleRate
        this.sum = 0
        this.offset += 2
        if (this.offset < frameBytes) continue

        this.offset = 0
        if (this.inFlight >= maxInFlight) continue
        this.inFlight++
        this.port.postMessage({ generation: this.generation, pcm: this.pcm }, [this.pcm.buffer])
        this.pcm = new Uint8Array(frameBytes)
        this.view = new DataView(this.pcm.buffer)
      }
    }
    return true
  }
}

registerProcessor("ycoding-voice-capture", VoiceCapture)
