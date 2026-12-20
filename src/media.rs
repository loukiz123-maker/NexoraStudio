use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::SyncSender;
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::Duration;

use serde::{Deserialize, Serialize};

pub const FRAME_WIDTH: usize = 640;
pub const FRAME_HEIGHT: usize = 360;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Media {
    pub id: u64,
    pub path: PathBuf,
    pub duration: f64,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub has_video: bool,
    pub has_audio: bool,
}

impl Media {
    pub fn name(&self) -> String {
        self.path.file_name().unwrap_or_default().to_string_lossy().into_owned()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Clip {
    pub id: u64,
    pub media_id: u64,
    pub track: usize,
    pub start: f64,
    pub source_in: f64,
    pub duration: f64,
    #[serde(default = "default_speed")]
    pub speed: f64,
    pub volume: f64,
    pub scale: f64,
    #[serde(default)]
    pub transform_x: f64,
    #[serde(default)]
    pub transform_y: f64,
    #[serde(default)]
    pub rotation: f64,
    pub brightness: f64,
    pub contrast: f64,
    pub saturation: f64,
    pub lift: [f64; 3],
    pub gamma: [f64; 3],
    pub gain: [f64; 3],
    pub title: String,
    pub title_size: u32,
    #[serde(default)]
    pub transition_in: bool,
    #[serde(default = "default_transition_duration")]
    pub transition_duration: f64,
}

fn default_transition_duration() -> f64 { 0.5 }

fn default_speed() -> f64 { 1.0 }

impl Clip {
    pub fn end(&self) -> f64 {
        self.start + self.duration
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreviewTarget {
    Source,
    Timeline,
}

#[derive(Clone, Copy)]
pub struct ColorGrade {
    pub brightness: f32,
    pub contrast: f32,
    pub saturation: f32,
    pub lift: [f32; 3],
    pub gamma: [f32; 3],
    pub gain: [f32; 3],
}

impl Default for ColorGrade {
    fn default() -> Self {
        Self { brightness: 0.0, contrast: 1.0, saturation: 1.0, lift: [0.0; 3], gamma: [0.0; 3], gain: [0.0; 3] }
    }
}

impl ColorGrade {
    pub fn from_clip(clip: &Clip) -> Self {
        Self {
            brightness: clip.brightness as f32,
            contrast: clip.contrast as f32,
            saturation: clip.saturation as f32,
            lift: clip.lift.map(|value| value as f32),
            gamma: clip.gamma.map(|value| value as f32),
            gain: clip.gain.map(|value| value as f32),
        }
    }
}

pub struct FrameRequest {
    pub target: PreviewTarget,
    pub path: PathBuf,
    pub at: f64,
    pub generation: u64,
    pub grade: Option<ColorGrade>,
}

struct FrameRequestState {
    source: Option<FrameRequest>,
    timeline: Option<FrameRequest>,
    closed: bool,
}

#[derive(Clone)]
pub struct FrameRequestQueue {
    state: Arc<(Mutex<FrameRequestState>, Condvar)>,
}

impl FrameRequestQueue {
    pub fn new() -> Self {
        Self { state: Arc::new((Mutex::new(FrameRequestState { source: None, timeline: None, closed: false }), Condvar::new())) }
    }

    pub fn push(&self, request: FrameRequest) {
        let (lock, wake) = &*self.state;
        let mut state = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if state.closed { return; }
        match request.target {
            PreviewTarget::Source => state.source = Some(request),
            PreviewTarget::Timeline => state.timeline = Some(request),
        }
        wake.notify_one();
    }

    fn take(&self) -> Option<FrameRequest> {
        let (lock, wake) = &*self.state;
        let mut state = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        loop {
            if let Some(request) = state.timeline.take().or_else(|| state.source.take()) { return Some(request); }
            if state.closed { return None; }
            state = wake.wait(state).unwrap_or_else(|poisoned| poisoned.into_inner());
        }
    }

    pub fn close(&self) {
        let (lock, wake) = &*self.state;
        let mut state = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        state.closed = true;
        state.source = None;
        state.timeline = None;
        wake.notify_all();
    }
}

pub struct Frame {
    pub target: PreviewTarget,
    pub generation: u64,
    pub rgba: Vec<u8>,
}

pub fn probe(id: u64, path: PathBuf) -> Result<Media, String> {
    let output = Command::new("ffprobe")
        .args(["-v", "error", "-show_entries", "format=duration:stream=codec_type,width,height,r_frame_rate", "-of", "json"])
        .arg(&path)
        .output()
        .map_err(|error| format!("не удалось запустить ffprobe: {error}"))?;
    if !output.status.success() {
        return Err(format!("ffprobe: {}", String::from_utf8_lossy(&output.stderr).trim()));
    }
    let data: serde_json::Value = serde_json::from_slice(&output.stdout)
        .map_err(|error| format!("не удалось разобрать метаданные: {error}"))?;
    let streams = data.get("streams").and_then(|value| value.as_array()).ok_or("ffprobe не вернул потоки")?;
    let mut has_video = false;
    let mut has_audio = false;
    let mut width = 0;
    let mut height = 0;
    let mut fps = 0.0;
    for stream in streams {
        match stream.get("codec_type").and_then(|value| value.as_str()) {
            Some("video") => {
                has_video = true;
                width = stream.get("width").and_then(|value| value.as_u64()).unwrap_or(0) as u32;
                height = stream.get("height").and_then(|value| value.as_u64()).unwrap_or(0) as u32;
                fps = stream.get("r_frame_rate").and_then(|value| value.as_str()).map(parse_rate).unwrap_or(0.0);
            }
            Some("audio") => has_audio = true,
            _ => {}
        }
    }
    let duration = data.get("format")
        .and_then(|value| value.get("duration"))
        .and_then(|value| value.as_str())
        .and_then(|value| value.parse::<f64>().ok())
        .filter(|value| value.is_finite() && *value > 0.0)
        .unwrap_or(0.0);
    if duration <= 0.0 {
        return Err("не удалось определить длительность медиафайла".to_owned());
    }
    if !has_video && !has_audio {
        return Err("файл не содержит видео- или аудиопотока".to_owned());
    }
    Ok(Media { id, path, duration, width, height, fps, has_video, has_audio })
}

fn parse_rate(value: &str) -> f64 {
    let mut parts = value.split('/');
    let numerator = parts.next().and_then(|part| part.parse::<f64>().ok()).unwrap_or(0.0);
    let denominator = parts.next().and_then(|part| part.parse::<f64>().ok()).unwrap_or(1.0);
    if denominator == 0.0 { 0.0 } else { numerator / denominator }
}

pub fn start_frame_worker(
    requests: FrameRequestQueue,
    frames: SyncSender<Frame>,
    source_generation: Arc<AtomicU64>,
    timeline_generation: Arc<AtomicU64>,
    wake: Arc<dyn Fn() + Send + Sync>,
) {
    thread::Builder::new().name("kadrix-frame-seek".into()).spawn(move || {
        while let Some(request) = requests.take() {
            let active_generation = match request.target {
                PreviewTarget::Source => source_generation.load(Ordering::Acquire),
                PreviewTarget::Timeline => timeline_generation.load(Ordering::Acquire),
            };
            if request.generation != active_generation { continue; }
            let decoded = decode_frame(&request.path, request.at).map(|mut rgba| {
                if let Some(grade) = request.grade { apply_grade(&mut rgba, grade); }
                rgba
            });
            let latest_generation = match request.target {
                PreviewTarget::Source => source_generation.load(Ordering::Acquire),
                PreviewTarget::Timeline => timeline_generation.load(Ordering::Acquire),
            };
            if request.generation != latest_generation { continue; }
            if let Ok(rgba) = decoded {
                let _ = frames.try_send(Frame { target: request.target, generation: request.generation, rgba });
                wake();
            }
        }
    }).expect("failed to start preview worker");
}

pub fn decode_frame(path: &Path, at: f64) -> Result<Vec<u8>, String> {
    let seek = format!("{:.3}", at.max(0.0));
    let filter = format!("scale={FRAME_WIDTH}:{FRAME_HEIGHT}:force_original_aspect_ratio=decrease,pad={FRAME_WIDTH}:{FRAME_HEIGHT}:(ow-iw)/2:(oh-ih)/2,format=rgba");
    let output = Command::new("ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-ss", &seek, "-i"])
        .arg(path)
        .args(["-frames:v", "1", "-vf", &filter, "-f", "rawvideo", "-pix_fmt", "rgba", "pipe:1"])
        .output()
        .map_err(|error| format!("не удалось запустить ffmpeg: {error}"))?;
    if !output.status.success() {
        return Err(format!("ffmpeg: {}", String::from_utf8_lossy(&output.stderr).trim()));
    }
    let expected = FRAME_WIDTH * FRAME_HEIGHT * 4;
    if output.stdout.len() != expected {
        return Err(format!("декодирован неверный размер кадра: {} байт", output.stdout.len()));
    }
    Ok(output.stdout)
}

pub fn start_playback_decoder(
    path: PathBuf,
    at: f64,
    stopped: Arc<AtomicBool>,
    frames: SyncSender<Frame>,
    generation: u64,
    grade: ColorGrade,
    speed: f64,
    process_slot: Arc<Mutex<Option<Child>>>,
    wake: Arc<dyn Fn() + Send + Sync>,
) -> Result<(), String> {
    thread::Builder::new().name("kadrix-video-playback".into()).spawn(move || {
        let seek = format!("{:.3}", at.max(0.0));
        let filter = format!("setpts=PTS/{:.4},fps=24,scale={FRAME_WIDTH}:{FRAME_HEIGHT}:force_original_aspect_ratio=decrease,pad={FRAME_WIDTH}:{FRAME_HEIGHT}:(ow-iw)/2:(oh-ih)/2,format=rgba", speed.clamp(0.25, 4.0));
        let read_rate = format!("{:.4}", speed.clamp(0.25, 4.0));
        let mut child = match Command::new("ffmpeg")
            .args(["-hide_banner", "-loglevel", "error", "-ss", &seek, "-readrate", &read_rate, "-i"])
            .arg(path)
            .args(["-an", "-vf", &filter, "-pix_fmt", "rgba", "-f", "rawvideo", "pipe:1"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(child) => child,
            Err(_) => return,
        };
        let child_id = child.id();
        let mut stdout = match child.stdout.take() { Some(stdout) => stdout, None => { let _ = child.kill(); let _ = child.wait(); return; } };
        let mut active = process_slot.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if stopped.load(Ordering::Acquire) || active.is_some() {
            drop(active);
            let _ = child.kill();
            let _ = child.wait();
            return;
        }
        *active = Some(child);
        drop(active);
        let mut rgba = vec![0_u8; FRAME_WIDTH * FRAME_HEIGHT * 4];
        while !stopped.load(Ordering::Acquire) {
            match stdout.read_exact(&mut rgba) {
                Ok(()) => {
                    apply_grade(&mut rgba, grade);
                    let _ = frames.try_send(Frame { target: PreviewTarget::Timeline, generation, rgba: rgba.clone() });
                    wake();
                }
                Err(_) => break,
            }
            thread::sleep(Duration::from_millis(1));
        }
        let mut active = process_slot.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if active.as_ref().map(Child::id) == Some(child_id) {
            if let Some(mut child) = active.take() { let _ = child.kill(); let _ = child.wait(); }
        }
    }).map_err(|error| format!("не удалось запустить декодер: {error}"))?;
    Ok(())
}

fn apply_grade(rgba: &mut [u8], grade: ColorGrade) {
    for pixel in rgba.chunks_exact_mut(4) {
        let mut rgb = [pixel[0] as f32 / 255.0, pixel[1] as f32 / 255.0, pixel[2] as f32 / 255.0];
        for value in &mut rgb { *value = ((*value - 0.5) * grade.contrast + 0.5 + grade.brightness).clamp(0.0, 1.0); }
        let luma = 0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2];
        for value in &mut rgb { *value = (luma + (*value - luma) * grade.saturation).clamp(0.0, 1.0); }
        let luma = 0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2];
        for channel in 0..3 {
            let shadows = 1.0 - luma;
            let highlights = luma;
            let midtones = (1.0 - (2.0 * luma - 1.0).abs()).max(0.0);
            rgb[channel] = (rgb[channel]
                + grade.lift[channel] * shadows
                + grade.gamma[channel] * midtones
                + grade.gain[channel] * highlights).clamp(0.0, 1.0);
            pixel[channel] = (rgb[channel] * 255.0).round() as u8;
        }
    }
}

fn escape_filter_path(path: &str) -> String {
    path.replace('\\', "\\\\").replace('\'', "\\'").replace(':', "\\:").replace(',', "\\,")
}

fn timeline_video_duration(clips: &[Clip], media: &[Media], video_tracks: usize) -> f64 {
    clips.iter()
        .filter(|clip| clip.track < video_tracks && media.iter().any(|asset| asset.id == clip.media_id && asset.has_video))
        .map(Clip::end)
        .fold(0.0_f64, f64::max)
}

fn select_overlay_video_clips<'a>(clips: &'a [Clip], media: &[Media], video_tracks: usize, duration: f64) -> Vec<&'a Clip> {
    let mut overlays: Vec<&Clip> = clips.iter()
        .filter(|clip| clip.track > 0 && clip.track < video_tracks && clip.start < duration && media.iter().any(|asset| asset.id == clip.media_id && asset.has_video))
        .collect();
    overlays.sort_by(|a, b| a.track.cmp(&b.track).then_with(|| a.start.total_cmp(&b.start)));
    overlays
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use super::{apply_grade, escape_filter_path, select_overlay_video_clips, timeline_video_duration, Clip, ColorGrade, FrameRequest, FrameRequestQueue, Media, PreviewTarget};

