//! Audio effects — small, stateful DSP blocks: DC blocker, delay/echo, limiter,
//! and a stateless soft-clip. Pure math, no Kryx types; [`crate::stages`] wraps
//! them as pipeline stages.

use crate::flush_denormal;

/// A DC blocker: a one-pole high-pass that removes the DC offset (0 Hz) while
/// passing everything else, via `y[n] = x[n] - x[n-1] + R * y[n-1]`.
#[derive(Debug, Clone)]
pub struct DcBlocker {
    r: f32,
    x1: f32,
    y1: f32,
}

impl DcBlocker {
    /// A DC blocker with pole `r` (0.995 is a good default; closer to 1.0 passes
    /// lower frequencies).
    pub fn new(r: f32) -> Self {
        Self {
            r,
            x1: 0.0,
            y1: 0.0,
        }
    }

    /// Process one sample, advancing state.
    #[inline]
    pub fn process_sample(&mut self, x: f32) -> f32 {
        let y = x - self.x1 + self.r * self.y1;
        self.x1 = x;
        self.y1 = y;
        y
    }

    /// Process a buffer in place.
    pub fn process(&mut self, buf: &mut [f32]) {
        for x in buf {
            *x = self.process_sample(*x);
        }
        self.flush_state();
    }

    /// Snap the state to zero once it has decayed into the denormal range.
    /// Once per buffer, not per sample: see [`Biquad::flush_state`] for why.
    #[inline]
    fn flush_state(&mut self) {
        self.x1 = flush_denormal(self.x1);
        self.y1 = flush_denormal(self.y1);
    }

    /// Clear state.
    pub fn reset(&mut self) {
        self.x1 = 0.0;
        self.y1 = 0.0;
    }
}

impl Default for DcBlocker {
    fn default() -> Self {
        Self::new(0.995)
    }
}

/// A delay line with feedback and a dry/wet mix (an echo).
#[derive(Debug, Clone)]
pub struct Delay {
    buf: Vec<f32>,
    idx: usize,
    delay: usize,
    feedback: f32,
    mix: f32,
}

impl Delay {
    /// A delay of `delay_samples` (capped at `max_delay_samples`), with
    /// `feedback` (0..1, how much of the echo re-circulates) and `mix`
    /// (0 = dry only, 1 = wet only).
    pub fn new(max_delay_samples: usize, delay_samples: usize, feedback: f32, mix: f32) -> Self {
        let cap = max_delay_samples.max(1);
        Self {
            buf: vec![0.0; cap],
            idx: 0,
            delay: delay_samples.min(cap - 1).max(1),
            feedback: feedback.clamp(0.0, 0.999),
            mix: mix.clamp(0.0, 1.0),
        }
    }

    /// Process one sample, advancing state.
    #[inline]
    pub fn process_sample(&mut self, x: f32) -> f32 {
        let cap = self.buf.len();
        let read = (self.idx + cap - self.delay) % cap;
        let d = self.buf[read];
        let y = x * (1.0 - self.mix) + d * self.mix;
        self.buf[self.idx] = x + d * self.feedback;
        self.idx = (self.idx + 1) % cap;
        y
    }

    /// Process a buffer in place.
    pub fn process(&mut self, buf: &mut [f32]) {
        for x in buf {
            *x = self.process_sample(*x);
        }
    }

    /// Clear the delay line.
    pub fn reset(&mut self) {
        self.buf.iter_mut().for_each(|s| *s = 0.0);
        self.idx = 0;
    }
}

/// A peak limiter: holds output below `threshold` by reducing gain when the
/// signal's envelope exceeds it, recovering at `release`.
#[derive(Debug, Clone)]
pub struct Limiter {
    threshold: f32,
    release: f32,
    env: f32,
}

impl Limiter {
    /// A limiter with the given linear `threshold` (e.g. 0.5) and `release`
    /// coefficient (0..1, closer to 1.0 recovers more slowly).
    pub fn new(threshold: f32, release: f32) -> Self {
        Self {
            threshold: threshold.max(1.0e-6),
            release: release.clamp(0.0, 0.99999),
            env: 0.0,
        }
    }

