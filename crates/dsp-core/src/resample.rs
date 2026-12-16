//! Sample-rate conversion — a streaming linear resampler.
//!
//! [`LinearResampler`] converts audio from one sample rate to another by linear
//! interpolation, keeping fractional-position state across buffers so a stream
//! can be resampled frame by frame with no clicks at the seams. Pure math, no
//! Kryx types — [`crate::stages::ResampleStage`] wraps it as a pipeline stage.
//!
//! Linear interpolation is cheap and click-free but not alias-free; high-quality
//! (windowed-sinc / polyphase) resampling is a later milestone. For large ratio
//! changes, filter first (e.g. a [`crate::biquad::Biquad`] low-pass) when
//! downsampling to tame aliasing.

/// A streaming linear resampler. Build with [`new`](Self::new), then feed
/// buffers through [`process`](Self::process); state carries across calls.
#[derive(Debug, Clone)]
pub struct LinearResampler {
    /// Input samples consumed per output sample (`from / to`).
    step: f64,
    /// Read position in the virtual index space `[-1, len)`, where `-1` is the
    /// previous buffer's last sample.
    pos: f64,
    /// Last sample of the previous buffer (virtual index `-1`).
    prev: f32,
    /// Whether `prev` holds a real sample yet.
    primed: bool,
}

impl LinearResampler {
    /// A resampler from `from_hz` to `to_hz`. Equal rates give a pass-through.
    pub fn new(from_hz: f32, to_hz: f32) -> Self {
        // Bounded for the same reason as the sinc path: an absurd pair would
        // otherwise ask for an unbounded number of output samples per buffer.
        let step = (from_hz as f64 / (to_hz as f64).max(1.0e-9))
            .clamp(1.0 / MAX_RATE_RATIO, MAX_RATE_RATIO);
        Self {
            step,
            pos: 0.0,
            prev: 0.0,
            primed: false,
        }
    }

    /// Output samples per input sample (`to / from`). Useful to size buffers.
    pub fn ratio(&self) -> f64 {
        1.0 / self.step
    }

    /// Resample a buffer. Returns the output samples produced from this chunk;
    /// the fractional boundary is carried into the next call.
    pub fn process(&mut self, input: &[f32]) -> Vec<f32> {
        let mut out = vec![0.0; self.max_output_len(input.len())];
        let produced = self.process_into(input, &mut out).unwrap_or(0);
        out.truncate(produced);
        out
    }

    /// Upper bound on how many samples [`process_into`](Self::process_into)
    /// can produce from an input of `input_len`.
    pub fn max_output_len(&self, input_len: usize) -> usize {
        if input_len == 0 {
            return 0;
        }
        ((input_len as f64 - self.pos) / self.step).ceil().max(0.0) as usize + 2
    }

    /// Resample into a buffer the caller owns, returning how many samples were
    /// written — the allocation-free path, for a real-time callback that must
    /// not reach the allocator.
    ///
    /// Returns `None` and consumes nothing if `out` is shorter than
    /// [`max_output_len`](Self::max_output_len).
    pub fn process_into(&mut self, input: &[f32], out: &mut [f32]) -> Option<usize> {
        if out.len() < self.max_output_len(input.len()) {
            return None;
        }
        let n = input.len();
        if n == 0 {
            return Some(0);
        }
        let mut k = 0usize;
        // Produce while both interpolation taps (floor(pos), floor(pos)+1) are
        // available inside this buffer. The last fractional sample is emitted on
        // the next call, where input[n-1] becomes the virtual index -1 (`prev`).
        while self.pos < n as f64 - 1.0 && k < out.len() {
            let i = self.pos.floor();
            let frac = (self.pos - i) as f32;
            let a = self.sample(input, i as i64);
            let b = self.sample(input, i as i64 + 1);
            out[k] = a + (b - a) * frac;
            k += 1;
            self.pos += self.step;
        }
        // Shift the reference frame: this buffer's last sample becomes `prev`.
        self.prev = input[n - 1];
        self.primed = true;
        self.pos -= n as f64;
        Some(k)
    }

