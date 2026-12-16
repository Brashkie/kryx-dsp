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
  `Delay(maxSamples, delaySamples, feedback?, mix?)`, `Limiter(threshold?, release?)`,
  `Compressor(sampleRate, threshold, ratio, attackMs, releaseMs, kneeDb?, makeup?)`
  con `.gainReductionDb`, y `Gate(sampleRate, threshold, attackMs, holdMs, releaseMs)`
  con `.gain`.

Cada operación sobre buffers tiene además una forma **in-place** —
`gainInPlace`, `clampInPlace`, `mixInPlace`, `softClipInPlace`, `gainDbInPlace`
y `processInPlace` en `Biquad`, `Equalizer`, `DcBlocker`, `Delay`, `Limiter`,
`Compressor` y `Gate`—
que escribe sobre el buffer que le pasás en vez de copiar la entrada y asignar
un resultado. En un buffer de un segundo, `gain` cuesta 126 µs y `gainInPlace`
4.4 µs, porque casi todo lo primero es mover bytes. Usá la forma in-place en un
callback de audio o en cualquier ruta caliente por bloque; usá la que devuelve
buffer cuando la entrada tiene que sobrevivir a la llamada.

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
npm run bench:rust                                            # tiempos (criterion)
npm run bench:native                                          # cruce JS<->nativo
cargo run -q --release -p kryx-dsp --example verify_resample  # exactitud, SNR dB
```

Antes de commitear, formateá ambos lados: `npm run format:rust` (cargo fmt) y
`npm run format` (biome).

### Resamplear sin asignar memoria

Un callback de audio en tiempo real no puede ir al asignador. Todo lo demás de
este paquete ya puede trabajar in-place; el resampler no podía, porque su salida
cambia de largo. `processInto` lo cierra:

```ts
const r = new SincResampler(48_000, 44_100, 16)
const out = new Float32Array(r.maxOutputLen(blockSize))   // una sola vez
// ...dentro del callback:
const produced = r.processInto(block, out)                // sin asignar
```

Si `out` es más chico que `maxOutputLen` lanza error en vez de tirar audio en
silencio, y la llamada rechazada no consume nada.

## Rendimiento

Cuando la razón de sample-rates es racional — todos los pares estándar, incluido
48 kHz ↔ 44.1 kHz — `SincResampler` reduce la razón y construye exactamente las
fases que la salida visita (147 filas para 48k → 44.1k, no 512): la tabla cabe en
caché, cada muestra de salida lee una fila en vez de dos, y no se interpola nada.
Las razones que no se pueden reducir caen a una grilla interpolada de 512 filas;
`.isExact` dice qué ruta tomó cada par.

Un segundo de audio mono a 48 kHz. Son tiempos absolutos de una máquina y en la
tuya van a dar distinto — corré `npm run bench:rust` para los propios. Lo que sí
se traslada entre máquinas son las razones de abajo, cada una medida entre dos
builds en la misma sesión:

| caso                  | tiempo    | × tiempo real |
| --------------------- | --------- | ------------- |
| sinc 48k → 44.1k, q16 | 532 µs    | 1 880×        |
| sinc 48k → 24k, q16   | 269 µs    | 3 700×        |
| sinc 44.1k → 48k, q32 | 1 002 µs  | 1 000×        |
| equalizer, 8 bandas   | 657 µs    | 1 520×        |
| biquad, una banda     | 189 µs    | 5 300×        |
| soft clip             | 68 µs     | 14 700×       |
| compressor            | 619 µs    | 1 600×        |
| gate                  | 231 µs    | 4 300×        |
| peak / rms            | 13 / 8 µs | 75 000×+      |

El resampler es 5–8× más rápido que `0.3.0` con la misma exactitud (96–103 dB de
SNR contra un tono analítico). El equalizer de 8 bandas es 2.3× más rápido que
`0.4.0` y **bit a bit idéntico**: sus bandas se fusionan de a pares desfasados
para que las recurrencias seriales se solapen, lo que reordena el trabajo y no la
aritmética. `soft_clip` es 8.9× más rápido, con 1.5 ULP de f32 respecto de
`f32::tanh`.

Llamar desde JavaScript costaba más que el DSP mismo: el 93% de una llamada a
`gain` era copiar bytes. Las formas in-place bajan ese sobrecosto a cerca de un
microsegundo, así que desde JS ahora se paga casi el costo del lado Rust. Los
filtros recursivos tampoco se vuelven 13–20× más lentos tras un tramo de
silencio, que es lo que pasa cuando el estado decae al rango denormal.

Todo sin `unsafe`, sin intrínsecos y sin un segundo lenguaje: el core sigue con
`#![forbid(unsafe_code)]`. Y es una decisión medida, no una preferencia: estos
mismos kernels se transcribieron a C y a Zig y se corrieron lado a lado, en
builds portables y nativos, exigiendo checksums idénticos bit a bit entre todas
las implementaciones. Ningún otro lenguaje se ganó el lugar. Lo mejor que logró
otro fue un 14% en una sola operación que ya corre a 15 000× tiempo real, y Rust
ganó los otros dos kernels de punta a punta.

Cada número de acá sale de los benchmarks de este repositorio, y no se afirma
nada que ellos no reproduzcan. Corrélos vos mismo con `npm run bench:rust` y
`npm run bench:native`.

## Roadmap

`0.1.0` es la primera versión estable (samples, set de biquad, resampling, stages
de pipeline + registry, SDK TS). Lo que sigue está en [ROADMAP.md](./ROADMAP.md):
resampling de mayor calidad (windowed-sinc), más efectos (delay, compresor) y un
target WASM.

Parte del ecosistema multimedia Kryx · Apache-2.0
