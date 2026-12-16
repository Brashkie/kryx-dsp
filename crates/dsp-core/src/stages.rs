//! Pipeline stages that apply DSP to audio frames — the Kryx integration.
//!
//! Each stage implements `kc_core::pipeline::Stage`, so it drops straight into a
//! `Pipeline` or `StreamPipeline`. It interprets a `MediaBuffer`'s bytes as
//! little-endian `f32` samples (that interpretation is the DSP layer's job —
//! core stays byte-agnostic, Rule 2), processes them, and emits a new frame
//! carrying the same presentation timestamp.

use async_trait::async_trait;
use std::sync::Mutex;

use kc_core::buffer::MediaBuffer;
use kc_core::error::Result;
use kc_core::pipeline::{Stage, StageContext};
use kc_core::types::MediaType;

use crate::biquad::Biquad;
use crate::effects::{Compressor, DcBlocker, Delay, Gate, Limiter};
use crate::equalizer::Equalizer;
use crate::resample::{LinearResampler, SincResampler};
use crate::{bytes_to_f32, f32_to_bytes, samples};

/// Build an audio `MediaBuffer` from samples, preserving `src`'s timestamp.
fn audio_frame_like(src: &MediaBuffer, out_samples: &[f32]) -> Result<MediaBuffer> {
    MediaBuffer::builder(MediaType::Audio)
        .data(f32_to_bytes(out_samples))
        .pts(src.pts())
        .build()
}

/// A stage that applies a linear gain (volume) to every sample.
#[derive(Debug)]
pub struct GainStage {
    /// Linear gain factor (1.0 = unchanged, 0.5 = −6 dB, 2.0 = +6 dB).
    pub factor: f32,
}

impl GainStage {
    /// A gain stage with the given linear factor.
    pub fn new(factor: f32) -> Self {
        Self { factor }
    }
}

#[async_trait]
impl Stage for GainStage {
    fn name(&self) -> &'static str {
        "dsp.gain"
    }

    async fn process(&self, buf: MediaBuffer, _ctx: &StageContext) -> Result<Vec<MediaBuffer>> {
        let mut s = bytes_to_f32(buf.data());
        samples::gain(&mut s, self.factor);
        Ok(vec![audio_frame_like(&buf, &s)?])
    }
}

/// A stage that runs a biquad filter across the stream, keeping filter state
/// across frames (so filtering a frame sequence is seamless).
#[derive(Debug)]
pub struct BiquadStage {
    filter: Mutex<Biquad>,
}

impl BiquadStage {
    /// A low-pass biquad stage.
    pub fn low_pass(sample_rate: f32, cutoff_hz: f32, q: f32) -> Self {
        Self {
            filter: Mutex::new(Biquad::low_pass(sample_rate, cutoff_hz, q)),
        }
    }

    /// A high-pass biquad stage.
    pub fn high_pass(sample_rate: f32, cutoff_hz: f32, q: f32) -> Self {
        Self {
            filter: Mutex::new(Biquad::high_pass(sample_rate, cutoff_hz, q)),
        }
    }

    /// A band-pass biquad stage.
    pub fn band_pass(sample_rate: f32, center_hz: f32, q: f32) -> Self {
        Self {
            filter: Mutex::new(Biquad::band_pass(sample_rate, center_hz, q)),
        }
    }

    /// A notch (band-reject) biquad stage.
    pub fn notch(sample_rate: f32, center_hz: f32, q: f32) -> Self {
        Self {
            filter: Mutex::new(Biquad::notch(sample_rate, center_hz, q)),
        }
    }

    /// A peaking-EQ biquad stage (`gain_db` boost/cut around `center_hz`).
    pub fn peaking(sample_rate: f32, center_hz: f32, q: f32, gain_db: f32) -> Self {
        Self {
            filter: Mutex::new(Biquad::peaking(sample_rate, center_hz, q, gain_db)),
        }
    }

    /// A low-shelf biquad stage.
    pub fn low_shelf(sample_rate: f32, corner_hz: f32, q: f32, gain_db: f32) -> Self {
        Self {
            filter: Mutex::new(Biquad::low_shelf(sample_rate, corner_hz, q, gain_db)),
        }
    }

    /// A high-shelf biquad stage.
    pub fn high_shelf(sample_rate: f32, corner_hz: f32, q: f32, gain_db: f32) -> Self {
        Self {
            filter: Mutex::new(Biquad::high_shelf(sample_rate, corner_hz, q, gain_db)),
        }
    }

    /// An all-pass biquad stage (unity magnitude, phase shift only).
    pub fn all_pass(sample_rate: f32, center_hz: f32, q: f32) -> Self {
        Self {
            filter: Mutex::new(Biquad::all_pass(sample_rate, center_hz, q)),
        }
    }
}