    /// Clear state (as if starting a fresh stream); keeps the rate ratio.
    pub fn reset(&mut self) {
        self.pos = 0.0;
        self.prev = 0.0;
        self.primed = false;
    }

    /// Read virtual index `k`: `-1` is `prev`, `0..n` indexes `input`, out of
    /// range clamps to the nearest edge.
    fn sample(&self, input: &[f32], k: i64) -> f32 {
        if k < 0 {
            if self.primed {
                self.prev
            } else {
                input[0]
            }
        } else {
            let k = k as usize;
            if k < input.len() {
                input[k]
            } else {
                input[input.len() - 1]
            }
        }
    }
}

// ─── High-quality windowed-sinc resampler ────────────────────────────────────

/// Modified Bessel function of the first kind, order 0 (series expansion).
fn bessel_i0(x: f64) -> f64 {
    let mut sum = 1.0;
    let mut term = 1.0;
    let mut k = 1.0;
    loop {
        term *= (x * x) / (4.0 * k * k);
        sum += term;
        if term < 1.0e-12 * sum {
            break;
        }
        k += 1.0;
    }
    sum
}

#[inline]
fn sinc(x: f64) -> f64 {
    if x.abs() < 1.0e-9 {
        1.0
    } else {
        let px = std::f64::consts::PI * x;
        px.sin() / px
    }
}

/// Lanes carried by the polyphase kernel. Eight f32 is one 256-bit vector, and
/// on narrower machines the compiler splits it into two 128-bit ones.
const LANES: usize = 8;

/// One output sample from a single exact phase row: `sum(w[m] * t[m])`.
///
/// Same accumulator shape as [`dot_phase`], and half the work: one coefficient
/// load per tap instead of two, and no interpolation.
#[inline]
fn dot_row(t: &[f32], w: &[f32]) -> f32 {
    let taps = t.len().min(w.len());
    let full = taps - taps % LANES;
    let mut acc = [0.0f32; LANES];

    for (x, xw) in t[..full]
        .chunks_exact(LANES)
        .zip(w[..full].chunks_exact(LANES))
    {
        let (x, xw): (&[f32; LANES], &[f32; LANES]) = match (x.try_into(), xw.try_into()) {
            (Ok(a), Ok(b)) => (a, b),
            _ => unreachable!(),
        };
        for l in 0..LANES {
            acc[l] += xw[l] * x[l];
        }
    }

    let mut y = ((acc[0] + acc[4]) + (acc[1] + acc[5])) + ((acc[2] + acc[6]) + (acc[3] + acc[7]));
    for m in full..taps {
        y += w[m] * t[m];
    }
    y
}

/// One output sample: `sum(w[m] * lerp(t0[m], t1[m], a))` over the whole kernel.
///
/// The accumulator is an array, not a scalar, on purpose. f32 addition is not
/// associative, so a single `y += ...` forces the compiler to keep the exact
/// left-to-right order and the reduction becomes a serial dependency chain —
/// one add latency per tap, and no vectorization. With `LANES` independent
/// partial sums the chain is cut into `LANES` parallel ones, which is the form
/// an autovectorizer can turn into vector FMAs. Measured: ~3x on 32 taps.
///
/// The coefficient is written `t0 + (t1 - t0) * a` rather than
/// `t0 * (1 - a) + t1 * a`: same value, one multiply instead of two, and it
/// maps to a single FMA.
#[inline]
fn dot_phase(t0: &[f32], t1: &[f32], w: &[f32], a: f32) -> f32 {
    let taps = w.len();
    let full = taps - taps % LANES;
    let mut acc = [0.0f32; LANES];

    for ((x0, x1), xw) in t0[..full]
        .chunks_exact(LANES)
        .zip(t1[..full].chunks_exact(LANES))
        .zip(w[..full].chunks_exact(LANES))
    {
        // Fixed-size views: the length is known at compile time here, so the
        // body below indexes without a bounds check per element.
        let (x0, x1, xw): (&[f32; LANES], &[f32; LANES], &[f32; LANES]) =
            match (x0.try_into(), x1.try_into(), xw.try_into()) {
                (Ok(a), Ok(b), Ok(c)) => (a, b, c),
                _ => unreachable!(),
            };
        for l in 0..LANES {
            acc[l] += xw[l] * (x0[l] + (x1[l] - x0[l]) * a);
        }
    }

    // Pairwise tree, so the final fold is log2(LANES) deep rather than linear.
    let mut y = ((acc[0] + acc[4]) + (acc[1] + acc[5])) + ((acc[2] + acc[6]) + (acc[3] + acc[7]));
    for m in full..taps {
        y += w[m] * (t0[m] + (t1[m] - t0[m]) * a);
    }
    y
}

