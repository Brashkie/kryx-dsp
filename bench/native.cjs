#!/usr/bin/env node
// Benchmark for the JS <-> native boundary. Measures what a JS caller actually
// pays per call, which the Rust-side criterion suites cannot see: argument
// conversion, buffer copies and the allocation of each returned buffer.
//
// No dependencies — plain Node and `process.hrtime.bigint()`. Run with:
//   node bench/native.cjs
// after `npm run build:native` (or build:native:debug).

const native = require('../index.js')

const N = 48_000 // one second of 48 kHz mono
const SR = 48_000

/** Deterministic two-tone signal with a little noise-like detail. */
function signal(n) {
  const v = new Float32Array(n)
  for (let i = 0; i < n; i++) {
    v[i] =
      Math.sin(i * 0.07) * 0.6 +
      Math.sin(i * 0.31) * 0.25 +
      (((i * 7919) % 1009) / 1009 - 0.5) * 0.05
  }
  return v
}

/**
 * Time `fn` and return nanoseconds per call.
 *
 * Runs batches until each lasts at least `minBatchNs`, so the clock's own
 * resolution never dominates, then reports the median batch. The median is
 * deliberate: a mean would fold in whichever batch the OS decided to interrupt.
 */
const SMOKE = process.argv.includes('--smoke')

function timeNs(fn, { batches = SMOKE ? 1 : 7, minBatchNs = SMOKE ? 1e5 : 30e6 } = {}) {
  // Warm up, and let the JIT settle on one shape.
  for (let i = 0; i < 50; i++) fn()

  // Calibrate: how many iterations fill a batch.
  let iters = 1
  for (;;) {
    const t0 = process.hrtime.bigint()
    for (let i = 0; i < iters; i++) fn()
    const dt = Number(process.hrtime.bigint() - t0)
    if (dt >= minBatchNs || iters >= 1e7) break
    iters = Math.max(iters + 1, Math.ceil((iters * minBatchNs) / Math.max(dt, 1)))
  }

  const samples = []
  for (let b = 0; b < batches; b++) {
    const t0 = process.hrtime.bigint()
    for (let i = 0; i < iters; i++) fn()
    samples.push(Number(process.hrtime.bigint() - t0) / iters)
  }
  samples.sort((a, b) => a - b)
  return samples[samples.length >> 1]
}

const rows = []
function record(group, name, ns, note) {
  rows.push({ group, name, ns, note: note || '' })
}

function report() {
  const w = (s, n) => String(s).padEnd(n)
  const r = (s, n) => String(s).padStart(n)
  let last = null
  console.log(`\n${w('operation', 28)}${r('us/call', 10)}${r('ns/sample', 12)}  note`)
  console.log('-'.repeat(76))
  for (const row of rows) {
    if (row.group !== last) {
      console.log(`${row.group}:`)
      last = row.group
    }
    console.log(
      `  ${w(row.name, 26)}${r((row.ns / 1000).toFixed(1), 10)}${r((row.ns / N).toFixed(3), 12)}  ${row.note}`,
    )
  }
  console.log()
}

