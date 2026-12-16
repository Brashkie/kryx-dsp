// Sample-level DSP functions, operating on `Float32Array` audio.
//
// Each function comes in two forms. The plain one returns a new buffer and
// never touches the input, which is the safe default. The `InPlace` one writes
// straight into the buffer you pass, skipping both the copy into native memory
// and the allocation of the result. That boundary is not a rounding error: on a
// 48 000-sample buffer, `gain` costs 135 us and `gainInPlace` 4.9 us, because
// almost all of the former is moving bytes rather than scaling samples. Reach
// for the in-place form in an audio callback or any per-block hot path, and for
// the plain one when the input must survive the call.

import { native } from './native.js'

/** Scale every sample by `factor` (linear gain; 1 = unchanged, 0.5 = −6 dB). */
export function gain(input: Float32Array, factor: number): Float32Array {
  return native.gain(input, factor)
}

/** {@link gain}, writing into `buf` instead of allocating a result. */
export function gainInPlace(buf: Float32Array, factor: number): void {
  native.gainInPlace(buf, factor)
}

/** Mix `src` into `dst` sample-wise over the overlap (shorter length wins). */
export function mix(dst: Float32Array, src: Float32Array): Float32Array {
  return native.mix(dst, src)
}

/** {@link mix}, writing into `dst` instead of allocating a result. */
export function mixInPlace(dst: Float32Array, src: Float32Array): void {
  native.mixInPlace(dst, src)
}

/** Clamp every sample to the normalized full-scale range `[-1, 1]`. */
export function clamp(input: Float32Array): Float32Array {
  return native.clamp(input)
}

/** {@link clamp}, writing into `buf` instead of allocating a result. */
export function clampInPlace(buf: Float32Array): void {
  native.clampInPlace(buf)
}

/** Peak absolute amplitude across the buffer (0 for an empty buffer). */
export function peak(input: Float32Array): number {
  return native.peak(input)
}

/** Root-mean-square level across the buffer (0 for an empty buffer). */
export function rms(input: Float32Array): number {
  return native.rms(input)
}

/** Convert decibels to a linear amplitude factor (0 dB = 1, +6 dB ≈ 2). */
export function dbToLinear(db: number): number {
  return native.dbToLinear(db)
}

/** Convert a linear amplitude factor to decibels (1 = 0 dB). */
export function linearToDb(linear: number): number {
  return native.linearToDb(linear)
}

/** Apply a gain in decibels to every sample. Returns a new buffer. */
export function gainDb(input: Float32Array, db: number): Float32Array {
  return native.gainDb(input, db)
}

/** {@link gainDb}, writing into `buf` instead of allocating a result. */
export function gainDbInPlace(buf: Float32Array, db: number): void {
  native.gainDbInPlace(buf, db)
}

/** Soft-clip (saturate) toward `±threshold`. Returns a new buffer. */
export function softClip(input: Float32Array, threshold: number): Float32Array {
  return native.softClip(input, threshold)
}

/** {@link softClip}, writing into `buf` instead of allocating a result. */
export function softClipInPlace(buf: Float32Array, threshold: number): void {
  native.softClipInPlace(buf, threshold)
}
