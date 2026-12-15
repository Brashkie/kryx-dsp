//! Accuracy check: resample a pure tone and compare against the analytic tone
//! at the new rate. Reports SNR in dB and whether the exact-phase path engaged.
use kryx_dsp::SincResampler;

fn snr_db(from: f64, to: f64, freq: f64, q: u32) -> (f64, bool, usize) {
    let n = 48_000usize;
    let input: Vec<f32> = (0..n)
        .map(|i| (2.0 * std::f64::consts::PI * freq * i as f64 / from).sin() as f32)
        .collect();
    let mut r = SincResampler::new(from as f32, to as f32, q);
    let out = r.process(&input);
    let exact = r.is_exact();

    // Group delay of the kernel is (q - 1) input samples; skip a generous head
    // and tail so only the steady state is compared.
    let skip = (q as f64 * 4.0 * to / from) as usize + 64;
    let (mut sig, mut err) = (0.0f64, 0.0f64);
    for (i, &got) in out
        .iter()
        .enumerate()
        .take(out.len().saturating_sub(skip))
        .skip(skip)
    {
        // The working buffer opens with `taps - 1 = 2q - 1` zeros of left
        // context and the read head starts at `q - 1`, so output sample i
        // lands on input sample `i * from / to - q`.
        let t = (i as f64 * from / to - q as f64) / from;
        let want = (2.0 * std::f64::consts::PI * freq * t).sin();
        sig += want * want;
        err += (got as f64 - want).powi(2);
    }
    (10.0 * (sig / err.max(1.0e-30)).log10(), exact, out.len())
}

/// Any case below this is a regression, not noise: the f32 kernel measures
/// 96-103 dB on every standard pair.
const MIN_SNR_DB: f64 = 90.0;

fn main() {
    let mut failures = 0;
    println!(
        "{:<26} {:>6} {:>9} {:>9} {:>7}",
        "case", "exact", "out", "SNR dB", "len ok"
    );
    for (from, to, freq, q, label) in [
        (48_000.0, 44_100.0, 1_000.0, 16, "48k->44.1k 1kHz q16"),
        (48_000.0, 44_100.0, 10_000.0, 16, "48k->44.1k 10kHz q16"),
        (44_100.0, 48_000.0, 1_000.0, 16, "44.1k->48k 1kHz q16"),
        (44_100.0, 48_000.0, 1_000.0, 32, "44.1k->48k 1kHz q32"),
        (48_000.0, 24_000.0, 1_000.0, 16, "48k->24k 1kHz q16"),
        (22_050.0, 48_000.0, 1_000.0, 16, "22.05k->48k 1kHz q16"),
        (48_000.5, 44_100.0, 1_000.0, 16, "48000.5->44.1k (interp)"),
    ] {
        let (snr, exact, len) = snr_db(from, to, freq, q);
        let want = (48_000.0 * to / from) as usize;
        let ok = (len as i64 - want as i64).abs() < 64;
        println!("{label:<26} {exact:>6} {len:>9} {snr:>9.1} {ok:>7}");
        if snr < MIN_SNR_DB || !ok {
            failures += 1;
        }
    }

    if failures > 0 {
        eprintln!("\n{failures} case(s) below {MIN_SNR_DB} dB SNR or with a wrong output count");
        std::process::exit(1);
    }
    println!("\nall cases at or above {MIN_SNR_DB} dB SNR");
}