function main() {
  const input = signal(N)
  console.log(`@kryxjs/dsp native boundary — ${N} samples per call (1 s of ${SR} Hz mono)`)
  console.log(`node ${process.version}, core ${native.coreVersion()}`)

  // A scratch buffer for the in-place calls, so the input stays pristine.
  const scratch = Float32Array.from(input)

  // ─── sample math: one call, one buffer in, one buffer out ────────────────
  record(
    'samples',
    'gain',
    timeNs(() => native.gain(input, 0.5)),
  )
  record(
    'samples',
    'gain (in place)',
    timeNs(() => native.gainInPlace(scratch, 1.0)),
    'zero-copy',
  )
  record(
    'samples',
    'clamp',
    timeNs(() => native.clamp(input)),
  )
  record(
    'samples',
    'clamp (in place)',
    timeNs(() => native.clampInPlace(scratch)),
    'zero-copy',
  )
  record(
    'samples',
    'mix',
    timeNs(() => native.mix(input, input)),
  )
  record(
    'samples',
    'mix (in place)',
    timeNs(() => native.mixInPlace(scratch, input)),
    'zero-copy',
  )
  record(
    'samples',
    'peak',
    timeNs(() => native.peak(input)),
    'returns a number',
  )
  record(
    'samples',
    'rms',
    timeNs(() => native.rms(input)),
    'returns a number',
  )
  record(
    'samples',
    'softClip',
    timeNs(() => native.softClip(input, 0.8)),
  )
  record(
    'samples',
    'softClip (in place)',
    timeNs(() => native.softClipInPlace(scratch, 0.8)),
    'zero-copy',
  )

  // A pure-JS gain, to size the boundary against doing the work in JS.
  const jsBuf = new Float32Array(N)
  record(
    'samples',
    'gain (pure JS, no FFI)',
    timeNs(() => {
      for (let i = 0; i < N; i++) jsBuf[i] = input[i] * 0.5
    }),
    'reference',
  )

  // Crossing cost on its own: smallest possible payload, same call shape.
  const one = new Float32Array(1)
  record(
    'samples',
    'gain (1 sample)',
    timeNs(() => native.gain(one, 0.5)),
    'call overhead',
  )

  // ─── stateful processors ─────────────────────────────────────────────────
  const biquad = native.Biquad.lowPass(SR, 1_000, Math.SQRT1_2)
  record(
    'filters',
    'Biquad.process',
    timeNs(() => biquad.process(input)),
  )
  record(
    'filters',
    'Biquad.processInPlace',
    timeNs(() => biquad.processInPlace(scratch)),
    'zero-copy',
  )

  const eq = new native.Equalizer()
  for (let k = 0; k < 8; k++) {
    eq.addPeaking(SR, Math.min(100 * 2 ** k, SR / 2.2), 1.0, 3.0)
  }
  record(
    'filters',
    'Equalizer.process (8)',
    timeNs(() => eq.process(input)),
  )
  record(
    'filters',
    'Equalizer.inPlace (8)',
    timeNs(() => eq.processInPlace(scratch)),
    'zero-copy',
  )

  const sinc = new native.SincResampler(48_000, 44_100, 16)
  record(
    'resample',
    'SincResampler.process',
    timeNs(() => sinc.process(input)),
    'exact phases',
  )
  const lin = new native.Resampler(48_000, 44_100)
  record(
    'resample',
    'Resampler.process',
    timeNs(() => lin.process(input)),
  )

  // ─── effects ─────────────────────────────────────────────────────────────
  const dc = new native.DcBlocker(0.995)
  record(
    'effects',
    'DcBlocker.process',
    timeNs(() => dc.process(input)),
  )
  record(
    'effects',
    'DcBlocker.inPlace',
    timeNs(() => dc.processInPlace(scratch)),
    'zero-copy',
  )
  const lim = new native.Limiter(0.8, 0.999)
  record(
    'effects',
    'Limiter.process',
    timeNs(() => lim.process(input)),
  )
  record(
    'effects',
    'Limiter.inPlace',
    timeNs(() => lim.processInPlace(scratch)),
    'zero-copy',
  )

  report()

  // ─── per-call cost against chunk size ────────────────────────────────────
  // Real callers push blocks of a few hundred to a few thousand samples, where
  // the fixed cost of a call matters more than the throughput.
  console.log('cost per call against chunk size (us), Biquad:')
  const head = ['chunk', 'process', 'inPlace', 'saved']
  console.log(
    `  ${head[0].padStart(6)}${head[1].padStart(11)}${head[2].padStart(11)}${head[3].padStart(9)}`,
  )
  for (const n of SMOKE ? [1_024] : [64, 256, 1_024, 4_096, 16_384, 48_000]) {
    const b = new Float32Array(n)
    b.set(input.subarray(0, n))
    const f = native.Biquad.lowPass(SR, 1_000, Math.SQRT1_2)
    const copy = timeNs(() => f.process(b))
    const place = timeNs(() => f.processInPlace(b))
    const us = (v) => (v / 1000).toFixed(2)
    console.log(
      `  ${String(n).padStart(6)}${us(copy).padStart(11)}${us(place).padStart(11)}${`${(copy / place).toFixed(1)}x`.padStart(9)}`,
    )
  }
  console.log()
}

main()