    /// Process one sample, advancing the envelope.
    #[inline]
    pub fn process_sample(&mut self, x: f32) -> f32 {
        self.env = x.abs().max(self.env * self.release);
        let gain = if self.env > self.threshold {
            self.threshold / self.env
        } else {
            1.0
        };
        x * gain
    }

    /// Process a buffer in place.
    pub fn process(&mut self, buf: &mut [f32]) {
        for x in buf {
            *x = self.process_sample(*x);
        }
        self.flush_state();
    }

    /// Snap the envelope to zero once it has decayed into the denormal range.
    /// Once per buffer, not per sample: see [`Biquad::flush_state`] for why.
    #[inline]
    fn flush_state(&mut self) {
        self.env = flush_denormal(self.env);
    }

    /// Clear state.
    pub fn reset(&mut self) {
        self.env = 0.0;
    }
}

/// 2 / ln(2) — turns `exp(2u)` into `2^(u * LOG2E_2)`.
const LOG2E_2: f32 = 2.885_39;

/// `tanh(u)`, within about 1.5 f32 ULP of [`f32::tanh`], branch-free, and built
/// only from arithmetic and bit moves so a loop over it vectorizes.
/// `f32::tanh` is a scalar library call, which blocks the vectorizer and made
/// this the slowest operation in the crate.
///
/// Exactly `tanh(u) = (e - 1) / (e + 1)` with `e = exp(2u)`, evaluated so that
/// the cancellation in `e - 1` never happens:
///
/// - `e` is `2^v` with `v = 2u / ln 2`, split into an integer `k` and a
///   fraction `f` in `[-0.5, 0.5]`, so `e = scale * (1 + q)` where
///   `scale = 2^k` and `q = 2^f - 1`.
/// - The polynomial computes `q` directly — factored so the leading 1 never
///   enters it — which keeps full relative accuracy as `u` approaches zero.
/// - Then `e - 1 = scale * q + (scale - 1)` and `e + 1 = scale * q + (scale + 1)`.
///   At `k = 0` the first reduces to exactly `q`, so there is nothing to cancel,
///   and no separate branch for small inputs is needed.
///
/// The result is clamped to 1: the approximation can land an ULP above it, and
/// a saturator that overshoots its own threshold would be a defect. The clamp
/// also makes the saturated tail exact, so large and infinite inputs land on 1.
///
/// Verified against `f32::tanh` over a dense sweep in `tanh_fast_matches_std`.
#[inline]
fn tanh_fast(u: f32) -> f32 {
    // Keep the exponent field in range; tanh saturates long before either end.
    let v = (u.abs() * LOG2E_2).clamp(-126.0, 126.0);

    // Round to nearest even by adding 1.5 * 2^23: the add pushes the fractional
    // bits out of the mantissa, and subtracting the same constant brings the
    // value back. Pure arithmetic — `round_ties_even` lowers to a library call
    // on a baseline x86-64 target, which would block vectorization.
    const MAGIC: f32 = 12_582_912.0;
    const MAGIC_BITS: u32 = 0x4B40_0000;
    let z = v + MAGIC;
    let k = z - MAGIC;
    let f = v - k;

    // q = 2^f - 1 on [-0.5, 0.5].
    let p = 1.540_353e-4f32;
    let p = p * f + 1.333_355_8e-3;
    let p = p * f + 9.618_129e-3;
    let p = p * f + 5.550_411e-2;
    let p = p * f + 2.402_265e-1;
    let p = p * f + 6.931_472e-1;
    let q = p * f;

    // `z` already holds `k` in the low bits of its mantissa, so the biased
    // exponent of 2^k is one integer add away. Going through `k as i32` instead
    // would emit Rust's saturating float-to-int sequence, whose range checks
    // defeat the vectorizer — and `v` is already clamped, so there is nothing
    // left to check.
    let biased = z.to_bits().wrapping_sub(MAGIC_BITS).wrapping_add(127);
    let scale = f32::from_bits(biased << 23);

    let sq = scale * q;
    ((sq + (scale - 1.0)) / (sq + (scale + 1.0)))
        .min(1.0)
        .copysign(u)
}

