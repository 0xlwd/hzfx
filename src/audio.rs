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
        .unwrap_or_else(|_| "Unknown device".into())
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

/// D'où vient le son à traiter.
pub enum Input<'a> {
    /// Un périphérique d'entrée (le câble virtuel).
    Device(&'a Device),
    /// Capture directe d'une app de musique, sans câble (Windows).
    #[cfg(windows)]
    App(&'static crate::direct::MusicApp),
}

/// Lecture du tampon vers la sortie. Si le son manque (app qui se ferme, PC
/// chargé), on s'arrête en douceur et on attend que le tampon se remplisse avant
/// de repartir : une seule coupure courte, au lieu d'un clic à chaque bloc.
struct OutputFeed {
    /// On attend que le tampon se remplisse.
    filling: bool,
    /// Volume de reprise (0 à 1), qui monte en quelques millisecondes.
    fade: f32,
    fade_step: f32,
    /// Dernière frame jouée : elle s'éteint au lieu de s'arrêter net.
    last: [f32; 2],
    decay: f32,
}

impl OutputFeed {
    fn new(rate: u32) -> Self {
        Self {
            filling: false,
            fade: 1.0,
            fade_step: 1.0 / (0.005 * rate as f32),
            last: [0.0; 2],
            decay: (-1.0 / (0.001 * rate as f32)).exp(),
        }
    }

    /// Remplit `buf` (stéréo entrelacé). Renvoie true si le son vient de manquer.
    fn fill(&mut self, consumer: &mut impl Consumer<Item = f32>, buf: &mut [f32], target: usize) -> bool {
        // Toujours un nombre pair : lire une moitié de frame inverserait la gauche
        // et la droite pour toute la suite.
        let available = consumer.occupied_len() & !1;
        if self.filling && available >= target.max(buf.len()) {
            self.filling = false;
            self.fade = 0.0;
        }
        let want = if self.filling { 0 } else { available.min(buf.len()) };
        let read = consumer.pop_slice(&mut buf[..want]);
        for f in buf[..read].chunks_exact_mut(2) {
            if self.fade < 1.0 {
                self.fade = (self.fade + self.fade_step).min(1.0);
                f[0] *= self.fade;
                f[1] *= self.fade;
            }
            self.last = [f[0], f[1]];
        }
        for f in buf[read..].chunks_exact_mut(2) {
            self.last = self.last.map(|v| v * self.decay);
            f.copy_from_slice(&self.last);
        }
        let missed = !self.filling && read < buf.len();
        self.filling |= missed;
        missed
    }
}

/// Moteur audio en marche. Le son s'arrête quand on le drop.
pub struct Engine {
    // Ordre de destruction : la capture s'arrête avant la sortie.
    _input: Option<Stream>,
    #[cfg(windows)]
    pub direct: Option<crate::direct::DirectCapture>,
    _output: Stream,
    pub in_rate: u32,
    pub out_rate: u32,
    /// Passe à true si l'entrée s'arrête (câble débranché, app fermée).
    pub failed: Arc<AtomicBool>,
    /// Passe à true si la sortie est débranchée ou change de format.
    pub output_failed: Arc<AtomicBool>,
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
    .ok_or_else(|| format!("{label}: no 32-bit float format available."))
}

pub fn start(
    input: Input,
    output: &Device,
    params: Arc<Params>,
    meters: Arc<Meters>,
) -> Result<Engine, String> {
    let in_config = match &input {
        Input::Device(device) => Some(f32_config(
            device.default_input_config(),
            device.supported_input_configs().map_err(|e| e.to_string())?,
            1,
            "Input",
        )?),
        #[cfg(windows)]
        Input::App(_) => None,
    };
    let out_config = f32_config(
        output.default_output_config(),
        output.supported_output_configs().map_err(|e| e.to_string())?,
        2,
        "Output",
    )?;
    #[cfg(windows)]
    let (in_rate, in_channels) = in_config.as_ref().map_or((crate::direct::RATE, 2), |c| (c.sample_rate, c.channels as usize));
    #[cfg(not(windows))]
    let (in_rate, in_channels) = in_config.as_ref().map(|c| (c.sample_rate, c.channels as usize)).expect("a device input always has a config");
    let out_rate = out_config.sample_rate;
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
    let mut on_input = move |data: &[f32]| {
        for block in data.chunks(SCRATCH_FRAMES * in_channels) {
            let frames = block.len() / in_channels;
            let buf = &mut scratch[..frames * 2];
            for (dst, src) in buf.chunks_exact_mut(2).zip(block.chunks_exact(in_channels)) {
                dst[0] = src[0];
                dst[1] = if in_channels > 1 { src[1] } else { src[0] };
            }
            chain.set_app_volume(crate::params::app_volume());
            chain.process_interleaved(buf, &params, &in_meters);

            // Trop plein → on augmente un peu le pas (moins de frames produites),
            // trop vide → on le diminue. ±0,5 % au maximum, inaudible.
            let err = (producer.occupied_len() as f64 - target as f64) / target as f64;
            fill_error += 0.02 * (err - fill_error);
            resampler.set_correction(fill_error * 0.002);

            resampler.process(buf, |l, r| {
                // Tampon plein : la frame est perdue, mais toujours gauche et droite
                // ensemble. Un seul envoi, pour que la sortie ne lise pas entre les deux.
                if producer.vacant_len() >= 2 {
                    producer.push_slice(&[l, r]);
                }
            });
        }
    };

    // --- Sortie : ring buffer → canaux de sortie.
    let mut out_scratch = vec![0f32; SCRATCH_FRAMES * 2];
    let out_meters = meters;
    let mut feed = OutputFeed::new(out_rate);
    let on_output = move |data: &mut [f32], _: &cpal::OutputCallbackInfo| {
        let available = consumer.occupied_len();
        if available > max {
            consumer.skip((available - target) & !1);
        }
        for block in data.chunks_mut(SCRATCH_FRAMES * out_channels) {
            let frames = block.len() / out_channels;
            let buf = &mut out_scratch[..frames * 2];
            if feed.fill(&mut consumer, buf, target) {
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
    #[allow(unused_assignments)]
    let mut input_stream = None;
    #[cfg(windows)]
    let mut direct = None;
    match (input, in_config) {
        (Input::Device(device), Some(config)) => {
            let stream = device
                .build_input_stream(
                    config,
                    move |data: &[f32], _: &cpal::InputCallbackInfo| on_input(data),
                    move |e| {
                        eprintln!("Input error: {e}");
                        in_failed.store(true, Ordering::Relaxed);
                    },
                    None,
                )
                .map_err(|e| format!("Can't open the input: {e}"))?;
            input_stream = Some(stream);
        }
        #[cfg(windows)]
        (Input::App(app), _) => direct = Some(crate::direct::start(app, Box::new(move |data: &[f32]| on_input(data)), in_failed)),
        #[allow(unreachable_patterns)]
        _ => return Err("Input not available.".into()),
    }

    let output_failed = Arc::new(AtomicBool::new(false));
    let out_failed = output_failed.clone();
    let output_stream = output
        .build_output_stream(
            out_config,
            on_output,
            move |e| {
                eprintln!("Output error: {e}");
                out_failed.store(true, Ordering::Relaxed);
            },
            None,
        )
        .map_err(|e| format!("Can't open the output: {e}"))?;

    if let Some(stream) = &input_stream {
        stream.play().map_err(|e| e.to_string())?;
    }
    output_stream.play().map_err(|e| e.to_string())?;

    Ok(Engine {
        _input: input_stream,
        #[cfg(windows)]
        direct,
        _output: output_stream,
        in_rate,
        out_rate,
        failed,
        output_failed,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_gap_is_one_short_smooth_stop() {
        let (mut tx, mut rx) = HeapRb::<f32>::new(20_000).split();
        let mut feed = OutputFeed::new(48_000);
        let target = 2_880;
        let mut out = Vec::new();
        let mut gaps = 0;
        let mut phase = 0;
        // Entrée : 480 frames par tour, sauf une panne de 5 tours, puis reprise.
        tx.push_iter(std::iter::repeat_n(0.0, target));
        for turn in 0..60 {
            if !(20..25).contains(&turn) {
                for _ in 0..480 {
                    let v = (phase as f32 * 0.03).sin() * 0.5;
                    tx.push_slice(&[v, -v]);
                    phase += 1;
                }
            }
            let mut buf = [0.0; 960];
            gaps += feed.fill(&mut rx, &mut buf, target) as u32;
            out.extend(buf);
        }
        assert_eq!(gaps, 1);
        // Gauche et droite jamais échangées ni décalées.
        assert!(out.chunks(2).all(|f| f[0] == -f[1]));
        // Aucun saut : une sinusoïde à cette fréquence bouge de 0,015 au plus.
        let left: Vec<f32> = out.iter().step_by(2).copied().collect();
        let jump = left.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max);
        assert!(jump < 0.03, "saut de {jump}");
    }

    #[test]
    fn an_odd_count_never_swaps_channels() {
        let (mut tx, mut rx) = HeapRb::<f32>::new(100).split();
        let mut feed = OutputFeed::new(48_000);
        // La gauche de la 3e frame est arrivée, pas encore la droite.
        tx.push_slice(&[1.0, -1.0, 1.0, -1.0, 1.0]);
        let mut buf = [0.0; 8];
        feed.fill(&mut rx, &mut buf, 2);
        tx.push_slice(&[-1.0, 1.0, -1.0, 1.0, -1.0, 1.0, -1.0]);
        let mut buf = [0.0; 8];
        feed.fill(&mut rx, &mut buf, 2);
        assert!(buf.chunks(2).all(|f| f[0] > 0.0 && f[1] < 0.0), "{buf:?}");
    }
}