/// A streaming high-quality resampler using a Kaiser-windowed-sinc kernel,
/// evaluated through a precomputed polyphase table with linear phase
/// interpolation. Unlike [`LinearResampler`], it is anti-aliased: when
/// downsampling it attenuates content above the new Nyquist frequency.
///
/// `quality` is the number of sinc zero-crossings per side (taps = `2 * quality`);
/// 16 is a good default. Higher is sharper and costlier. State carries across
/// `process` calls, so a stream stays seamless.
/// How the phase of each output sample is resolved against the table.
#[derive(Debug, Clone)]
enum Phase {
    /// The rate ratio reduced to `den / num`, so every output sample lands
    /// exactly on one of `num` table rows. No interpolation, one row read per
    /// output sample, and the phase is tracked in integers so it never drifts.
    Exact { num: usize, den: usize, p: usize },
    /// Arbitrary ratio (the reduced phase count would not fit a sane table):
    /// a fixed grid of rows with linear interpolation between neighbours.
    Interp { step: f64, frac: f64 },
}

/// Widest rate ratio either resampler will accept, in each direction.
///
/// 1024:1 covers every real conversion by a wide margin — 192 kHz down to
/// 187 Hz. Without a bound, a nonsensical pair such as 1 µHz to 1 GHz asks for
/// 10^18 output samples per buffer, which a fuzz test duly turned into a 16 GB
/// allocation.
const MAX_RATE_RATIO: f64 = 1024.0;

/// Rows in the interpolated fallback grid.
const INTERP_ROWS: usize = 512;

/// Largest exact table accepted, in coefficients. Past this the table stops
/// being cache-resident and the interpolated grid is the cheaper trade.
const MAX_EXACT_COEFFS: usize = 1 << 15;

/// A streaming high-quality resampler using a Kaiser-windowed-sinc kernel
/// evaluated through a precomputed polyphase table. Unlike [`LinearResampler`],
/// it is anti-aliased: when downsampling it attenuates content above the new
/// Nyquist frequency.
///
/// For a rational rate ratio — which every standard pair is, 48k↔44.1k included
/// — the table holds the exact phases of the reduced ratio (160 rows for
/// 44.1→48) and each output sample reads a single row. Other ratios fall back
/// to a 512-row grid with linear interpolation between rows.
///
/// `quality` is the number of sinc zero-crossings per side (taps = `2 * quality`);
/// 16 is a good default. Higher is sharper and costlier. State carries across
/// `process` calls, so a stream stays seamless.
#[derive(Debug, Clone)]
pub struct SincResampler {
    zc: usize,
    taps: usize,
    /// Output samples per input sample.
    ratio: f64,
    /// Polyphase coefficients, `rows * taps`, each row normalized to unity DC
    /// gain. The interpolated mode appends one extra row so the last phase has
    /// a neighbour to interpolate towards.
    table: Vec<f32>,
    phase: Phase,
    /// Working buffer: `taps - 1` left-context samples followed by pending input.
    buf: Vec<f32>,
    /// Read head: index into `buf` of the input sample the current output sits on.
    n: usize,
}

