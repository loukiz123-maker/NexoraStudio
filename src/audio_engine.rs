//! Единый аудиодвижок воспроизведения: один FFmpeg-процесс строит
//! смешанный PCM-поток таймлайна (или источника), cpal отдаёт его на
//! устройство. Мастер-часы — счётчик сэмплов, отыгранных устройством:
//! позиция таймлайна = старт + played / sample_rate. Никаких
//! отдельных ffplay на клип: ровно один аудиопоток, дублирования
//! связанной пары быть не может по построению.

use crate::media::AudioSourceDesc;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::collections::VecDeque;
use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

/// Потолок буфера PCM между декодером и устройством (около 5 с):
/// читающий поток при переполнении ждёт, а не копит память.
const MAX_BUFFERED_SAMPLES: usize = 48000 * 2 * 5;

type SampleBuffer = Arc<Mutex<VecDeque<i16>>>;

/// Позиция таймлайна по аудиочасам: старт плюс отыгранные сэмплы.
pub(crate) fn clock_position(from: f64, played_frames: u64, sample_rate: u32) -> f64 {
    from.max(0.0) + played_frames as f64 / sample_rate.max(1) as f64
}

struct EngineInner {
    child: Option<Child>,
    stop: Arc<AtomicBool>,
    played_frames: Arc<AtomicU64>,
    from: f64,
    sample_rate: u32,
    source: bool,
    sources: Vec<AudioSourceDesc>,
    stream: Option<cpal::Stream>,
    reader_thread: Option<JoinHandle<()>>,
}

pub struct AudioEngine {
    inner: Option<EngineInner>,
}

impl AudioEngine {
    pub fn new() -> Self {
        Self { inner: None }
    }

    /// Формат устройства вывода (частота, каналы) для построения
    /// аудио-графа. Без устройства — дефолт 48 кГц стерео.
    pub fn output_format(&self) -> (u32, u16) {
        match default_output_format() {
            Some(format) => format,
            None => (48000, 2),
        }
    }

    pub fn is_running(&self) -> bool {
        self.inner.is_some()
    }

    pub fn is_source(&self) -> bool {
        self.inner.as_ref().is_some_and(|inner| inner.source)
    }

    pub fn sources(&self) -> &[AudioSourceDesc] {
        self.inner
            .as_ref()
            .map(|inner| inner.sources.as_slice())
            .unwrap_or(&[])
    }

    /// Текущая позиция по аудиочасам, если движок играет.
    pub fn position(&self) -> Option<f64> {
        self.inner.as_ref().map(|inner| {
            clock_position(
                inner.from,
                inner.played_frames.load(Ordering::Acquire),
                inner.sample_rate,
            )
        })
    }

    /// Запуск смешанного потока. `args` — полный список аргументов
    /// FFmpeg (график строится в `media::timeline_playback_audio_args`
    /// или `source_playback_audio_args`).
    pub fn start(
        &mut self,
        args: Vec<String>,
        from: f64,
        source: bool,
        sources: Vec<AudioSourceDesc>,
    ) -> Result<(), String> {
        self.stop();
        if args.is_empty() {
            return Err("нет слышимого аудио для воспроизведения".to_owned());
        }
        let host = cpal::default_host();
        let device = host
            .default_output_device()
            .ok_or_else(|| "нет устройства вывода звука".to_owned())?;
        let supported = device
            .default_output_config()
            .map_err(|error| format!("конфигурация устройства звука: {error}"))?;
        let config = supported.config();
        let sample_rate = config.sample_rate.0;
        let channels = config.channels.max(1);

        let mut child = Command::new("ffmpeg")
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|error| format!("не удалось запустить декодер звука: {error}"))?;
        let Some(mut stdout) = child.stdout.take() else {
            let _ = child.kill();
            let _ = child.wait();
            return Err("декодер звука без вывода".to_owned());
        };