    #[test]
    fn neutral_grade_preserves_rgba_pixels() {
        let mut pixels = [27, 128, 244, 173, 10, 20, 30, 255];
        apply_grade(&mut pixels, ColorGrade::default());
        assert_eq!(pixels, [27, 128, 244, 173, 10, 20, 30, 255]);
    }

    #[test]
    fn frame_request_queue_coalesces_each_monitor_and_closes_cleanly() {
        let queue = FrameRequestQueue::new();
        let request = |target, at| FrameRequest { target, path: PathBuf::from("sample.mp4"), at, generation: at as u64, grade: None };
        queue.push(request(PreviewTarget::Source, 1.0));
        queue.push(request(PreviewTarget::Source, 2.0));
        queue.push(request(PreviewTarget::Timeline, 3.0));
        assert_eq!(queue.take().map(|item| item.at), Some(3.0));
        assert_eq!(queue.take().map(|item| item.at), Some(2.0));
        queue.close();
        queue.push(request(PreviewTarget::Source, 4.0));
        assert!(queue.take().is_none());
    }

    #[test]
    fn filter_path_escapes_filter_separators() {
        assert_eq!(escape_filter_path("/tmp/a:b,c\\d'e.txt"), "/tmp/a\\:b\\,c\\\\d\\'e.txt");
    }