/// A parametric-equalizer stage — a chain of biquad bands applied in series.
#[derive(Debug)]
pub struct EqualizerStage {
    eq: Mutex<Equalizer>,
}

impl EqualizerStage {
    /// An equalizer stage from a prebuilt [`Equalizer`].
    pub fn new(eq: Equalizer) -> Self {
        Self { eq: Mutex::new(eq) }
    }
}

#[async_trait]
impl Stage for EqualizerStage {
    fn name(&self) -> &'static str {
        "dsp.eq"
    }

    async fn process(&self, buf: MediaBuffer, _ctx: &StageContext) -> Result<Vec<MediaBuffer>> {
        let mut s = bytes_to_f32(buf.data());
        self.eq.lock().expect("eq mutex").process(&mut s);
        Ok(vec![audio_frame_like(&buf, &s)?])
    }
}

#[async_trait]
impl Stage for BiquadStage {
    fn name(&self) -> &'static str {
        "dsp.filter"
    }

    async fn process(&self, buf: MediaBuffer, _ctx: &StageContext) -> Result<Vec<MediaBuffer>> {
        let mut s = bytes_to_f32(buf.data());
        // Lock is held only for the CPU filtering, never across an await.
        self.filter.lock().expect("biquad mutex").process(&mut s);
        Ok(vec![audio_frame_like(&buf, &s)?])
    }
}

/// Either resampler kind behind a single stage.
#[derive(Debug)]
enum AnyResampler {
    Linear(LinearResampler),
    Sinc(SincResampler),
}

impl AnyResampler {
    fn process(&mut self, input: &[f32]) -> Vec<f32> {
        match self {
            AnyResampler::Linear(r) => r.process(input),
            AnyResampler::Sinc(r) => r.process(input),
        }
    }
}

/// A stage that resamples the stream from one sample rate to another, keeping
/// resampler state across frames so the seams stay click-free. Choose the cheap
/// linear path or the anti-aliased windowed-sinc path.
#[derive(Debug)]
pub struct ResampleStage {
    resampler: Mutex<AnyResampler>,
}

impl ResampleStage {
    /// A linear (fast, not alias-free) resample stage from `from_hz` to `to_hz`.
    pub fn linear(from_hz: f32, to_hz: f32) -> Self {
        Self {
            resampler: Mutex::new(AnyResampler::Linear(LinearResampler::new(from_hz, to_hz))),
        }
    }

    /// A high-quality anti-aliased windowed-sinc resample stage (`quality` =
    /// zero-crossings per side, 16 is a good default).
    pub fn sinc(from_hz: f32, to_hz: f32, quality: u32) -> Self {
        Self {
            resampler: Mutex::new(AnyResampler::Sinc(SincResampler::new(
                from_hz, to_hz, quality,
            ))),
        }
    }
}

#[async_trait]
impl Stage for ResampleStage {
    fn name(&self) -> &'static str {
        "dsp.resample"
    }

    async fn process(&self, buf: MediaBuffer, _ctx: &StageContext) -> Result<Vec<MediaBuffer>> {
        let s = bytes_to_f32(buf.data());
        // Lock held only for the CPU resampling, never across an await.
        let out = self.resampler.lock().expect("resampler mutex").process(&s);
        // A chunk can legitimately yield zero output (fractional boundary); emit
        // nothing rather than an empty frame.
        if out.is_empty() {
            return Ok(vec![]);
        }
        Ok(vec![audio_frame_like(&buf, &out)?])
    }
}

/// A stage that removes the DC offset from the stream.
#[derive(Debug)]
pub struct DcBlockerStage {
    blocker: Mutex<DcBlocker>,
}

impl DcBlockerStage {
    /// A DC-blocker stage with pole `r` (0.995 is a good default).
    pub fn new(r: f32) -> Self {
        Self {
            blocker: Mutex::new(DcBlocker::new(r)),
        }
    }
}

#[async_trait]
impl Stage for DcBlockerStage {
    fn name(&self) -> &'static str {
        "dsp.dcblock"
    }

    async fn process(&self, buf: MediaBuffer, _ctx: &StageContext) -> Result<Vec<MediaBuffer>> {
        let mut s = bytes_to_f32(buf.data());
        self.blocker.lock().expect("dcblock mutex").process(&mut s);
        Ok(vec![audio_frame_like(&buf, &s)?])
    }
}

/// A delay / echo stage.
#[derive(Debug)]
pub struct DelayStage {
    delay: Mutex<Delay>,
}

impl DelayStage {
    /// A delay stage (see [`Delay::new`]).
    pub fn new(max_delay_samples: usize, delay_samples: usize, feedback: f32, mix: f32) -> Self {
        Self {
            delay: Mutex::new(Delay::new(max_delay_samples, delay_samples, feedback, mix)),
        }
    }
}