        let buffer: SampleBuffer = Arc::new(Mutex::new(VecDeque::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let reader_buffer = buffer.clone();
        let reader_stop = stop.clone();
        let reader_thread = std::thread::Builder::new()
            .name("kadrix-audio-decode".to_owned())
            .spawn(move || {
                let mut chunk = [0_u8; 16384];
                loop {
                    if reader_stop.load(Ordering::Acquire) {
                        return;
                    }
                    match stdout.read(&mut chunk) {
                        Ok(0) | Err(_) => return,
                        Ok(read) => {
                            let mut samples: Vec<i16> = Vec::with_capacity(read / 2);
                            for pair in chunk[..read].chunks_exact(2) {
                                samples.push(i16::from_le_bytes([pair[0], pair[1]]));
                            }
                            let mut guard = reader_buffer
                                .lock()
                                .unwrap_or_else(|poisoned| poisoned.into_inner());
                            while guard.len() > MAX_BUFFERED_SAMPLES
                                && !reader_stop.load(Ordering::Acquire)
                            {
                                drop(guard);
                                std::thread::sleep(std::time::Duration::from_millis(2));
                                guard = reader_buffer
                                    .lock()
                                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                            }
                            guard.extend(samples);
                        }
                    }
                }
            })
            .map_err(|error| format!("поток декодера звука: {error}"))?;

        let played_frames = Arc::new(AtomicU64::new(0));
        let stream = build_output_stream(
            &device,
            &config,
            buffer,
            played_frames.clone(),
            channels,
            supported.sample_format(),
        )?;
        stream
            .play()
            .map_err(|error| format!("старт устройства звука: {error}"))?;

        self.inner = Some(EngineInner {
            child: Some(child),
            stop,
            played_frames,
            from: from.max(0.0),
            sample_rate,
            source,
            sources,
            stream: Some(stream),
            reader_thread: Some(reader_thread),
        });
        Ok(())
    }

    /// Остановка: убить декодер, дождаться читающего потока, отпустить
    /// устройство. После stop звук гарантированно не продолжается.
    pub fn stop(&mut self) {
        let Some(mut inner) = self.inner.take() else {
            return;
        };
        inner.stop.store(true, Ordering::Release);
        if let Some(mut child) = inner.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        inner.stream = None;
        if let Some(reader) = inner.reader_thread.take() {
            let _ = reader.join();
        }
    }
}

impl Drop for AudioEngine {
    fn drop(&mut self) {
        self.stop();
    }
}

fn default_output_format() -> Option<(u32, u16)> {
    let device = cpal::default_host().default_output_device()?;
    let supported = device.default_output_config().ok()?;
    Some((supported.sample_rate().0, supported.channels().max(1)))
}

fn build_output_stream(
    device: &impl DeviceTrait<Stream = cpal::Stream>,
    config: &cpal::StreamConfig,
    buffer: SampleBuffer,
    played_frames: Arc<AtomicU64>,
    channels: u16,
    format: cpal::SampleFormat,
) -> Result<cpal::Stream, String> {
    macro_rules! make_stream {
        ($sample:ty) => {{
            let callback_buffer = buffer.clone();
            let callback_played = played_frames.clone();
            let channel_count = channels.max(1) as usize;
            device
                .build_output_stream(
                    config,
                    move |data: &mut [$sample], _info: &cpal::OutputCallbackInfo| {
                        let frames = data.len() / channel_count;
                        let mut guard = callback_buffer
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                        for out in data.iter_mut() {
                            let sample = guard.pop_front().unwrap_or(0);
                            *out = <$sample as cpal::FromSample<i16>>::from_sample_(sample);
                        }
                        drop(guard);
                        callback_played.fetch_add(frames as u64, Ordering::AcqRel);
                    },
                    move |_error| {},
                    None,
                )
                .map_err(|error| format!("аудиопоток: {error}"))
        }};
    }
    match format {
        cpal::SampleFormat::I16 => make_stream!(i16),
        cpal::SampleFormat::F32 => make_stream!(f32),
        cpal::SampleFormat::U16 => make_stream!(u16),
        other => Err(format!(
            "неподдерживаемый формат устройства звука: {other:?}"
        )),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn clock_position_tracks_audio_samples() {
        assert_eq!(super::clock_position(2.5, 0, 48000), 2.5);
        assert!((super::clock_position(2.5, 48000, 48000) - 3.5).abs() < 1e-9);
        assert!((super::clock_position(0.0, 24000, 48000) - 0.5).abs() < 1e-9);
        assert_eq!(super::clock_position(-1.0, 0, 48000), 0.0);
    }

    #[test]
    fn engine_starts_idle_without_device() {
        let mut engine = super::AudioEngine::new();
        assert!(!engine.is_running());
        assert!(engine.position().is_none());
        let (rate, channels) = engine.output_format();
        assert!(rate > 0 && channels >= 1);
        engine.stop();
    }
}
