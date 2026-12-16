# Changelog

## [0.7.0] — 2026-12-16

Closes H3's effects and H2's last item, and adds the property and fuzz suite the
package never had — which immediately found a bug reachable with ordinary rates.

### Fixed
- **Resampling in chunks shorter than one output step used to panic.** At
  192 kHz → 8 kHz the read head advances 24 input samples per output, so any
  buffer shorter than that left the head past the end of the internal buffer and
  the drain went out of range. Reachable in 0.6.0 and earlier with real rate
  pairs and small blocks. The drain is now clamped and the surplus is carried
  into the next call; 48 kHz → 8 kHz in 3-sample chunks is now bit-identical to
  one pass.
- **An absurd rate pair could ask for a 16 GB allocation.** A ratio is now
  clamped to 1024:1 in each direction — 192 kHz down to 187 Hz, well past any
  real conversion — so `1 µHz → 1 GHz` no longer tries to produce 10^18 samples
  from one buffer.

Both were found by the new test suite rather than in use.

### Added
- **`Compressor`** — feed-forward, with threshold, ratio, attack, release, a
  soft knee and makeup gain, plus `gain_reduction_db()` / `gainReductionDb` for
  metering. Where `Limiter` refuses to let the signal past a ceiling, this
  reduces gain proportionally: above the threshold, every `ratio` dB of input
  becomes 1 dB of output.
- **`Gate`** — threshold, attack, hold and release, with `gain()` for metering.
  The hold keeps it from chattering on material that hovers near the threshold.
- Both are wired through every layer: core, `dsp.compress` and `dsp.gate`
  pipeline stages, the registry, the N-API class and the TypeScript SDK, with
  in-place variants like the rest.
- **`process_into` / `max_output_len`** on both resamplers (SDK `processInto` /
  `maxOutputLen`). This is the last operation that could not run without
  allocating, because its output changes length — which meant the resampler
  could not be used in a real-time callback at all. It throws rather than
  silently dropping audio when the buffer is too small.
- `Equalizer::bands()` / `bands_mut()`, so a band can be retuned without
  rebuilding the chain.
- `crates/dsp-core/tests/robustness.rs` — 17 property and fuzz tests over every
  processor: filter stability across the whole frequency and Q range, chunked
  resampling against one pass, `process_into` against `process`, hostile input
  (infinities, NaN, denormals, 1e30) panicking nowhere, silence in giving
  silence out with no denormal state left behind, and empty buffers everywhere.
  The generator is a plain xorshift, so a failure reproduces exactly with no
  dependency added to do it.
- Criterion cases for the two new effects.

### Changed
- The compressor computes its gain with an in-crate `log2` and `exp2` rather
  than `log10` and `powf`. Measured at **1.52×** over the standard-library
  version on a one-second buffer, with the outputs agreeing to 4.2e-7 — about
  three ULP, and some eleven orders of magnitude below anything audible. Same
  reasoning as the `tanh` work in 0.5.0: a library call in a per-sample loop is
  the expensive part.

Measured on one second of 48 kHz mono: compressor 619 µs (1 600× realtime),
with a soft knee 733 µs, gate 231 µs (4 300×).

## [0.6.0] — 2026-12-15

The JS↔native boundary (ROADMAP H2) and a denormal performance cliff found while
measuring it. In-place calls are up to **30×** faster than the copying ones, and
the recursive filters no longer cost **13–20×** more after a stretch of silence.
Method and numbers are reproducible with `npm run bench:rust` and
`npm run bench:native`.

### Added
- In-place variants that write into the caller's `Float32Array` instead of
  copying the input and allocating a result: `gainInPlace`, `gainDbInPlace`,
  `clampInPlace`, `mixInPlace`, `softClipInPlace`, and `processInPlace` on
  `Biquad`, `Equalizer`, `DcBlocker`, `Delay` and `Limiter`. The returning forms
  are unchanged and remain the safe default; the in-place ones are for audio
  callbacks and per-block hot paths. On a 48 000-sample buffer: `gain` 126 µs →
  **4.4 µs**, `clamp` 140 µs → **4.7 µs**, `mix` 135 µs → **10.3 µs**,
  `softClip` 188 µs → **58 µs**, `DcBlocker` 224 µs → **94 µs**, `Biquad`
  307 µs → **180 µs**.
