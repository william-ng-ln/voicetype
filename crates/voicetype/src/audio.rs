//! Microphone capture. Produces 16 kHz mono signed 16-bit PCM chunks.
//!
//! cpal streams are not `Send`, so capture runs on a dedicated thread that
//! opens the device on `start` and closes it on `stop`. Dropping the stream
//! drops the chunk sender, which closes the consumer's channel: that is how
//! consumers learn the recording ended.

use anyhow::{Context, Result, anyhow};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc as std_mpsc;
use tokio::sync::{mpsc, oneshot};

pub const SAMPLE_RATE: u32 = 16_000;

pub type ChunkSender = mpsc::UnboundedSender<Vec<i16>>;

enum Cmd {
    Start {
        device: String,
        sink: ChunkSender,
        ready: oneshot::Sender<Result<()>>,
    },
    Stop,
}

#[derive(Clone)]
pub struct Recorder {
    tx: std_mpsc::Sender<Cmd>,
}

/// Current microphone RMS level (0..1) as `f32` bits, for the overlay meter.
pub type Level = Arc<AtomicU32>;

impl Recorder {
    pub fn new(level: Level) -> Recorder {
        let (tx, rx) = std_mpsc::channel::<Cmd>();
        std::thread::Builder::new()
            .name("audio".into())
            .spawn(move || audio_thread(rx, level))
            .expect("spawn audio thread");
        Recorder { tx }
    }

    /// Opens the device and starts sending chunks to `sink`.
    pub async fn start(&self, device: &str, sink: ChunkSender) -> Result<()> {
        let (ready, wait) = oneshot::channel();
        self.tx
            .send(Cmd::Start {
                device: device.to_string(),
                sink,
                ready,
            })
            .map_err(|_| anyhow!("audio thread is gone"))?;
        wait.await.map_err(|_| anyhow!("audio thread is gone"))?
    }

    /// Stops capturing; the current sink's channel closes.
    pub fn stop(&self) {
        let _ = self.tx.send(Cmd::Stop);
    }
}

fn audio_thread(rx: std_mpsc::Receiver<Cmd>, level: Level) {
    // Held only to keep the device open; dropping it stops capture.
    let mut _stream: Option<cpal::Stream> = None;
    while let Ok(cmd) = rx.recv() {
        match cmd {
            Cmd::Start {
                device,
                sink,
                ready,
            } => {
                _stream = None;
                match open_stream(&device, sink, level.clone()) {
                    Ok(s) => {
                        _stream = Some(s);
                        let _ = ready.send(Ok(()));
                    }
                    Err(e) => {
                        let _ = ready.send(Err(e));
                    }
                }
            }
            Cmd::Stop => {
                _stream = None;
                level.store(0f32.to_bits(), Ordering::Relaxed);
            }
        }
    }
}

fn find_device(host: &cpal::Host, id: &str) -> Result<cpal::Device> {
    if !id.is_empty() {
        match id.parse::<cpal::DeviceId>() {
            Ok(parsed) => {
                if let Some(d) = host.device_by_id(&parsed) {
                    return Ok(d);
                }
                tracing::warn!("input device {id:?} not found, using default");
            }
            Err(e) => tracing::warn!("bad input device id {id:?}: {e}"),
        }
    }
    host.default_input_device()
        .ok_or_else(|| anyhow!("no default input device"))
}

fn open_stream(device_id: &str, sink: ChunkSender, level: Level) -> Result<cpal::Stream> {
    let host = cpal::default_host();
    let device = find_device(&host, device_id)?;
    let config = device
        .default_input_config()
        .context("querying input config")?;
    let channels = config.channels() as usize;
    let rate = config.sample_rate() as u32;
    tracing::info!(
        "recording from {} ({} Hz, {} ch, {:?})",
        device.id().map(|i| i.to_string()).unwrap_or_default(),
        rate,
        channels,
        config.sample_format()
    );

    let stream = match config.sample_format() {
        SampleFormat::F32 => {
            build::<f32>(&device, config.into(), channels, rate, sink, level.clone())
        }
        SampleFormat::I16 => {
            build::<i16>(&device, config.into(), channels, rate, sink, level.clone())
        }
        SampleFormat::I32 => {
            build::<i32>(&device, config.into(), channels, rate, sink, level.clone())
        }
        SampleFormat::U16 => {
            build::<u16>(&device, config.into(), channels, rate, sink, level.clone())
        }
        SampleFormat::U8 => {
            build::<u8>(&device, config.into(), channels, rate, sink, level.clone())
        }
        SampleFormat::F64 => {
            build::<f64>(&device, config.into(), channels, rate, sink, level.clone())
        }
        other => Err(anyhow!("unsupported sample format {other}")),
    }?;
    stream.play().context("starting input stream")?;
    Ok(stream)
}

