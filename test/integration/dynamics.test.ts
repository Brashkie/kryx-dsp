import { describe, expect, it } from 'vitest'

// Dynamics and the allocation-free resampling path, through the real addon.
import { Compressor, Gate, Resampler, SincResampler } from '../../src/index.js'

const SR = 48_000

function constant(value: number, n: number): Float32Array {
  return new Float32Array(n).fill(value)
}

describe('Compressor (integration, real addon)', () => {
  it('applies the ratio it was given', () => {
    // Threshold 0.5 is -6.021 dBFS and 0.9 is -0.915 dBFS, so the signal sits
    // 5.106 dB over. At 4:1 that is -3.829 dB of reduction, leaving 0.5790.
    const comp = new Compressor(SR, 0.5, 4, 1, 50)
    const out = comp.process(constant(0.9, SR))
    expect(out[out.length - 1]).toBeCloseTo(0.579, 2)
    expect(comp.gainReductionDb).toBeCloseTo(-3.829, 1)
  })

  it('leaves a signal under the threshold untouched', () => {
    const comp = new Compressor(SR, 0.5, 4, 1, 50)
    const out = comp.process(constant(0.2, 10_000))
    for (const v of out) expect(v).toBeCloseTo(0.2, 6)
    expect(comp.gainReductionDb).toBe(0)
  })

  it('behaves like a limiter at a huge ratio', () => {
    const comp = new Compressor(SR, 0.5, 1000, 0.5, 50)
    const out = comp.process(constant(0.9, SR))
    expect(out[out.length - 1]).toBeCloseTo(0.5, 2)
  })

  it('gives the same result in place as it does by copy', () => {
    const input = constant(0.9, 8192)
    const copied = new Compressor(SR, 0.5, 4, 5, 100, 6, 1.5).process(input)
    const buf = Float32Array.from(input)
    new Compressor(SR, 0.5, 4, 5, 100, 6, 1.5).processInPlace(buf)
    expect(Array.from(buf)).toEqual(Array.from(copied))
  })
})

describe('Gate (integration, real addon)', () => {
  it('opens above the threshold and shuts below it', () => {
    const gate = new Gate(SR, 0.1, 1, 20, 50)
    const open = gate.process(constant(0.5, 24_000))
    expect(open[open.length - 1]).toBeCloseTo(0.5, 3)
    expect(gate.gain).toBeGreaterThan(0.99)

    gate.process(constant(0.001, SR))
    expect(gate.gain).toBeLessThan(1e-3)
  })

  it('holds open across a gap shorter than holdMs', () => {
    const gate = new Gate(SR, 0.1, 0.5, 20, 50)
    const sig = new Float32Array(4800 + 480 + 480)
    sig.fill(0.5, 0, 4800)
    sig.fill(0, 4800, 5280) // 10 ms of silence inside a 20 ms hold
    sig.fill(0.5, 5280)
    gate.processInPlace(sig)
    expect(gate.gain).toBeGreaterThan(0.99)
  })

  it('reset closes it again', () => {
    const gate = new Gate(SR, 0.1, 1, 20, 50)
    gate.process(constant(0.5, 10_000))
    expect(gate.gain).toBeGreaterThan(0.99)
    gate.reset()
    expect(gate.gain).toBe(0)
  })
})

describe('resampling without allocating (integration, real addon)', () => {
  it('processInto matches process and reports the count', () => {
    const input = new Float32Array(10_000).map((_, i) => Math.sin(i * 0.01))

    const want = new SincResampler(48_000, 44_100, 16).process(input)

    const r = new SincResampler(48_000, 44_100, 16)
    const out = new Float32Array(r.maxOutputLen(input.length))
    const produced = r.processInto(input, out)

    expect(produced).toBe(want.length)
    expect(Array.from(out.subarray(0, produced))).toEqual(Array.from(want))
  })

  it('throws rather than dropping audio when the buffer is too small', () => {
    const input = new Float32Array(10_000)
    const r = new SincResampler(48_000, 44_100, 16)
    const tooSmall = new Float32Array(r.maxOutputLen(input.length) - 1)
    expect(() => r.processInto(input, tooSmall)).toThrow()

    // The refused call must not have consumed anything.
    const out = new Float32Array(r.maxOutputLen(input.length))
    expect(r.processInto(input, out)).toBeGreaterThan(0)
  })

  it('works for the linear resampler too', () => {
    const input = new Float32Array(5_000).map((_, i) => Math.sin(i * 0.02))
    const r = new Resampler(48_000, 24_000)
    const out = new Float32Array(r.maxOutputLen(input.length))
    const produced = r.processInto(input, out)
    expect(produced).toBeGreaterThan(2_400)
    expect(produced).toBeLessThan(2_600)
  })
})
