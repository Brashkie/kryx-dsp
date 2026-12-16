//! Property and fuzz tests: the invariants every processor must hold for any
//! input, and the rule that none of them may ever panic.
//!
//! The generator is a plain xorshift so a failure reproduces exactly, here and
//! on any other machine, with no dependency pulled in to do it.

use kryx_dsp::{
    effects, samples, Biquad, Compressor, DcBlocker, Delay, Equalizer, Gate, Limiter,
    LinearResampler, SincResampler,
};

struct Rng(u32);

impl Rng {
    fn new(seed: u32) -> Self {
        Self(seed | 1)
    }
    fn next(&mut self) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0
    }
    /// Uniform in [-1, 1).
    fn sample(&mut self) -> f32 {
        (self.next() >> 8) as f32 / 8_388_608.0 - 1.0
    }
    fn range(&mut self, n: usize) -> usize {
        (self.next() as usize) % n.max(1)
    }
}

fn noise(seed: u32, n: usize) -> Vec<f32> {
    let mut r = Rng::new(seed);
    (0..n).map(|_| r.sample()).collect()
}

/// Values chosen to break things: zero, denormals, the f32 extremes, NaN.
fn hostile() -> Vec<f32> {
    vec![
        0.0,
        -0.0,
        1.0e-45,
        -1.0e-45, // denormal
        f32::MIN_POSITIVE,
        1.0,
        -1.0,
        1.0e30,
        -1.0e30,
        f32::MAX,
        f32::MIN,
        f32::INFINITY,
        f32::NEG_INFINITY,
        f32::NAN,
    ]
}

/// Every standard rate, plus a few that cannot reduce to a rational pair.
const RATES: [f32; 12] = [
    8_000.0, 11_025.0, 16_000.0, 22_050.0, 24_000.0, 32_000.0, 44_100.0, 48_000.0, 88_200.0,
    96_000.0, 192_000.0, 48_000.5,
];

// ─── sample math ────────────────────────────────────────────────────────────

#[test]
fn gain_of_one_is_the_identity() {
    let mut buf = noise(1, 4096);
    let before = buf.clone();
    samples::gain(&mut buf, 1.0);
    assert_eq!(buf, before, "unit gain altered the signal");
}

#[test]
fn clamp_is_idempotent_and_bounded() {
    let mut buf: Vec<f32> = noise(2, 4096).iter().map(|v| v * 10.0).collect();
    buf.extend(hostile());
    samples::clamp(&mut buf);
    let once = buf.clone();
    samples::clamp(&mut buf);
    for (a, b) in buf.iter().zip(&once) {
        assert!(
            (a == b) || (a.is_nan() && b.is_nan()),
            "clamp is not idempotent"
        );
    }
    for v in &buf {
        assert!(v.is_nan() || (-1.0..=1.0).contains(v), "clamp left {v}");
    }
}

#[test]
fn peak_and_rms_agree_with_a_direct_sum() {
    for seed in 1..40u32 {
        let n = 1 + (seed as usize * 37) % 5000;
        let buf = noise(seed, n);
        let want_peak = buf.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        assert!(
            (samples::peak(&buf) - want_peak).abs() < 1.0e-6,
            "peak wrong at seed {seed}"
        );

        let sum: f64 = buf.iter().map(|v| (*v as f64) * (*v as f64)).sum();
        let want_rms = (sum / n as f64).sqrt() as f32;
        let got = samples::rms(&buf);
        assert!(
            (got - want_rms).abs() <= 1.0e-5 * want_rms.max(1.0e-3),
            "rms {got} vs {want_rms}"
        );
    }
}

#[test]
fn soft_clip_never_exceeds_its_threshold() {
    for thr in [0.01f32, 0.25, 0.8, 1.0, 4.0] {
        let mut buf: Vec<f32> = noise(7, 2048).iter().map(|v| v * 1000.0).collect();
        buf.extend(hostile());
        effects::soft_clip(&mut buf, thr);
        for v in &buf {
            assert!(
                v.is_nan() || v.abs() <= thr,
                "soft_clip({thr}) produced {v}"
            );
        }
    }
}

// ─── resamplers ─────────────────────────────────────────────────────────────