fn build<T>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    channels: usize,
    rate: u32,
    sink: ChunkSender,
    level: Level,
) -> Result<cpal::Stream>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let mut resampler = Resampler::new(rate, SAMPLE_RATE);
    let mut out = Vec::new();
    let stream = device.build_input_stream(
        config,
        move |data: &[T], _: &_| {
            out.clear();
            let mut energy = 0.0f32;
            for frame in data.chunks(channels) {
                let sum: f32 = frame.iter().map(|s| s.to_sample::<f32>()).sum();
                let mono = sum / frame.len() as f32;
                energy += mono * mono;
                resampler.push(mono, &mut out);
            }
            let frames = (data.len() / channels.max(1)).max(1);
            level.store((energy / frames as f32).sqrt().to_bits(), Ordering::Relaxed);
            if !out.is_empty() {
                let pcm = out
                    .iter()
                    .map(|s| (s.clamp(-1.0, 1.0) * 32767.0) as i16)
                    .collect();
                let _ = sink.send(pcm);
            }
        },
        |err| tracing::warn!("audio stream error: {err}"),
        None,
    )?;
    Ok(stream)
}

/// Streaming resampler. Downsampling averages the input samples that fall in
/// each output period (a cheap low-pass); upsampling holds the last value.
struct Resampler {
    step: f64,
    pos: f64,
    acc: f32,
    n: u32,
    last: f32,
}

impl Resampler {
    fn new(from: u32, to: u32) -> Resampler {
        Resampler {
            step: from as f64 / to as f64,
            pos: 0.0,
            acc: 0.0,
            n: 0,
            last: 0.0,
        }
    }

    fn push(&mut self, s: f32, out: &mut Vec<f32>) {
        self.acc += s;
        self.n += 1;
        self.pos += 1.0;
        while self.pos >= self.step {
            let v = if self.n > 0 {
                self.acc / self.n as f32
            } else {
                self.last
            };
            out.push(v);
            self.last = v;
            self.acc = 0.0;
            self.n = 0;
            self.pos -= self.step;
        }
    }
}

/// Input devices as (id, human-readable description), for the settings UI.
pub fn list_input_devices() -> Vec<(String, String)> {
    let host = cpal::default_host();
    let Ok(devices) = host.input_devices() else {
        return Vec::new();
    };
    devices
        .filter_map(|d| {
            let id = d.id().ok()?.to_string();
            let desc = d
                .description()
                .map(|x| x.to_string())
                .unwrap_or_else(|_| id.clone());
            Some((id, desc))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resampler_48k_to_16k_keeps_rate() {
        let mut r = Resampler::new(48_000, 16_000);
        let mut out = Vec::new();
        for i in 0..48_000 {
            r.push((i % 3) as f32, &mut out);
        }
        assert_eq!(out.len(), 16_000);
        assert!((out[10] - 1.0).abs() < 1e-6);
    }

    #[test]
    fn resampler_44k1_to_16k_keeps_rate() {
        let mut r = Resampler::new(44_100, 16_000);
        let mut out = Vec::new();
        for _ in 0..44_100 {
            r.push(0.5, &mut out);
        }
        assert!((out.len() as i64 - 16_000).abs() <= 1);
    }

    #[test]
    fn resampler_upsamples() {
        let mut r = Resampler::new(8_000, 16_000);
        let mut out = Vec::new();
        for _ in 0..8_000 {
            r.push(0.25, &mut out);
        }
        assert_eq!(out.len(), 16_000);
    }
}