- `bench/native.cjs` — a dependency-free Node harness for the boundary, which
  the criterion suites cannot see. `npm run bench:native`; `--smoke` runs one
  short pass and is wired into CI.
- `npm run bench:rust`, and a benchmark for building the resampler's polyphase
  table so the one-time cost is visible on its own.

### Fixed
- **Denormal cliff in the recursive processors.** Fed silence, a recursive
  filter's state decays geometrically until it reaches the denormal range, where
  arithmetic leaves the fast path for microcode. Measured per 4 096-sample
  block after silence: `Biquad` 15.9× slower, `DcBlocker` 20.1×, `Limiter`
  13.5× — and it persists for as long as the stream stays quiet, which in a
  real-time callback is the difference between meeting the deadline and dropping
  out. The state is now snapped to zero once per buffer, which costs nothing
  measurable (a per-sample check measured 1.7–2.2× and was rejected) and bounds
  the damage to the single buffer in which the state crosses the boundary. All
  three now measure 1.0× after silence.

### Changed
- The resampler benchmark constructed the resampler inside the timed closure, so
  the one-time polyphase table build was reported as throughput. Construction is
  now outside the loop and timed separately. The 0.4.0 speedup ratios stand (both
  sides were measured on identical code), but the corrected per-buffer figures
  are lower: 48k→44.1k q16 **532 µs** per buffer plus **208 µs** once.

## [0.5.0] — 2026-12-15

Filters, effects and sample math (ROADMAP H2), measured the same way the
resampler was. `soft_clip` is **8.9×** faster, the 8-band equalizer **2.3×** and
bit-identical, `rms` **3.9×**. Still no `unsafe`, no intrinsics, no second
language. Reproducible with `npm run bench:rust`.

### Changed
- `soft_clip` no longer calls `f32::tanh`. That is a scalar library call, which
  blocks the vectorizer and made a stateless per-sample map the slowest
  operation in the crate — slower than a biquad. It is now computed in-crate
  from `(e - 1) / (e + 1)` with `e = exp(2u)`, arranged so nothing cancels and
  nothing branches, within about 1.5 f32 ULP of `f32::tanh` and clamped so the
  saturator can never overshoot its own threshold. 606 µs → **68 µs**.
- `Equalizer::process` runs bands two at a time in a single pass, the second
  lagging the first by one sample, so the two serial recurrences overlap instead
  of queueing. This reorders the work, not the arithmetic: the output is
  **bit-identical** to running the bands one after another, asserted for 1–6
  bands. 8 bands 1 517 µs → **657 µs**; 3 bands 562 µs → **343 µs**.
- `samples::peak` and `samples::rms` carry eight independent accumulators
  instead of one, so neither reduction is a serial chain. `rms` 30.6 µs →
  **7.9 µs** (near the memory floor), `peak` 22.7 µs → **12.8 µs**.

### Added
- `benches/filters.rs` — criterion coverage for the biquads, the equalizer, the
  effects and the sample math, including a copy-only case as the memory floor.
- Tests: `tanh_fast` against `f32::tanh` over a dense sweep, oddness, bounds and
  near-monotonicity; `soft_clip` never exceeding its threshold (infinities
  included); and `pairing_is_bit_exact` for the equalizer.
- Measured and dropped, for the record: a two-sample unrolled biquad (0%),
  hand-forced lanes in `soft_clip` (0%), and AVX2 reaching 41 µs there at the
  cost of `unsafe` runtime dispatch.

### Unchanged
- A single `Biquad` stays latency-bound at about 4 ns per sample; the win needed
  two chains to overlap, and one chain has nothing to overlap with. `limiter`,
  `dc_blocker`, `delay` and `gain` were measured and left alone.

## [0.4.0] — 2026-12-14

Resampler performance (ROADMAP H2). The sinc resampler is **5–8× faster** at
identical accuracy, and the win is algorithmic: no `unsafe`, no intrinsics, no
second language. Full method, numbers and the rejected approaches are in
`npm run bench:rust`.