    fn test_clip(id: u64, track: usize, start: f64, media_id: u64) -> Clip {
        Clip {
            id, media_id, track, start, source_in: 0.0, duration: 2.0, speed: 1.0,
            volume: 1.0, scale: 1.0, transform_x: 0.0, transform_y: 0.0,
            rotation: 0.0, brightness: 0.0, contrast: 1.0, saturation: 1.0,
            lift: [0.0; 3], gamma: [0.0; 3], gain: [0.0; 3], title: String::new(), title_size: 64,
            transition_in: false, transition_duration: 0.5,
        }
    }

    fn test_media(id: u64, has_video: bool) -> Media {
        Media { id, path: PathBuf::from(format!("sample-{id}.mp4")), duration: 8.0, width: 1920, height: 1080, fps: 30.0, has_video, has_audio: true }
    }

    #[test]
    fn video_duration_includes_all_video_tracks_but_not_audio_clips() {
        let clips = [test_clip(1, 0, 0.0, 1), test_clip(2, 2, 6.0, 1), test_clip(3, 1, 20.0, 2)];
        let media = [test_media(1, true), test_media(2, false)];
        assert_eq!(timeline_video_duration(&clips, &media, 3), 8.0);
    }

    #[test]
    fn overlay_clips_are_sorted_by_track_then_time_and_invalid_tracks_are_skipped() {
        let clips = [test_clip(1, 2, 4.0, 1), test_clip(2, 1, 5.0, 1), test_clip(3, 1, 1.0, 1), test_clip(4, 3, 0.0, 1), test_clip(5, 1, 0.0, 2)];
        let media = [test_media(1, true), test_media(2, false)];
        let overlays = select_overlay_video_clips(&clips, &media, 3, 10.0);
        assert_eq!(overlays.iter().map(|clip| clip.id).collect::<Vec<_>>(), vec![3, 2, 1]);
    }
}

