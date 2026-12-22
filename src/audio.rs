//! Captures the input (the virtual cable), processes it, then plays it on the output.
//!
//! Processing and resampling happen in the input callback. A lock-free ring buffer
//! then hands the audio to the output callback. The fill level of that buffer
//! drives a tiny correction of the resampling ratio, to make up for the drift
//! between the two clocks.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{Device, SampleFormat, Stream, StreamConfig};
use ringbuf::traits::{Consumer, Observer, Producer, Split};
use ringbuf::HeapRb;

use crate::dsp::resampler::Resampler;
use crate::dsp::RadioChain;
use crate::params::{Meters, Params};

/// Target latency in the buffer between input and output.
const TARGET_LATENCY_MS: usize = 30;
/// Beyond this, the excess is dropped at once (extreme case: stalled output).
const MAX_LATENCY_MS: usize = 200;
/// Size of the work buffer (in stereo frames) in the callbacks.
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

/// Where the sound to process comes from.
pub enum Input<'a> {
    /// An input device (the virtual cable).
    Device(&'a Device),
    /// Direct capture of a music app, without a cable (Windows).
    #[cfg(windows)]
    App(&'static crate::direct::MusicApp),
}

/// Reads the buffer into the output. If sound runs short (app closing, busy PC),
/// it fades out and waits for the buffer to fill before starting again: one short
/// gap instead of a click on every block.
struct OutputFeed {
    /// Waiting for the buffer to fill.
    filling: bool,
    /// Fade-in volume (0 to 1), rising within a few milliseconds.
    fade: f32,
    fade_step: f32,
    /// Last frame played: it fades out instead of stopping dead.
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

    /// Fills `buf` (interleaved stereo). Returns true if sound has just run short.
    fn fill(&mut self, consumer: &mut impl Consumer<Item = f32>, buf: &mut [f32], target: usize) -> bool {
        // Always an even count: reading half a frame would swap left and right
        // from then on.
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

/// Running audio engine. The sound stops when it is dropped.
pub struct Engine {
    // Drop order: the capture stops before the output.
    _input: Option<Stream>,
    #[cfg(windows)]
    pub direct: Option<crate::direct::DirectCapture>,
    _output: Stream,
    pub in_rate: u32,
    pub out_rate: u32,
    /// Set to true if the input stops (cable unplugged, app closed).
    pub failed: Arc<AtomicBool>,
    /// Set to true if the output is unplugged or changes format.
    pub output_failed: Arc<AtomicBool>,
}

/// Stereo (or more) f32 configuration: the default one if possible, else the first
/// compatible one at the same rate.
fn f32_config(
    default: Result<cpal::SupportedStreamConfig, cpal::Error>,
    mut all: impl Iterator<Item = cpal::SupportedStreamConfigRange>,
    min_channels: u16,
    label: &str,
) -> Result<StreamConfig, String> {
    let default = default.map_err(|e| format!("{label}: {e}"))?;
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

    // Sizes in samples (2 per stereo frame), at the output rate.
    let target = TARGET_LATENCY_MS * out_rate as usize / 1000 * 2;
    let max = MAX_LATENCY_MS * out_rate as usize / 1000 * 2;
    let (mut producer, mut consumer) = HeapRb::<f32>::new(max * 2).split();
    producer.push_iter(std::iter::repeat_n(0.0, target));

    let failed = Arc::new(AtomicBool::new(false));

    // --- Input: stereo → processing → resampling → ring buffer.
    let mut chain = RadioChain::new(in_rate);
    let mut resampler = Resampler::new(in_rate, out_rate);
    let mut scratch = vec![0f32; SCRATCH_FRAMES * 2];
    // Smoothed fill error, so callback jitter is ignored.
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

            // Too full → take slightly bigger steps (fewer frames produced),
            // too empty → smaller ones. ±0.5% at most, inaudible.
            let err = (producer.occupied_len() as f64 - target as f64) / target as f64;
            fill_error += 0.02 * (err - fill_error);
            resampler.set_correction(fill_error * 0.002);

            resampler.process(buf, |l, r| {
                // Full buffer: the frame is lost, but always left and right together.
                // A single push, so the output can't read between the two.
                if producer.vacant_len() >= 2 {
                    producer.push_slice(&[l, r]);
                }
            });
        }
    };

    // --- Output: ring buffer → output channels.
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
        // Input: 480 frames per round, except a 5-round outage, then it resumes.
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
        // Left and right never swapped or shifted.
        assert!(out.chunks(2).all(|f| f[0] == -f[1]));
        // No jump: a sine at this frequency moves by 0.015 at most.
        let left: Vec<f32> = out.iter().step_by(2).copied().collect();
        let jump = left.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max);
        assert!(jump < 0.03, "jump of {jump}");
    }

    #[test]
    fn an_odd_count_never_swaps_channels() {
        let (mut tx, mut rx) = HeapRb::<f32>::new(100).split();
        let mut feed = OutputFeed::new(48_000);
        // The left of the 3rd frame has arrived, but not the right yet.
        tx.push_slice(&[1.0, -1.0, 1.0, -1.0, 1.0]);
        let mut buf = [0.0; 8];
        feed.fill(&mut rx, &mut buf, 2);
        tx.push_slice(&[-1.0, 1.0, -1.0, 1.0, -1.0, 1.0, -1.0]);
        let mut buf = [0.0; 8];
        feed.fill(&mut rx, &mut buf, 2);
        assert!(buf.chunks(2).all(|f| f[0] > 0.0 && f[1] < 0.0), "{buf:?}");
    }
}