/// Base-2 logarithm, within about 7e-6 — four hundredths of a thousandth of a
/// decibel — and built only from arithmetic and bit moves, so no library call
/// lands in a per-sample loop.
///
/// The exponent field already *is* the integer part of the logarithm, so only
/// the mantissa needs a polynomial. `x` must be positive and normal; callers
/// clamp first.
#[inline]
fn log2_fast(x: f32) -> f32 {
    let bits = x.to_bits();
    let exponent = ((bits >> 23) & 0xFF) as i32 - 127;
    // Force the mantissa into [1, 2) by overwriting the exponent with 0.
    let m = f32::from_bits((bits & 0x007F_FFFF) | 0x3F80_0000);
    let t = m - 1.0;

    let p = 2.023_589_2e-2f32;
    let p = p * t - 9.488_398_6e-2;
    let p = p * t + 2.136_696_2e-1;
    let p = p * t - 3.378_389_2e-1;
    let p = p * t + 4.772_252_8e-1;
    let p = p * t - 7.210_956e-1;
    let p = p * t + 1.442_690_8;

    exponent as f32 + t * p
}

/// `2^x`, the companion to [`log2_fast`]. Together they give a `powf` with no
/// library call, which is what a dynamics processor needs to apply a ratio.
#[inline]
fn exp2_fast(x: f32) -> f32 {
    let v = x.clamp(-126.0, 126.0);

    // Round to nearest even by adding 1.5 * 2^23; see `tanh_fast` for why this
    // is written out rather than calling `round_ties_even`.
    const MAGIC: f32 = 12_582_912.0;
    const MAGIC_BITS: u32 = 0x4B40_0000;
    let z = v + MAGIC;
    let k = z - MAGIC;
    let f = v - k;

    let p = 1.540_353e-4f32;
    let p = p * f + 1.333_355_8e-3;
    let p = p * f + 9.618_129e-3;
    let p = p * f + 5.550_411e-2;
    let p = p * f + 2.402_265e-1;
    let p = p * f + 6.931_472e-1;

    let biased = z.to_bits().wrapping_sub(MAGIC_BITS).wrapping_add(127);
    f32::from_bits(biased << 23) * (p * f + 1.0)
}

/// Decibels per octave of amplitude: `20 * log10(2)`.
const DB_PER_LOG2: f32 = 6.020_6;

/// Quietest level the detector will consider, so the logarithm never sees zero.
const LEVEL_FLOOR: f32 = 1.0e-20;

/// One-pole smoothing coefficient for a time constant in milliseconds.
fn time_coef(sample_rate: f32, ms: f32) -> f32 {
    if ms <= 0.0 || sample_rate <= 0.0 {
        return 0.0; // instant
    }
    (-1.0 / (ms * 1.0e-3 * sample_rate)).exp()
}

/// A feed-forward compressor with a soft knee.
///
/// Where [`Limiter`] simply refuses to let the signal past a ceiling, this
/// reduces gain *proportionally* once the level crosses the threshold: above
/// it, every `ratio` dB of input becomes 1 dB of output. The knee rounds the
/// corner so the onset is gradual rather than a kink.
///
/// Detection and gain are computed in decibels, which is how the controls are
/// defined, using [`log2_fast`] and [`exp2_fast`] rather than `powf` — the
/// recurrence is serial either way, but a library call per sample is not.
#[derive(Debug, Clone)]
pub struct Compressor {
    threshold_db: f32,
    /// `1/ratio - 1`, which is zero or negative: dB of reduction per dB over.
    slope: f32,
    knee_db: f32,
    attack: f32,
    release: f32,
    makeup: f32,
    /// Current gain reduction in dB; zero or negative.
    gr_db: f32,
}