#[async_trait]
impl Stage for DelayStage {
    fn name(&self) -> &'static str {
        "dsp.delay"
    }

    async fn process(&self, buf: MediaBuffer, _ctx: &StageContext) -> Result<Vec<MediaBuffer>> {
        let mut s = bytes_to_f32(buf.data());
        self.delay.lock().expect("delay mutex").process(&mut s);
        Ok(vec![audio_frame_like(&buf, &s)?])
    }
}

/// A peak-limiter stage.
/// Pipeline stage wrapping [`Compressor`], registered as `dsp.compress`.
#[derive(Debug)]
pub struct CompressorStage {
    compressor: Mutex<Compressor>,
}

impl CompressorStage {
    /// See [`Compressor::new`]; `knee_db` and `makeup` are the optional extras.
    pub fn new(
        sample_rate: f32,
        threshold: f32,
        ratio: f32,
        attack_ms: f32,
        release_ms: f32,
        knee_db: f32,
        makeup: f32,
    ) -> Self {
        let compressor = Compressor::new(sample_rate, threshold, ratio, attack_ms, release_ms)
            .with_knee_db(knee_db)
            .with_makeup(makeup);
        Self {
            compressor: Mutex::new(compressor),
        }
    }
}

#[async_trait]
impl Stage for CompressorStage {
    fn name(&self) -> &'static str {
        "dsp.compress"
    }

    async fn process(&self, buf: MediaBuffer, _ctx: &StageContext) -> Result<Vec<MediaBuffer>> {
        let mut s = bytes_to_f32(buf.data());
        self.compressor
            .lock()
            .expect("compressor mutex")
            .process(&mut s);
        Ok(vec![audio_frame_like(&buf, &s)?])
    }
}

/// Pipeline stage wrapping [`Gate`], registered as `dsp.gate`.
#[derive(Debug)]
pub struct GateStage {
    gate: Mutex<Gate>,
}

impl GateStage {
    /// See [`Gate::new`].
    pub fn new(
        sample_rate: f32,
        threshold: f32,
        attack_ms: f32,
        hold_ms: f32,
        release_ms: f32,
    ) -> Self {
        Self {
            gate: Mutex::new(Gate::new(
                sample_rate,
                threshold,
                attack_ms,
                hold_ms,
                release_ms,
            )),
        }
    }
}

#[async_trait]
impl Stage for GateStage {
    fn name(&self) -> &'static str {
        "dsp.gate"
    }

    async fn process(&self, buf: MediaBuffer, _ctx: &StageContext) -> Result<Vec<MediaBuffer>> {
        let mut s = bytes_to_f32(buf.data());
        self.gate.lock().expect("gate mutex").process(&mut s);
        Ok(vec![audio_frame_like(&buf, &s)?])
    }
}

#[derive(Debug)]
pub struct LimiterStage {
    limiter: Mutex<Limiter>,
}

impl LimiterStage {
    /// A limiter stage with linear `threshold` and `release` (see [`Limiter::new`]).
    pub fn new(threshold: f32, release: f32) -> Self {
        Self {
            limiter: Mutex::new(Limiter::new(threshold, release)),
        }
    }
}

#[async_trait]
impl Stage for LimiterStage {
    fn name(&self) -> &'static str {
        "dsp.limiter"
    }

    async fn process(&self, buf: MediaBuffer, _ctx: &StageContext) -> Result<Vec<MediaBuffer>> {
        let mut s = bytes_to_f32(buf.data());
        self.limiter.lock().expect("limiter mutex").process(&mut s);
        Ok(vec![audio_frame_like(&buf, &s)?])
    }
}

/// A stateless soft-clip (saturation) stage.
#[derive(Debug)]
pub struct SoftClipStage {
    threshold: f32,
}

impl SoftClipStage {
    /// A soft-clip stage saturating toward `±threshold`.
    pub fn new(threshold: f32) -> Self {
        Self { threshold }
    }
}

