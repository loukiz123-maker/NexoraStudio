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
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

/// Потолок буфера PCM между декодером и устройством (около 5 с):
/// читающий поток при переполнении ждёт, а не копит память.
const MAX_BUFFERED_SAMPLES: usize = 48000 * 2 * 5;

type SampleBuffer = Arc<Mutex<VecDeque<i16>>>;

/// Пики по каналам (L, R) чередующихся i16-сэмплов, диапазон 0..=1:
/// канал 0 — в левый пик, канал 1 — в правый, остальные — в левый же
/// (моно/5.1 сводим к стерео-метру без потери худшего случая).
pub(crate) fn channel_peaks(samples: &[i16], channels: usize) -> (f32, f32) {
    let channels = channels.max(1);
    let (mut left, mut right) = (0.0_f32, 0.0_f32);
    for (index, sample) in samples.iter().enumerate() {
        let magnitude = (sample.unsigned_abs() as f32) / 32768.0;
        if index % channels == 1 {
            right = right.max(magnitude);
        } else {
            left = left.max(magnitude);
        }
    }
    (left.min(1.0), right.min(1.0))
}

/// Баллистика пикового метра одного канала: мгновенная атака,
/// спад уровня 24 дБ/с, удержание пика 1 с, затем медленный спад
/// удержания 8 дБ/с. Чистая логика по времени (dt в секундах),
/// тестируемая без аудиоустройства.
#[derive(Clone, Copy, Debug, Default)]
pub struct PeakHoldMeter {
    level: f32,
    hold: f32,
    hold_age: f64,
}

impl PeakHoldMeter {
    pub const HOLD_SECS: f64 = 1.0;
    const RELEASE_DB_PER_SEC: f64 = 24.0;
    const HOLD_FALL_DB_PER_SEC: f64 = 8.0;

    pub fn update(&mut self, dt: f64, sample: f32) {
        let dt = if dt.is_finite() && dt > 0.0 { dt } else { 0.0 };
        let sample = if sample.is_finite() {
            sample.clamp(0.0, 1.0)
        } else {
            0.0
        };
        if sample >= self.level {
            self.level = sample;
        } else {
            self.level = decay_db(self.level, dt * Self::RELEASE_DB_PER_SEC);
        }
        if sample >= self.hold {
            self.hold = sample;
            self.hold_age = 0.0;
        } else {
            self.hold_age += dt;
            if self.hold_age > Self::HOLD_SECS {
                self.hold = decay_db(self.hold, dt * Self::HOLD_FALL_DB_PER_SEC);
            }
        }
        if self.hold < self.level {
            self.hold = self.level;
        }
    }

    /// Текущий уровень бара (с быстрым спадом).
    pub fn level(self) -> f32 {
        self.level
    }

    /// Удерживаемый пик (маркер и числовое чтение метра).
    pub fn hold(self) -> f32 {
        self.hold
    }

    pub fn reset(&mut self) {
        self.level = 0.0;
        self.hold = 0.0;
        self.hold_age = 0.0;
    }
}

/// Линейное значение после спада на `db` децибел; ниже 1e-4 — тишина.
fn decay_db(value: f32, db: f64) -> f32 {
    if value <= 0.0 || db <= 0.0 {
        return value;
    }
    let decayed = value as f64 * 10f64.powf(-db / 20.0);
    if decayed < 1e-4 {
        0.0
    } else {
        decayed as f32
    }
}

static TAP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// FIFO-отводы индивидуальных дорожек: движок создаёт именованные
/// каналы в temp-каталоге, граф таймлайна дополнительно пишет в них
/// подмиксы дорожек (после громкости/панорамы клипов, до лимитера),
/// а потоки читателей считают пики каждой дорожки независимо.
/// Всё best-effort: нет mkfifo — отводов нет, мастер-метр работает как раньше.
pub struct TrackTaps {
    dir: PathBuf,
    entries: Vec<(i32, PathBuf)>,
}

