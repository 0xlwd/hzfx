//! Capture de l'entrée (le câble virtuel), traitement, puis lecture sur la sortie.
//!
//! Le traitement et le rééchantillonnage se font dans le callback d'entrée. Un ring
//! buffer sans verrou transmet ensuite l'audio au callback de sortie. Le niveau de
//! remplissage de ce tampon pilote une micro-correction du ratio de
//! rééchantillonnage, pour compenser la dérive entre les deux horloges.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{Device, SampleFormat, Stream, StreamConfig};
use ringbuf::traits::{Consumer, Observer, Producer, Split};
use ringbuf::HeapRb;

use crate::dsp::resampler::Resampler;
use crate::dsp::RadioChain;
use crate::params::{Meters, Params};

/// Latence visée dans le tampon entre entrée et sortie.
const TARGET_LATENCY_MS: usize = 30;
/// Au-delà, on jette l'excédent d'un coup (cas extrême : sortie bloquée).
const MAX_LATENCY_MS: usize = 200;
/// Taille du tampon de travail (en frames stéréo) dans les callbacks.
const SCRATCH_FRAMES: usize = 4096;

pub struct DeviceEntry {
    pub name: String,
    pub device: Device,
}

fn device_name(d: &Device) -> String {
    d.description()
        .map(|desc| desc.name().to_string())
        .unwrap_or_else(|_| "Périphérique inconnu".into())
}

pub fn list_inputs() -> Vec<DeviceEntry> {
    cpal::default_host()
        .input_devices()
        .map(|it| it.map(|device| DeviceEntry { name: device_name(&device), device }).collect())
        .unwrap_or_default()
}

pub fn list_outputs() -> Vec<DeviceEntry> {
    cpal::default_host()
        .output_devices()
        .map(|it| it.map(|device| DeviceEntry { name: device_name(&device), device }).collect())
        .unwrap_or_default()
}

pub fn default_output_name() -> Option<String> {
    cpal::default_host().default_output_device().map(|d| device_name(&d))
}

/// Moteur audio en marche. Le son s'arrête quand on le drop.
pub struct Engine {
    _input: Stream,
    _output: Stream,
    pub in_rate: u32,
    pub out_rate: u32,
    /// Passe à true si un périphérique est débranché ou change de format.
    pub failed: Arc<AtomicBool>,
}

/// Configuration f32 stéréo (ou plus) : celle par défaut si possible, sinon la
/// première compatible à la même fréquence.
fn f32_config(
    default: Result<cpal::SupportedStreamConfig, cpal::Error>,
    mut all: impl Iterator<Item = cpal::SupportedStreamConfigRange>,
    min_channels: u16,
    label: &str,
) -> Result<StreamConfig, String> {
    let default = default.map_err(|e| format!("{label} : {e}"))?;
    if default.sample_format() == SampleFormat::F32 && default.channels() >= min_channels {
        return Ok(default.config());
    }
    let rate = default.sample_rate();
    all.find(|c| {
        c.sample_format() == SampleFormat::F32
            && c.channels() >= min_channels
            && (c.min_sample_rate()..=c.max_sample_rate()).contains(&rate)
    })
    .map(|c| c.with_sample_rate(rate).config())
    .ok_or_else(|| format!("{label} : aucun format 32 bits flottant disponible."))
}