### Changed
- `SincResampler` now resolves the rate ratio exactly when both rates are whole
  hertz. 48 kHz → 44.1 kHz reduces by gcd 300 to **147 phases**, so the table is
  L1-resident, each output sample reads one row instead of two, and there is no
  phase interpolation — which also removes interpolation error and any phase
  drift over long streams. Ratios that cannot reduce fall back to the previous
  512-row interpolated grid.
- The polyphase kernel accumulates into eight independent partial sums instead
  of one, so the reduction is no longer a serial dependency chain and the
  auto-vectorizer can take it. Coefficient windows are sliced once per output
  sample rather than indexed per tap.
- Measured on 1 s of 48 kHz mono: 48k→44.1k q16 3.84 ms → **0.708 ms** (5.4×),
  48k→24k q16 2.28 ms → **0.278 ms** (8.2×), 44.1k→48k q32 8.53 ms →
  **1.465 ms** (5.8×). SNR against an analytic tone is unchanged at 96–103 dB.

### Added
- `SincResampler::is_exact()` / `.isExact` — whether a rate pair took the
  exact-phase path. True for every standard pair.
- `SincResampler.ratio` on the SDK, matching the Rust `ratio()`.
- `benches/resample.rs` — criterion benchmark suite for both resamplers.
- `examples/verify_resample.rs` — accuracy harness: resamples a tone and reports
  SNR against the analytic result.
- Measured and dropped, for the record: SIMD intrinsics, `target-cpu=native`
  and a Zig `@Vector` kernel all measured 0% once the table layout was fixed.
- Tests: exact-path coverage for standard rate pairs, no-drift over a 200-chunk
  stream, and the interpolated fallback.

## [0.3.0] — 2026-11-18

Completes the DSP core (ROADMAP H1): all-pass filter and a parametric equalizer.

### Added
- `Biquad::all_pass` — unity-magnitude filter, phase shift only (phase
  correction, phasers, reverb building blocks). Also as `dsp.filter` kind
  `all_pass`.
- `Equalizer` — an ordered chain of biquad bands applied in series. Build it
  fluently from the filter set (`addPeaking`, `addLowShelf`, `addAllPass`, …).
  Pipeline stage `EqualizerStage` (`dsp.eq`).
- N-API + SDK: `Biquad.allPass` and the `Equalizer` class.
- Tests at every layer (all-pass unity magnitude, stacked-band gain).

## [0.2.0] — 2026-10-30

Higher-quality resampling, audio effects, and dB helpers (ROADMAP H1).

### Added
- `SincResampler` — streaming Kaiser-windowed-sinc resampler (polyphase table,
  anti-aliased: attenuates content above the new Nyquist when downsampling).
  `quality` = zero-crossings per side. The linear resampler stays as the cheap
  option.
- `effects`: `DcBlocker`, `Delay` (feedback + dry/wet mix), `Limiter` (peak),
  and stateless `soft_clip`.
- dB helpers in `samples`: `db_to_linear`, `linear_to_db`, `gain_db`.
- Pipeline stages: `ResampleStage` gained `linear` / `sinc` constructors;
  new `DcBlockerStage`, `DelayStage`, `LimiterStage`, `SoftClipStage`.
- Registry: `dsp.resample` takes `kind` (linear | sinc) + `quality`; new
  `dsp.dcblock`, `dsp.delay`, `dsp.limiter`, `dsp.softclip`.
- N-API + SDK: `SincResampler`, `DcBlocker`, `Delay`, `Limiter` classes and
  `dbToLinear` / `linearToDb` / `gainDb` / `softClip` functions.
- Tests at every layer (Rust core, SDK unit mocks, SDK integration over the real
  `.node`), including sinc anti-alias and seam continuity.

### Changed
- `ResampleStage::new` → `ResampleStage::linear` (plus `::sinc`).

## [0.1.0] — 2026-10-29

First stable release of the Kryx Processing layer. Consolidates M1–M3 and makes
the package github-ready.

### Summary
- Sample math: `gain`, `mix`, `clamp`, `peak`, `rms`.
- Biquad filters (RBJ): low/high-pass, band-pass, notch, peaking, low/high-shelf,
  with state that carries across frames.
- Streaming linear resampling (`Resampler`) with click-free buffer seams.
- Pipeline stages for `@kryxjs/core` (`GainStage`, `BiquadStage`, `ResampleStage`)
  and `register_dsp` to build them from config via `StageRegistry`.
