//! Throughput benchmark for the resamplers — the DSP hot path.

use criterion::{criterion_group, criterion_main, Criterion, Throughput};
use kryx_dsp::resample::{LinearResampler, SincResampler};

/// One second of 48 kHz audio: a tone plus a little noise-like detail.
fn signal(n: usize) -> Vec<f32> {
    (0..n)
        .map(|i| {
            let t = i as f32;
            (t * 0.07).sin() * 0.6
                + (t * 0.31).sin() * 0.25
                + ((i * 7919 % 1009) as f32 / 1009.0 - 0.5) * 0.05
        })
        .collect()
}

fn bench(c: &mut Criterion) {
    let n = 48_000;
    let input = signal(n);

    let mut g = c.benchmark_group("resample");
    g.throughput(Throughput::Elements(n as u64));

    // The resampler is built once, outside the timed closure: constructing it
    // fills the polyphase table, which a streaming caller pays for once and not
    // per buffer. Timing it per iteration would report setup as throughput.
    g.bench_function("sinc_48k_to_44k1_q16", |b| {
        let mut r = SincResampler::new(48_000.0, 44_100.0, 16);
        b.iter(|| r.process(&input))
    });
    g.bench_function("sinc_48k_to_24k_q16", |b| {
        let mut r = SincResampler::new(48_000.0, 24_000.0, 16);
        b.iter(|| r.process(&input))
    });
    g.bench_function("sinc_44k1_to_48k_q32", |b| {
        let mut r = SincResampler::new(44_100.0, 48_000.0, 32);
        b.iter(|| r.process(&input))
    });
    g.bench_function("linear_48k_to_44k1", |b| {
        let mut r = LinearResampler::new(48_000.0, 44_100.0);
        b.iter(|| r.process(&input))
    });

    // Construction on its own, so the one-time cost is visible rather than
    // hidden inside the throughput numbers.
    g.bench_function("sinc_build_table_q16", |b| {
        b.iter(|| SincResampler::new(48_000.0, 44_100.0, 16))
    });
    g.finish();
}

criterion_group!(benches, bench);
criterion_main!(benches);