#[test]
fn resamplers_survive_every_rate_pair_and_quality() {
    let input = noise(11, 3000);
    for &from in &RATES {
        for &to in &RATES {
            for q in [2u32, 4, 16, 32] {
                let mut r = SincResampler::new(from, to, q);
                let out = r.process(&input);
                assert!(
                    out.iter().all(|v| v.is_finite()),
                    "{from}->{to} q{q} produced non-finite"
                );

                let expect = input.len() as f64 * (to as f64 / from as f64);
                let slack = (expect * 0.02).max(4.0 * q as f64);
                assert!(
                    (out.len() as f64 - expect).abs() <= slack,
                    "{from}->{to} q{q}: {} samples, expected about {expect:.0}",
                    out.len()
                );
            }
            let mut l = LinearResampler::new(from, to);
            assert!(l.process(&input).iter().all(|v| v.is_finite()));
        }
    }
}

#[test]
fn process_into_matches_process_exactly() {
    let input = noise(13, 5000);
    for (from, to, q) in [
        (48_000.0, 44_100.0, 16),
        (44_100.0, 48_000.0, 32),
        (48_000.5, 8_000.0, 8),
    ] {
        let mut a = SincResampler::new(from, to, q);
        let want = a.process(&input);

        let mut b = SincResampler::new(from, to, q);
        let mut out = vec![0.0f32; b.max_output_len(input.len())];
        let produced = b
            .process_into(&input, &mut out)
            .expect("buffer was sized from the bound");
        assert_eq!(&out[..produced], &want[..], "{from}->{to} q{q} diverged");

        // A buffer one sample short must refuse rather than drop audio.
        let mut c = SincResampler::new(from, to, q);
        let short = c.max_output_len(input.len()).saturating_sub(1);
        let mut small = vec![0.0f32; short];
        assert_eq!(
            c.process_into(&input, &mut small),
            None,
            "short buffer was accepted"
        );
        assert_eq!(
            c.process(&input),
            want,
            "a refused call consumed input anyway"
        );
    }
}

#[test]
fn chunked_resampling_matches_one_pass() {
    let input = noise(17, 20_000);
    for (from, to, q) in [
        (48_000.0, 44_100.0, 16),
        (22_050.0, 48_000.0, 16),
        (48_000.5, 44_100.0, 8),
    ] {
        let mut whole = SincResampler::new(from, to, q);
        let want = whole.process(&input);

        let mut rng = Rng::new(from as u32 ^ to as u32);
        let mut chunked = SincResampler::new(from, to, q);
        let mut got = Vec::new();
        let mut pos = 0;
        while pos < input.len() {
            let k = (1 + rng.range(2000)).min(input.len() - pos);
            got.extend_from_slice(&chunked.process(&input[pos..pos + k]));
            pos += k;
        }

        let n = got.len().min(want.len());
        assert!(
            (got.len() as i64 - want.len() as i64).abs() <= 1,
            "{from}->{to}: chunked gave {} samples, one pass gave {}",
            got.len(),
            want.len()
        );
        for i in 0..n {
            assert!(
                (got[i] - want[i]).abs() < 1.0e-6,
                "{from}->{to} differs at {i}"
            );
        }
    }
}

#[test]
fn large_downsampling_handles_chunks_shorter_than_one_step() {
    // Regression. 192 kHz to 8 kHz advances the read head 24 input samples per
    // output, so a chunk shorter than that leaves the head past the end of the
    // buffer — which used to panic when the consumed samples were dropped.
    for (from, to) in [
        (192_000.0f32, 8_000.0f32),
        (96_000.0, 8_000.0),
        (48_000.0, 8_000.0),
    ] {
        for chunk in [1usize, 2, 3, 5, 7] {
            let whole: Vec<f32> = (0..4800).map(|i| (i as f32 * 0.01).sin()).collect();

            let mut one_pass = SincResampler::new(from, to, 16);
            let want = one_pass.process(&whole);

            let mut piecewise = SincResampler::new(from, to, 16);
            let mut got = Vec::new();
            for c in whole.chunks(chunk) {
                got.extend_from_slice(&piecewise.process(c));
            }

            assert_eq!(
                got.len(),
                want.len(),
                "{from}->{to} in chunks of {chunk}: wrong count"
            );
            for (i, (a, b)) in got.iter().zip(&want).enumerate() {
                assert!(
                    (a - b).abs() < 1.0e-6,
                    "{from}->{to} chunk {chunk} differs at {i}"
                );
            }
        }
    }
}