impl SincResampler {
    /// A resampler from `from_hz` to `to_hz` with the given `quality`
    /// (zero-crossings per side; clamped to at least 2). Equal rates still filter.
    pub fn new(from_hz: f32, to_hz: f32, quality: u32) -> Self {
        let zc = (quality as usize).max(2);
        let taps = 2 * zc;
        let from = (from_hz as f64).max(1.0e-9);
        let to = (to_hz as f64).max(1.0e-9);
        let ratio = (to / from).clamp(1.0 / MAX_RATE_RATIO, MAX_RATE_RATIO);
        let cutoff = ratio.min(1.0);

        // Try to express the ratio exactly. `num` is how many distinct phases
        // the output visits, `den` how far the read head advances per output.
        let phase = match reduce_ratio(from, to) {
            Some((num, den)) if num.saturating_mul(taps) <= MAX_EXACT_COEFFS => {
                Phase::Exact { num, den, p: 0 }
            }
            _ => Phase::Interp {
                step: 1.0 / ratio,
                frac: 0.0,
            },
        };

        let (rows, extra) = match phase {
            Phase::Exact { num, .. } => (num, 0),
            Phase::Interp { .. } => (INTERP_ROWS, 1),
        };
        let table = build_table(rows, extra, taps, zc, cutoff);

        Self {
            zc,
            taps,
            ratio,
            table,
            phase,
            buf: vec![0.0; taps - 1],
            n: zc - 1,
        }
    }

    /// Output samples per input sample (`to / from`).
    pub fn ratio(&self) -> f64 {
        self.ratio
    }

    /// Whether this rate pair resolved to exact rational phases (no phase
    /// interpolation). True for every standard rate pair.
    pub fn is_exact(&self) -> bool {
        matches!(self.phase, Phase::Exact { .. })
    }

    /// Resample a buffer, returning the samples produced from this chunk.
    pub fn process(&mut self, input: &[f32]) -> Vec<f32> {
        let mut out = vec![0.0; self.max_output_len(input.len())];
        let produced = self.process_into(input, &mut out).unwrap_or(0);
        out.truncate(produced);
        out
    }

    /// Upper bound on how many samples [`process_into`](Self::process_into)
    /// can produce from `input_len` more input, given what is already buffered.
    pub fn max_output_len(&self, input_len: usize) -> usize {
        let len = self.buf.len() + input_len;
        let consumed = self.n + self.zc;
        if len <= consumed {
            return 0;
        }
        // One output per `1 / ratio` input samples, plus slack for the frame
        // the read head is sitting inside.
        ((len - consumed) as f64 * self.ratio).ceil() as usize + 2
    }

