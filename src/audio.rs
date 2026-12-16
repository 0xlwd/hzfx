//! Capture de l'entrée (le câble virtuel), traitement, puis lecture sur la sortie.
//!
//! Le traitement se fait dans le callback d'entrée. Un ring buffer sans verrou
//! transmet ensuite l'audio traité au callback de sortie.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{Device, SampleFormat, Stream, StreamConfig};
use ringbuf::traits::{Consumer, Observer, Producer, Split};
use ringbuf::HeapRb;

use crate::dsp::RadioChain;
use crate::params::{Meters, Params};

/// Latence ajoutée au démarrage pour absorber les écarts entre les deux horloges.
const TARGET_LATENCY_MS: u32 = 30;
/// Au-delà, on jette l'excédent pour revenir à la latence cible.
const MAX_LATENCY_MS: u32 = 120;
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
    let host = cpal::default_host();
    host.input_devices()
        .map(|it| {
            it.map(|device| DeviceEntry {
                name: device_name(&device),
                device,
            })
            .collect()
        })
        .unwrap_or_default()
}

pub fn list_outputs() -> Vec<DeviceEntry> {
    let host = cpal::default_host();
    host.output_devices()
        .map(|it| {
            it.map(|device| DeviceEntry {
                name: device_name(&device),
                device,
            })
            .collect()
        })
        .unwrap_or_default()
}

pub fn default_output_name() -> Option<String> {
    cpal::default_host()
        .default_output_device()
        .map(|d| device_name(&d))
}

/// Moteur audio en marche. Le son s'arrête quand on le drop.
pub struct Engine {
    _input: Stream,
    _output: Stream,
    pub sample_rate: u32,
    /// Passe à true si un périphérique est débranché ou change de format.
    pub failed: Arc<AtomicBool>,
}

fn output_config_for(device: &Device, sample_rate: u32) -> Result<StreamConfig, String> {
    let configs = device
        .supported_output_configs()
        .map_err(|e| format!("Sortie : {e}"))?;
    configs
        .filter(|c| c.sample_format() == SampleFormat::F32 && c.channels() >= 2)
        .find(|c| (c.min_sample_rate()..=c.max_sample_rate()).contains(&sample_rate))
        .map(|c| c.with_sample_rate(sample_rate).config())
        .ok_or_else(|| {
            format!(
                "La sortie ne supporte pas {} Hz. Règle l'entrée et la sortie sur la même \
                 fréquence dans les paramètres de son Windows (48 kHz conseillé).",
                sample_rate
            )
        })
}

pub fn start(
    input: &Device,
    output: &Device,
    params: Arc<Params>,
    meters: Arc<Meters>,
) -> Result<Engine, String> {
    let in_supported = input
        .default_input_config()
        .map_err(|e| format!("Entrée : {e}"))?;
    if in_supported.sample_format() != SampleFormat::F32 {
        return Err(format!(
            "Format d'entrée non géré : {:?} (attendu : f32)",
            in_supported.sample_format()
        ));
    }
    let in_config: StreamConfig = in_supported.config();
    let sample_rate = in_config.sample_rate;
    let in_channels = in_config.channels as usize;
    let out_config = output_config_for(output, sample_rate)?;
    let out_channels = out_config.channels as usize;

    let frames_per_ms = sample_rate as usize / 1000;
    let target = TARGET_LATENCY_MS as usize * frames_per_ms * 2;
    let max = MAX_LATENCY_MS as usize * frames_per_ms * 2;
    let ring = HeapRb::<f32>::new(max * 2);
    let (mut producer, mut consumer) = ring.split();
    producer.push_iter(std::iter::repeat_n(0.0, target));

    let failed = Arc::new(AtomicBool::new(false));

    // --- Entrée : conversion en stéréo, traitement, envoi dans le ring buffer.
    let mut chain = RadioChain::new(sample_rate);
    let mut scratch = vec![0f32; SCRATCH_FRAMES * 2];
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
            producer.push_slice(buf);
        }
    };

    // --- Sortie : lecture du ring buffer, recopie sur les canaux de sortie.
    let mut out_scratch = vec![0f32; SCRATCH_FRAMES * 2];
    let out_meters = meters;
    let on_output = move |data: &mut [f32], _: &cpal::OutputCallbackInfo| {
        // Dérive d'horloge : si trop d'avance s'accumule, on revient à la cible.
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
        sample_rate,
        failed,
    })
}
