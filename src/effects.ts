// Audio effects — stateful blocks backed by the native core. Each keeps state
// across `process` calls, so a stream is processed buffer by buffer.

import {
  type NativeCompressor,
  type NativeGate,
  type NativeInPlaceProcessor,
  native,
} from './native.js'

/** Removes the DC offset (0 Hz), passes everything else. */
export class DcBlocker {
  private readonly inner: NativeInPlaceProcessor

  /** `r` is the pole (default 0.995; closer to 1 passes lower frequencies). */
  constructor(r = 0.995) {
    this.inner = new native.DcBlocker(r)
  }

  /** Process a buffer. Returns a new buffer. */
  process(input: Float32Array): Float32Array {
    return this.inner.process(input)
  }

  /**
   * Process `buf` in place, advancing the state. Same result as `process`,
   * without copying the input or allocating an output buffer.
   */
  processInPlace(buf: Float32Array): void {
    this.inner.processInPlace(buf)
  }

  /** Clear state. */
  reset(): void {
    this.inner.reset()
  }
}

/** A delay / echo with feedback and dry/wet mix. */
export class Delay {
  private readonly inner: NativeInPlaceProcessor

  /**
   * `delaySamples` of delay (capped at `maxDelaySamples`), `feedback` (0..1) of
   * the echo re-circulated, and `mix` (0 = dry only, 1 = wet only).
   */
  constructor(maxDelaySamples: number, delaySamples: number, feedback = 0.3, mix = 0.5) {
    this.inner = new native.Delay(maxDelaySamples, delaySamples, feedback, mix)
  }

  /** Process a buffer. Returns a new buffer. */
  process(input: Float32Array): Float32Array {
    return this.inner.process(input)
  }

  /**
   * Process `buf` in place, advancing the state. Same result as `process`,
   * without copying the input or allocating an output buffer.
   */
  processInPlace(buf: Float32Array): void {
    this.inner.processInPlace(buf)
  }

  /** Clear the delay line. */
  reset(): void {
    this.inner.reset()
  }
}

/** A peak limiter — holds output below `threshold`. */
export class Limiter {
  private readonly inner: NativeInPlaceProcessor

  /** Linear `threshold` (e.g. 0.5) and `release` (0..1, closer to 1 = slower). */
  constructor(threshold = 0.9, release = 0.999) {
    this.inner = new native.Limiter(threshold, release)
  }

  /** Process a buffer. Returns a new buffer. */
  process(input: Float32Array): Float32Array {
    return this.inner.process(input)
  }

  /**
   * Process `buf` in place, advancing the state. Same result as `process`,
   * without copying the input or allocating an output buffer.
   */
  processInPlace(buf: Float32Array): void {
    this.inner.processInPlace(buf)
  }

  /** Clear state. */
  reset(): void {
    this.inner.reset()
  }
}

/**
 * A feed-forward compressor with a soft knee.
 *
 * Where {@link Limiter} refuses to let the signal past a ceiling, this reduces
 * gain *proportionally* once the level crosses the threshold: above it, every
 * `ratio` dB of input becomes 1 dB of output. The knee rounds the corner so the
 * onset is gradual rather than a kink.
 *
 * ```ts
 * const comp = new Compressor(48_000, 0.5, 4, 5, 100, 6, 1.5)
 * comp.processInPlace(block)
 * meter(comp.gainReductionDb)
 * ```
 */
export class Compressor {
  private readonly inner: NativeCompressor

  /**
   * @param sampleRate stream rate in Hz, used for the attack and release times
   * @param threshold linear full-scale; 0.5 is about -6 dBFS
   * @param ratio 1 or more; 4 means 4:1
   * @param attackMs how fast gain reduction deepens
   * @param releaseMs how fast it eases back
   * @param kneeDb width of the soft knee around the threshold; 0 is a hard corner
   * @param makeup linear gain applied after compression
   */
  constructor(
    sampleRate: number,
    threshold: number,
    ratio: number,
    attackMs: number,
    releaseMs: number,
    kneeDb = 0,
    makeup = 1,
  ) {
    this.inner = new native.Compressor(
      sampleRate,
      threshold,
      ratio,
      attackMs,
      releaseMs,
      kneeDb,
      makeup,
    )
  }

  /** Compress a buffer, returning a new one. */
  process(input: Float32Array): Float32Array {
    return this.inner.process(input)
  }

  /** {@link process}, writing into `buf` instead of allocating a result. */
  processInPlace(buf: Float32Array): void {
    this.inner.processInPlace(buf)
  }

  /** Gain reduction currently applied, in dB (zero or negative). For meters. */
  get gainReductionDb(): number {
    return this.inner.gainReductionDb
  }

  /** Clear the envelope. */
  reset(): void {
    this.inner.reset()
  }
}

/**
 * A noise gate: silence below the threshold, pass above it.
 *
 * `holdMs` keeps the gate open for a while after the signal drops back under
 * the threshold, which stops it chattering on material that hovers near it.
 */
export class Gate {
  private readonly inner: NativeGate

  /**
   * @param sampleRate stream rate in Hz, used for the times below
   * @param threshold linear full-scale level at which the gate opens
   * @param attackMs how fast it opens
   * @param holdMs how long it stays open after the signal drops back under
   * @param releaseMs how fast it closes once the hold expires
   */
  constructor(
    sampleRate: number,
    threshold: number,
    attackMs: number,
    holdMs: number,
    releaseMs: number,
  ) {
    this.inner = new native.Gate(sampleRate, threshold, attackMs, holdMs, releaseMs)
  }

  /** Gate a buffer, returning a new one. */
  process(input: Float32Array): Float32Array {
    return this.inner.process(input)
  }

  /** {@link process}, writing into `buf` instead of allocating a result. */
  processInPlace(buf: Float32Array): void {
    this.inner.processInPlace(buf)
  }

  /** Current gate gain, 0 (closed) to 1 (open). For meters. */
  get gain(): number {
    return this.inner.gain
  }

  /** Close the gate and clear the detector. */
  reset(): void {
    this.inner.reset()
  }
}