#[test]
fn resamplers_do_not_panic_on_absurd_rates() {
    for &from in &[0.0f32, -1.0, 1.0e-9, 1.0, 1.0e9, f32::MAX] {
        for &to in &[0.0f32, -1.0, 1.0e-9, 1.0, 1.0e9, f32::MAX] {
            let mut r = SincResampler::new(from, to, 4);
            let _ = r.process(&[0.1, 0.2, 0.3, 0.4]);
            let mut l = LinearResampler::new(from, to);
            let _ = l.process(&[0.1, 0.2, 0.3, 0.4]);
        }
    }
}

#[test]
fn resamplers_handle_empty_and_single_sample_input() {
    let mut r = SincResampler::new(48_000.0, 44_100.0, 16);
    assert!(r.process(&[]).is_empty());
    for _ in 0..100 {
        let _ = r.process(&[0.5]);
    }
    let mut l = LinearResampler::new(48_000.0, 44_100.0);
    assert!(l.process(&[]).is_empty());
}

// ─── filters ────────────────────────────────────────────────────────────────

fn every_filter(sr: f32) -> Vec<Biquad> {
    vec![
        Biquad::low_pass(sr, 1_000.0, 0.707),
        Biquad::high_pass(sr, 1_000.0, 0.707),
        Biquad::band_pass(sr, 1_000.0, 0.707),
        Biquad::notch(sr, 1_000.0, 0.707),
        Biquad::all_pass(sr, 1_000.0, 0.707),
        Biquad::peaking(sr, 1_000.0, 1.0, 12.0),
        Biquad::low_shelf(sr, 1_000.0, 1.0, -12.0),
        Biquad::high_shelf(sr, 1_000.0, 1.0, 12.0),
    ]
}

#[test]
fn filters_stay_stable_on_long_noise() {
    // A biquad that is not stable blows up; 2 million samples is long enough
    // for a marginal pole to show itself.
    for (k, mut f) in every_filter(48_000.0).into_iter().enumerate() {
        let block = noise(23 + k as u32, 4096);
        for _ in 0..500 {
            let mut buf = block.clone();
            f.process(&mut buf);
            assert!(
                buf.iter().all(|v| v.is_finite()),
                "filter {k} went non-finite"
            );
            assert!(buf.iter().all(|v| v.abs() < 1.0e3), "filter {k} is growing");
        }
    }
}

#[test]
fn filters_are_stable_across_the_whole_frequency_range() {
    // Cutoffs from nearly DC to nearly Nyquist, and Q from very broad to very
    // sharp: the coefficient formulas must not produce a runaway anywhere.
    let sr = 48_000.0;
    let input = noise(29, 8192);
    for cutoff_step in 1..60 {
        let cutoff = sr * 0.5 * (cutoff_step as f32 / 60.0);
        for q in [0.1f32, 0.707, 2.0, 10.0, 40.0] {
            for mut f in [
                Biquad::low_pass(sr, cutoff, q),
                Biquad::high_pass(sr, cutoff, q),
                Biquad::band_pass(sr, cutoff, q),
                Biquad::notch(sr, cutoff, q),
                Biquad::all_pass(sr, cutoff, q),
            ] {
                let mut buf = input.clone();
                f.process(&mut buf);
                assert!(
                    buf.iter().all(|v| v.is_finite()),
                    "cutoff {cutoff} Q {q} produced non-finite output"
                );
            }
        }
    }
}

#[test]
fn buffer_filtering_matches_sample_by_sample() {
    let input = noise(31, 4096);
    for (k, f) in every_filter(48_000.0).into_iter().enumerate() {
        let mut buffered = f.clone();
        let mut buf = input.clone();
        buffered.process(&mut buf);

        let mut per_sample = f.clone();
        for (i, x) in input.iter().enumerate() {
            let want = per_sample.process_sample(*x);
            assert!((buf[i] - want).abs() <= 1.0e-4, "filter {k} differs at {i}");
        }
    }
}

#[test]
fn equalizer_equals_its_bands_applied_in_turn() {
    let input = noise(37, 4096);
    for count in 1..=8usize {
        let build = || {
            let mut eq = Equalizer::new();
            for k in 0..count {
                eq.push(Biquad::peaking(
                    48_000.0,
                    80.0 * 2.0f32.powi(k as i32),
                    1.1,
                    3.0,
                ));
            }
            eq
        };
        let mut eq = build();
        let mut got = input.clone();
        eq.process(&mut got);

        let mut want = input.clone();
        let mut reference = build();
        for band in reference.bands_mut() {
            band.process(&mut want);
        }
        assert_eq!(
            got, want,
            "equalizer with {count} bands is not its bands in series"
        );
    }
}