impl Compressor {
    /// `threshold` is linear full-scale (0.5 is about -6 dBFS), `ratio` is
    /// 1 or more (4.0 means 4:1), and the times are in milliseconds.
    pub fn new(
        sample_rate: f32,
        threshold: f32,
        ratio: f32,
        attack_ms: f32,
        release_ms: f32,
    ) -> Self {
        let ratio = ratio.max(1.0);
        Self {
            threshold_db: DB_PER_LOG2 * log2_fast(threshold.max(LEVEL_FLOOR)),
            slope: 1.0 / ratio - 1.0,
            knee_db: 0.0,
            attack: time_coef(sample_rate, attack_ms),
            release: time_coef(sample_rate, release_ms),
            makeup: 1.0,
            gr_db: 0.0,
        }
    }

    /// Width of the soft knee in dB, centred on the threshold. Zero is a hard
    /// corner; 6 is a gentle one.
    pub fn with_knee_db(mut self, knee_db: f32) -> Self {
        self.knee_db = knee_db.max(0.0);
        self
    }

    /// Linear gain applied after compression, to make up what was taken off.
    pub fn with_makeup(mut self, makeup: f32) -> Self {
        self.makeup = makeup;
        self
    }

    /// Gain reduction currently being applied, in dB (zero or negative). Useful
    /// for metering.
    pub fn gain_reduction_db(&self) -> f32 {
        self.gr_db
    }

    /// Compress one sample, advancing the envelope.
    #[inline]
    pub fn process_sample(&mut self, x: f32) -> f32 {
        let level_db = DB_PER_LOG2 * log2_fast(x.abs().max(LEVEL_FLOOR));
        let over = level_db - self.threshold_db;

        let half_knee = self.knee_db * 0.5;
        let target = if over >= half_knee {
            self.slope * over
        } else if over <= -half_knee {
            0.0
        } else {
            // Quadratic through the knee: value and slope both continuous at
            // the two edges, so there is no audible kink at the threshold.
            let t = over + half_knee;
            self.slope * t * t / (2.0 * self.knee_db)
        };

        // Deepening the reduction is an attack, easing it is a release.
        let coef = if target < self.gr_db {
            self.attack
        } else {
            self.release
        };
        self.gr_db = target + coef * (self.gr_db - target);

        x * self.makeup * exp2_fast(self.gr_db * (1.0 / DB_PER_LOG2))
    }

    /// Compress a buffer in place. State carries across calls.
    pub fn process(&mut self, buf: &mut [f32]) {
        for x in buf {
            *x = self.process_sample(*x);
        }
        // The reduction converges toward zero on quiet input, so it lands in
        // the denormal range exactly like the other recursive processors.
        self.gr_db = flush_denormal(self.gr_db);
    }

    /// Clear the envelope.
    pub fn reset(&mut self) {
        self.gr_db = 0.0;
    }
}

/// A noise gate: silence below the threshold, pass above it.
///
/// `hold` keeps the gate open for a while after the signal drops back under the
/// threshold, which stops it chattering on material that hovers near it.
#[derive(Debug, Clone)]
pub struct Gate {
    threshold: f32,
    attack: f32,
    release: f32,
    env_release: f32,
    hold_samples: u32,
    env: f32,
    gain: f32,
    hold_left: u32,
}

impl Gate {
    /// `threshold` is linear full-scale; the times are in milliseconds.
    pub fn new(
        sample_rate: f32,
        threshold: f32,
        attack_ms: f32,
        hold_ms: f32,
        release_ms: f32,
    ) -> Self {
        Self {
            threshold: threshold.max(0.0),
            attack: time_coef(sample_rate, attack_ms),
            release: time_coef(sample_rate, release_ms),
            // The detector follows the peak down over a few milliseconds, so a
            // single quiet sample inside a loud passage does not close it.
            env_release: time_coef(sample_rate, 10.0),
            hold_samples: (hold_ms * 1.0e-3 * sample_rate).max(0.0) as u32,
            env: 0.0,
            gain: 0.0,
            hold_left: 0,
        }
    }

    /// Current gate gain, 0 (closed) to 1 (open). Useful for metering.
    pub fn gain(&self) -> f32 {
        self.gain
    }

