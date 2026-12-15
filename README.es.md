# @kryxjs/dsp

[![CI](https://github.com/Brashkie/kryx-dsp/actions/workflows/ci.yml/badge.svg)](https://github.com/Brashkie/kryx-dsp/actions/workflows/ci.yml)
[![npm](https://img.shields.io/npm/v/@kryxjs/dsp.svg)](https://www.npmjs.com/package/@kryxjs/dsp)
[![license](https://img.shields.io/badge/license-Apache--2.0-blue.svg)](./LICENSE)

[English](./README.md) · **Español**

Procesamiento de audio DSP para el ecosistema [Kryx](https://github.com/Brashkie) —
la **capa de Processing**. Un núcleo en Rust puro (matemática de muestras + filtros
biquad + resampling, además de stages de pipeline para `@kryxjs/core`) con un SDK
delgado en TypeScript sobre N-API.

Es el primer consumidor real de la superficie `Stage` / `Pipeline` / `StageRegistry`
del core: construirlo ejercita y valida esa API contra una carga de trabajo genuina.

## Instalación

```
npm install @kryxjs/dsp
```

## Inicio rápido (TypeScript / Node)

```ts
import { gain, peak, rms, Biquad } from '@kryxjs/dsp'

// Matemática de muestras — cada llamada devuelve un Float32Array nuevo (no muta la entrada).
const masBajo = gain(samples, 0.5) // −6 dB
const nivel = rms(samples)
const margen = 1 - peak(samples)

// Un filtro biquad mantiene estado entre llamadas: filtra el stream buffer por buffer.
const lp = Biquad.lowPass(48_000, 3_000) // sampleRate, cutoffHz, q = 0.707
for (const frame of frames) {
  emit(lp.process(frame))
}
```

### API

- `gain(samples, factor)` — ganancia lineal (volumen).
- `mix(dst, src)` — suma `src` en `dst` sobre el solapamiento.
- `clamp(samples)` — acota cada muestra a `[-1, 1]`.
- `peak(samples)` / `rms(samples)` — medición de nivel.
- `dbToLinear(db)` / `linearToDb(lin)` / `gainDb(samples, db)` — helpers de decibeles.
- `softClip(samples, threshold)` — saturación suave hacia `±threshold`.
- `Biquad` — filtro IIR de segundo orden con `.process(samples)` y `.reset()`.
  Factorías: `lowPass` / `highPass` / `bandPass` / `notch` / `allPass`
  (`sampleRate, freq, q?`) y `peaking` / `lowShelf` / `highShelf`
  (`sampleRate, freq, q, gainDb`).
- `Equalizer` — EQ paramétrico: encadenás bandas de forma fluida
  (`new Equalizer().addPeaking(...).addHighShelf(...)`), luego `.process(samples)`.
- `Resampler(fromHz, toHz)` — conversión de sample-rate lineal (barata) en streaming.
- `SincResampler(fromHz, toHz, quality?)` — resampling de alta calidad
  **anti-alias** (sinc con ventana Kaiser); atenúa lo que está sobre el nuevo Nyquist.
  Expone además `.isExact` y `.ratio`.
- Efectos (con estado, `.process(samples)` / `.reset()`): `DcBlocker(r?)`,
  `Delay(maxSamples, delaySamples, feedback?, mix?)`, `Limiter(threshold?, release?)`.

Todos los buffers son `Float32Array`. Las llamadas JS↔nativo son gruesas (buffer
entero por vez) para que el costo del cruce nunca supere el trabajo hecho.

## Uso desde Rust (stages de pipeline)

El crate del core también expone el DSP como `Stage`s, así podés componer un
pipeline nativo e incluso armarlo desde configuración:

```rust
use kc_core::pipeline::{StageRegistry, StageConfig};
use kryx_dsp::register_dsp;

let mut reg = StageRegistry::new();
register_dsp(&mut reg);

// Una cadena low-pass → gain, descrita por configuración.
let pipeline = reg.build_pipeline(&[
    ("dsp.filter", StageConfig::new().set("cutoff", 3_000.0)),
    ("dsp.gain",   StageConfig::new().set("factor", 0.8)),
]).unwrap();
```

Los frames de audio se interpretan como **muestras `f32` little-endian** — ese es
el trabajo de la capa DSP; el core se mantiene agnóstico a los bytes.

## Dependencia del core

El núcleo Rust depende de `kc-core`. En `crates/dsp-core/Cargo.toml` apunta a un
checkout local (`path = "../../../kryx-core/crates/kc-core"`), asumiendo que
`kryx-core` y `kryx-dsp` están uno al lado del otro. Cambialo a dependencia git si
preferís:

```toml
kc-core = { git = "https://github.com/Brashkie/kryx-core" }
```

## Estructura

```
crates/dsp-core   Rust puro: samples, biquad, equalizer, resample, effects, stages, registry
crates/dsp-node   bindings N-API (cdylib)
src               SDK TypeScript
test              vitest unit (mock) + integration (.node real)
```

## Compilar y testear

```
npm run test:rust            # núcleo Rust (cargo test --workspace --exclude dsp-node)
npm run build:debug          # compila el addon nativo + TS
npm run test:vitest          # SDK unit + integration (vitest)
npm run typecheck            # tsc --noEmit
npm run lint                 # biome
```

Benchmarks y verificación de exactitud:

```
cargo bench -p kryx-dsp --bench resample                      # tiempos (criterion)
cargo run -q --release -p kryx-dsp --example verify_resample  # exactitud, SNR dB
```

Antes de commitear, formateá ambos lados: `npm run format:rust` (cargo fmt) y
`npm run format` (biome).

## Rendimiento

Cuando la razón de sample-rates es racional — todos los pares estándar, incluido
48 kHz ↔ 44.1 kHz — `SincResampler` reduce la razón y construye exactamente las
fases que la salida visita (147 filas para 48k → 44.1k, no 512): la tabla cabe en
caché, cada muestra de salida lee una fila en vez de dos, y no se interpola nada.
Las razones que no se pueden reducir caen a una grilla interpolada de 512 filas;
`.isExact` dice qué ruta tomó cada par.

Un segundo de audio mono a 48 kHz, medido con las suites de criterion de arriba:

| caso                  | tiempo    | × tiempo real |
| --------------------- | --------- | ------------- |
| sinc 48k → 44.1k, q16 | 0.708 ms  | 1 410×        |
| sinc 48k → 24k, q16   | 0.278 ms  | 3 600×        |
| sinc 44.1k → 48k, q32 | 1.465 ms  | 680×          |
| equalizer, 8 bandas   | 657 µs    | 1 520×        |
| biquad, una banda     | 189 µs    | 5 300×        |
| soft clip             | 68 µs     | 14 700×       |
| peak / rms            | 13 / 8 µs | 75 000×+      |

El resampler es 5–8× más rápido que `0.3.0` con la misma exactitud (96–103 dB de
SNR contra un tono analítico). El equalizer de 8 bandas es 2.3× más rápido que
`0.4.0` y **bit a bit idéntico**: sus bandas se fusionan de a pares desfasados
para que las recurrencias seriales se solapen, lo que reordena el trabajo y no la
aritmética. `soft_clip` es 8.9× más rápido, con 1.5 ULP de f32 respecto de
`f32::tanh`.

Todo sin `unsafe`, sin intrínsecos y sin un segundo lenguaje: el core sigue con
`#![forbid(unsafe_code)]`. En [PERF.md](./PERF.md) está el método, los números y
lo que se midió y se descartó por no ganar nada.

## Roadmap

`0.1.0` es la primera versión estable (samples, set de biquad, resampling, stages
de pipeline + registry, SDK TS). Lo que sigue está en [ROADMAP.md](./ROADMAP.md):
resampling de mayor calidad (windowed-sinc), más efectos (delay, compresor) y un
target WASM.

Parte del ecosistema multimedia Kryx · Apache-2.0