// ─── every processor, hostile input ─────────────────────────────────────────

#[test]
fn nothing_panics_on_hostile_input() {
    // NaN may propagate — that is arithmetic, not a defect. Panicking is not.
    let mut buf = hostile();
    buf.extend(noise(41, 500).iter().map(|v| v * 1.0e20));

    Biquad::low_pass(48_000.0, 1_000.0, 0.707).process(&mut buf.clone());
    DcBlocker::new(0.995).process(&mut buf.clone());
    Delay::new(512, 128, 0.5, 0.5).process(&mut buf.clone());
    Limiter::new(0.8, 0.999).process(&mut buf.clone());
    Compressor::new(48_000.0, 0.5, 4.0, 5.0, 100.0).process(&mut buf.clone());
    Gate::new(48_000.0, 0.05, 1.0, 20.0, 100.0).process(&mut buf.clone());
    effects::soft_clip(&mut buf.clone(), 0.8);
    samples::gain(&mut buf.clone(), 1.0e20);
    samples::clamp(&mut buf.clone());
    let _ = samples::peak(&buf);
    let _ = samples::rms(&buf);
    let _ = SincResampler::new(48_000.0, 44_100.0, 16).process(&buf);
    let _ = LinearResampler::new(48_000.0, 44_100.0).process(&buf);
}

#[test]
fn silence_in_gives_silence_out() {
    // Nothing here may self-oscillate, and every recursive processor must come
    // back to an exact zero rather than a denormal that costs 13-20x later.
    let silence = vec![0.0f32; 4096];

    let mut f = Biquad::low_pass(48_000.0, 1_000.0, 0.707);
    let mut dc = DcBlocker::new(0.995);
    let mut lim = Limiter::new(0.8, 0.999);
    let mut comp = Compressor::new(48_000.0, 0.5, 4.0, 1.0, 5.0);
    let mut gate = Gate::new(48_000.0, 0.05, 1.0, 1.0, 5.0);

    // Wake everything up first, so there is state to decay.
    let loud = noise(43, 4096);
    for p in 0..5 {
        let mut b = loud.clone();
        match p {
            0 => f.process(&mut b),
            1 => dc.process(&mut b),
            2 => lim.process(&mut b),
            3 => comp.process(&mut b),
            _ => gate.process(&mut b),
        }
    }

    for _ in 0..300 {
        for (name, out) in [
            ("biquad", {
                let mut b = silence.clone();
                f.process(&mut b);
                b
            }),
            ("dcblock", {
                let mut b = silence.clone();
                dc.process(&mut b);
                b
            }),
            ("limiter", {
                let mut b = silence.clone();
                lim.process(&mut b);
                b
            }),
            ("compressor", {
                let mut b = silence.clone();
                comp.process(&mut b);
                b
            }),
            ("gate", {
                let mut b = silence.clone();
                gate.process(&mut b);
                b
            }),
        ] {
            assert!(
                out.iter().all(|v| v.is_finite()),
                "{name} went non-finite on silence"
            );
        }
    }

    // After that much quiet, the output must be exactly zero.
    let mut b = silence.clone();
    f.process(&mut b);
    assert!(
        b.iter().all(|v| *v == 0.0),
        "biquad still ringing after 300 silent blocks"
    );
}

#[test]
fn processors_accept_empty_buffers() {
    let mut empty: Vec<f32> = Vec::new();
    Biquad::low_pass(48_000.0, 1_000.0, 0.707).process(&mut empty);
    DcBlocker::new(0.995).process(&mut empty);
    Delay::new(16, 4, 0.5, 0.5).process(&mut empty);
    Limiter::new(0.8, 0.999).process(&mut empty);
    Compressor::new(48_000.0, 0.5, 4.0, 5.0, 100.0).process(&mut empty);
    Gate::new(48_000.0, 0.05, 1.0, 20.0, 100.0).process(&mut empty);
    Equalizer::new().process(&mut empty);
    effects::soft_clip(&mut empty, 0.8);
    samples::gain(&mut empty, 2.0);
    assert_eq!(samples::peak(&empty), 0.0);
    assert!(empty.is_empty());
}
