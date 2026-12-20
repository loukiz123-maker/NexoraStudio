use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, SyncSender};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

pub const FRAME_WIDTH: usize = 640;
pub const FRAME_HEIGHT: usize = 360;

#[derive(Clone, Debug)]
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

#[derive(Clone, Debug)]
pub struct Clip {
    pub id: u64,
    pub media_id: u64,
    pub track: usize,
    pub start: f64,
    pub source_in: f64,
    pub duration: f64,
    pub volume: f64,
    pub scale: f64,
    pub brightness: f64,
    pub contrast: f64,
    pub saturation: f64,
}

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

pub struct FrameRequest {
    pub target: PreviewTarget,
    pub path: PathBuf,
    pub at: f64,
    pub generation: u64,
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
    requests: Receiver<FrameRequest>,
    frames: SyncSender<Frame>,
    source_generation: Arc<AtomicU64>,
    timeline_generation: Arc<AtomicU64>,
    wake: Arc<dyn Fn() + Send + Sync>,
) {
    thread::Builder::new().name("kadrix-frame-seek".into()).spawn(move || {
        while let Ok(mut request) = requests.recv() {
            while let Ok(newer) = requests.try_recv() { request = newer; }
            let active_generation = match request.target {
                PreviewTarget::Source => source_generation.load(Ordering::Acquire),
                PreviewTarget::Timeline => timeline_generation.load(Ordering::Acquire),
            };
            if request.generation != active_generation { continue; }
            let decoded = decode_frame(&request.path, request.at);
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
    wake: Arc<dyn Fn() + Send + Sync>,
) -> Result<(), String> {
    thread::Builder::new().name("kadrix-video-playback".into()).spawn(move || {
        let seek = format!("{:.3}", at.max(0.0));
        let filter = format!("fps=24,scale={FRAME_WIDTH}:{FRAME_HEIGHT}:force_original_aspect_ratio=decrease,pad={FRAME_WIDTH}:{FRAME_HEIGHT}:(ow-iw)/2:(oh-ih)/2,format=rgba");
        let mut child = match Command::new("ffmpeg")
            .args(["-hide_banner", "-loglevel", "error", "-ss", &seek, "-re", "-i"])
            .arg(path)
            .args(["-an", "-vf", &filter, "-pix_fmt", "rgba", "-f", "rawvideo", "pipe:1"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(child) => child,
            Err(_) => return,
        };
        let mut stdout = match child.stdout.take() { Some(stdout) => stdout, None => return };
        let mut rgba = vec![0_u8; FRAME_WIDTH * FRAME_HEIGHT * 4];
        while !stopped.load(Ordering::Acquire) {
            match stdout.read_exact(&mut rgba) {
                Ok(()) => {
                    let _ = frames.try_send(Frame { target: PreviewTarget::Timeline, generation, rgba: rgba.clone() });
                    wake();
                }
                Err(_) => break,
            }
            thread::sleep(Duration::from_millis(1));
        }
        let _ = child.kill();
        let _ = child.wait();
    }).map_err(|error| format!("не удалось запустить декодер: {error}"))?;
    Ok(())
}

pub fn render_mp4(clips: &[Clip], media: &[Media], destination: &Path) -> Result<String, String> {
    let mut video_clips: Vec<&Clip> = clips.iter()
        .filter(|clip| clip.track == 0 && media.iter().any(|asset| asset.id == clip.media_id && asset.has_video))
        .collect();
    video_clips.sort_by(|a, b| a.start.total_cmp(&b.start));
    if video_clips.is_empty() { return Err("На видеодорожке нет видеоклипов.".to_owned()); }

    let mut args: Vec<String> = vec!["-hide_banner".into(), "-loglevel".into(), "error".into(), "-y".into()];
    let mut graph = String::new();
    let mut concat_pairs: Vec<String> = Vec::new();
    let mut input_count = 0_usize;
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
            graph.push_str(&format!("color=c=black:s=1920x1080:r=24:d={gap:.4},format=yuv420p[{v}];anullsrc=r=48000:cl=stereo,atrim=duration={gap:.4}[{a}];"));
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
            format!("scale=trunc(iw*{:.4}/2)*2:trunc(ih*{:.4}/2)*2,crop=1920:1080:(iw-ow)/2:(ih-oh)/2", clip.scale, clip.scale)
        } else {
            format!("scale=trunc(iw*{:.4}/2)*2:trunc(ih*{:.4}/2)*2,pad=1920:1080:(ow-iw)/2:(oh-ih)/2", clip.scale, clip.scale)
        };
        graph.push_str(&format!(
            "[{input_id}:v:0]trim=start={:.4}:duration={:.4},setpts=PTS-STARTPTS,scale=1920:1080:force_original_aspect_ratio=decrease,pad=1920:1080:(ow-iw)/2:(oh-ih)/2,{framing},setsar=1,eq=brightness={:.4}:contrast={:.4}:saturation={:.4},fps=24,format=yuv420p[{video_label}];",
            clip.source_in, clip.duration, clip.brightness, clip.contrast, clip.saturation
        ));
        if asset.has_audio {
            graph.push_str(&format!("[{input_id}:a:0]atrim=start={:.4}:duration={:.4},asetpts=PTS-STARTPTS,aresample=48000,apad,atrim=duration={:.4},volume={:.4}[{audio_label}];", clip.source_in, clip.duration, clip.duration, clip.volume));
        } else {
            graph.push_str(&format!("anullsrc=r=48000:cl=stereo,atrim=duration={:.4}[{audio_label}];", clip.duration));
        }
        concat_pairs.push(format!("[{video_label}][{audio_label}]"));
        timeline_end = clip.end();
        segment_id += 1;
    }

    let duration = timeline_end;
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
        graph.push_str(&format!("[{input_id}:a:0]atrim=start={:.4}:duration={:.4},asetpts=PTS-STARTPTS,aresample=48000,volume={:.4},adelay={delay}|{delay},apad,atrim=duration={duration:.4}[{label}];", clip.source_in, clip.duration, clip.volume));
        overlay_labels.push(format!("[{label}]"));
    }

    graph.push_str(&format!("{}concat=n={}:v=1:a=1[vcat][acat];", concat_pairs.concat(), concat_pairs.len()));
    if overlay_labels.is_empty() {
        graph.push_str("[acat]anull[aout]");
    } else {
        graph.push_str(&format!("[acat]{}amix=inputs={}:duration=first:dropout_transition=0:normalize=0[aout]", overlay_labels.concat(), overlay_labels.len() + 1));
    }
    args.extend(["-filter_complex".into(), graph, "-map".into(), "[vcat]".into(), "-map".into(), "[aout]".into(), "-c:v".into(), "libx264".into(), "-preset".into(), "medium".into(), "-crf".into(), "20".into(), "-c:a".into(), "aac".into(), "-b:a".into(), "192k".into(), "-movflags".into(), "+faststart".into(), destination.to_string_lossy().into_owned()]);
    let output = Command::new("ffmpeg").args(args).output().map_err(|error| format!("не удалось запустить ffmpeg: {error}"))?;
    if !output.status.success() {
        return Err(format!("экспорт ffmpeg завершился с ошибкой: {}", String::from_utf8_lossy(&output.stderr).trim()));
    }
    Ok(format!("Экспорт завершён: {}", destination.display()))
}