impl TrackTaps {
    pub fn create(tracks: &[i32]) -> Option<TrackTaps> {
        if tracks.is_empty() {
            return None;
        }
        let serial = TAP_COUNTER.fetch_add(1, Ordering::AcqRel);
        let dir = std::env::temp_dir().join(format!(
            "nexora-taps-{}-{}",
            std::process::id(),
            serial
        ));
        std::fs::create_dir_all(&dir).ok()?;
        let mut entries: Vec<(i32, PathBuf)> = Vec::new();
        for track in tracks {
            let path = dir.join(format!("track{track}.fifo"));
            match Command::new("mkfifo").arg(&path).status() {
                Ok(status) if status.success() => entries.push((*track, path)),
                _ => {
                    for (_, created) in &entries {
                        let _ = std::fs::remove_file(created);
                    }
                    let _ = std::fs::remove_dir(&dir);
                    return None;
                }
            }
        }
        Some(TrackTaps { dir, entries })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn path_for(&self, track: i32) -> Option<&Path> {
        self.entries
            .iter()
            .find(|(entry_track, _)| *entry_track == track)
            .map(|(_, path)| path.as_path())
    }

    fn cleanup(&self) {
        for (_, path) in &self.entries {
            let _ = std::fs::remove_file(path);
        }
        let _ = std::fs::remove_dir(&self.dir);
    }
}

impl Drop for TrackTaps {
    fn drop(&mut self) {
        self.cleanup();
    }
}

/// Поток читателя одного отвода: открывает FIFO неблокирующе
/// (FFmpeg откроет писательскую сторону), считает пики чанков.
fn spawn_tap_reader(
    path: PathBuf,
    channels: usize,
    stop: Arc<AtomicBool>,
    levels: Arc<(AtomicU32, AtomicU32)>,
) -> JoinHandle<()> {
    std::thread::Builder::new()
        .name("kadrix-track-tap".to_owned())
        .spawn(move || {
            use std::os::unix::fs::OpenOptionsExt;
            let mut file = loop {
                if stop.load(Ordering::Acquire) {
                    return;
                }
                match std::fs::OpenOptions::new()
                    .read(true)
                    .custom_flags(0o4000)
                    .open(&path)
                {
                    Ok(opened) => break opened,
                    Err(_) => std::thread::sleep(std::time::Duration::from_millis(10)),
                }
            };
            let mut chunk = [0_u8; 16384];
            loop {
                if stop.load(Ordering::Acquire) {
                    return;
                }
                match file.read(&mut chunk) {
                    Ok(0) => return,
                    Ok(read) => {
                        let mut samples: Vec<i16> = Vec::with_capacity(read / 2);
                        for pair in chunk[..read].chunks_exact(2) {
                            samples.push(i16::from_le_bytes([pair[0], pair[1]]));
                        }
                        let (left, right) = channel_peaks(&samples, channels);
                        levels.0.store(left.to_bits(), Ordering::Release);
                        levels.1.store(right.to_bits(), Ordering::Release);
                    }
                    Err(ref error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(std::time::Duration::from_millis(3));
                    }
                    Err(_) => return,
                }
            }
        })
        .expect("поток читателя отвода дорожки")
}

/// Откат запуска при ошибке устройства: остановить читателей и декодер.
fn abort_tap_start(mut child: Child, stop: &AtomicBool, threads: Vec<JoinHandle<()>>) {
    stop.store(true, Ordering::Release);
    let _ = child.kill();
    let _ = child.wait();
    for thread in threads {
        let _ = thread.join();
    }
}

/// Позиция таймлайна по аудиочасам: старт плюс отыгранные сэмплы.
pub(crate) fn clock_position(from: f64, played_frames: u64, sample_rate: u32) -> f64 {
    from.max(0.0) + played_frames as f64 / sample_rate.max(1) as f64
}

struct EngineInner {
    child: Option<Child>,
    stop: Arc<AtomicBool>,
    played_frames: Arc<AtomicU64>,
    /// Биты f32 пиков (L, R) последнего колбэка устройства — живой
    /// метроном снимает их каждый кадр UI и сам держит затухание.
    levels: Arc<(AtomicU32, AtomicU32)>,
    from: f64,
    sample_rate: u32,
    source: bool,
    sources: Vec<AudioSourceDesc>,
    stream: Option<cpal::Stream>,
    reader_thread: Option<JoinHandle<()>>,
    /// Пики отводов по дорожкам (индекс дорожки, L, R биты f32).
    tap_levels: Vec<(i32, Arc<(AtomicU32, AtomicU32)>)>,
    tap_threads: Vec<JoinHandle<()>>,
    taps: Option<TrackTaps>,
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