    /// Resample into a buffer the caller owns, returning how many samples were
    /// written — the allocation-free path, for a real-time callback that must
    /// not reach the allocator.
    ///
    /// Returns `None` and consumes nothing if `out` is shorter than
    /// [`max_output_len`](Self::max_output_len), so a short buffer can never
    /// silently drop audio or desynchronise the stream.
    pub fn process_into(&mut self, input: &[f32], out: &mut [f32]) -> Option<usize> {
        if out.len() < self.max_output_len(input.len()) {
            return None;
        }
        if input.is_empty() {
            return Some(0);
        }
        self.buf.extend_from_slice(input);

        // Hoist every field the hot loop reads: through `&mut self` the
        // compiler must assume each one can change, and would reload it.
        let taps = self.taps;
        let zc = self.zc;
        let len = self.buf.len();
        let table = &self.table[..];
        let buf = &self.buf[..];

        let mut n = self.n;
        let mut k = 0usize;

        // `n + zc < len` is the same bound as the fractional form: the kernel
        // reads `buf[n - (zc - 1) ..= n + zc]`.
        match &mut self.phase {
            Phase::Exact { num, den, p } => {
                while n + zc < len && k < out.len() {
                    let row = &table[*p * taps..*p * taps + taps];
                    let w = &buf[n - (zc - 1)..n + zc + 1];
                    out[k] = dot_row(row, w);
                    k += 1;

                    *p += *den;
                    n += *p / *num;
                    *p %= *num;
                }
            }
            Phase::Interp { step, frac } => {
                while n + zc < len && k < out.len() {
                    let fp = *frac * INTERP_ROWS as f64;
                    let pi = fp.floor() as usize;
                    let a = (fp - pi as f64) as f32;

                    // Rows `pi` and `pi + 1` are adjacent, so one slice covers
                    // both and the bounds check happens once per output sample.
                    let (t0, t1) = table[pi * taps..(pi + 2) * taps].split_at(taps);
                    let w = &buf[n - (zc - 1)..n + zc + 1];
                    out[k] = dot_phase(t0, t1, w, a);
                    k += 1;

                    *frac += *step;
                    let whole = frac.floor();
                    n += whole as usize;
                    *frac -= whole;
                }
            }
        }
        self.n = n;

        // Drop consumed samples, keeping `zc - 1` of left context.
        //
        // The read head can finish *past* the end of the buffer: when the rate
        // ratio is large enough, a single output step skips more input than the
        // chunk contained. So the drain is clamped to what is actually there
        // and the surplus stays in `n`, which keeps the head in the right place
        // once the next chunk arrives. Found by `robustness.rs`, and reachable
        // with ordinary rates — 192 kHz to 8 kHz steps 24 samples at a time, so
        // any chunk shorter than that used to panic here.
        if self.n > zc - 1 {
            let drop = (self.n - (zc - 1)).min(self.buf.len());
            self.buf.drain(0..drop);
            self.n -= drop;
        }
        Some(k)
    }

    /// Clear state (fresh stream); keeps the rate ratio and kernel.
    pub fn reset(&mut self) {
        self.buf.clear();
        self.buf.resize(self.taps - 1, 0.0);
        self.n = self.zc - 1;
        match &mut self.phase {
            Phase::Exact { p, .. } => *p = 0,
            Phase::Interp { frac, .. } => *frac = 0.0,
        }
    }
}

/// Reduce `to / from` to the smallest integer pair, when both rates are whole
/// numbers of hertz. Returns `(num, den)` such that the read head advances
/// `den / num` input samples per output sample, so the output visits exactly
/// `num` distinct phases.
fn reduce_ratio(from: f64, to: f64) -> Option<(usize, usize)> {
    let (fi, ti) = (from.round(), to.round());
    if (from - fi).abs() > 1.0e-6 || (to - ti).abs() > 1.0e-6 {
        return None;
    }
    if !(1.0..=1.0e9).contains(&fi) || !(1.0..=1.0e9).contains(&ti) {
        return None;
    }
    let (mut a, mut b) = (fi as u64, ti as u64);
    while b != 0 {
        let t = a % b;
        a = b;
        b = t;
    }
    Some(((ti as u64 / a) as usize, (fi as u64 / a) as usize))
}