- TypeScript SDK over N-API; pure-Rust core, zero runtime deps.

### Added (0.1.0 release engineering)
- Apache-2.0 `LICENSE` + `NOTICE`, bilingual `README.md` / `README.es.md` with
  badges, `ROADMAP.md`, and community files (CONTRIBUTING, CODE_OF_CONDUCT,
  SECURITY, issue/PR templates, dependabot).
- Dual CJS + ESM package (`.cjs` / `.mjs` / `.d.cts` / `.d.mts`), Biome
  (lint + format), `rust-toolchain.toml`, `.gitattributes`, `.npmignore`.
- CI (`ci.yml`) and release (`release.yml`) workflows, per-platform npm
  sub-packages for 7 targets via the `preartifacts` hook, `scripts/` helpers
  (`create-npm-dirs`, `fix-dts`, `sync-versions`).
- Configuration mirrors the `@kryxjs/core` (kryx-core) molde so the whole Kryx
  ecosystem stays consistent.

## [0.1.0-alpha.1] — 2026-10-28 (M3)

Resampling and a full biquad filter set.

### Added
- `resample::LinearResampler` — streaming linear sample-rate conversion with
  fractional-position state, so buffers join without clicks. `process`, `reset`,
  `ratio`.
- `biquad::Biquad` gains `band_pass`, `notch`, `peaking`, `low_shelf`,
  `high_shelf` (RBJ cookbook), alongside the existing low/high-pass.
- `stages::ResampleStage` (`dsp.resample`) and matching `BiquadStage`
  constructors for every filter kind.
- `registry`: `dsp.resample` (`from` / `to`), and `dsp.filter` now accepts
  `kind` = low_pass | high_pass | band_pass | notch | peaking | low_shelf |
  high_shelf, plus a `gain_db` param.
- N-API + SDK: `Resampler` class and the new `Biquad` factories
  (`bandPass`, `notch`, `peaking`, `lowShelf`, `highShelf`).
- Tests at every layer (Rust core, SDK unit with mocks, SDK integration over the
  real `.node`), including resampler seam-continuity.

## [0.1.0-alpha.0] — 2026-10-28 (M2)

N-API bindings and the TypeScript SDK — the package becomes usable from Node.

### Added
- Workspace layout: `crates/dsp-core` (pure Rust) + `crates/dsp-node` (N-API cdylib).
- Native bindings for the sample math (`gain`, `mix`, `clamp`, `peak`, `rms`) and
  the `Biquad` filter (`lowPass` / `highPass` factories, `process`, `reset`),
  all over `Float32Array`; plus `coreVersion()`.
- TypeScript SDK (`@kryxjs/dsp`): `gain` / `mix` / `clamp` / `peak` / `rms`, the
  `Biquad` class, and `VERSION`. Dual CJS + ESM via tsup, NodeNext types.
- Tooling: tsup (external native loader), napi bindings, vitest unit tests (mock
  the native contract) + integration tests (real `.node`).
  _(0.1.0 aligns all tooling with the kryx-core molde — see that entry.)_

### Notes
- M1's Rust core is unchanged; its sources moved under `crates/dsp-core/`.
- JS↔native calls are coarse (whole buffers), per the Kryx layer-5 principle.

## [0.1.0-M1] — 2026-10-28

First milestone: the DSP Rust core and its Kryx integration.

### Added
- `samples`: `gain`, `mix_into`, `clamp`, `peak`, `rms` — pure `f32` math.
- `biquad::Biquad`: RBJ-cookbook low-pass / high-pass IIR filter with persistent
  state and `reset`.
- `stages::GainStage` and `stages::BiquadStage` — implement `kc_core::pipeline::Stage`;
  interpret `MediaBuffer` bytes as little-endian `f32` samples, preserve the pts.
- `register_dsp(&mut StageRegistry)` — registers `dsp.gain` and `dsp.filter`,
  buildable from `StageConfig` (plugs into core 0.7.0's stage registry).
- `bytes_to_f32` / `f32_to_bytes` — alignment-safe LE sample codecs.
- 16 tests (samples, biquad DC/attenuation, stages through a real `Pipeline`,
  registry + config-assembled pipeline).