    /// Живые пики вывода (L, R) в линейной шкале 0..=1 — сигнал уже
    /// после микса и лимитера графа. Молчащий/остановленный движок
    /// отдаёт нули; UI сам применяет затухание между кадрами.
    pub fn output_levels(&self) -> (f32, f32) {
        match self.inner.as_ref() {
            Some(inner) => (
                f32::from_bits(inner.levels.0.load(Ordering::Acquire)),
                f32::from_bits(inner.levels.1.load(Ordering::Acquire)),
            ),
            None => (0.0, 0.0),
        }
    }

    /// Живые пики отводов по дорожкам: (индекс дорожки, L, R) в
    /// линейной шкале 0..=1, сигнал после громкости/панорамы дорожки,
    /// до мастер-лимитера. Пустой вектор без отводов/воспроизведения.
    pub fn track_levels(&self) -> Vec<(i32, f32, f32)> {
        match self.inner.as_ref() {
            Some(inner) => inner
                .tap_levels
                .iter()
                .map(|(track, levels)| {
                    (
                        *track,
                        f32::from_bits(levels.0.load(Ordering::Acquire)),
                        f32::from_bits(levels.1.load(Ordering::Acquire)),
                    )
                })
                .collect(),
            None => Vec::new(),
        }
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
        taps: Option<TrackTaps>,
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

        let stop = Arc::new(AtomicBool::new(false));
        // Читатели отводов стартуют ДО ffmpeg: они ждут открытия
        // FIFO, а FFmpeg блокируется на открытии писательской стороны,
        // пока читатель не появится.
        let mut tap_levels: Vec<(i32, Arc<(AtomicU32, AtomicU32)>)> = Vec::new();
        let mut tap_threads: Vec<JoinHandle<()>> = Vec::new();
        if let Some(tap_set) = taps.as_ref() {
            for (track, path) in &tap_set.entries {
                let levels = Arc::new((AtomicU32::new(0), AtomicU32::new(0)));
                tap_levels.push((*track, levels.clone()));
                tap_threads.push(spawn_tap_reader(
                    path.clone(),
                    channels as usize,
                    stop.clone(),
                    levels,
                ));
            }
        }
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
        let levels: Arc<(AtomicU32, AtomicU32)> = Arc::new((AtomicU32::new(0), AtomicU32::new(0)));
        let stream = match build_output_stream(
            &device,
            &config,
            buffer,
            played_frames.clone(),
            levels.clone(),
            channels,
            supported.sample_format(),
        ) {
            Ok(stream) => stream,
            Err(error) => {
                abort_tap_start(child, &stop, tap_threads);
                return Err(error);
            }
        };
        if let Err(error) = stream.play() {
            abort_tap_start(child, &stop, tap_threads);
            return Err(format!("старт устройства звука: {error}"));
        }

        self.inner = Some(EngineInner {
            child: Some(child),
            stop,
            played_frames,
            levels,
            from: from.max(0.0),
            sample_rate,
            source,
            sources,
            stream: Some(stream),
            reader_thread: Some(reader_thread),
            tap_levels,
            tap_threads,
            taps,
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
        for thread in inner.tap_threads.drain(..) {
            let _ = thread.join();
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
    levels: Arc<(AtomicU32, AtomicU32)>,
    channels: u16,
    format: cpal::SampleFormat,
) -> Result<cpal::Stream, String> {
    macro_rules! make_stream {
        ($sample:ty) => {{
            let callback_buffer = buffer.clone();
            let callback_played = played_frames.clone();
            let callback_levels = levels.clone();
            let channel_count = channels.max(1) as usize;
            device
                .build_output_stream(
                    config,
                    move |data: &mut [$sample], _info: &cpal::OutputCallbackInfo| {
                        let frames = data.len() / channel_count;
                        let mut guard = callback_buffer
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                        let (mut peak_l, mut peak_r) = (0.0_f32, 0.0_f32);
                        for (index, out) in data.iter_mut().enumerate() {
                            let sample = guard.pop_front().unwrap_or(0);
                            let magnitude = (sample.unsigned_abs() as f32) / 32768.0;
                            if index % channel_count == 1 {
                                peak_r = peak_r.max(magnitude);
                            } else {
                                peak_l = peak_l.max(magnitude);
                            }
                            *out = <$sample as cpal::FromSample<i16>>::from_sample_(sample);
                        }
                        drop(guard);
                        callback_levels
                            .0
                            .store(peak_l.min(1.0).to_bits(), Ordering::Release);
                        callback_levels
                            .1
                            .store(peak_r.min(1.0).to_bits(), Ordering::Release);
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
    fn track_taps_create_fifos_and_cleanup() {
        use std::os::unix::fs::FileTypeExt;
        let taps = super::TrackTaps::create(&[0, 2]).expect("отводы создаются");
        for track in [0, 2] {
            let metadata = std::fs::metadata(taps.path_for(track).unwrap()).unwrap();
            assert!(metadata.file_type().is_fifo(), "track {track} не FIFO");
        }
        assert!(taps.path_for(9).is_none());
        assert!(super::TrackTaps::create(&[]).is_none());
        let dir = taps.dir().to_path_buf();
        drop(taps);
        assert!(!dir.exists(), "каталог отводов убран: {}", dir.display());
        // Не запущенный движок отдаёт пустые уровни дорожек.
        assert_eq!(super::AudioEngine::new().track_levels(), Vec::new());
    }

    #[test]
    fn clock_position_tracks_audio_samples() {
        assert_eq!(super::clock_position(2.5, 0, 48000), 2.5);
        assert!((super::clock_position(2.5, 48000, 48000) - 3.5).abs() < 1e-9);
        assert!((super::clock_position(0.0, 24000, 48000) - 0.5).abs() < 1e-9);
        assert_eq!(super::clock_position(-1.0, 0, 48000), 0.0);
    }

    #[test]
    fn peak_hold_meter_attack_release_and_hold() {
        use super::PeakHoldMeter;
        let mut meter = PeakHoldMeter::default();
        // Мгновенная атака: уровень и удержание равны сэмплу.
        meter.update(0.016, 0.5);
        assert_eq!(meter.level(), 0.5);
        assert_eq!(meter.hold(), 0.5);
        // Тишина 0.5 с: уровень упал (~12 дБ → ≈0.126), пик удержан.
        for _ in 0..30 {
            meter.update(1.0 / 60.0, 0.0);
        }
        assert!(meter.level() < 0.2, "level={}", meter.level());
        assert_eq!(meter.hold(), 0.5);
        // Ещё 1.0 с: удержание падало 0.5 с из 1.0 (8 дБ/с ≈ −4 дБ → ≈0.32).
        for _ in 0..60 {
            meter.update(1.0 / 60.0, 0.0);
        }
        assert!(meter.hold() < 0.36, "hold={}", meter.hold());
        assert!(meter.hold() > 0.25, "hold={}", meter.hold());
        assert!(meter.level() < 0.02, "level={}", meter.level());
        // Новый пик выше обновляет удержание и сбрасывает таймер.
        meter.update(0.016, 0.8);
        assert_eq!(meter.hold(), 0.8);
        for _ in 0..30 {
            meter.update(1.0 / 60.0, 0.0);
        }
        assert_eq!(meter.hold(), 0.8);
        // NaN/Inf сэмплы не ломают метр и трактуются как тишина.
        meter.update(0.016, f32::NAN);
        meter.update(0.016, f32::INFINITY);
        assert!(meter.level() < 0.8 && meter.hold() >= meter.level());
        meter.reset();
        assert_eq!(meter.level(), 0.0);
        assert_eq!(meter.hold(), 0.0);
    }

    #[test]
    fn channel_peaks_split_stereo_and_mono() {
        // Стерео: левый тихий, правый громкий (чередование L/R).
        let (left, right) = super::channel_peaks(&[1000, -16384, 2000, 8192], 2);
        assert!((left - 2000.0 / 32768.0).abs() < 1e-9);
        assert!((right - 0.5).abs() < 1e-9);
        // Моно: всё в левый пик.
        let (left, right) = super::channel_peaks(&[-32768, 100], 1);
        assert!((left - 1.0).abs() < 1e-9);
        assert_eq!(right, 0.0);
        // Пусто — нули, i16::MIN не переполняется.
        assert_eq!(super::channel_peaks(&[], 2), (0.0, 0.0));
    }

    #[test]
    fn engine_levels_idle_are_zero() {
        let engine = super::AudioEngine::new();
        assert_eq!(engine.output_levels(), (0.0, 0.0));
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
