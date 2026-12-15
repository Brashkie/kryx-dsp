# @kryxjs/dsp

[![CI](https://github.com/Brashkie/kryx-dsp/actions/workflows/ci.yml/badge.svg)](https://github.com/Brashkie/kryx-dsp/actions/workflows/ci.yml)
[![npm](https://img.shields.io/npm/v/@kryxjs/dsp.svg)](https://www.npmjs.com/package/@kryxjs/dsp)
[![license](https://img.shields.io/badge/license-Apache--2.0-blue.svg)](./LICENSE)

**English** · [Español](./README.es.md)

Audio DSP processing for the [Kryx](https://github.com/Brashkie) ecosystem — the
**Processing layer**. A pure-Rust core (sample math + biquad filters + resampling,
plus pipeline stages for `@kryxjs/core`) with a thin TypeScript SDK over N-API.

It is the first real consumer of core's `Stage` / `Pipeline` / `StageRegistry`
surface: building it exercises and validates that API against a genuine workload.

## Install

```
npm install @kryxjs/dsp
```

## Quickstart (TypeScript / Node)

```ts
import { gain, peak, rms, Biquad } from '@kryxjs/dsp'

// Sample math — each call returns a new Float32Array (inputs are never mutated).
const quieter = gain(samples, 0.5) // −6 dB
const level = rms(samples)
const headroom = 1 - peak(samples)

// A biquad filter keeps state across calls, so filter a stream buffer by buffer.
const lp = Biquad.lowPass(48_000, 3_000) // sampleRate, cutoffHz, q = 0.707
for (const frame of frames) {
  emit(lp.process(frame))
}
```

### API

- `gain(samples, factor)` — linear gain (volume).
- `mix(dst, src)` — sum `src` into `dst` over the overlap.
- `clamp(samples)` — bound every sample to `[-1, 1]`.
- `peak(samples)` / `rms(samples)` — level metering.
- `dbToLinear(db)` / `linearToDb(lin)` / `gainDb(samples, db)` — decibel helpers.
- `softClip(samples, threshold)` — smooth saturation toward `±threshold`.
- `Biquad` — second-order IIR filter with `.process(samples)` and `.reset()`.
  Factories: `lowPass` / `highPass` / `bandPass` / `notch` / `allPass`
  (`sampleRate, freq, q?`) and `peaking` / `lowShelf` / `highShelf`
  (`sampleRate, freq, q, gainDb`).
- `Equalizer` — a parametric EQ: chain bands fluently
  (`new Equalizer().addPeaking(...).addHighShelf(...)`), then `.process(samples)`.
- `Resampler(fromHz, toHz)` — cheap streaming linear sample-rate conversion.
- `SincResampler(fromHz, toHz, quality?)` — high-quality **anti-aliased**
  resampling (Kaiser-windowed sinc); attenuates content above the new Nyquist.
  Also exposes `.isExact` and `.ratio`.
- Effects (stateful, `.process(samples)` / `.reset()`): `DcBlocker(r?)`,
  `Delay(maxSamples, delaySamples, feedback?, mix?)`, `Limiter(threshold?, release?)`.

All buffers are `Float32Array`. JS↔native calls stay coarse (whole buffers at a
time) so the crossing cost never outweighs the work.

## Using it from Rust (pipeline stages)

The core crate also exposes the DSP as `Stage`s, so you can compose a native
pipeline and even assemble one from config:

```rust
use kc_core::pipeline::{StageRegistry, StageConfig};
use kryx_dsp::register_dsp;

let mut reg = StageRegistry::new();
register_dsp(&mut reg);

// A low-pass → gain chain, described by config.
let pipeline = reg.build_pipeline(&[
    ("dsp.filter", StageConfig::new().set("cutoff", 3_000.0)),
    ("dsp.gain",   StageConfig::new().set("factor", 0.8)),
]).unwrap();
```

Audio frames are interpreted as **little-endian `f32` samples** — that's the DSP
layer's job; core stays byte-agnostic.

## Dependency on core

The Rust core depends on `kc-core`. In `crates/dsp-core/Cargo.toml` it points at a
local checkout (`path = "../../../kryx-core/crates/kc-core"`), expecting
`kryx-core` and `kryx-dsp` to sit side by side. Switch to a git dependency if you
prefer:

```toml
kc-core = { git = "https://github.com/Brashkie/kryx-core" }
```

## Layout

```
crates/dsp-core   pure Rust: samples, biquad, equalizer, resample, effects, stages, registry
crates/dsp-node   N-API bindings (cdylib)
src               TypeScript SDK
test              vitest unit (mock) + integration (real .node)
```

## Build & test

```
npm run test:rust            # Rust core (cargo test --workspace --exclude dsp-node)
npm run build:debug          # compile the native addon + TS
npm run test:vitest          # SDK unit + integration (vitest)
npm run typecheck            # tsc --noEmit
npm run lint                 # biome
```

Benchmarks and the accuracy harness:

```
cargo bench -p kryx-dsp --bench resample                      # criterion timings
cargo run -q --release -p kryx-dsp --example verify_resample  # accuracy, SNR dB
```

Before committing, format both sides: `npm run format:rust` (cargo fmt) and
`npm run format` (biome).

## Performance

For a rational rate ratio — every standard pair, 48 kHz ↔ 44.1 kHz included —
`SincResampler` reduces the ratio and builds exactly the phases the output
visits (147 rows for 48k → 44.1k, not 512), so the table is cache-resident,
each output sample reads one row instead of two, and nothing is interpolated.
Other ratios fall back to a 512-row interpolated grid; `.isExact` tells you
which path a pair took.

One second of 48 kHz mono, measured by the criterion suites above, so
"× realtime" is `1 s / time`:

| case                  | time     | × realtime |
| --------------------- | -------- | ---------- |
| sinc 48k → 44.1k, q16 | 0.708 ms | 1 410×     |
| sinc 48k → 24k, q16   | 0.278 ms | 3 600×     |
| sinc 44.1k → 48k, q32 | 1.465 ms | 680×       |
| equalizer, 8 bands    | 657 µs   | 1 520×     |
| biquad, one band      | 189 µs   | 5 300×     |
| soft clip             | 68 µs    | 14 700×    |
| peak / rms            | 13 / 8 µs | 75 000×+  |

The resampler is 5–8× faster than `0.3.0` at identical accuracy (96–103 dB SNR
against an analytic tone). The 8-band equalizer is 2.3× faster than `0.4.0` and
**bit-identical** to it: its bands are fused in skewed pairs so their serial
recurrences overlap, which reorders the work and not the arithmetic. `soft_clip`
is 8.9× faster, within 1.5 f32 ULP of `f32::tanh`.

All of it with no `unsafe`, no intrinsics and no second language — the core
still carries `#![forbid(unsafe_code)]`. [PERF.md](./PERF.md) has the method, the
numbers, and the approaches that were measured and dropped for buying nothing.

## Roadmap

`0.1.0` is the first stable release (samples, biquad set, resampling, pipeline
stages + registry, TS SDK). What's next lives in [ROADMAP.md](./ROADMAP.md):
higher-quality (windowed-sinc) resampling, more effects (delay, compressor), and
a WASM target.

Part of the Kryx multimedia ecosystem · Apache-2.0
