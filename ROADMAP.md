# Roadmap

`@kryxjs/dsp` reaches `0.1.0` with the Processing-layer essentials: sample math,
a full biquad filter set, streaming linear resampling, and pipeline stages that
plug into `@kryxjs/core` (directly and via config through `StageRegistry`).

What comes next is grouped into horizons. As with the rest of Kryx, each item
earns its place by a measured need, not by default — "small scope, grow by proven
need."

## H1 — Completing the DSP core

- ✅ Higher-quality resampling: `SincResampler` (Kaiser-windowed-sinc, polyphase,
  anti-aliased), alongside the linear path. _(0.2.0)_
- ✅ dB helpers, soft-clip, limiter, DC blocker, delay/echo. _(0.2.0)_
- ✅ All-pass filter and a parametric `Equalizer` (biquad chain). _(0.3.0)_
- Frame-rate-agnostic stages that read the stream's sample rate from context
  (needs `kc-core`'s `StageContext` to carry the sample rate — cross-repo).

## H2 — Performance

- ✅ A benchmark suite (criterion) for the resampler, plus an accuracy harness
  that reports SNR — no "faster than X" claims without reproducible benchmarks.
- ✅ SIMD-friendly inner loops (let the Rust auto-vectorizer work; measure before
  hand-writing anything). Done in 0.4.0: independent accumulators plus exact
  rational phases, 5–8× on the sinc resampler. Hand-written intrinsics, 
  `target-cpu=native` and a Zig kernel were all measured and dropped — they
  bought nothing once the table layout was fixed.
- ✅ Criterion coverage for the filters, the equalizer, the effects and the
  sample math, with a copy-only case as the memory floor. Done in 0.5.0:
  `soft_clip` 8.9× (its `tanh` was a scalar library call), the 8-band equalizer
  2.3× and bit-exact (bands fused in skewed pairs so their serial recurrences
  overlap), `rms` 3.9× and `peak` 1.8× (independent accumulators). A two-sample
  unrolled biquad and hand-forced lanes in `soft_clip` were measured at 0% and
  dropped.
- ✅ Zero-copy sample passing across N-API. Done in 0.6.0: every operation the
  core already performs in place got an in-place binding, up to 30× faster than
  the copying form on a one-second buffer. The returning forms stay as the safe
  default. Measuring this also turned up a denormal cliff in the recursive
  processors (13–20× slower after silence), now fixed.

## H3 — Reach & effects

- ✅ More effects: delay / echo _(0.2.0)_, a compressor and a noise gate
  _(0.7.0)_ — both with soft knee / hold and metering, wired through the core,
  the pipeline stages, the registry and the SDK.
- ✅ Fuzzing + property tests on the resampler and filter stability _(0.7.0)_.
  Found two real bugs on the first run: a panic when a chunk was shorter than
  one output step (reachable at 192 kHz → 8 kHz), and a 16 GB allocation for an
  absurd rate ratio.
- ✅ An allocation-free resampling path (`process_into`), so the resampler can
  be used in a real-time callback _(0.7.0)_.
- A WASM target so the same DSP runs in the browser.
- Richer diagnostics and a small CLI for offline processing.

The public API (the SDK surface and the `dsp.*` stage names) is considered stable
for `0.1.x`; internals may change freely as these land.
