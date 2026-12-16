// Streaming sample-rate conversion. State carries across `process` calls, so a
// stream can be resampled buffer by buffer with click-free seams.

import { type NativeLinearResampler, type NativeSinc, native } from './native.js'

/**
 * Linear resampler — cheap and click-free, but not alias-free. For large
 * downsampling ratios prefer `SincResampler` (anti-aliased).
 */
export class Resampler {
  private readonly inner: NativeLinearResampler

  /** A resampler from `fromHz` to `toHz`. Equal rates give a pass-through. */
  constructor(fromHz: number, toHz: number) {
    this.inner = new native.Resampler(fromHz, toHz)
  }

  /**
   * Resample a buffer, returning the samples produced from this chunk. A chunk
   * may legitimately yield an empty buffer at a fractional boundary.
   */
  process(input: Float32Array): Float32Array {
    return this.inner.process(input)
  }

  /**
   * Upper bound on how many samples {@link processInto} can produce from
   * `inputLen` more input. Size your output buffer with this.
   */
  maxOutputLen(inputLen: number): number {
    return this.inner.maxOutputLen(inputLen)
  }

  /**
   * Resample into a buffer you own, returning how many samples were written —
   * the allocation-free path, for an audio callback that must not reach the
   * allocator. Throws if `out` is shorter than {@link maxOutputLen}.
   */
  processInto(input: Float32Array, out: Float32Array): number {
    return this.inner.processInto(input, out)
  }

  /** Clear state (as if starting a fresh stream); keeps the rate ratio. */
  reset(): void {
    this.inner.reset()
  }
}

/**
 * High-quality anti-aliased resampler (Kaiser-windowed sinc). When downsampling
 * it attenuates content above the new Nyquist frequency.
 */
export class SincResampler {
  private readonly inner: NativeSinc

  /**
   * A resampler from `fromHz` to `toHz`. `quality` is the number of sinc
   * zero-crossings per side (default 16; higher is sharper and costlier).
   */
  constructor(fromHz: number, toHz: number, quality = 16) {
    this.inner = new native.SincResampler(fromHz, toHz, quality)
  }

  /** Resample a buffer, returning the samples produced from this chunk. */
  process(input: Float32Array): Float32Array {
    return this.inner.process(input)
  }

  /**
   * Upper bound on how many samples {@link processInto} can produce from
   * `inputLen` more input. Size your output buffer with this.
   */
  maxOutputLen(inputLen: number): number {
    return this.inner.maxOutputLen(inputLen)
  }

  /**
   * Resample into a buffer you own, returning how many samples were written.
   *
   * This is the allocation-free path: a real-time audio callback must not
   * reach the allocator, and every other operation in this package can already
   * run in place — the resampler could not, because its output changes length.
   * Throws if `out` is shorter than {@link maxOutputLen}, rather than silently
   * dropping audio.
   */
  processInto(input: Float32Array, out: Float32Array): number {
    return this.inner.processInto(input, out)
  }
  /** Clear state (fresh stream); keeps the rate ratio and kernel. */
  reset(): void {
    this.inner.reset()
  }

  /**
   * Whether this rate pair resolved to exact rational phases — the fast path,
   * with no phase interpolation. True for every standard rate pair.
   */
  get isExact(): boolean {
    return this.inner.isExact
  }

  /** Output samples per input sample (`toHz / fromHz`). */
  get ratio(): number {
    return this.inner.ratio
  }
}