pub fn start(
    input: &Device,
    output: &Device,
    params: Arc<Params>,
    meters: Arc<Meters>,
) -> Result<Engine, String> {
    let in_config = f32_config(
        input.default_input_config(),
        input.supported_input_configs().map_err(|e| e.to_string())?,
        1,
        "Entrée",
    )?;
    let out_config = f32_config(
        output.default_output_config(),
        output.supported_output_configs().map_err(|e| e.to_string())?,
        2,
        "Sortie",
    )?;
    let in_rate = in_config.sample_rate;
    let out_rate = out_config.sample_rate;
    let in_channels = in_config.channels as usize;
    let out_channels = out_config.channels as usize;

    // Tailles en échantillons (2 par frame stéréo), à la fréquence de sortie.
    let target = TARGET_LATENCY_MS * out_rate as usize / 1000 * 2;
    let max = MAX_LATENCY_MS * out_rate as usize / 1000 * 2;
    let (mut producer, mut consumer) = HeapRb::<f32>::new(max * 2).split();
    producer.push_iter(std::iter::repeat_n(0.0, target));

    let failed = Arc::new(AtomicBool::new(false));

    // --- Entrée : stéréo → traitement → rééchantillonnage → ring buffer.
    let mut chain = RadioChain::new(in_rate);
    let mut resampler = Resampler::new(in_rate, out_rate);
    let mut scratch = vec![0f32; SCRATCH_FRAMES * 2];
    // Erreur de remplissage lissée, pour ne pas réagir à la gigue des callbacks.
    let mut fill_error = 0.0f64;
    let in_meters = meters.clone();
    let on_input = move |data: &[f32], _: &cpal::InputCallbackInfo| {
        for block in data.chunks(SCRATCH_FRAMES * in_channels) {
            let frames = block.len() / in_channels;
            let buf = &mut scratch[..frames * 2];
            for (dst, src) in buf.chunks_exact_mut(2).zip(block.chunks_exact(in_channels)) {
                dst[0] = src[0];
                dst[1] = if in_channels > 1 { src[1] } else { src[0] };
            }
            chain.process_interleaved(buf, &params, &in_meters);

            // Trop plein → on augmente un peu le pas (moins de frames produites),
            // trop vide → on le diminue. ±0,5 % au maximum, inaudible.
            let err = (producer.occupied_len() as f64 - target as f64) / target as f64;
            fill_error += 0.02 * (err - fill_error);
            resampler.set_correction(fill_error * 0.002);

            resampler.process(buf, |l, r| {
                // Si le tampon est plein, la frame est perdue : rien de mieux à faire.
                let _ = producer.try_push(l);
                let _ = producer.try_push(r);
            });
        }
    };

    // --- Sortie : ring buffer → canaux de sortie.
    let mut out_scratch = vec![0f32; SCRATCH_FRAMES * 2];
    let out_meters = meters;
    let on_output = move |data: &mut [f32], _: &cpal::OutputCallbackInfo| {
        let available = consumer.occupied_len();
        if available > max {
            consumer.skip((available - target) & !1);
        }
        for block in data.chunks_mut(SCRATCH_FRAMES * out_channels) {
            let frames = block.len() / out_channels;
            let buf = &mut out_scratch[..frames * 2];
            let read = consumer.pop_slice(buf);
            if read < buf.len() {
                buf[read..].fill(0.0);
                out_meters.underruns.fetch_add(1, Ordering::Relaxed);
            }
            for (dst, src) in block.chunks_exact_mut(out_channels).zip(buf.chunks_exact(2)) {
                dst[0] = src[0];
                dst[1] = src[1];
                dst[2..].fill(0.0);
            }
        }
    };

    let in_failed = failed.clone();
    let input_stream = input
        .build_input_stream(
            in_config,
            on_input,
            move |e| {
                eprintln!("Erreur entrée : {e}");
                in_failed.store(true, Ordering::Relaxed);
            },
            None,
        )
        .map_err(|e| format!("Impossible d'ouvrir l'entrée : {e}"))?;

    let out_failed = failed.clone();
    let output_stream = output
        .build_output_stream(
            out_config,
            on_output,
            move |e| {
                eprintln!("Erreur sortie : {e}");
                out_failed.store(true, Ordering::Relaxed);
            },
            None,
        )
        .map_err(|e| format!("Impossible d'ouvrir la sortie : {e}"))?;

    input_stream.play().map_err(|e| e.to_string())?;
    output_stream.play().map_err(|e| e.to_string())?;

    Ok(Engine {
        _input: input_stream,
        _output: output_stream,
        in_rate,
        out_rate,
        failed,
    })
}
