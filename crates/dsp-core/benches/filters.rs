//! Throughput benchmarks for the filters, the equalizer, the effects and the
//! sample math. One second of 48 kHz mono per iteration, so a time of 1 ms
//! means 1000x realtime.

use criterion::{criterion_group, criterion_main, Criterion, Throughput};
use kryx_dsp::{effects, samples, Biquad, Compressor, Equalizer, Gate};

const SR: f32 = 48_000.0;
const N: usize = 48_000;

fn signal() -> Vec<f32> {
    (0..N)
        .map(|i| {
            let t = i as f32;
            (t * 0.07).sin() * 0.6
                + (t * 0.31).sin() * 0.25
                + ((i * 7919 % 1009) as f32 / 1009.0 - 0.5) * 0.05
        })
        .collect()
}

fn eq_bands(n: usize) -> Equalizer {
    let mut eq = Equalizer::new();
    for k in 0..n {
        let f = 100.0 * 2.0f32.powi(k as i32);
        eq.push(Biquad::peaking(SR, f.min(SR / 2.2), 1.0, 3.0));
    }
    eq
}

fn bench(c: &mut Criterion) {
    let input = signal();

    let mut g = c.benchmark_group("filters");
    g.throughput(Throughput::Elements(N as u64));

    g.bench_function("biquad_low_pass", |b| {
        let mut f = Biquad::low_pass(SR, 1_000.0, std::f32::consts::FRAC_1_SQRT_2);
        let mut buf = input.clone();
        b.iter(|| {
            buf.copy_from_slice(&input);
            f.process(&mut buf);
        })
    });
    g.bench_function("eq_3_bands", |b| {
        let mut eq = eq_bands(3);
        let mut buf = input.clone();
        b.iter(|| {
            buf.copy_from_slice(&input);
            eq.process(&mut buf);
        })
    });
    g.bench_function("eq_8_bands", |b| {
        let mut eq = eq_bands(8);
        let mut buf = input.clone();
        b.iter(|| {
            buf.copy_from_slice(&input);
            eq.process(&mut buf);
        })
    });
    g.finish();

    let mut g = c.benchmark_group("effects");
    g.throughput(Throughput::Elements(N as u64));

    g.bench_function("dc_blocker", |b| {
        let mut f = effects::DcBlocker::new(0.995);
        let mut buf = input.clone();
        b.iter(|| {
            buf.copy_from_slice(&input);
            f.process(&mut buf);
        })
    });
    g.bench_function("limiter", |b| {
        let mut f = effects::Limiter::new(0.8, 0.999);
        let mut buf = input.clone();
        b.iter(|| {
            buf.copy_from_slice(&input);
            f.process(&mut buf);
        })
    });
    g.bench_function("soft_clip", |b| {
        let mut buf = input.clone();
        b.iter(|| {
            buf.copy_from_slice(&input);
            effects::soft_clip(&mut buf, 0.8);
        })
    });
    g.bench_function("compressor", |b| {
        let mut f = Compressor::new(SR, 0.5, 4.0, 5.0, 100.0);
        let mut buf = input.clone();
        b.iter(|| {
            buf.copy_from_slice(&input);
            f.process(&mut buf);
        })
    });
    g.bench_function("compressor_soft_knee", |b| {
        let mut f = Compressor::new(SR, 0.5, 4.0, 5.0, 100.0).with_knee_db(12.0);
        let mut buf = input.clone();
        b.iter(|| {
            buf.copy_from_slice(&input);
            f.process(&mut buf);
        })
    });
    g.bench_function("gate", |b| {
        let mut f = Gate::new(SR, 0.05, 1.0, 20.0, 100.0);
        let mut buf = input.clone();
        b.iter(|| {
            buf.copy_from_slice(&input);
            f.process(&mut buf);
        })
    });
    g.bench_function("delay", |b| {
        let mut f = effects::Delay::new(4_800, 2_400, 0.3, 0.5);
        let mut buf = input.clone();
        b.iter(|| {
            buf.copy_from_slice(&input);
            f.process(&mut buf);
        })
    });
    g.finish();

    let mut g = c.benchmark_group("samples");
    g.throughput(Throughput::Elements(N as u64));

    g.bench_function("gain", |b| {
        let mut buf = input.clone();
        b.iter(|| {
            buf.copy_from_slice(&input);
            samples::gain(&mut buf, 0.5);
        })
    });
    g.bench_function("peak", |b| b.iter(|| samples::peak(&input)));
    g.bench_function("rms", |b| b.iter(|| samples::rms(&input)));
    g.bench_function("copy_only_baseline", |b| {
        let mut buf = input.clone();
        b.iter(|| buf.copy_from_slice(&input))
    });
    g.finish();
}

criterion_group!(benches, bench);
criterion_main!(benches);