/// Build `rows + extra` normalized phase rows of a Kaiser-windowed sinc.
fn build_table(rows: usize, extra: usize, taps: usize, zc: usize, cutoff: f64) -> Vec<f32> {
    const BETA: f64 = 9.0;
    let i0_beta = bessel_i0(BETA);
    let mut table = vec![0.0f32; (rows + extra) * taps];

    for p in 0..rows + extra {
        let frac = p as f64 / rows as f64;
        let row_start = p * taps;
        let mut acc = 0.0f64;
        for m in 0..taps {
            let off = frac + (zc as f64 - 1.0) - m as f64;
            let u = off / zc as f64;
            let w = if u.abs() >= 1.0 {
                0.0
            } else {
                bessel_i0(BETA * (1.0 - u * u).sqrt()) / i0_beta
            };
            let h = cutoff * sinc(cutoff * off) * w;
            table[row_start + m] = h as f32;
            acc += h;
        }
        // Normalize the phase row to unity DC gain.
        if acc.abs() > 1.0e-12 {
            for m in 0..taps {
                table[row_start + m] = (table[row_start + m] as f64 / acc) as f32;
            }
        }
    }
    table
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn equal_rates_pass_through() {
        let mut r = LinearResampler::new(48_000.0, 48_000.0);
        let out = r.process(&[0.0, 1.0, 2.0, 3.0, 4.0]);
        // step == 1: output tracks input (one-sample boundary latency).
        assert!(out.len() >= 4);
        for (i, &v) in out.iter().enumerate() {
            assert!((v - i as f32).abs() < 1e-5, "out[{i}]={v}");
        }
    }

    #[test]
    fn upsampling_doubles_count_roughly() {
        // 1 kHz → 2 kHz: about twice as many samples.
        let mut r = LinearResampler::new(1_000.0, 2_000.0);
        let input: Vec<f32> = (0..1_000).map(|n| n as f32).collect();
        let out = r.process(&input);
        assert!(
            (out.len() as i64 - 2_000).abs() < 4,
            "expected ~2000, got {}",
            out.len()
        );
    }

    #[test]
    fn downsampling_halves_count_roughly() {
        // 2 kHz → 1 kHz: about half as many samples.
        let mut r = LinearResampler::new(2_000.0, 1_000.0);
        let input: Vec<f32> = (0..1_000).map(|n| n as f32).collect();
        let out = r.process(&input);
        assert!(
            (out.len() as i64 - 500).abs() < 4,
            "expected ~500, got {}",
            out.len()
        );
    }

    #[test]
    fn interpolates_midpoints_when_doubling() {
        // A clean ramp upsampled 2× should yield half-integer midpoints.
        let mut r = LinearResampler::new(1_000.0, 2_000.0);
        let out = r.process(&[0.0, 2.0, 4.0, 6.0, 8.0]);
        // Expect values near 0, 1, 2, 3, 4, ... (step 1 over the ramp of step 2).
        for w in out.windows(2) {
            assert!((w[1] - w[0] - 1.0).abs() < 0.05, "step {:?}", w);
        }
    }

    #[test]
    fn seams_are_continuous_across_buffers() {
        // Feeding a ramp in two chunks must match feeding it whole.
        let full: Vec<f32> = (0..200).map(|n| n as f32).collect();
        let mut whole = LinearResampler::new(3_000.0, 2_000.0);
        let out_whole = whole.process(&full);

        let mut split = LinearResampler::new(3_000.0, 2_000.0);
        let mut out_split = split.process(&full[..100]);
        out_split.extend(split.process(&full[100..]));

        assert_eq!(out_whole.len(), out_split.len());
        for (a, b) in out_whole.iter().zip(&out_split) {
            assert!((a - b).abs() < 1e-4, "seam mismatch {a} vs {b}");
        }
    }

    #[test]
    fn empty_input_yields_empty() {
        let mut r = LinearResampler::new(48_000.0, 44_100.0);
        assert!(r.process(&[]).is_empty());
    }

    // ── SincResampler ──

    use std::f32::consts::PI;

    #[test]
    fn sinc_passes_dc_and_counts() {
        let mut up = SincResampler::new(24_000.0, 48_000.0, 16);
        let out = up.process(&vec![1.0; 1_000]);
        assert!((out.len() as i64 - 2_000).abs() < 40);
        assert!(
            (out[out.len() - 1] - 1.0).abs() < 1e-2,
            "DC {}",
            out[out.len() - 1]
        );
    }

    #[test]
    fn sinc_preserves_in_band_tone() {
        // 1 kHz through 48k→24k stays near unity amplitude.
        let mut r = SincResampler::new(48_000.0, 24_000.0, 16);
        let sig: Vec<f32> = (0..4_000)
            .map(|n| (2.0 * PI * 1_000.0 * n as f32 / 48_000.0).sin())
            .collect();
        let out = r.process(&sig);
        let peak = out[200..].iter().fold(0.0f32, |m, s| m.max(s.abs()));
        assert!((peak - 1.0).abs() < 0.05, "peak {peak}");
    }

    #[test]
    fn sinc_rejects_above_new_nyquist() {
        // 20 kHz when downsampling 48k→24k (new Nyquist 12k) must be killed.
        let mut r = SincResampler::new(48_000.0, 24_000.0, 16);
        let sig: Vec<f32> = (0..4_000)
            .map(|n| (2.0 * PI * 20_000.0 * n as f32 / 48_000.0).sin())
            .collect();
        let out = r.process(&sig);
        let peak = out[200..].iter().fold(0.0f32, |m, s| m.max(s.abs()));
        assert!(peak < 0.05, "aliased energy {peak} should be near zero");
    }

    #[test]
    fn sinc_seams_are_continuous() {
        let full: Vec<f32> = (0..600)
            .map(|n| (2.0 * PI * 997.0 * n as f32 / 48_000.0).sin())
            .collect();
        let mut whole = SincResampler::new(48_000.0, 44_100.0, 16);
        let out_whole = whole.process(&full);
        let mut split = SincResampler::new(48_000.0, 44_100.0, 16);
        let mut out_split = split.process(&full[..300]);
        out_split.extend(split.process(&full[300..]));
        let n = out_whole.len().min(out_split.len());
        for i in 0..n {
            assert!((out_whole[i] - out_split[i]).abs() < 1e-5, "seam at {i}");
        }
    }

    #[test]
    fn standard_rates_resolve_to_exact_phases() {
        // Every standard pair reduces to a small phase count, so no rate the
        // user is likely to ask for pays for phase interpolation.
        for (from, to) in [
            (48_000.0, 44_100.0),
            (44_100.0, 48_000.0),
            (48_000.0, 24_000.0),
            (22_050.0, 48_000.0),
            (8_000.0, 48_000.0),
            (192_000.0, 44_100.0),
            (48_000.0, 48_000.0),
        ] {
            assert!(
                SincResampler::new(from, to, 16).is_exact(),
                "{from} -> {to}"
            );
        }
        // A rate that is not a whole number of hertz cannot reduce, so it falls
        // back to the interpolated grid.
        assert!(!SincResampler::new(48_000.5, 44_100.0, 16).is_exact());
    }

    #[test]
    fn long_stream_does_not_drift() {
        // The exact path advances the phase in integers, so after many chunks
        // the output count is still exactly the ratio — no accumulated f64 error.
        let mut r = SincResampler::new(48_000.0, 44_100.0, 16);
        let chunk = vec![0.0f32; 1024];
        let mut total = 0usize;
        for _ in 0..200 {
            total += r.process(&chunk).len();
        }
        let want = (200.0 * 1024.0 * 44_100.0 / 48_000.0) as usize;
        assert!(
            (total as i64 - want as i64).abs() <= 1,
            "got {total}, want ~{want}"
        );
    }

    #[test]
    fn interp_path_still_resamples() {
        // The fallback must stay correct, not just compile: a 1 kHz tone keeps
        // its amplitude through a non-reducible rate change.
        let input: Vec<f32> = (0..4096)
            .map(|n| (2.0 * PI * 1_000.0 * n as f32 / 48_000.5).sin())
            .collect();
        let mut r = SincResampler::new(48_000.5, 44_100.0, 16);
        assert!(!r.is_exact());
        let out = r.process(&input);
        let peak = out[out.len() / 2..]
            .iter()
            .fold(0.0f32, |m, v| m.max(v.abs()));
        assert!((peak - 1.0).abs() < 0.05, "peak {peak}");
    }
}
