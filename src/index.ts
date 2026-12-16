//! @kryxjs/dsp — audio DSP processing for the Kryx ecosystem.
//
// The Processing layer: sample-level math (gain, mix, clamp, peak, rms) and a
// biquad filter, backed by a pure-Rust core through N-API. The Stage / Pipeline
// integration lives in the Rust core for composing pipelines natively.

export {
  gain,
  gainInPlace,
  mix,
  mixInPlace,
  clamp,
  clampInPlace,
  peak,
  rms,
  dbToLinear,
  linearToDb,
  gainDb,
  gainDbInPlace,
  softClip,
  softClipInPlace,
} from './samples.js'
export { Biquad } from './biquad.js'
export { Equalizer } from './equalizer.js'
export { Resampler, SincResampler } from './resampler.js'
export { Compressor, DcBlocker, Delay, Gate, Limiter } from './effects.js'
export { native } from './native.js'

/** Version of the `@kryxjs/dsp` package. */
export const VERSION = '0.7.0'