#[async_trait]
impl Stage for SoftClipStage {
    fn name(&self) -> &'static str {
        "dsp.softclip"
    }

    async fn process(&self, buf: MediaBuffer, _ctx: &StageContext) -> Result<Vec<MediaBuffer>> {
        let mut s = bytes_to_f32(buf.data());
        crate::effects::soft_clip(&mut s, self.threshold);
        Ok(vec![audio_frame_like(&buf, &s)?])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kc_core::pipeline::Pipeline;

    fn audio(samples: &[f32]) -> MediaBuffer {
        MediaBuffer::builder(MediaType::Audio)
            .data(f32_to_bytes(samples))
            .build()
            .unwrap()
    }

    #[tokio::test]
    async fn gain_stage_doubles_samples_through_a_pipeline() {
        // Runs the stage through a real core Pipeline — the integration that
        // proves a DSP stage drops into Kryx unchanged.
        let p = Pipeline::builder()
            .stage(GainStage::new(2.0))
            .build()
            .unwrap();
        let out = p.process(audio(&[0.1, -0.2, 0.3])).await.unwrap();
        assert_eq!(out.len(), 1);
        let got = bytes_to_f32(out[0].data());
        assert!((got[0] - 0.2).abs() < 1e-6);
        assert!((got[1] + 0.4).abs() < 1e-6);
        assert!((got[2] - 0.6).abs() < 1e-6);
    }

    #[tokio::test]
    async fn filter_stage_keeps_state_across_frames() {
        let p = Pipeline::builder()
            .stage(BiquadStage::low_pass(48_000.0, 1_000.0, 0.707))
            .build()
            .unwrap();
        // Two DC frames; by the second the filter has settled near unity.
        let _ = p.process(audio(&vec![1.0; 1_000])).await.unwrap();
        let out = p.process(audio(&vec![1.0; 1_000])).await.unwrap();
        let got = bytes_to_f32(out[0].data());
        assert!((got[got.len() - 1] - 1.0).abs() < 1e-2);
    }

    #[tokio::test]
    async fn band_pass_stage_runs_through_a_pipeline() {
        let p = Pipeline::builder()
            .stage(BiquadStage::band_pass(48_000.0, 1_000.0, 1.0))
            .build()
            .unwrap();
        let out = p.process(audio(&vec![1.0; 1_000])).await.unwrap();
        // Band-pass blocks DC → settles toward zero.
        let got = bytes_to_f32(out[0].data());
        assert!(got[got.len() - 1].abs() < 0.1);
    }

    #[tokio::test]
    async fn resample_stage_halves_a_downsampled_frame() {
        let p = Pipeline::builder()
            .stage(ResampleStage::linear(2_000.0, 1_000.0))
            .build()
            .unwrap();
        let out = p
            .process(audio(&(0..1_000).map(|n| n as f32).collect::<Vec<_>>()))
            .await
            .unwrap();
        assert_eq!(out.len(), 1);
        let got = bytes_to_f32(out[0].data());
        assert!((got.len() as i64 - 500).abs() < 4, "got {}", got.len());
    }

    #[tokio::test]
    async fn sinc_resample_stage_runs() {
        let p = Pipeline::builder()
            .stage(ResampleStage::sinc(2_000.0, 1_000.0, 16))
            .build()
            .unwrap();
        let out = p.process(audio(&vec![1.0; 2_000])).await.unwrap();
        assert_eq!(out.len(), 1);
        let got = bytes_to_f32(out[0].data());
        assert!((got.len() as i64 - 1_000).abs() < 40, "got {}", got.len());
    }

    #[tokio::test]
    async fn dcblock_stage_removes_dc() {
        let p = Pipeline::builder()
            .stage(DcBlockerStage::new(0.995))
            .build()
            .unwrap();
        let out = p.process(audio(&vec![1.0; 4_000])).await.unwrap();
        let got = bytes_to_f32(out[0].data());
        assert!(got[got.len() - 1].abs() < 1e-2);
    }

    #[tokio::test]
    async fn limiter_stage_caps_output() {
        let p = Pipeline::builder()
            .stage(LimiterStage::new(0.5, 0.999))
            .build()
            .unwrap();
        let out = p.process(audio(&vec![0.9; 2_000])).await.unwrap();
        let got = bytes_to_f32(out[0].data());
        assert!((got[got.len() - 1] - 0.5).abs() < 1e-3);
    }

    #[tokio::test]
    async fn equalizer_stage_runs_through_a_pipeline() {
        let mut eq = crate::equalizer::Equalizer::new();
        eq.push(crate::biquad::Biquad::peaking(48_000.0, 1_000.0, 1.0, 6.0));
        let p = Pipeline::builder()
            .stage(EqualizerStage::new(eq))
            .build()
            .unwrap();
        let out = p.process(audio(&vec![1.0; 64])).await.unwrap();
        assert_eq!(out.len(), 1);
        assert_eq!(bytes_to_f32(out[0].data()).len(), 64);
    }

    #[tokio::test]
    async fn softclip_and_delay_stages_run() {
        let p = Pipeline::builder()
            .stage(SoftClipStage::new(1.0))
            .stage(DelayStage::new(16, 3, 0.5, 0.5))
            .build()
            .unwrap();
        let out = p.process(audio(&[0.2; 32])).await.unwrap();
        assert_eq!(out.len(), 1);
        assert_eq!(bytes_to_f32(out[0].data()).len(), 32);
    }
}
