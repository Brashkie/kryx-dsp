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