    /// Gate one sample, advancing the envelope.
    #[inline]
    pub fn process_sample(&mut self, x: f32) -> f32 {
        self.env = x.abs().max(self.env * self.env_release);

        let target = if self.env >= self.threshold {
            self.hold_left = self.hold_samples;
            1.0
        } else if self.hold_left > 0 {
            self.hold_left -= 1;
            1.0
        } else {
            0.0
        };

        let coef = if target > self.gain {
            self.attack
        } else {
            self.release
        };
        self.gain = target + coef * (self.gain - target);

        x * self.gain
    }

    /// Gate a buffer in place. State carries across calls.
    pub fn process(&mut self, buf: &mut [f32]) {
        for x in buf {
            *x = self.process_sample(*x);
        }
        // Both the detector and the gain decay toward zero while the gate is
        // shut, which is the denormal case this crate flushes once per buffer.
        self.env = flush_denormal(self.env);
        self.gain = flush_denormal(self.gain);
    }

    /// Close the gate and clear the detector.
    pub fn reset(&mut self) {
        self.env = 0.0;
        self.gain = 0.0;
        self.hold_left = 0;
    }
}

/// Stateless soft clip: `y = threshold * tanh(x / threshold)`. Smoothly
/// saturates toward `±threshold` instead of hard-clipping.
pub fn soft_clip(samples: &mut [f32], threshold: f32) {
    let t = threshold.max(1.0e-6);
    let inv = 1.0 / t;
    for s in samples {
        *s = t * tanh_fast(*s * inv);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::PI;

    #[test]
    fn tanh_fast_matches_std() {
        // Dense sweep across the whole useful range and well past saturation.
        // One f32 ULP at magnitude 1 is 1.19e-7, so this tolerance is a little
        // over one ULP — the precision of the type itself.
        let mut worst = 0.0f32;
        let mut worst_at = 0.0f32;
        for i in -240_000..=240_000 {
            let u = i as f32 / 20_000.0; // [-12, 12] in steps of 5e-5
            let e = (tanh_fast(u) - u.tanh()).abs();
            if e > worst {
                worst = e;
                worst_at = u;
            }
        }
        assert!(worst < 2.5e-7, "max error {worst} at u={worst_at}");
        assert_eq!(tanh_fast(0.0), 0.0);
        assert_eq!(tanh_fast(-0.0), 0.0);
        assert_eq!(tanh_fast(40.0), 1.0);
        assert_eq!(tanh_fast(-40.0), -1.0);
        assert_eq!(tanh_fast(f32::INFINITY), 1.0);
    }

    #[test]
    fn tanh_fast_is_odd_bounded_and_near_monotone() {
        // Two ULP of wobble is allowed, and only shows up in the saturated tail
        // where f32 cannot represent finer steps anyway. Never exceeding 1 is
        // not negotiable: a saturator must not overshoot its own threshold.
        const TWO_ULP: f32 = 2.4e-7;
        let mut prev = f32::NEG_INFINITY;
        for i in -120_000..=120_000 {
            let u = i as f32 / 10_000.0;
            let y = tanh_fast(u);
            assert!(y.abs() <= 1.0, "overshoot {y} at u={u}");
            assert!(y >= prev - TWO_ULP, "dropped {} at u={u}", prev - y);
            prev = y;
            assert!((y + tanh_fast(-u)).abs() < 1.0e-9, "not odd at u={u}");
        }
    }

    #[test]
    fn soft_clip_never_exceeds_threshold() {
        let mut buf: Vec<f32> = (-2_000..=2_000)
            .map(|i| i as f32 / 100.0)
            .chain([f32::INFINITY, -1e9])
            .collect();
        soft_clip(&mut buf, 0.8);
        for v in &buf {
            assert!(v.abs() <= 0.8, "overshoot {v}");
        }
    }

    #[test]
    fn log2_and_exp2_are_accurate_enough_for_gain() {
        // The compressor turns these into decibels, so the bar is the hearing
        // threshold for a level change, which is about 0.2 dB. These are four
        // orders of magnitude inside it.
        let mut worst_log = 0.0f32;
        for i in -300..=100 {
            let x = 10.0f32.powi(i / 10);
            worst_log = worst_log.max((log2_fast(x) - x.log2()).abs());
        }
        assert!(worst_log < 2.0e-5, "log2 off by {worst_log}");

        let mut worst_exp = 0.0f32;
        for i in -12_000..=12_000 {
            let x = i as f32 / 100.0;
            let got = exp2_fast(x);
            let want = x.exp2();
            worst_exp = worst_exp.max(((got - want) / want).abs());
        }
        assert!(worst_exp < 2.0e-6, "exp2 relative error {worst_exp}");

        // Round trip, which is what the compressor actually does.
        for db in [-60.0f32, -24.0, -6.0, 0.0, 6.0] {
            let lin = exp2_fast(db / DB_PER_LOG2);
            let back = DB_PER_LOG2 * log2_fast(lin);
            assert!((back - db).abs() < 1.0e-3, "{db} dB came back as {back}");
        }
    }

    #[test]
    fn compressor_applies_the_ratio_it_was_given() {
        // Threshold 0.5 is -6.021 dBFS, input 0.9 is -0.915 dBFS, so the signal
        // is 5.106 dB over. At 4:1 that is 5.106 * (1/4 - 1) = -3.829 dB of
        // reduction, leaving 0.9 * 10^(-3.829/20) = 0.5790.
        let mut c = Compressor::new(48_000.0, 0.5, 4.0, 1.0, 50.0);
        let mut loud = vec![0.9f32; 48_000];
        c.process(&mut loud);
        assert!(
            (loud[loud.len() - 1] - 0.5790).abs() < 1.0e-3,
            "got {}",
            loud[loud.len() - 1]
        );
        assert!((c.gain_reduction_db() + 3.829).abs() < 1.0e-2);
    }

    #[test]
    fn compressor_leaves_quiet_signal_alone() {
        let mut c = Compressor::new(48_000.0, 0.5, 4.0, 1.0, 50.0);
        let mut quiet = vec![0.2f32; 10_000];
        c.process(&mut quiet);
        for v in &quiet {
            assert!(
                (v - 0.2).abs() < 1.0e-6,
                "altered a signal under threshold: {v}"
            );
        }
        assert_eq!(c.gain_reduction_db(), 0.0);
    }

    #[test]
    fn compressor_at_huge_ratio_behaves_like_a_limiter() {
        let mut c = Compressor::new(48_000.0, 0.5, 1_000.0, 0.5, 50.0);
        let mut loud = vec![0.9f32; 48_000];
        c.process(&mut loud);
        assert!(
            (loud[loud.len() - 1] - 0.5).abs() < 2.0e-3,
            "got {}",
            loud[loud.len() - 1]
        );
    }

    #[test]
    fn compressor_knee_is_continuous_across_the_threshold() {
        // A hard knee kinks at the threshold; a soft one must not. Sweep the
        // level through the knee and check the output has no jump.
        let sr = 48_000.0;
        let mut previous: Option<(f32, f32)> = None;
        for step in 0..60 {
            let amp = 0.2 + step as f32 * 0.01;
            let mut c = Compressor::new(sr, 0.5, 4.0, 0.01, 0.01).with_knee_db(12.0);
            let mut buf = vec![amp; 8_000];
            c.process(&mut buf);
            let out = buf[buf.len() - 1];
            if let Some((prev_amp, prev_out)) = previous {
                let slope = (out - prev_out) / (amp - prev_amp);
                assert!(slope > 0.0 && slope < 1.5, "kink at {amp}: slope {slope}");
            }
            previous = Some((amp, out));
        }
    }

    #[test]
    fn gate_opens_above_and_shuts_below() {
        let sr = 48_000.0;
        let mut g = Gate::new(sr, 0.1, 1.0, 20.0, 50.0);

        let mut open = vec![0.5f32; 24_000];
        g.process(&mut open);
        assert!(
            (open[open.len() - 1] - 0.5).abs() < 1.0e-3,
            "gate did not open"
        );
        assert!(g.gain() > 0.99);

        let mut shut = vec![0.001f32; 48_000];
        g.process(&mut shut);
        assert!(g.gain() < 1.0e-3, "gate did not close: gain {}", g.gain());
    }

    #[test]
    fn gate_hold_bridges_a_short_gap() {
        // A 10 ms silence inside a 20 ms hold must not make the gate chatter.
        let sr = 48_000.0;
        let mut g = Gate::new(sr, 0.1, 0.5, 20.0, 50.0);
        let mut sig = vec![0.5f32; 4_800];
        sig.extend(vec![0.0f32; 480]);
        sig.extend(vec![0.5f32; 480]);
        g.process(&mut sig);
        assert!(g.gain() > 0.99, "gate closed across the hold: {}", g.gain());
    }

    #[test]
    fn dynamics_do_not_leave_denormal_state() {
        // Same contract as the other recursive processors: silence must leave a
        // clean zero, not a denormal that costs an order of magnitude later.
        let sr = 48_000.0;
        let mut g = Gate::new(sr, 0.1, 1.0, 1.0, 5.0);
        g.process(&mut vec![0.5f32; 1_024]);
        for _ in 0..400 {
            g.process(&mut vec![0.0f32; 1_024]);
        }
        assert_eq!(g.gain(), 0.0, "gate gain left at {:e}", g.gain());
        assert_eq!(g.env, 0.0, "gate envelope left at {:e}", g.env);

        let mut c = Compressor::new(sr, 0.5, 4.0, 1.0, 5.0);
        c.process(&mut vec![0.9f32; 1_024]);
        for _ in 0..400 {
            c.process(&mut vec![0.0f32; 1_024]);
        }
        assert_eq!(
            c.gain_reduction_db(),
            0.0,
            "reduction left at {:e}",
            c.gain_reduction_db()
        );
    }

    #[test]
    fn dc_blocker_removes_dc_passes_tone() {
        let mut b = DcBlocker::default();
        let mut dc = vec![1.0f32; 4_000];
        b.process(&mut dc);
        assert!(dc[dc.len() - 1].abs() < 1e-2);

        let mut b = DcBlocker::default();
        let mut tone: Vec<f32> = (0..4_000)
            .map(|n| (2.0 * PI * 1_000.0 * n as f32 / 48_000.0).sin())
            .collect();
        b.process(&mut tone);
        let peak = tone[1_000..].iter().fold(0.0f32, |m, s| m.max(s.abs()));
        assert!((peak - 1.0).abs() < 0.05, "tone peak {peak}");
    }

    #[test]
    fn delay_impulse_echoes() {
        let mut d = Delay::new(16, 3, 0.5, 0.5);
        let mut buf = vec![0.0f32; 13];
        buf[0] = 1.0;
        d.process(&mut buf);
        assert!((buf[0] - 0.5).abs() < 1e-6); // dry half
        assert!((buf[3] - 0.5).abs() < 1e-6); // first echo
        assert!((buf[6] - 0.25).abs() < 1e-6); // decayed
        assert!((buf[9] - 0.125).abs() < 1e-6);
    }

    #[test]
    fn limiter_caps_above_threshold_passes_below() {
        let mut l = Limiter::new(0.5, 0.999);
        let mut loud = vec![0.9f32; 2_000];
        l.process(&mut loud);
        assert!((loud[loud.len() - 1] - 0.5).abs() < 1e-3);

        let mut l = Limiter::new(0.5, 0.999);
        let mut quiet = vec![0.2f32; 2_000];
        l.process(&mut quiet);
        assert!((quiet[quiet.len() - 1] - 0.2).abs() < 1e-6);
    }

    #[test]
    fn soft_clip_is_linear_small_saturates_large() {
        let mut s = [0.1, 5.0, -5.0];
        soft_clip(&mut s, 1.0);
        assert!((s[0] - 0.0997).abs() < 1e-3);
        assert!(s[1] < 1.0 && s[1] > 0.99);
        assert!(s[2] > -1.0 && s[2] < -0.99);
    }
}
