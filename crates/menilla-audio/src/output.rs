//! Thin device boundary. Kira owns mixing/decoding; CPAL only receives PCM.
//! The offline path uses the identical mixer without opening any device.
#[cfg(all(feature = "device", not(target_arch = "wasm32")))]
mod mix_ahead;

use crate::AudioError;
use kira::backend::{Backend, Renderer};
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

#[derive(Clone, Copy)]
pub(crate) struct Settings {
    pub device: bool,
    pub sample_rate: u32,
    #[cfg(all(feature = "device", not(target_arch = "wasm32")))]
    pub mix_ahead_ms: u32,
    #[cfg(all(windows, feature = "device"))]
    pub stereo_output: bool,
}

pub(crate) struct Output {
    #[cfg(all(feature = "device", not(target_arch = "wasm32")))]
    pending: Option<(cpal::Device, cpal::StreamConfig, cpal::SampleFormat)>,
    #[cfg(all(feature = "device", not(target_arch = "wasm32")))]
    stream: Option<cpal::Stream>,
    #[cfg(all(feature = "device", not(target_arch = "wasm32")))]
    mix_worker: Option<mix_ahead::Worker>,
    #[cfg(all(feature = "device", not(target_arch = "wasm32")))]
    mix_ahead_ms: u32,
    renderer: Option<Renderer>,
    pub sample_rate: u32,
    pub device_name: Option<String>,
    pub errors: Arc<AtomicU64>,
    pub frames: Arc<AtomicU64>,
    pub underrun_frames: Arc<AtomicU64>,
    block_frames: usize,
}

impl Backend for Output {
    type Settings = Settings;
    type Error = AudioError;

    fn setup(settings: Settings, block_frames: usize) -> Result<(Self, u32), AudioError> {
        #[allow(unused_mut)]
        let mut result = Self {
            #[cfg(all(feature = "device", not(target_arch = "wasm32")))]
            pending: None,
            #[cfg(all(feature = "device", not(target_arch = "wasm32")))]
            stream: None,
            #[cfg(all(feature = "device", not(target_arch = "wasm32")))]
            mix_worker: None,
            #[cfg(all(feature = "device", not(target_arch = "wasm32")))]
            mix_ahead_ms: settings.mix_ahead_ms.clamp(10, 1000),
            renderer: None,
            sample_rate: settings.sample_rate,
            device_name: None,
            errors: Arc::new(AtomicU64::new(0)),
            frames: Arc::new(AtomicU64::new(0)),
            underrun_frames: Arc::new(AtomicU64::new(0)),
            block_frames,
        };
        if settings.device {
            #[cfg(all(feature = "device", not(target_arch = "wasm32")))]
            {
                use cpal::traits::{DeviceTrait, HostTrait};
                let device = cpal::default_host()
                    .default_output_device()
                    .ok_or_else(|| AudioError::Device("no default output device".into()))?;
                let supported = device
                    .default_output_config()
                    .map_err(|e| AudioError::Device(e.to_string()))?;
                #[allow(unused_mut)]
                let (mut config, mut format) = (supported.config(), supported.sample_format());
                #[cfg(windows)]
                if settings.stereo_output {
                    config.channels = 2;
                    config.sample_rate = 44_100;
                    format = cpal::SampleFormat::F32;
                }
                result.sample_rate = config.sample_rate;
                result.device_name = Some(
                    device
                        .id()
                        .map(|id| id.to_string())
                        .unwrap_or_else(|_| "default".into()),
                );
                result.pending = Some((device, config, format));
            }
            #[cfg(any(not(feature = "device"), target_arch = "wasm32"))]
            return Err(AudioError::Device(
                "CPAL device output is native-only; browser output uses the audio Worker".into(),
            ));
        }
        let sample_rate = result.sample_rate;
        Ok((result, sample_rate))
    }

    fn start(&mut self, renderer: Renderer) -> Result<(), AudioError> {
        #[cfg(all(feature = "device", not(target_arch = "wasm32")))]
        if let Some((device, config, format)) = self.pending.take() {
            use cpal::{SampleFormat, traits::StreamTrait};
            let (stream, worker) = match format {
                SampleFormat::F32 => build::<f32>(&device, &config, renderer, self),
                SampleFormat::F64 => build::<f64>(&device, &config, renderer, self),
                SampleFormat::I16 => build::<i16>(&device, &config, renderer, self),
                SampleFormat::I32 => build::<i32>(&device, &config, renderer, self),
                SampleFormat::U16 => build::<u16>(&device, &config, renderer, self),
                SampleFormat::U32 => build::<u32>(&device, &config, renderer, self),
                other => {
                    return Err(AudioError::Device(format!(
                        "unsupported device sample format {other:?}"
                    )));
                }
            }?;
            stream
                .play()
                .map_err(|e| AudioError::Device(e.to_string()))?;
            self.stream = Some(stream);
            self.mix_worker = Some(worker);
            return Ok(());
        }
        self.renderer = Some(renderer);
        Ok(())
    }
}

impl Output {
    pub fn device_active(&self) -> bool {
        #[cfg(all(feature = "device", not(target_arch = "wasm32")))]
        return self.stream.is_some();
        #[cfg(any(not(feature = "device"), target_arch = "wasm32"))]
        false
    }

    pub fn needs_user_gesture(&self) -> bool {
        false
    }

    pub fn resume_from_user_gesture(&self) -> Result<(), AudioError> {
        Ok(())
    }

    pub fn offline(&self) -> bool {
        self.renderer.is_some()
    }

    pub fn render(&mut self, output: &mut [f32]) -> Result<(), AudioError> {
        let renderer = self.renderer.as_mut().ok_or(AudioError::NotOffline)?;
        renderer.on_start_processing();
        renderer.process(output, 2);
        self.frames
            .fetch_add((output.len() / 2) as u64, Ordering::Relaxed);
        Ok(())
    }

    pub fn advance(&mut self, frames: usize) {
        if self.renderer.is_none() {
            return;
        }
        // One bounded scratch allocation per simulation update, never in the
        // device callback. Offline callers can request explicit PCM instead.
        let mut scratch = vec![0.0; self.block_frames * 2];
        let mut remaining = frames;
        while remaining > 0 {
            let count = remaining.min(self.block_frames);
            let _ = self.render(&mut scratch[..count * 2]);
            remaining -= count;
        }
    }
}

#[cfg(all(feature = "device", not(target_arch = "wasm32")))]
fn build<T>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    renderer: Renderer,
    output: &Output,
) -> Result<(cpal::Stream, mix_ahead::Worker), AudioError>
where
    T: cpal::SizedSample + cpal::FromSample<f32>,
{
    use cpal::traits::DeviceTrait;
    let channels = usize::from(config.channels);
    let (worker, mut reader) = mix_ahead::start(
        renderer,
        config.channels,
        output.block_frames,
        output.sample_rate,
        output.mix_ahead_ms,
    )?;
    let errors = output.errors.clone();
    let frames = output.frames.clone();
    let underrun_frames = output.underrun_frames.clone();
    let stream = device
        .build_output_stream(
            config,
            move |data: &mut [T], _| {
                let missing_frames = reader.copy_into(data) / channels;
                if missing_frames != 0 {
                    underrun_frames.fetch_add(missing_frames as u64, Ordering::Relaxed);
                }
                frames.fetch_add((data.len() / channels) as u64, Ordering::Relaxed);
            },
            move |_| {
                errors.fetch_add(1, Ordering::Relaxed);
            },
            None,
        )
        .map_err(|e| AudioError::Device(e.to_string()))?;
    Ok((stream, worker))
}