struct TempFileCleanup(Vec<PathBuf>);

impl Drop for TempFileCleanup {
    fn drop(&mut self) { for path in self.0.drain(..) { let _ = std::fs::remove_file(path); } }
}

pub fn render_mp4(clips: &[Clip], media: &[Media], width: u32, height: u32, fps: u32, video_tracks: usize, destination: &Path, process_slot: Arc<Mutex<Option<Child>>>, cancel: Arc<AtomicBool>) -> Result<String, String> {
    let width = width.clamp(320, 7680);
    let height = height.clamp(320, 4320);
    let fps = fps.clamp(1, 120);
    let mut video_clips: Vec<&Clip> = clips.iter()
        .filter(|clip| clip.track == 0 && media.iter().any(|asset| asset.id == clip.media_id && asset.has_video))
        .collect();
    video_clips.sort_by(|a, b| a.start.total_cmp(&b.start));
    let duration = timeline_video_duration(clips, media, video_tracks);
    if duration <= 0.001 { return Err("На видеодорожках нет видеоклипов.".to_owned()); }

    let mut args: Vec<String> = vec!["-hide_banner".into(), "-loglevel".into(), "error".into(), "-y".into()];
    let mut graph = String::new();
    let mut concat_pairs: Vec<String> = Vec::new();
    let mut input_count = 0_usize;
    let mut temp_files = TempFileCleanup(Vec::new());
    let mut timeline_end = 0.0_f64;
    let mut segment_id = 0_usize;

    for clip in &video_clips {
        if clip.start + 0.001 < timeline_end {
            return Err("V1-клипы перекрываются. Раздвиньте их перед экспортом.".to_owned());
        }
        let gap = (clip.start - timeline_end).max(0.0);
        if gap > 0.01 {
            let v = format!("gapv{segment_id}");
            let a = format!("gapa{segment_id}");
            graph.push_str(&format!("color=c=black:s={width}x{height}:r={fps}:d={gap:.4},format=yuv420p[{v}];anullsrc=r=48000:cl=stereo,atrim=duration={gap:.4}[{a}];"));
            concat_pairs.push(format!("[{v}][{a}]"));
            timeline_end += gap;
            segment_id += 1;
        }

        let asset = media.iter().find(|asset| asset.id == clip.media_id).ok_or("Источник клипа не найден.")?;
        if !asset.has_video { continue; }
        let input_id = input_count;
        input_count += 1;
        args.push("-i".into());
        args.push(asset.path.to_string_lossy().into_owned());
        let video_label = format!("v{segment_id}");
        let audio_label = format!("a{segment_id}");
        let framing = if clip.scale > 1.0 {
            format!("scale=trunc(iw*{:.4}/2)*2:trunc(ih*{:.4}/2)*2,crop={width}:{height}:(iw-ow)/2:(ih-oh)/2", clip.scale, clip.scale)
        } else {
            format!("scale=trunc(iw*{:.4}/2)*2:trunc(ih*{:.4}/2)*2,pad={width}:{height}:(ow-iw)/2:(oh-ih)/2", clip.scale, clip.scale)
        };
        let rotation = if clip.rotation.abs() > 0.01 || clip.transform_x.abs() > 0.01 || clip.transform_y.abs() > 0.01 {
            let offset_x = clip.transform_x * width as f64 / 100.0;
            let offset_y = clip.transform_y * height as f64 / 100.0;
            format!(",pad={}:{}:{}:{}:black,rotate={:.5}*PI/180:ow={}:oh={}:c=black@0,crop={}:{}:{:.2}:{:.2}", width * 3, height * 3, width, height, clip.rotation, width * 3, height * 3, width, height, width as f64 - offset_x, height as f64 - offset_y)
        } else { String::new() };
        let balance = format!(
            "colorbalance=rs={:.4}:gs={:.4}:bs={:.4}:rm={:.4}:gm={:.4}:bm={:.4}:rh={:.4}:gh={:.4}:bh={:.4}",
            clip.lift[0], clip.lift[1], clip.lift[2], clip.gamma[0], clip.gamma[1], clip.gamma[2], clip.gain[0], clip.gain[1], clip.gain[2]
        );
        let title_filter = if clip.title.trim().is_empty() {
            String::new()
        } else {
            let title_path = std::env::temp_dir().join(format!("kadrix-title-{}-{segment_id}.txt", std::process::id()));
            std::fs::write(&title_path, clip.title.as_bytes()).map_err(|error| format!("не удалось создать файл титра: {error}"))?;
            temp_files.0.push(title_path.clone());
            let path = escape_filter_path(&title_path.to_string_lossy());
            let font = [
                "/usr/share/fonts/TTF/DejaVuSans.ttf",
                "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
                "/usr/share/fonts/noto/NotoSans-Regular.ttf",
            ].iter().find(|candidate| Path::new(candidate).exists()).map(|font| format!("fontfile='{font}':")).unwrap_or_default();
            format!(",drawtext={font}textfile='{path}':fontcolor=white:fontsize={}:x=(w-text_w)/2:y=h*0.78:box=1:boxcolor=black@0.45:boxborderw=12:expansion=none", clip.title_size.clamp(12, 180))
        };
        let has_previous = video_clips.iter().any(|previous| previous.id != clip.id && (previous.end() - clip.start).abs() <= 0.02);
        let fade_in = if clip.transition_in && has_previous { clip.transition_duration.min(clip.duration * 0.5).max(0.01) } else { 0.0 };
        let fade_out = video_clips.iter().find(|next| next.transition_in && (next.start - clip.end()).abs() <= 0.02)
            .map(|next| next.transition_duration.min(clip.duration * 0.5).max(0.01)).unwrap_or(0.0);
        let mut transition_filter = String::new();
        if fade_in > 0.0 { transition_filter.push_str(&format!(",fade=t=in:st=0:d={fade_in:.4}:color=black")); }
        if fade_out > 0.0 { transition_filter.push_str(&format!(",fade=t=out:st={:.4}:d={fade_out:.4}:color=black", (clip.duration - fade_out).max(0.0))); }
        graph.push_str(&format!(
            "[{input_id}:v:0]trim=start={:.4}:duration={:.4},setpts=(PTS-STARTPTS)/{:.4},scale={width}:{height}:force_original_aspect_ratio=decrease,pad={width}:{height}:(ow-iw)/2:(oh-ih)/2,{framing}{rotation},setsar=1,eq=brightness={:.4}:contrast={:.4}:saturation={:.4},{balance}{transition_filter}{title_filter},fps={fps},format=yuv420p[{video_label}];",
            clip.source_in, clip.duration * clip.speed, clip.speed, clip.brightness, clip.contrast, clip.saturation
        ));
        if asset.has_audio {
            graph.push_str(&format!("[{input_id}:a:0]atrim=start={:.4}:duration={:.4},asetpts=PTS-STARTPTS,atempo={:.4},aresample=48000,apad,atrim=duration={:.4},volume={:.4}[{audio_label}];", clip.source_in, clip.duration * clip.speed, clip.speed.clamp(0.5, 2.0), clip.duration, clip.volume));
        } else {
            graph.push_str(&format!("anullsrc=r=48000:cl=stereo,atrim=duration={:.4}[{audio_label}];", clip.duration));
        }
        concat_pairs.push(format!("[{video_label}][{audio_label}]"));
        timeline_end = clip.end();
        segment_id += 1;
    }

    if concat_pairs.is_empty() {
        graph.push_str(&format!("color=c=black:s={width}x{height}:r={fps}:d={duration:.4},format=yuv420p[vcat];anullsrc=r=48000:cl=stereo,atrim=duration={duration:.4}[acat];"));
    } else {
        let tail = (duration - timeline_end).max(0.0);
        if tail > 0.001 {
            let v = format!("gapv{segment_id}");
            let a = format!("gapa{segment_id}");
            graph.push_str(&format!("color=c=black:s={width}x{height}:r={fps}:d={tail:.4},format=yuv420p[{v}];anullsrc=r=48000:cl=stereo,atrim=duration={tail:.4}[{a}];"));
            concat_pairs.push(format!("[{v}][{a}]"));
        }
        graph.push_str(&format!("{}concat=n={}:v=1:a=1[vcat][acat];", concat_pairs.concat(), concat_pairs.len()));
    }
    let overlay_video_clips = select_overlay_video_clips(clips, media, video_tracks, duration);
    let mut video_output_label = "vcat".to_owned();
    for (n, clip) in overlay_video_clips.iter().enumerate() {
        let asset = media.iter().find(|asset| asset.id == clip.media_id && asset.has_video).ok_or("Видеофайл на верхней дорожке не найден.")?;
        let visible_start = clip.start.max(0.0);
        let visible_end = clip.end().min(duration);
        let visible_duration = (visible_end - visible_start).max(0.0);
        if visible_duration <= 0.001 { continue; }
        let speed = clip.speed.clamp(0.25, 4.0);
        let source_start = clip.source_in + (visible_start - clip.start).max(0.0) * speed;
        let source_duration = visible_duration * speed;
        let input_id = input_count;
        input_count += 1;
        args.push("-i".into());
        args.push(asset.path.to_string_lossy().into_owned());

        let scale = clip.scale.clamp(0.05, 4.0);
        let scaled_width = ((width as f64 * scale / 2.0).round() as u32 * 2).max(2);
        let scaled_height = ((height as f64 * scale / 2.0).round() as u32 * 2).max(2);
        let framing = if scale > 1.0 {
            format!("scale={scaled_width}:{scaled_height}:force_original_aspect_ratio=increase,crop={width}:{height}")
        } else {
            format!("scale={scaled_width}:{scaled_height}:force_original_aspect_ratio=decrease,pad={width}:{height}:(ow-iw)/2:(oh-ih)/2:color=black@0")
        };
        let balance = format!(
            "colorbalance=rs={:.4}:gs={:.4}:bs={:.4}:rm={:.4}:gm={:.4}:bm={:.4}:rh={:.4}:gh={:.4}:bh={:.4}",
            clip.lift[0], clip.lift[1], clip.lift[2], clip.gamma[0], clip.gamma[1], clip.gamma[2], clip.gain[0], clip.gain[1], clip.gain[2]
        );
        let rotation = if clip.rotation.abs() > 0.01 || clip.transform_x.abs() > 0.01 || clip.transform_y.abs() > 0.01 {
            let offset_x = clip.transform_x * width as f64 / 100.0;
            let offset_y = clip.transform_y * height as f64 / 100.0;
            format!(",pad={}:{}:{}:{}:color=black@0,rotate={:.5}*PI/180:ow={}:oh={}:c=black@0,crop={}:{}:{:.2}:{:.2}", width * 3, height * 3, width, height, clip.rotation, width * 3, height * 3, width, height, width as f64 - offset_x, height as f64 - offset_y)
        } else { String::new() };
        let title_filter = if clip.title.trim().is_empty() {
            String::new()
        } else {
            let title_path = std::env::temp_dir().join(format!("kadrix-title-overlay-{}-{n}.txt", std::process::id()));
            std::fs::write(&title_path, clip.title.as_bytes()).map_err(|error| format!("не удалось создать файл титра: {error}"))?;
            temp_files.0.push(title_path.clone());
            let path = escape_filter_path(&title_path.to_string_lossy());
            let font = ["/usr/share/fonts/TTF/DejaVuSans.ttf", "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf", "/usr/share/fonts/noto/NotoSans-Regular.ttf"]
                .iter().find(|candidate| Path::new(candidate).exists()).map(|font| format!("fontfile='{font}':")).unwrap_or_default();
            format!(",drawtext={font}textfile='{path}':fontcolor=white:fontsize={}:x=(w-text_w)/2:y=h*0.78:box=1:boxcolor=black@0.45:boxborderw=12:expansion=none", clip.title_size.clamp(12, 180))
        };
        let overlay_label = format!("video_overlay{n}");
        let next_video_label = format!("video_composite{n}");
        graph.push_str(&format!(
            "[{input_id}:v:0]trim=start={source_start:.4}:duration={source_duration:.4},setpts=(PTS-STARTPTS)/{speed:.4}+{visible_start:.4}/TB,format=rgba,{framing}{rotation},setsar=1,eq=brightness={:.4}:contrast={:.4}:saturation={:.4},{balance}{title_filter},fps={fps},format=yuva420p[{overlay_label}];[{video_output_label}][{overlay_label}]overlay=x=0:y=0:eof_action=pass:shortest=0:repeatlast=0:enable='between(t,{visible_start:.4},{visible_end:.4})'[{next_video_label}];",
            clip.brightness, clip.contrast, clip.saturation
        ));
        video_output_label = next_video_label;
    }

    let overlay_clips: Vec<&Clip> = clips.iter().filter(|clip| clip.track > 0 && clip.start < duration && media.iter().any(|asset| asset.id == clip.media_id && asset.has_audio)).collect();
    let mut overlay_labels = Vec::new();
    for (n, clip) in overlay_clips.iter().enumerate() {
        let asset = media.iter().find(|asset| asset.id == clip.media_id && asset.has_audio).ok_or("Аудиоисточник не найден.")?;
        let input_id = input_count;
        input_count += 1;
        args.push("-i".into());
        args.push(asset.path.to_string_lossy().into_owned());
        let label = format!("mix{n}");
        let delay = (clip.start.max(0.0) * 1000.0) as u64;
        let speed = clip.speed.clamp(0.5, 2.0);
        graph.push_str(&format!("[{input_id}:a:0]atrim=start={:.4}:duration={:.4},asetpts=PTS-STARTPTS,atempo={speed:.4},aresample=48000,volume={:.4},adelay={delay}|{delay},apad,atrim=duration={duration:.4}[{label}];", clip.source_in, clip.duration * clip.speed, clip.volume));
        overlay_labels.push(format!("[{label}]"));
    }

    if overlay_labels.is_empty() {
        graph.push_str("[acat]anull[aout]");
    } else {
        graph.push_str(&format!("[acat]{}amix=inputs={}:duration=first:dropout_transition=0:normalize=0[aout]", overlay_labels.concat(), overlay_labels.len() + 1));
    }
    args.extend(["-filter_complex".into(), graph, "-map".into(), format!("[{video_output_label}]"), "-map".into(), "[aout]".into(), "-c:v".into(), "libx264".into(), "-preset".into(), "medium".into(), "-crf".into(), "20".into(), "-c:a".into(), "aac".into(), "-b:a".into(), "192k".into(), "-movflags".into(), "+faststart".into(), destination.to_string_lossy().into_owned()]);
    if cancel.load(Ordering::Acquire) { return Err("Рендер отменён.".into()); }
    let spawned = Command::new("ffmpeg").args(args).stdout(Stdio::null()).stderr(Stdio::piped()).spawn();
    let mut status = None;
    let mut launch_error = None;
    let mut error_log = String::new();
    match spawned {
        Ok(mut child) => {
            let stderr = child.stderr.take();
            let stderr_reader = thread::spawn(move || {
                let Some(mut stderr) = stderr else { return String::new(); };
                let mut kept = Vec::with_capacity(64 * 1024);
                let mut buffer = [0_u8; 4096];
                loop {
                    match stderr.read(&mut buffer) {
                        Ok(0) | Err(_) => break,
                        Ok(count) => {
                            let remaining = (64_usize * 1024).saturating_sub(kept.len());
                            kept.extend_from_slice(&buffer[..count.min(remaining)]);
                        }
                    }
                }
                String::from_utf8_lossy(&kept).into_owned()
            });
            let child_id = child.id();
            match process_slot.lock() {
                Ok(mut active) => *active = Some(child),
                Err(_) => { let mut child = child; let _ = child.kill(); let _ = child.wait(); launch_error = Some("не удалось сохранить дескриптор процесса рендера".into()); }
            }
            if launch_error.is_none() { loop {
                if cancel.load(Ordering::Acquire) {
                    if let Ok(mut active) = process_slot.lock() {
                        if let Some(mut child) = active.take() { let _ = child.kill(); let _ = child.wait(); }
                    }
                    break;
                }
                let result = if let Ok(mut active) = process_slot.lock() {
                    match active.as_mut() { Some(child) => child.try_wait(), None => Ok(None) }
                } else { Err(std::io::Error::other("не удалось проверить процесс рендера")) };
                match result {
                    Ok(Some(exit)) => { status = Some(exit); if let Ok(mut active) = process_slot.lock() { active.take(); } break; }
                    Ok(None) => thread::sleep(Duration::from_millis(80)),
                    Err(error) => { launch_error = Some(error.to_string()); if let Ok(mut active) = process_slot.lock() { if let Some(mut child) = active.take() { let _ = child.kill(); let _ = child.wait(); } } break; }
                }
            }}
            error_log = stderr_reader.join().unwrap_or_default();
            if let Ok(mut active) = process_slot.lock() {
                if active.as_ref().map(Child::id) == Some(child_id) {
                    if let Some(mut child) = active.take() { let _ = child.kill(); let _ = child.wait(); }
                }
            }
        }
        Err(error) => launch_error = Some(error.to_string()),
    }
    if cancel.load(Ordering::Acquire) { let _ = std::fs::remove_file(destination); return Err("Рендер остановлен при закрытии приложения.".into()); }
    if let Some(error) = launch_error { return Err(format!("не удалось выполнить ffmpeg: {error}")); }
    if !status.map(|exit| exit.success()).unwrap_or(false) {
        let _ = std::fs::remove_file(destination);
        return Err(format!("экспорт ffmpeg завершился с ошибкой: {}", error_log.trim()));
    }
    Ok(format!("Экспорт завершён: {} · {}×{} · {} FPS", destination.display(), width, height, fps))
}
