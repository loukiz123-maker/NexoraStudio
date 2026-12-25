mod audio_engine;
mod i18n;
mod media;
mod ui;
mod user_settings;

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Instant;

use eframe::egui::{self, Align, Align2, Color32, FontId, Layout, Pos2, Rect, Sense, Stroke, Vec2};
use egui_dock::{DockArea, DockState, NodeIndex, Style as DockStyle, TabViewer};
use egui_phosphor::regular as icons;
use media::{
    ripple_delete_starts, Clip, ColorGrade, Frame, FrameRequest, FrameRequestQueue, Media,
    PreviewLayer, PreviewTarget, TrackControl, FRAME_HEIGHT, FRAME_WIDTH, WAVEFORM_HEIGHT,
    WAVEFORM_WIDTH,
};
use serde::{Deserialize, Serialize};

/// Цветовые токены интерфейса (Stage 1). Все цвета виджетов и таймлайна
/// должны браться отсюда, а не литералами `Color32::from_rgb` внутри виджетов.
mod theme {
    use eframe::egui::Color32;

    pub const BG_APP: Color32 = Color32::from_rgb(18, 18, 20);
    pub const BG_PANEL: Color32 = Color32::from_rgb(27, 27, 30);
    pub const BG_RAISED: Color32 = Color32::from_rgb(36, 36, 41);
    pub const BORDER: Color32 = Color32::from_rgb(48, 48, 54);
    pub const TEXT_PRIMARY: Color32 = Color32::from_rgb(232, 232, 236);
    pub const TEXT_SECONDARY: Color32 = Color32::from_rgb(165, 165, 174);
    /// Рейка слайдера и рамка чекбокса: заметно светлее панели, иначе
    /// контролы выглядят одинокими кружками на тёмном фоне.
    pub const CONTROL_RAIL: Color32 = Color32::from_rgb(107, 107, 117);
    pub const CONTROL_HOVER: Color32 = Color32::from_rgb(148, 148, 160);
    /// Выбранная карточка медиатеки и кнопка добавления клипа.
    pub const CARD_SELECTED: Color32 = Color32::from_rgb(38, 62, 96);
    pub const ADD_CLIP: Color32 = Color32::from_rgb(42, 93, 82);
    pub const ADD_CLIP_HOVER: Color32 = Color32::from_rgb(55, 133, 115);
    pub const ACCENT: Color32 = Color32::from_rgb(76, 141, 255);
    pub const PLAYHEAD: Color32 = Color32::from_rgb(255, 90, 95);
    pub const CLIP_VIDEO: Color32 = Color32::from_rgb(62, 108, 158);
    pub const CLIP_AUDIO: Color32 = Color32::from_rgb(46, 132, 102);
    pub const WARNING: Color32 = Color32::from_rgb(229, 162, 58);
    pub const ERROR: Color32 = Color32::from_rgb(229, 72, 77);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
/// Страницы редактора. Имена только русские в UI; ключи настроек
/// совместимы со старыми («Media», «Edit», «Fairlight», «Deliver» и т.д.
/// отображаются на новые страницы в `from_settings_key`).
enum Workspace {
    Montage,
    Color,
    Sound,
    Export,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AppScreen {
    Projects,
    Editor,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ProjectSort {
    Date,
    Name,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MaterialCategory {
    Video,
    Audio,
    Graphics,
    Titles,
    TransitionsEffects,
    ColorLut,
    Favorites,
}

impl MaterialCategory {
    const ALL: [(Self, &'static str); 7] = [
        (Self::Video, "Мои видео и изображения"),
        (Self::Audio, "Музыка и звуковые эффекты"),
        (Self::Graphics, "Графика, фоны и оверлеи"),
        (Self::Titles, "Титры и шрифты"),
        (Self::TransitionsEffects, "Переходы и эффекты"),
        (Self::ColorLut, "Цветовые пресеты и LUT"),
        (Self::Favorites, "Избранное"),
    ];

    fn label(self) -> &'static str {
        Self::ALL
            .iter()
            .find(|(category, _)| *category == self)
            .map(|(_, label)| *label)
            .unwrap_or("Материалы")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MaterialSort {
    Name,
    Date,
    Duration,
    Size,
}

impl MaterialSort {
    const ALL: [(Self, &'static str); 4] = [
        (Self::Name, "Имя"),
        (Self::Date, "Дата изменения"),
        (Self::Duration, "Длительность"),
        (Self::Size, "Размер"),
    ];

    fn label(self) -> &'static str {
        Self::ALL
            .iter()
            .find(|(sort, _)| *sort == self)
            .map(|(_, label)| *label)
            .unwrap_or("Имя")
    }
}

/// Режим отображения медиатеки: сетка мини-карточек, список строк
/// или компактные однострочные элементы. Умолчание — список
/// (прежний вид).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MediaView {
    Grid,
    List,
    Compact,
}

impl MediaView {
    const ALL: [(Self, &'static str); 3] = [
        (Self::Grid, "Сетка"),
        (Self::List, "Список"),
        (Self::Compact, "Компакт"),
    ];

    fn label(self) -> &'static str {
        Self::ALL
            .iter()
            .find(|(view, _)| *view == self)
            .map(|(_, label)| *label)
            .unwrap_or("Список")
    }
}

impl Default for MediaView {
    fn default() -> Self {
        Self::List
    }
}

/// Число колонок сетки медиатеки по доступной ширине панели
/// (карточка ≈150 px + зазор 6 px).
fn media_grid_columns(available_width: f32) -> usize {
    ((available_width + 6.0) / 156.0).floor().max(1.0) as usize
}

fn next_bin_name(bins: &[MediaBin]) -> String {
    let mut number = 1;
    loop {
        let candidate = if number == 1 {
            "Новый бин".to_owned()
        } else {
            format!("Новый бин {number}")
        };
        if !bins.iter().any(|bin| bin.name == candidate) {
            return candidate;
        }
        number += 1;
    }
}

fn bin_toggle_membership(bins: &mut [MediaBin], index: usize, media_id: u64) -> bool {
    let Some(bin) = bins.get_mut(index) else {
        return false;
    };
    if bin.media_ids.contains(&media_id) {
        bin.media_ids.retain(|id| *id != media_id);
        false
    } else {
        bin.media_ids.push(media_id);
        true
    }
}

/// Добавляет материал в бин (drag-and-drop карточки). False — уже там или
/// индекса нет. Файл на диске не затрагивается: бин виртуальный.
fn add_media_to_bin(bins: &mut [MediaBin], index: usize, media_id: u64) -> bool {
    let Some(bin) = bins.get_mut(index) else {
        return false;
    };
    if bin.media_ids.contains(&media_id) {
        return false;
    }
    bin.media_ids.push(media_id);
    true
}

fn prune_media_from_bins(bins: &mut [MediaBin], media_id: u64) {
    for bin in bins.iter_mut() {
        bin.media_ids.retain(|id| *id != media_id);
    }
}

/// Русская плюрализация: 1 файл, 2 файла, 5 файлов.
fn plural_ru(count: u64, one: &'static str, few: &'static str, many: &'static str) -> &'static str {
    let last_two = count % 100;
    let last_one = count % 10;
    if (11..=19).contains(&last_two) {
        many
    } else if last_one == 1 {
        one
    } else if (2..=4).contains(&last_one) {
        few
    } else {
        many
    }
}

/// Русская плюрализация счётчика клипов: 1 клип, 2 клипа, 5 клипов.
fn clips_word(count: u64) -> &'static str {
    plural_ru(count, "клип", "клипа", "клипов")
}

#[derive(Clone)]
struct ProjectCard {
    path: PathBuf,
    name: String,
    width: u32,
    height: u32,
    fps: f64,
    clips: usize,
    modified: String,
    modified_order: u64,
    thumbnail: Option<egui::TextureHandle>,
    problem: Option<String>,
}

impl Workspace {
    fn settings_key(self) -> &'static str {
        match self {
            Self::Montage => "Montage",
            Self::Color => "Color",
            Self::Sound => "Sound",
            Self::Export => "Export",
        }
    }

    fn from_settings_key(key: &str) -> Self {
        match key {
            "Color" => Self::Color,
            "Sound" | "Fairlight" => Self::Sound,
            "Export" | "Deliver" => Self::Export,
            // Старые страницы Media/Cut/Edit/Fusion/Photo слиты в «Монтаж».
            _ => Self::Montage,
        }
    }

    const ALL: [(Self, &'static str, &'static str); 4] = [
        (Self::Montage, icons::FILM_STRIP, "Монтаж"),
        (Self::Color, icons::PALETTE, "Цвет"),
        (Self::Sound, icons::WAVEFORM, "Звук"),
        (Self::Export, icons::EXPORT, "Экспорт"),
    ];
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum EditorDockTab {
    Media,
    Viewer,
    Timeline,
    Inspector,
}

/// Рекурсивный поиск файлов с заданным именем в дереве папки для
/// релинка потерянных исходников: глубина ≤8, сканируется не больше
/// 20000 записей, симлинки-директории не раскрываются. Результат
/// отсортирован для детерминированности.
fn find_relink_candidates(root: &Path, file_name: &std::ffi::OsStr) -> Vec<PathBuf> {
    const MAX_DEPTH: usize = 8;
    const MAX_SCANNED: usize = 20_000;
    let mut out: Vec<PathBuf> = Vec::new();
    let mut scanned = 0_usize;
    let mut stack: Vec<(PathBuf, usize)> = vec![(root.to_path_buf(), 0)];
    while let Some((dir, depth)) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            scanned += 1;
            if scanned > MAX_SCANNED {
                break;
            }
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            if file_type.is_dir() {
                if depth < MAX_DEPTH {
                    stack.push((path, depth + 1));
                }
            } else if path.file_name() == Some(file_name) {
                out.push(path);
            }
        }
        if scanned > MAX_SCANNED {
            break;
        }
    }
    out.sort();
    out
}

fn default_editor_dock_state(
    settings: &user_settings::EditorSettings,
    canvas: Vec2,
) -> DockState<EditorDockTab> {
    // Этап 2: медиатека 360 px, инспектор 340 px, таймлайн — 40% высоты.
    // На узких окнах (≤1420 px, например 1366×768) боковые панели — 260 px,
    // чтобы центр с монитором не сжимался ниже читаемых размеров.
    // Один раз созданная (и сохранённая в настройках) компоновка важнее.
    let canvas_width = canvas.x.max(640.0);
    let small = canvas_width <= 1420.0;
    let mut media_width = settings.media_width.clamp(200.0, 480.0);
    let mut inspector_width = settings.inspector_width.clamp(200.0, 480.0);
    if small {
        media_width = media_width.min(260.0);
        inspector_width = inspector_width.min(260.0);
    }
    let left_fraction = (media_width / canvas_width).clamp(0.14, 0.40);
    let remaining_width = (canvas_width - media_width).max(1.0);
    let center_fraction = ((remaining_width - inspector_width) / remaining_width).clamp(0.45, 0.92);
    let viewer_fraction = 0.60;
    let mut state = DockState::new(vec![EditorDockTab::Viewer]);
    let left_tab = if settings.swap_side_panels {
        EditorDockTab::Inspector
    } else {
        EditorDockTab::Media
    };
    let right_tab = if settings.swap_side_panels {
        EditorDockTab::Media
    } else {
        EditorDockTab::Inspector
    };
    let [main, _left] =
        state
            .main_surface_mut()
            .split_left(NodeIndex::root(), left_fraction, vec![left_tab]);
    let [main, _right] =
        state
            .main_surface_mut()
            .split_right(main, center_fraction, vec![right_tab]);
    let _ =
        state
            .main_surface_mut()
            .split_below(main, viewer_fraction, vec![EditorDockTab::Timeline]);
    state
}

fn set_dock_tab_visible(state: &mut DockState<EditorDockTab>, tab: EditorDockTab, visible: bool) {
    match (visible, state.find_tab(&tab)) {
        (true, None) => state.push_to_focused_leaf(tab),
        (false, Some(location)) => {
            state.remove_tab(location);
        }
        _ => {}
    }
}

#[derive(Clone)]
struct BrowserEntry {
    path: PathBuf,
    name: String,
    is_dir: bool,
}

#[derive(Clone, Serialize, Deserialize)]
struct TimelineMarker {
    at: f64,
    label: String,
    color: [u8; 3],
}

fn next_marker_number(markers: &[TimelineMarker]) -> usize {
    (1..)
        .find(|number| {
            !markers
                .iter()
                .any(|marker| marker.label == format!("M{number}"))
        })
        .unwrap_or(markers.len() + 1)
}

fn shift_audio_tracks_for_video_insertion(
    clips: &mut [Clip],
    video_tracks: usize,
    audio_tracks: usize,
) {
    let audio_end = video_tracks.saturating_add(audio_tracks);
    for clip in clips {
        if (video_tracks..audio_end).contains(&clip.track) {
            clip.track += 1;
        }
    }
}

/// Зум таймлайна на диапазон: возвращает (смещение, новый зум) так, чтобы
/// диапазон start..end заполнил ширину вида; None при пустом диапазоне.
/// Базовый масштаб — 9 px/s при zoom=1 (как в остальном таймлайне).
/// Границы зума таймлайна (×9 px/s при zoom=1): минимум 0.01 (0.09 px/s —
/// часовой проект целиком в окне 900px), максимум 120 (1080 px/s).
pub const TIMELINE_ZOOM_MIN: f32 = 0.01;
pub const TIMELINE_ZOOM_MAX: f32 = 120.0;

fn zoom_range(start: f64, end: f64, view_width_px: f32) -> Option<(f64, f32)> {
    let from = start.min(end).max(0.0);
    let span = end.max(start) - from;
    if span <= 0.0 || view_width_px <= 0.0 {
        return None;
    }
    let zoom = (view_width_px as f64 / span / 9.0)
        .clamp(TIMELINE_ZOOM_MIN as f64, TIMELINE_ZOOM_MAX as f64) as f32;
    Some((from, zoom))
}

/// Зум «вписать всю дорожку» (Shift+Z): весь проект точно в ширину вида при
/// любой длительности (в пределах границ зума). Ширина вида хранится в
/// поле ширины вида с прошлого кадра отрисовки таймлайна.
pub fn fit_zoom(duration: f64, view_width_px: f32) -> f32 {
    let width = if view_width_px > 0.0 {
        view_width_px
    } else {
        900.0
    };
    (width as f64 / (9.0 * duration.max(1.0)))
        .clamp(TIMELINE_ZOOM_MIN as f64, TIMELINE_ZOOM_MAX as f64) as f32
}

fn timeline_time_at_x(
    pointer_x: f32,
    origin_x: f32,
    offset_seconds: f64,
    pixels_per_second: f32,
) -> f64 {
    if !pixels_per_second.is_finite() || pixels_per_second <= 0.0 {
        return offset_seconds.max(0.0);
    }
    (offset_seconds + ((pointer_x - origin_x) / pixels_per_second).max(0.0) as f64).max(0.0)
}

fn timeline_x_at_time(
    seconds: f64,
    origin_x: f32,
    offset_seconds: f64,
    pixels_per_second: f32,
) -> f32 {
    origin_x + ((seconds - offset_seconds) as f32 * pixels_per_second)
}

const TIMELINE_LABEL_WIDTH: f32 = 160.0;
const TIMELINE_RULER_HEIGHT: f32 = 28.0;
const TIMELINE_MIN_LANE_HEIGHT: f32 = 24.0;
const TIMELINE_MIN_AUDIO_LANE_HEIGHT: f32 = 24.0;

/// Высоты дорожек таймлайна по типам (Stage 4): видео и аудио имеют
/// собственные значения (по умолчанию 72 и 56 px). Если суммарная высота
/// превышает панель, обе уменьшаются пропорционально, но не ниже минимумов.
fn timeline_lane_heights(
    panel_height: f32,
    ruler_height: f32,
    video_tracks: usize,
    audio_tracks: usize,
    video_h: f32,
    audio_h: f32,
) -> (f32, f32) {
    let video_h = video_h.max(TIMELINE_MIN_LANE_HEIGHT);
    let audio_h = audio_h.max(TIMELINE_MIN_AUDIO_LANE_HEIGHT);
    let available = (panel_height - ruler_height).max(0.0);
    let needed = video_h * video_tracks as f32 + audio_h * audio_tracks as f32;
    if needed <= available {
        return (video_h, audio_h);
    }
    let scale = available / needed;
    (
        (video_h * scale).max(TIMELINE_MIN_LANE_HEIGHT),
        (audio_h * scale).max(TIMELINE_MIN_AUDIO_LANE_HEIGHT),
    )
}

/// Верхние границы дорожек относительно верха области таймлайна
/// (первая дорожка начинается сразу под линейкой).
fn timeline_lane_tops(
    ruler_height: f32,
    video_tracks: usize,
    audio_tracks: usize,
    video_h: f32,
    audio_h: f32,
) -> Vec<f32> {
    let mut tops = Vec::with_capacity(video_tracks + audio_tracks);
    let mut y = ruler_height;
    for track in 0..video_tracks + audio_tracks {
        tops.push(y);
        y += if track < video_tracks {
            video_h
        } else {
            audio_h
        };
    }
    tops
}

/// Обратное преобразование: дорожка по смещению указателя от верха области.
/// Смещение над первой дорожкой даёт 0, ниже последней — последнюю дорожку.
fn timeline_track_at_offset(offset_y: f32, tops: &[f32]) -> usize {
    if tops.is_empty() {
        return 0;
    }
    tops.partition_point(|top| *top <= offset_y)
        .saturating_sub(1)
        .min(tops.len() - 1)
}

fn clip_speed_or_one(speed: f64) -> f64 {
    if speed.is_finite() && speed > 0.0 {
        speed
    } else {
        1.0
    }
}

/// Разрезание клипа в таймлайн-моменте `at`: правая часть начинается
/// в source_in + local×speed (раньше здесь смешивались таймлайн- и
/// исходные секунды, и при скорости ≠ 1 правая половина уезжала).
fn split_clip_at(clip: &Clip, at: f64, new_id: u64) -> Option<(Clip, Clip)> {
    let local = at - clip.start;
    if local < 0.05 || local > clip.duration - 0.05 {
        return None;
    }
    let speed = clip_speed_or_one(clip.speed);
    let mut left = clip.clone();
    left.duration = local;
    let mut right = clip.clone();
    right.id = new_id;
    right.start = at;
    right.source_in += local * speed;
    right.duration = clip.duration - local;
    right.transition_in = false;
    Some((left, right))
}

/// Ripple-подрезка начала (Q): возвращает (cut, новый source_in, новую длительность).
fn trimmed_start_at(clip: &Clip, at: f64) -> Option<(f64, f64, f64)> {
    let cut = at - clip.start;
    if cut < 0.05 || cut >= clip.duration - 0.05 {
        return None;
    }
    let speed = clip_speed_or_one(clip.speed);
    Some((cut, clip.source_in + cut * speed, clip.duration - cut))
}

/// Перемещение левого края при drag-trim: delta — таймлайн-секунды,
/// source_in сдвигается на delta×speed; границы не инвертируются даже
/// на повреждённых клипах с длительностью < 0.05.
fn drag_trim_start_values(
    start: f64,
    source_in: f64,
    duration: f64,
    speed: f64,
    delta: f64,
) -> (f64, f64, f64) {
    let speed = clip_speed_or_one(speed);
    let min_shift = (-start).max(-source_in / speed);
    let max_shift = (duration - 0.05).max(min_shift);
    let shift = if delta.is_finite() {
        delta.clamp(min_shift, max_shift)
    } else {
        0.0
    };
    (
        start + shift,
        (source_in + shift * speed).max(0.0),
        (duration - shift).max(0.05),
    )
}

fn drag_trim_end_values(
    start: f64,
    source_in: f64,
    duration: f64,
    speed: f64,
    source_duration: f64,
    delta: f64,
) -> (f64, f64, f64) {
    let speed = clip_speed_or_one(speed);
    let max_duration = if source_duration.is_finite() {
        ((source_duration - source_in) / speed).max(0.05)
    } else {
        f64::MAX
    };
    let new_duration = if delta.is_finite() {
        (duration + delta).clamp(0.05, max_duration)
    } else {
        duration.max(0.05)
    };
    (start, source_in, new_duration)
}

/// Слайдер «Начало источника»: конец исходного диапазона фиксирован.
fn source_start_trim(source_in: f64, duration: f64, speed: f64, new_source_in: f64) -> (f64, f64) {
    let speed = clip_speed_or_one(speed);
    let old_end = source_in + duration.max(0.0) * speed;
    let latest_start = (old_end - 0.05 * speed).max(0.0);
    let fallback = source_in.clamp(0.0, latest_start);
    let start = if new_source_in.is_finite() {
        new_source_in.clamp(0.0, latest_start)
    } else {
        fallback
    };
    (start, ((old_end - start) / speed).max(0.05))
}

/// Смена скорости с сохранением исходного диапазона (с обрезкой по
/// доступному остатку источника): длительность = span / новая скорость.
fn retimed_duration(duration: f64, old_speed: f64, new_speed: f64, max_source_span: f64) -> f64 {
    let span = (duration.max(0.0) * clip_speed_or_one(old_speed)).min(max_source_span.max(0.0));
    (span / clip_speed_or_one(new_speed)).max(0.05)
}

/// Клипы, создаваемые при добавлении медиа на таймлайн. Видео со звуком
/// получает связанный аудиоклип на первой аудиодорожке, а встроенный звук
/// видеоклипа приглушается (volume = 0), чтобы не дублировать аудио
/// в предпросмотре и экспорте.
fn added_media_clips(
    asset: &Media,
    track: usize,
    start: f64,
    source_in: f64,
    duration: f64,
    video_tracks: usize,
    audio_tracks: usize,
    first_id: u64,
) -> Vec<Clip> {
    let mut video = Clip {
        id: first_id,
        media_id: asset.id,
        track,
        start,
        source_in,
        duration,
        speed: 1.0,
        volume: 1.0,
        opacity: 1.0,
        scale: 1.0,
        transform_x: 0.0,
        transform_y: 0.0,
        transform_keys: Vec::new(),
        rotation: 0.0,
        brightness: 0.0,
        contrast: 1.0,
        saturation: 1.0,
        effect: media::EffectPreset::None,
        effect_intensity: 1.0,
        lift: [0.0; 3],
        gamma: [0.0; 3],
        gain: [0.0; 3],
        title: String::new(),
        title_size: 64,
        text_style: None,
        curves: None,
        lut: None,
        transition_in: false,
        transition_kind: None,
        transition_duration: 0.5,
        link_group: None,
    };
    let link_audio = asset.has_video && asset.has_audio && track < video_tracks && audio_tracks > 0;
    if link_audio {
        video.volume = 0.0;
        video.link_group = Some(first_id);
    }
    let mut clips = vec![video];
    if link_audio {
        let mut audio = clips[0].clone();
        audio.id = first_id.saturating_add(1);
        audio.track = video_tracks;
        audio.volume = 1.0;
        clips.push(audio);
    }
    clips
}

/// Восстанавливает отсутствующие связанные аудиоклипы при загрузке проекта.
///
/// Видеоклип на аудиовидеофайле без аудиопары — след старых сборок (добавление
/// одним видеоклипом) или добавления при отсутствии аудиодорожек. Для таких
/// клипов создаётся связанный синхронный аудиоклип на первой аудиодорожке —
/// ровно та пара, которую `added_media_clips` создаёт при обычном добавлении:
/// видео приглушается (volume = 0), оба получают общую группу связи.
///
/// Намеренные состояния не трогаются: «Убрать аудио» оставляет volume = 0 у
/// видеоклипа, поэтому такие клипы пропускаются; существующий синхронный
/// аудиоклип (например, после «Разорвать связь») тоже пропускается — дубль
/// не создаётся. Заблокированные дорожки и занятый диапазон A1 пропускаются
/// молча. Существующие клипы попарно не связываются: угадывание связей
/// между чужими клипами при загрузке запрещено, здесь создаётся только
/// отсутствующий партнёр. Возвращает число восстановленных пар.
fn restore_missing_audio_partners(
    clips: &mut Vec<Clip>,
    media: &[Media],
    video_tracks: usize,
    audio_tracks: usize,
    tracks: &[TrackControl],
    next_id: &mut u64,
) -> usize {
    if audio_tracks == 0 || video_tracks == 0 {
        return 0;
    }
    let first_audio_track = video_tracks;
    if track_is_locked(tracks, first_audio_track) {
        return 0;
    }
    let candidates: Vec<usize> = clips
        .iter()
        .enumerate()
        .filter(|(_, clip)| clip.track < video_tracks)
        .map(|(index, _)| index)
        .collect();
    let mut restored = 0usize;
    for index in candidates {
        let clip = clips[index].clone();
        let Some(asset) = media.iter().find(|asset| asset.id == clip.media_id) else {
            continue;
        };
        if !asset.has_video || !asset.has_audio || asset.is_image {
            continue;
        }
        if clip.volume <= 0.0 || track_is_locked(tracks, clip.track) {
            continue;
        }
        match linked_partner_lookup(clips, &clip, video_tracks) {
            PartnerLookup::None => {}
            PartnerLookup::One(_) | PartnerLookup::Ambiguous => continue,
        }
        let has_synchronous_audio = clips.iter().any(|candidate| {
            candidate.track >= video_tracks
                && candidate.media_id == clip.media_id
                && (candidate.start - clip.start).abs() < 1e-6
                && (candidate.duration - clip.duration).abs() < 1e-6
                && (candidate.source_in - clip.source_in).abs() < 1e-6
                && (candidate.speed - clip.speed).abs() < 1e-6
        });
        if has_synchronous_audio {
            continue;
        }
        let end = clip.end();
        let first_audio_occupied = clips.iter().any(|candidate| {
            candidate.track == first_audio_track
                && candidate.start < end - 1e-6
                && candidate.end() > clip.start + 1e-6
        });
        if first_audio_occupied {
            continue;
        }
        let mut audio = clip.clone();
        audio.id = *next_id;
        *next_id = next_id.saturating_add(1);
        audio.track = first_audio_track;
        audio.volume = 1.0;
        audio.link_group = Some(clip.id);
        clips[index].volume = 0.0;
        clips[index].link_group = Some(clip.id);
        clips.push(audio);
        restored += 1;
    }
    restored
}

/// Состояние поиска партнёра по группе связи.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PartnerLookup {
    /// Явной группы нет или партнёра нет (осиротевшая группа).
    None,
    /// Ровно один партнёр на противоположной стороне.
    One(u64),
    /// Несколько кандидатов на противоположной стороне: группа повреждена.
    Ambiguous,
}

/// Поиск партнёра СТРОГО по явному link_group. Без поля группы партнёра нет —
/// мы никогда не угадываем связи между клипами, в том числе при загрузке
/// старых проектов: там клипы остаются несвязанными.
fn linked_partner_lookup(clips: &[Clip], clip: &Clip, video_tracks: usize) -> PartnerLookup {
    let Some(group) = clip.link_group else {
        return PartnerLookup::None;
    };
    let clip_is_video = clip.track < video_tracks;
    let mut found: Option<u64> = None;
    for candidate in clips {
        if candidate.id == clip.id || candidate.link_group != Some(group) {
            continue;
        }
        if (candidate.track < video_tracks) == clip_is_video {
            continue;
        }
        if found.is_some() {
            return PartnerLookup::Ambiguous;
        }
        found = Some(candidate.id);
    }
    match found {
        Some(id) => PartnerLookup::One(id),
        None => PartnerLookup::None,
    }
}

/// Связанный партнёр клипа: единственный клип с тем же link_group на
/// противоположной стороне (видео↔аудио). Неоднозначная группа — тоже None;
/// операции редактирования при этом блокируются через ambiguous_link_error,
/// а не применяют правку только к одному клипу молча.
fn linked_counterpart<'a>(clips: &'a [Clip], clip: &Clip, video_tracks: usize) -> Option<&'a Clip> {
    match linked_partner_lookup(clips, clip, video_tracks) {
        PartnerLookup::One(id) => clips.iter().find(|candidate| candidate.id == id),
        _ => None,
    }
}

/// Ошибка для редактирования клипа с неоднозначной группой связи.
/// Такие группы не чиним молча: парные операции над ними запрещены до
/// явного разрыва связи (unlink остаётся доступным всегда).
fn ambiguous_link_error(clips: &[Clip], clip: &Clip, video_tracks: usize) -> Option<String> {
    if linked_partner_lookup(clips, clip, video_tracks) == PartnerLookup::Ambiguous {
        Some("Группа связи повреждена: несколько клипов претендуют на роль связанного партнёра этого клипа. Редактирование заблокировано, чтобы не нарушить синхронизацию незаметно. Разорвите связь (меню клипа) или исправьте проект вручную.".into())
    } else {
        None
    }
}

/// Подсчёт проблемных групп для предупреждения при загрузке (только
/// информация в статус-строку; загрузка ничего не исправляет и не меняет):
/// (число клипов с группой без партнёра, число неоднозначных групп).
fn link_group_issues(clips: &[Clip], video_tracks: usize) -> (usize, usize) {
    let mut orphaned = 0usize;
    let mut ambiguous_groups: Vec<u64> = Vec::new();
    for clip in clips {
        let Some(group) = clip.link_group else {
            continue;
        };
        match linked_partner_lookup(clips, clip, video_tracks) {
            PartnerLookup::None => orphaned += 1,
            PartnerLookup::Ambiguous => {
                if !ambiguous_groups.contains(&group) {
                    ambiguous_groups.push(group);
                }
            }
            PartnerLookup::One(_) => {}
        }
    }
    (orphaned, ambiguous_groups.len())
}

/// Q: новые (source_in, duration) партнёра при обрезке начала в момент at.
/// Применимо, только если at внутри обоих клипов и получившиеся длительности
/// совпадают — иначе пара разошлась бы по таймлайну.
fn counterpart_trimmed_start_values(
    clip: &Clip,
    counterpart: &Clip,
    at: f64,
) -> Option<(f64, f64)> {
    let (_, _, duration) = trimmed_start_at(clip, at)?;
    let (_, source_in, counterpart_duration) = trimmed_start_at(counterpart, at)?;
    if (counterpart_duration - duration).abs() > 1e-9 {
        return None;
    }
    Some((source_in, counterpart_duration))
}

/// W: допустимая удерживаемая длина партнёра при обрезке конца в момент at.
fn counterpart_trim_end_keep(clip: &Clip, counterpart: &Clip, at: f64) -> Option<f64> {
    let keep = at - clip.start;
    let counterpart_keep = at - counterpart.start;
    if counterpart_keep < 0.05 || counterpart_keep >= counterpart.duration - 0.05 {
        return None;
    }
    if (counterpart_keep - keep).abs() > 1e-9 {
        return None;
    }
    Some(counterpart_keep)
}

/// Слайдер «Начало источника»: конец исходного диапазона фиксирован.
/// Партнёр применим, только если его новая длительность совпала с клипом.
fn counterpart_source_start_values(
    new_duration: f64,
    counterpart: &Clip,
    target_source_in: f64,
) -> Option<(f64, f64)> {
    let (source_in, duration) = source_start_trim(
        counterpart.source_in,
        counterpart.duration,
        counterpart.speed,
        target_source_in,
    );
    if (duration - new_duration).abs() > 1e-9 {
        return None;
    }
    Some((source_in, duration))
}

/// Смена скорости пары: длительности обеих сторон после ретайма.
/// None, если стороны разошлись бы по длине (разные старые скорости/span).
fn retimed_pair_durations(
    clip: &Clip,
    counterpart: Option<&Clip>,
    new_speed: f64,
    clip_max_span: f64,
    counterpart_max_span: f64,
) -> Option<(f64, Option<f64>)> {
    let duration = retimed_duration(clip.duration, clip.speed, new_speed, clip_max_span);
    match counterpart {
        None => Some((duration, None)),
        Some(partner) => {
            let partner_duration = retimed_duration(
                partner.duration,
                partner.speed,
                new_speed,
                counterpart_max_span,
            );
            if (partner_duration - duration).abs() > 1e-9 {
                return None;
            }
            Some((duration, Some(partner_duration)))
        }
    }
}

/// Режим размещения нового медиа на таймлайне.
/// - Overwrite: диапазон [T, T+D) на затронутых дорожках заменяется новым
///   клипом; клипы за пределами диапазона не сдвигаются. Частично
///   перекрытые клипы урезаются по границам диапазона, полностью
///   накрытые — удаляются (вместе со связанными партнёрами, если пара
///   затронута целиком с обеих сторон; иначе операция отказывается).
/// - Insert: в точке T затронутые дорожки «раздвигаются» на D: клип,
///   через который проходит T, разрезается, все клипы с началом >= T на
///   затронутых дорожках сдвигаются вправо на D, новый клип вставляется
///   в освободившийся диапазон. Маркеры после T сдвигаются вместе.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EditMode {
    Overwrite,
    Insert,
}

impl EditMode {
    fn label(self) -> &'static str {
        match self {
            Self::Overwrite => "Overwrite",
            Self::Insert => "Insert",
        }
    }
}

/// Инструмент точной подрезки. Selection — обычное перемещение/триммы
/// краями; Roll/Slip/Slide меняют смысл перетаскивания клипа.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TrimTool {
    Selection,
    Roll,
    Slip,
    Slide,
    Hand,
    Zoom,
}

/// Drag управления видом таймлайна для инструментов Hand/Zoom.
#[derive(Clone, Copy)]
enum ViewDrag {
    Pan { last_x: f32 },
    Zoom { start_x: f32, start_time: f64 },
}

impl TrimTool {
    /// Подпись на языке интерфейса (ключи tl.tool_* в каталоге i18n).
    fn label_for(self, lang: i18n::Lang) -> &'static str {
        i18n::tr(
            lang,
            match self {
                Self::Selection => "tl.tool_selection",
                Self::Roll => "tl.tool_roll",
                Self::Slip => "tl.tool_slip",
                Self::Slide => "tl.tool_slide",
                Self::Hand => "tl.tool_hand",
                Self::Zoom => "tl.tool_zoom",
            },
        )
    }

    fn label(self) -> &'static str {
        match self {
            Self::Selection => "Выбор",
            Self::Roll => "Roll",
            Self::Slip => "Slip",
            Self::Slide => "Slide",
            Self::Hand => "Рука",
            Self::Zoom => "Масштаб",
        }
    }
}

/// Санитизация частоты кадров проекта: нечисловое — 24, кламп [1, 120].
/// Единственная точка приведения fps; остальные места доверяют инварианту.
fn sanitize_fps(fps: f64) -> f64 {
    if fps.is_finite() {
        fps.clamp(1.0, 120.0)
    } else {
        24.0
    }
}

/// Человекочитаемая частота для UI: «24», «29.97», «23.976» (без хвоста).
fn format_fps_rate(fps: f64) -> String {
    let fps = sanitize_fps(fps);
    if (fps - fps.round()).abs() < 1e-9 {
        format!("{:.0}", fps)
    } else if (fps - 24000.0 / 1001.0).abs() < 0.001 {
        "23.976".to_string()
    } else if (fps - 30000.0 / 1001.0).abs() < 0.001 {
        "29.97".to_string()
    } else if (fps - 60000.0 / 1001.0).abs() < 0.001 {
        "59.94".to_string()
    } else {
        format!("{fps:.2}")
    }
}

/// Параметры drop-frame таймкода для NTSC-частот: (номинальный fps,
/// число пропускаемых номеров кадров в начале каждой минуты, кроме
/// каждой десятой). 23.976 здесь нет — для неё обычный показ.
fn drop_frame_params(fps: f64) -> Option<(u64, u64)> {
    if (fps - 30000.0 / 1001.0).abs() < 0.01 {
        Some((30, 2))
    } else if (fps - 60000.0 / 1001.0).abs() < 0.01 {
        Some((60, 4))
    } else {
        None
    }
}

fn format_drop_frame_timecode(seconds: f64, fps: f64, nominal: u64, drop: u64) -> String {
    let real_frames = (seconds * fps).floor() as u64;
    let per_10_minutes = nominal * 600 - drop * 9;
    let first_minute = nominal * 60;
    let dropped_minute = nominal * 60 - drop;
    let ten_minutes = real_frames / per_10_minutes;
    let remainder = real_frames % per_10_minutes;
    let mut nominal_count = ten_minutes * nominal * 600 + remainder;
    if remainder >= first_minute {
        let dropped_minutes = (remainder - first_minute) / dropped_minute + 1;
        nominal_count += drop * dropped_minutes;
    }
    let total_seconds = nominal_count / nominal;
    let frame = nominal_count % nominal;
    format!(
        "{:02}:{:02}:{:02}:{:02}",
        total_seconds / 3_600,
        (total_seconds / 60) % 60,
        total_seconds % 60,
        frame
    )
}

/// Обратное преобразование номинального DF-номера кадра в реальные
/// кадры; пропущенные номера (начало «пропускаемой» минуты) — None.
fn drop_frame_nominal_to_real(
    hours: i64,
    minutes: i64,
    secs: i64,
    frames: i64,
    nominal: u64,
    drop: u64,
) -> Option<u64> {
    if minutes > 59 || secs > 59 || frames < 0 || frames as u64 >= nominal {
        return None;
    }
    let nominal_count = ((hours * 3600 + minutes * 60 + secs) * nominal as i64 + frames) as u64;
    let per_10_nominal = nominal * 600;
    let ten_minutes = nominal_count / per_10_nominal;
    let remainder = nominal_count % per_10_nominal;
    let minute_in_block = remainder / (nominal * 60);
    let offset_in_minute = remainder % (nominal * 60);
    if minute_in_block > 0 && offset_in_minute < drop {
        return None;
    }
    let dropped_before = drop * minute_in_block;
    Some(ten_minutes * (per_10_nominal - drop * 9) + (remainder - dropped_before))
}

/// Округление таймлайн-момента к ближайшему кадру проекта.
fn quantize_frame_time(seconds: f64, fps: f64) -> f64 {
    let fps = sanitize_fps(fps);
    if !seconds.is_finite() {
        return 0.0;
    }
    (seconds * fps).round() / fps
}

fn frame_duration(fps: f64) -> f64 {
    1.0 / sanitize_fps(fps)
}

fn track_is_locked(tracks: &[TrackControl], track: usize) -> bool {
    media::control_for(tracks, track).locked
}

/// Общий диапазон вставляемых клипов и затронутые дорожки; все новые
/// клипы обязаны начинаться одновременно и иметь одинаковую длительность
/// (added_media_clips это гарантирует и для пары, и для одиночного клипа).
fn placement_range(
    new_clips: &[Clip],
    video_tracks: usize,
    tracks: &[TrackControl],
) -> Result<(f64, f64, Vec<usize>), String> {
    let first = new_clips
        .first()
        .ok_or_else(|| "Нет клипов для размещения.".to_owned())?;
    if !first.start.is_finite()
        || !first.duration.is_finite()
        || first.duration <= 0.0
        || first.start < 0.0
    {
        return Err("Некорректный диапазон размещения клипа.".into());
    }
    let at = first.start;
    let duration = first.duration;
    let mut affected: Vec<usize> = Vec::new();
    for clip in new_clips {
        if (clip.start - at).abs() > 1e-6 || (clip.duration - duration).abs() > 1e-6 {
            return Err(
                "Вставляемые клипы должны начинаться одновременно и иметь одинаковую длительность."
                    .into(),
            );
        }
        if !affected.contains(&clip.track) {
            affected.push(clip.track);
        }
    }
    affected.sort_unstable();
    for track in &affected {
        if track_is_locked(tracks, *track) {
            return Err(format!(
                "Дорожка {} заблокирована: размещение невозможно.",
                track_label(*track, video_tracks)
            ));
        }
    }
    Ok((at, duration, affected))
}

/// Партнёр клипа обязан находиться на затронутой дорожке: операция,
/// меняющая только одну сторону связанной пары, отказывается целиком.
fn partner_must_be_affected(
    clips: &[Clip],
    clip: &Clip,
    affected: &[usize],
    video_tracks: usize,
) -> Result<Option<u64>, String> {
    match linked_partner_lookup(clips, clip, video_tracks) {
        PartnerLookup::Ambiguous => Err(ambiguous_link_error(clips, clip, video_tracks)
            .unwrap_or_else(|| "Группа связи повреждена.".into())),
        PartnerLookup::One(partner_id) => {
            let partner = clips
                .iter()
                .find(|candidate| candidate.id == partner_id)
                .ok_or_else(|| "Связанный партнёр не найден.".to_owned())?;
            if affected.contains(&partner.track) {
                Ok(Some(partner_id))
            } else {
                Err(format!("Операция затронет только одну сторону связанной пары: партнёр на {} не входит в затронутые дорожки. Разорвите связь или выполните операцию над парой.", track_label(partner.track, video_tracks)))
            }
        }
        PartnerLookup::None => Ok(None),
    }
}

/// Разрезает клипы затронутых дорожек, через которые проходит точка `at`
/// (пары разрезаются обеими сторонами через split_clip_with_linked).
/// Свежие id выделяются с `next_id`; возвращает (клипы, потрачено id).
fn split_at_boundary(
    clips: &[Clip],
    affected: &[usize],
    at: f64,
    video_tracks: usize,
    next_id: u64,
) -> Result<(Vec<Clip>, u64), String> {
    let mut work = clips.to_vec();
    let mut consumed = 0u64;
    let straddlers: Vec<u64> = work
        .iter()
        .filter(|clip| {
            affected.contains(&clip.track) && clip.start < at - 1e-6 && clip.end() > at + 1e-6
        })
        .map(|clip| clip.id)
        .collect();
    for id in straddlers {
        let Some(clip) = work.iter().find(|candidate| candidate.id == id).cloned() else {
            continue;
        };
        if !(clip.start < at - 1e-6 && clip.end() > at + 1e-6) {
            continue;
        }
        partner_must_be_affected(&work, &clip, affected, video_tracks)?;
        match split_clip_with_linked(&work, id, at, next_id.saturating_add(consumed), video_tracks) {
            Some(outcome) => { consumed = consumed.saturating_add(outcome.consumed_ids); work = outcome.clips; }
            None => return Err("Точка разреза слишком близко к границе клипа или связанная пара не проходит через эту точку одновременно. Операция отменена.".into()),
        }
    }
    Ok((work, consumed))
}

/// Insert: раздвигает затронутые дорожки в точке начала новых клипов.
/// Чистая функция — при ошибке возвращает Err и ничего не меняет.
fn insert_clips_at(
    clips: &[Clip],
    new_clips: &[Clip],
    video_tracks: usize,
    tracks: &[TrackControl],
    next_id: u64,
) -> Result<(Vec<Clip>, u64), String> {
    let (at, duration, affected) = placement_range(new_clips, video_tracks, tracks)?;
    for clip in clips.iter().filter(|clip| {
        affected.contains(&clip.track) && clip.start < at - 1e-6 && clip.end() > at + 1e-6
    }) {
        partner_must_be_affected(clips, clip, &affected, video_tracks)?;
    }
    let split_base = next_id.saturating_add(new_clips.len() as u64);
    let (mut work, consumed) = split_at_boundary(clips, &affected, at, video_tracks, split_base)?;
    // Сдвигаться должны обе стороны связанной пары или ни одна.
    let shifted_ids: Vec<u64> = work
        .iter()
        .filter(|clip| affected.contains(&clip.track) && clip.start >= at - 1e-6)
        .map(|clip| clip.id)
        .collect();
    for id in &shifted_ids {
        let clip = work
            .iter()
            .find(|candidate| candidate.id == *id)
            .cloned()
            .ok_or_else(|| "Клип не найден.".to_owned())?;
        if let Some(partner_id) = partner_must_be_affected(&work, &clip, &affected, video_tracks)? {
            let partner = work
                .iter()
                .find(|candidate| candidate.id == partner_id)
                .ok_or_else(|| "Связанный партнёр не найден.".to_owned())?;
            if partner.start < at - 1e-6 {
                return Err("Вставка сдвинет только одну сторону связанной пары с разными границами и нарушит синхронизацию. Разорвите связь, если вставка нужна только для одной стороны.".into());
            }
        }
    }
    for clip in work
        .iter_mut()
        .filter(|clip| affected.contains(&clip.track) && clip.start >= at - 1e-6)
    {
        clip.start += duration;
    }
    work.extend(new_clips.iter().cloned());
    Ok((work, consumed))
}

/// Overwrite: заменяет диапазон новых клипов на затронутых дорожках без
/// сдвига остального таймлайна. Чистая функция, при ошибке — Err без zmian.
fn overwrite_clips_range(
    clips: &[Clip],
    new_clips: &[Clip],
    video_tracks: usize,
    tracks: &[TrackControl],
    next_id: u64,
) -> Result<(Vec<Clip>, u64), String> {
    let (at, duration, affected) = placement_range(new_clips, video_tracks, tracks)?;
    let end = at + duration;
    let split_base = next_id.saturating_add(new_clips.len() as u64);
    let (work, consumed_first) = split_at_boundary(clips, &affected, at, video_tracks, split_base)?;
    let (mut work, consumed_second) = split_at_boundary(
        &work,
        &affected,
        end,
        video_tracks,
        split_base.saturating_add(consumed_first),
    )?;
    let consumed = consumed_first.saturating_add(consumed_second);
    let inside: Vec<u64> = work
        .iter()
        .filter(|clip| {
            affected.contains(&clip.track) && clip.start >= at - 1e-6 && clip.end() <= end + 1e-6
        })
        .map(|clip| clip.id)
        .collect();
    for id in &inside {
        let clip = work
            .iter()
            .find(|candidate| candidate.id == *id)
            .cloned()
            .ok_or_else(|| "Клип не найден.".to_owned())?;
        if let Some(partner_id) = partner_must_be_affected(&work, &clip, &affected, video_tracks)? {
            if !inside.contains(&partner_id) {
                return Err("Перезапись удалит только одну сторону связанной пары и нарушит синхронизацию. Разорвите связь или измените диапазон.".into());
            }
        }
    }
    work.retain(|clip| !inside.contains(&clip.id));
    work.extend(new_clips.iter().cloned());
    Ok((work, consumed))
}

const ADJACENT_EPS: f64 = 0.001;

fn right_neighbor_clip(clips: &[Clip], clip: &Clip) -> Option<Clip> {
    clips
        .iter()
        .find(|candidate| {
            candidate.track == clip.track
                && candidate.id != clip.id
                && (candidate.start - clip.end()).abs() <= ADJACENT_EPS
        })
        .cloned()
}

fn left_neighbor_clip(clips: &[Clip], clip: &Clip) -> Option<Clip> {
    clips
        .iter()
        .find(|candidate| {
            candidate.track == clip.track
                && candidate.id != clip.id
                && (candidate.end() - clip.start).abs() <= ADJACENT_EPS
        })
        .cloned()
}

fn partner_clip_or_err(
    clips: &[Clip],
    clip: &Clip,
    video_tracks: usize,
) -> Result<Option<Clip>, String> {
    match linked_partner_lookup(clips, clip, video_tracks) {
        PartnerLookup::Ambiguous => Err(ambiguous_link_error(clips, clip, video_tracks)
            .unwrap_or_else(|| "Группа связи повреждена.".into())),
        PartnerLookup::One(partner_id) => Ok(clips
            .iter()
            .find(|candidate| candidate.id == partner_id)
            .cloned()),
        PartnerLookup::None => Ok(None),
    }
}

fn ensure_tracks_unlocked(
    clips: &[Clip],
    clip_ids: &[u64],
    tracks: &[TrackControl],
    video_tracks: usize,
) -> Result<(), String> {
    for id in clip_ids {
        if let Some(clip) = clips.iter().find(|candidate| candidate.id == *id) {
            if track_is_locked(tracks, clip.track) {
                return Err(format!(
                    "Дорожка {} заблокирована: правки запрещены.",
                    track_label(clip.track, video_tracks)
                ));
            }
        }
    }
    Ok(())
}

fn roll_pair_limits(
    clips: &[Clip],
    left_id: u64,
    right_id: u64,
    delta: f64,
    min_duration: f64,
    media_duration: &dyn Fn(u64) -> f64,
) -> Result<(), String> {
    let left = clips
        .iter()
        .find(|clip| clip.id == left_id)
        .ok_or_else(|| "Клип не найден.".to_owned())?;
    let right = clips
        .iter()
        .find(|clip| clip.id == right_id)
        .ok_or_else(|| "Клип не найден.".to_owned())?;
    if left.duration + delta < min_duration - 1e-9 {
        return Err("Roll уменьшит левый клип меньше одного кадра.".into());
    }
    if right.duration - delta < min_duration - 1e-9 {
        return Err("Roll уменьшит правый клип меньше одного кадра.".into());
    }
    if right.source_in + delta * clip_speed_or_one(right.speed) < -1e-6 {
        return Err("Roll: нет исходника (ручки) перед началом правого клипа.".into());
    }
    let left_source_end = left.source_in + (left.duration + delta) * clip_speed_or_one(left.speed);
    if left_source_end > media_duration(left.media_id) + 1e-6 {
        return Err("Roll: нет исходника (ручки) после конца левого клипа.".into());
    }
    Ok(())
}

fn apply_roll_pair(work: &mut [Clip], left_id: u64, right_id: u64, delta: f64) {
    let right_speed = work
        .iter()
        .find(|clip| clip.id == right_id)
        .map(|clip| clip_speed_or_one(clip.speed))
        .unwrap_or(1.0);
    for clip in work.iter_mut() {
        if clip.id == left_id {
            clip.duration += delta;
        }
        if clip.id == right_id {
            clip.start += delta;
            clip.source_in = (clip.source_in + delta * right_speed).max(0.0);
            clip.duration -= delta;
        }
    }
}

/// Roll: двигает стык между левым и правым смежными клипами на delta
/// (квантуется к кадрам). Суммарная длительность и конец правого клипа
/// не меняются. Связанная пара стыков двигается тем же delta или никак.
fn roll_edit_at(
    clips: &[Clip],
    left_id: u64,
    delta_seconds: f64,
    fps: f64,
    media_duration: &dyn Fn(u64) -> f64,
    video_tracks: usize,
    tracks: &[TrackControl],
) -> Result<Vec<Clip>, String> {
    let delta = quantize_frame_time(delta_seconds, fps);
    if delta.abs() < 1e-12 {
        return Ok(clips.to_vec());
    }
    let left = clips
        .iter()
        .find(|clip| clip.id == left_id)
        .cloned()
        .ok_or_else(|| "Клип не найден.".to_owned())?;
    let right = right_neighbor_clip(clips, &left)
        .ok_or_else(|| "Roll: справа нет смежного клипа без зазора.".to_owned())?;
    let left_partner = partner_clip_or_err(clips, &left, video_tracks)?;
    let right_partner = partner_clip_or_err(clips, &right, video_tracks)?;
    let mut pairs: Vec<(u64, u64)> = vec![(left.id, right.id)];
    if left_partner.is_some() || right_partner.is_some() {
        let partner_left = left_partner.ok_or_else(|| {
            "Roll: только одна сторона связанной пары имеет этот стык; пара не изменена.".to_owned()
        })?;
        let partner_right = right_partner.ok_or_else(|| {
            "Roll: только одна сторона связанной пары имеет этот стык; пара не изменена.".to_owned()
        })?;
        match right_neighbor_clip(clips, &partner_left) {
            Some(neighbor) if neighbor.id == partner_right.id => {}
            _ => return Err("Roll: стык связанного партнёра не совпадает со стыком основного клипа; пара не изменена.".into()),
        }
        pairs.push((partner_left.id, partner_right.id));
    }
    let affected: Vec<u64> = pairs
        .iter()
        .flat_map(|(left_id, right_id)| [*left_id, *right_id])
        .collect();
    ensure_tracks_unlocked(clips, &affected, tracks, video_tracks)?;
    let min_duration = frame_duration(fps);
    for (left_id, right_id) in &pairs {
        roll_pair_limits(
            clips,
            *left_id,
            *right_id,
            delta,
            min_duration,
            media_duration,
        )?;
    }
    let mut work = clips.to_vec();
    for (left_id, right_id) in &pairs {
        apply_roll_pair(&mut work, *left_id, *right_id, delta);
    }
    Ok(work)
}

/// Slip: сдвигает исходное окно клипа (и партнёра) на delta по таймлайну,
/// позиция и длительность клипов не меняются; границы источника проверяются.
fn slip_clip_by(
    clips: &[Clip],
    clip_id: u64,
    delta_seconds: f64,
    fps: f64,
    media_duration: &dyn Fn(u64) -> f64,
    video_tracks: usize,
    tracks: &[TrackControl],
) -> Result<Vec<Clip>, String> {
    let delta = quantize_frame_time(delta_seconds, fps);
    if delta.abs() < 1e-12 {
        return Ok(clips.to_vec());
    }
    let clip = clips
        .iter()
        .find(|candidate| candidate.id == clip_id)
        .cloned()
        .ok_or_else(|| "Клип не найден.".to_owned())?;
    let partner = partner_clip_or_err(clips, &clip, video_tracks)?;
    let mut targets = vec![clip];
    if let Some(partner) = partner {
        targets.push(partner);
    }
    let affected: Vec<u64> = targets.iter().map(|clip| clip.id).collect();
    ensure_tracks_unlocked(clips, &affected, tracks, video_tracks)?;
    for target in &targets {
        let speed = clip_speed_or_one(target.speed);
        if target.source_in + delta * speed < -1e-6 {
            return Err("Slip: нет исходника (ручки) перед текущим началом клипа.".into());
        }
        if target.source_in + target.duration * speed + delta * speed
            > media_duration(target.media_id) + 1e-6
        {
            return Err("Slip: нет исходника (ручки) после текущего конца клипа.".into());
        }
    }
    let mut work = clips.to_vec();
    for clip in work.iter_mut().filter(|clip| affected.contains(&clip.id)) {
        clip.source_in = (clip.source_in + delta * clip_speed_or_one(clip.speed)).max(0.0);
    }
    Ok(work)
}

fn slide_triple_limits(
    clips: &[Clip],
    left_id: u64,
    right_id: u64,
    delta: f64,
    min_duration: f64,
    media_duration: &dyn Fn(u64) -> f64,
) -> Result<(), String> {
    let left = clips
        .iter()
        .find(|clip| clip.id == left_id)
        .ok_or_else(|| "Клип не найден.".to_owned())?;
    let right = clips
        .iter()
        .find(|clip| clip.id == right_id)
        .ok_or_else(|| "Клип не найден.".to_owned())?;
    if left.duration + delta < min_duration - 1e-9 {
        return Err("Slide уменьшит левый соседний клип меньше одного кадра.".into());
    }
    if right.duration - delta < min_duration - 1e-9 {
        return Err("Slide уменьшит правый соседний клип меньше одного кадра.".into());
    }
    if right.source_in + delta * clip_speed_or_one(right.speed) < -1e-6 {
        return Err("Slide: нет исходника (ручки) перед началом правого клипа.".into());
    }
    let left_source_end = left.source_in + (left.duration + delta) * clip_speed_or_one(left.speed);
    if left_source_end > media_duration(left.media_id) + 1e-6 {
        return Err("Slide: нет исходника (ручки) после конца левого клипа.".into());
    }
    Ok(())
}

/// Slide: двигает клип на delta, левый соседний клип укорачивается/
/// удлиняется до нового начала, правый — от нового конца; общие начало
/// и конец тройки и суммарная длительность сохраняются, зазоры не рождаются.
fn slide_clip_by(
    clips: &[Clip],
    clip_id: u64,
    delta_seconds: f64,
    fps: f64,
    media_duration: &dyn Fn(u64) -> f64,
    video_tracks: usize,
    tracks: &[TrackControl],
) -> Result<Vec<Clip>, String> {
    let delta = quantize_frame_time(delta_seconds, fps);
    if delta.abs() < 1e-12 {
        return Ok(clips.to_vec());
    }
    let clip = clips
        .iter()
        .find(|candidate| candidate.id == clip_id)
        .cloned()
        .ok_or_else(|| "Клип не найден.".to_owned())?;
    let left = left_neighbor_clip(clips, &clip)
        .ok_or_else(|| "Slide: слева нет смежного клипа без зазора.".to_owned())?;
    let right = right_neighbor_clip(clips, &clip)
        .ok_or_else(|| "Slide: справа нет смежного клипа без зазора.".to_owned())?;
    let mut triples: Vec<(u64, u64, u64)> = vec![(left.id, clip.id, right.id)];
    if let Some(partner) = partner_clip_or_err(clips, &clip, video_tracks)? {
        let partner_left = left_neighbor_clip(clips, &partner).ok_or_else(|| {
            "Slide: у связанного партнёра нет левого смежного клипа; пара не изменена.".to_owned()
        })?;
        let partner_right = right_neighbor_clip(clips, &partner).ok_or_else(|| {
            "Slide: у связанного партнёра нет правого смежного клипа; пара не изменена.".to_owned()
        })?;
        for (primary_neighbor, partner_neighbor) in
            [(&left, &partner_left), (&right, &partner_right)]
        {
            let primary_partner_id = partner_clip_or_err(clips, primary_neighbor, video_tracks)?
                .map(|candidate| candidate.id);
            let partner_partner_id = partner_clip_or_err(clips, partner_neighbor, video_tracks)?
                .map(|candidate| candidate.id);
            if primary_partner_id.is_some() && primary_partner_id != Some(partner_neighbor.id) {
                return Err(
                    "Slide: соседние клипы связанной пары не совпадают; пара не изменена.".into(),
                );
            }
            if partner_partner_id.is_some() && partner_partner_id != Some(primary_neighbor.id) {
                return Err(
                    "Slide: соседние клипы связанной пары не совпадают; пара не изменена.".into(),
                );
            }
        }
        triples.push((partner_left.id, partner.id, partner_right.id));
    }
    let affected: Vec<u64> = triples
        .iter()
        .flat_map(|(left_id, clip_id, right_id)| [*left_id, *clip_id, *right_id])
        .collect();
    ensure_tracks_unlocked(clips, &affected, tracks, video_tracks)?;
    let min_duration = frame_duration(fps);
    for (left_id, _, right_id) in &triples {
        slide_triple_limits(
            clips,
            *left_id,
            *right_id,
            delta,
            min_duration,
            media_duration,
        )?;
    }
    let mut work = clips.to_vec();
    for (left_id, clip_id, right_id) in &triples {
        let right_speed = work
            .iter()
            .find(|clip| clip.id == *right_id)
            .map(|clip| clip_speed_or_one(clip.speed))
            .unwrap_or(1.0);
        for clip in work.iter_mut() {
            if clip.id == *left_id {
                clip.duration += delta;
            }
            if clip.id == *clip_id {
                clip.start += delta;
            }
            if clip.id == *right_id {
                clip.start += delta;
                clip.source_in = (clip.source_in + delta * right_speed).max(0.0);
                clip.duration -= delta;
            }
        }
    }
    Ok(work)
}

struct SplitLinkedOutcome {
    clips: Vec<Clip>,
    right_id: u64,
    consumed_ids: u64,
}

/// Разрезание клипа и его связанного партнёра в один таймлайн-момент.
/// Чистая функция: при неприменимости возвращает None и ничего не меняет
/// (вызывающий код в этом случае клипы не трогает — операция отказывается
/// целиком, половинчатого разрезания не бывает). Левая пара сохраняет
/// общую группу, правые половины получают новую — id правой видео-стороны.
fn split_clip_with_linked(
    clips: &[Clip],
    clip_id: u64,
    at: f64,
    next_id: u64,
    video_tracks: usize,
) -> Option<SplitLinkedOutcome> {
    let index = clips.iter().position(|clip| clip.id == clip_id)?;
    let clip = &clips[index];
    let (left, mut right) = split_clip_at(clip, at, next_id)?;
    let right_id = right.id;
    let counterpart = linked_counterpart(clips, clip, video_tracks).cloned();
    let mut result = clips.to_vec();
    result[index] = left;
    let mut consumed_ids = 1u64;
    match counterpart {
        Some(partner) => {
            let partner_index = clips
                .iter()
                .position(|candidate| candidate.id == partner.id)?;
            let (partner_left, mut partner_right) =
                split_clip_at(&partner, at, next_id.saturating_add(1))?;
            let group = if right.track < video_tracks {
                right.id
            } else {
                partner_right.id
            };
            right.link_group = Some(group);
            partner_right.link_group = Some(group);
            result[partner_index] = partner_left;
            result.push(right);
            result.push(partner_right);
            consumed_ids = 2;
        }
        None => result.push(right),
    }
    Some(SplitLinkedOutcome {
        clips: result,
        right_id,
        consumed_ids,
    })
}

/// Id клипов, удаляемых вместе с выбранным: сам клип и его связанный партнёр.
fn linked_delete_ids(clips: &[Clip], clip: &Clip, video_tracks: usize) -> Vec<u64> {
    let mut ids = vec![clip.id];
    if let Some(partner) = linked_counterpart(clips, clip, video_tracks) {
        ids.push(partner.id);
    }
    ids
}

/// Снапшот клипа в начале drag: партнёр пересчитывается абсолютно от него
/// на каждом движении мыши, без накопления дрейфа.
#[derive(Clone, Copy)]
struct DragSnapshot {
    start: f64,
    source_in: f64,
    duration: f64,
    speed: f64,
    track: usize,
    source_duration: f64,
}

/// Сторона клипа для drag-перемещения: по has_video медиа; если медиа не
/// найдено (висячий media_id), сохраняем текущую сторону клипа вместо
/// молчаливого отнесения аудиоклипа к видео.
fn clip_drag_is_video(
    asset_has_video: Option<bool>,
    current_track: usize,
    video_tracks: usize,
) -> bool {
    asset_has_video.unwrap_or(current_track < video_tracks)
}

/// Кандидат для связанного партнёра при drag-операции над основным клипом.
/// Move: та же дельта позиции по времени (включая snap); дорожка партнёра
/// НЕ меняется от вертикального перемещения основного клипа — дорожки
/// видео и аудио выбираются независимо, синхронизация временная.
/// TrimStart/TrimEnd: те же drag-правила от снапшота партнёра; если кламп
/// партнёра дал другую дельту — None, и вызывающий код отказывает паре
/// целиком (применять половину нельзя).
fn linked_drag_candidate(
    mode: DragMode,
    orig: DragSnapshot,
    candidate: (f64, f64, f64),
    partner_orig: DragSnapshot,
    delta: f64,
) -> Option<(f64, f64, f64, usize)> {
    match mode {
        DragMode::Move => {
            let start = partner_orig.start + (candidate.0 - orig.start);
            Some((
                start,
                partner_orig.source_in,
                partner_orig.duration,
                partner_orig.track,
            ))
        }
        DragMode::TrimStart => {
            let (start, source_in, duration) = drag_trim_start_values(
                partner_orig.start,
                partner_orig.source_in,
                partner_orig.duration,
                partner_orig.speed,
                delta,
            );
            if ((start - partner_orig.start) - (candidate.0 - orig.start)).abs() > 1e-9 {
                return None;
            }
            Some((start, source_in, duration, partner_orig.track))
        }
        DragMode::TrimEnd => {
            let (start, source_in, duration) = drag_trim_end_values(
                partner_orig.start,
                partner_orig.source_in,
                partner_orig.duration,
                partner_orig.speed,
                partner_orig.source_duration,
                delta,
            );
            if ((duration - partner_orig.duration) - (candidate.2 - orig.duration)).abs() > 1e-9 {
                return None;
            }
            Some((start, source_in, duration, partner_orig.track))
        }
        // Roll/Slip/Slide обрабатываются от baseline-снапшота целиком,
        // linked_drag_candidate для них не используется.
        DragMode::Roll | DragMode::Slip | DragMode::Slide => None,
    }
}

/// Позиция/окно клипа для Alt-дублирования: исходная точка оригинала
/// и целевая позиция создаваемой копии.
#[derive(Clone, Debug, PartialEq)]
struct AltDuplicateSpec {
    start: f64,
    track: usize,
    source_in: f64,
    duration: f64,
}

/// Есть ли на дорожке `track` клип, перекрывающий интервал
/// [start, start + duration)? Та же логика, что у `v1_clip_conflicts`,
/// но для любой дорожки.
fn track_placement_conflicts(clips: &[Clip], track: usize, start: f64, duration: f64) -> bool {
    if !start.is_finite() || !duration.is_finite() || start < 0.0 || duration <= 0.0 {
        return true;
    }
    let end = start + duration;
    if !end.is_finite() {
        return true;
    }
    clips
        .iter()
        .filter(|clip| clip.track == track)
        .any(|other| {
            if !other.start.is_finite() || !other.duration.is_finite() || other.duration <= 0.0 {
                return true;
            }
            start < other.end() - 0.001 && end > other.start + 0.001
        })
}

/// Завершение Alt-перетаскивания клипа: оригинал (и связанного партнёра)
/// вернуть на исходные места, а копии со свежими id поставить в
/// candidate-позиции. При конфликте копии не создаются, но оригиналы
/// всё равно возвращаются на исходные места; Err — причина отказа.
/// Возвращает id созданных копий (первый — копия перетаскиваемого клипа).
fn alt_drag_duplicate(
    clips: &mut Vec<Clip>,
    clip_id: u64,
    original: &AltDuplicateSpec,
    candidate: &AltDuplicateSpec,
    partner: Option<(u64, AltDuplicateSpec, AltDuplicateSpec)>,
    next_id: &mut u64,
    video_tracks: usize,
) -> Result<Vec<u64>, String> {
    let Some(source) = clips.iter().find(|clip| clip.id == clip_id).cloned() else {
        return Err("Перетаскиваемый клип не найден — дублирование отменено.".into());
    };
    let partner_source = match &partner {
        Some((partner_id, _, _)) => clips.iter().find(|clip| clip.id == *partner_id).cloned(),
        None => None,
    };
    fn restore(clips: &mut [Clip], id: u64, spec: &AltDuplicateSpec) {
        if let Some(clip) = clips.iter_mut().find(|clip| clip.id == id) {
            clip.start = spec.start;
            clip.track = spec.track;
            clip.source_in = spec.source_in;
            clip.duration = spec.duration;
        }
    }
    restore(clips, clip_id, original);
    if let Some((partner_id, partner_original, _)) = &partner {
        restore(clips, *partner_id, partner_original);
    }
    if track_placement_conflicts(clips, candidate.track, candidate.start, candidate.duration) {
        return Err(
            "Копия перекрывает другой клип на целевой дорожке — клип не продублирован, оригинал остался на месте."
                .into(),
        );
    }
    if let Some((_, _, partner_candidate)) = &partner {
        if track_placement_conflicts(
            clips,
            partner_candidate.track,
            partner_candidate.start,
            partner_candidate.duration,
        ) {
            return Err(
                "Копия связанного партнёра перекрывает другой клип на целевой дорожке — пара не продублирована, оригинал остался на месте."
                    .into(),
            );
        }
    }
    let mut copy = source;
    copy.id = *next_id;
    copy.start = candidate.start;
    copy.track = candidate.track;
    copy.source_in = candidate.source_in;
    copy.duration = candidate.duration;
    let mut partner_copy = partner_source.map(|partner_clip| {
        let (_, _, partner_candidate) = partner.as_ref().expect("partner source implies spec");
        let mut copy = partner_clip;
        copy.id = next_id.saturating_add(1);
        copy.start = partner_candidate.start;
        copy.track = partner_candidate.track;
        copy.source_in = partner_candidate.source_in;
        copy.duration = partner_candidate.duration;
        copy
    });
    let mut ids = vec![copy.id];
    if let Some(partner_clip) = &partner_copy {
        ids.push(partner_clip.id);
    }
    if partner_copy.is_some() {
        // Новая общая группа дублированной пары — id её видео-стороны
        // (как в duplicate_clip).
        let group = if copy.track < video_tracks {
            copy.id
        } else {
            partner_copy
                .as_ref()
                .map(|partner_clip| partner_clip.id)
                .unwrap_or(copy.id)
        };
        copy.link_group = Some(group);
        if let Some(partner_clip) = partner_copy.as_mut() {
            partner_clip.link_group = Some(group);
        }
    } else {
        copy.link_group = None;
    }
    let consumed = ids.len() as u64;
    clips.push(copy);
    if let Some(partner_clip) = partner_copy {
        clips.push(partner_clip);
    }
    *next_id = next_id.saturating_add(consumed);
    Ok(ids)
}

/// Диапазон волны источника, видимый в клипе: source_in..source_in+duration×speed.
fn waveform_clip_uv(clip: &Clip, media_duration: f64) -> (f32, f32) {
    if !media_duration.is_finite() || media_duration <= 0.0 {
        return (0.0, 1.0);
    }
    let speed = clip_speed_or_one(clip.speed);
    let start = (clip.source_in.max(0.0) / media_duration).clamp(0.0, 1.0);
    let end_source = (clip.source_in.max(0.0) + clip.duration.max(0.0) * speed) / media_duration;
    let end = end_source.clamp(start, 1.0);
    (start as f32, end as f32)
}

fn timeline_thumbnail_index(source_at: f64, duration: f64, frame_count: usize) -> usize {
    if frame_count <= 1 || duration <= 0.0 {
        return 0;
    }
    ((source_at.max(0.0) / duration * frame_count as f64).floor() as usize).min(frame_count - 1)
}

fn timeline_thumbnail_bucket(source_at: f64, duration: f64) -> i64 {
    let at = source_at.clamp(0.0, (duration - 0.01).max(0.0));
    (at / TIMELINE_THUMBNAIL_INTERVAL_SECS).floor() as i64
}

/// Бакет hover-scrub миниатюры по доле ширины карточки: возвращает
/// (номер 5-секундного бакета, время под указателем).
fn hover_bucket(fraction: f32, duration: f64) -> (i64, f64) {
    let at = (fraction.clamp(0.0, 1.0) as f64 * duration).clamp(0.0, duration.max(0.0));
    (timeline_thumbnail_bucket(at, duration), at)
}

/// Виртуальный бин медиатеки (формат v6): только список media id своего
/// проекта. Файлы на диске при добавлении/удалении из бина не трогаются.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct MediaBin {
    name: String,
    #[serde(default)]
    media_ids: Vec<u64>,
}

#[derive(Serialize, Deserialize)]
struct ProjectDocument {
    version: u32,
    name: String,
    media: Vec<Media>,
    clips: Vec<Clip>,
    #[serde(default)]
    markers: Vec<TimelineMarker>,
    #[serde(default = "default_video_tracks")]
    video_tracks: usize,
    #[serde(default = "default_audio_tracks")]
    audio_tracks: usize,
    /// Настройки дорожек (формат v5). В v1–v4 поля нет — загружается пусто
    /// и нормализуется вызывающим кодом к числу дорожек.
    #[serde(default)]
    tracks: Vec<TrackControl>,
    /// Использовать готовые прокси в предпросмотре, если они есть в кэше.
    #[serde(default)]
    use_proxies: bool,
    /// Бины медиатеки (формат v6). В v1–v5 поля нет — загружается пусто.
    #[serde(default)]
    bins: Vec<MediaBin>,
    /// Мастер-громкость микса (формат v7). В v1–v6 поля нет — единица.
    #[serde(default = "default_master_volume")]
    master_volume: f64,
    #[serde(default = "default_width")]
    width: u32,
    #[serde(default = "default_height")]
    height: u32,
    #[serde(default = "default_fps")]
    fps: f64,
    playhead: f64,
}

struct ProjectScanCard {
    path: PathBuf,
    name: String,
    width: u32,
    height: u32,
    fps: f64,
    clips: usize,
    modified: String,
    modified_order: u64,
    thumbnail: Option<Vec<u8>>,
    problem: Option<String>,
}

enum AppEvent {
    Files(Vec<PathBuf>),
    ImportMediaFolder(PathBuf),
    FolderMediaFiles(Vec<PathBuf>),
    Probed(PathBuf, Result<Media, String>),
    ThumbnailReady(u64, PathBuf, Result<Vec<Vec<u8>>, String>),
    TimelineThumbnailReady(u64, PathBuf, i64, Result<Vec<u8>, String>),
    WaveformReady(u64, PathBuf, Result<Vec<u8>, String>),
    BrowserScanned(PathBuf, Vec<BrowserEntry>),
    ProjectsScanned(Vec<ProjectScanCard>),
    ProjectLoaded(Result<(ProjectDocument, PathBuf), String>),
    ProjectOpenCancelled,
    MediaRelinked(u64, Option<Result<Media, String>>),
    /// Итог фонового поиска релинка по папке: подключено `found` из
    /// `missing_total` потерянных (0/0 — диалог папки отменён).
    MediaRelinkFolderDone {
        found: usize,
        missing_total: usize,
    },
    ProjectSaved(u64, Result<String, String>),
    ExportPathSelected(Option<PathBuf>),
    ExportStarted,
    ExportFinished(Result<String, String>, Option<PathBuf>),
    LoudnessMeasured(Result<media::LoudnessReport, String>),
    ProxyFinished(u64, Result<PathBuf, String>),
}

enum BackgroundTask {
    Probe(u64, PathBuf),
    CollectMediaFolder(PathBuf),
    Thumbnail(u64, PathBuf, f64),
    TimelineThumbnail(u64, PathBuf, f64, i64),
    Waveform(u64, PathBuf),
    ScanFolder(PathBuf),
    ScanProjects,
    Shutdown,
}

const THUMBNAIL_WIDTH: usize = 160;
const THUMBNAIL_HEIGHT: usize = 90;
const TIMELINE_THUMBNAIL_INTERVAL_SECS: f64 = 5.0;
const MAX_TIMELINE_THUMBNAILS: usize = 180;
const MAX_THUMBNAILS: usize = 180;

#[derive(Clone, Copy)]
enum DragMode {
    Move,
    TrimStart,
    TrimEnd,
    Roll,
    Slip,
    Slide,
}

#[derive(Clone)]
struct DragState {
    clip_id: u64,
    mode: DragMode,
    pointer_x: f32,
    start: f64,
    source_in: f64,
    duration: f64,
    track: usize,
    linked: Option<(u64, DragSnapshot)>,
    baseline: Vec<Clip>,
    roll_left_id: Option<u64>,
}

fn draw_external_drop_overlay(ctx: &egui::Context, editor: bool) {
    let screen = ctx.input(|input| input.screen_rect());
    let painter = ctx.layer_painter(egui::LayerId::new(
        egui::Order::Foreground,
        egui::Id::new("external-drop-overlay"),
    ));
    painter.rect_filled(screen, 0.0, Color32::from_black_alpha(185));
    painter.rect_stroke(
        screen.shrink(20.0),
        18.0,
        Stroke::new(4.0_f32, Color32::from_rgb(64, 230, 172)),
        egui::StrokeKind::Inside,
    );
    let hint = if editor {
        format!(
            "{} Отпустите файлы для импорта; над таймлайном — чтобы вставить клип",
            icons::DOWNLOAD_SIMPLE
        )
    } else {
        format!(
            "{} Перетащите проект, видео или аудио сюда",
            icons::DOWNLOAD_SIMPLE
        )
    };
    painter.text(
        screen.center(),
        Align2::CENTER_CENTER,
        hint.as_str(),
        FontId::proportional(24.0),
        Color32::from_rgb(148, 255, 219),
    );
}

fn default_video_tracks() -> usize {
    1
}
fn default_audio_tracks() -> usize {
    1
}
fn default_master_volume() -> f64 {
    1.0
}

/// Длительность клипа статичного изображения на таймлайне (секунды).
const PHOTO_STILL_DURATION: f64 = 5.0;

/// Разрешение рендера: пресет пользователя или проектное.
fn export_dimensions(preset: Option<(u32, u32)>, project: (u32, u32)) -> (u32, u32) {
    preset.unwrap_or(project)
}

/// Платформенные пресеты экспорта: только реальные параметры рендера —
/// разрешение и профиль кодирования (контейнер всегда MP4, H.264 + AAC).
/// Первое поле — ключ каталога `export.plat_*` (подпись разрешается
/// вызывающим кодом через `t()`), не готовый текст.
/// Индекс выбора 0 означает «нет пресета»: параметры задаются вручную.
const PLATFORM_EXPORT_PRESETS: &[(&str, (u32, u32), media::RenderProfile)] = &[
    (
        "export.plat_youtube_1080",
        (1920, 1080),
        media::RenderProfile::Balanced,
    ),
    (
        "export.plat_youtube_4k",
        (3840, 2160),
        media::RenderProfile::Balanced,
    ),
    (
        "export.plat_vertical",
        (1080, 1920),
        media::RenderProfile::Fast,
    ),
    (
        "export.plat_telegram",
        (1280, 720),
        media::RenderProfile::Fast,
    ),
    (
        "export.plat_square",
        (1080, 1080),
        media::RenderProfile::Fast,
    ),
    ("export.plat_web", (854, 480), media::RenderProfile::Fast),
];

fn platform_export_preset(
    selection: usize,
) -> Option<(&'static str, (u32, u32), media::RenderProfile)> {
    selection
        .checked_sub(1)
        .and_then(|index| PLATFORM_EXPORT_PRESETS.get(index).copied())
}

/// Снимок параметров рендера одного задания очереди экспорта: клипы и
/// медиа заморожены в момент добавления задания в очередь, поэтому
/// правки после постановки в очередь на задание не влияют.
#[derive(Clone)]
struct ExportRequest {
    clips: Vec<Clip>,
    assets: Vec<Media>,
    width: u32,
    height: u32,
    fps: f64,
    video_tracks: usize,
    audio_tracks: usize,
    tracks: Vec<TrackControl>,
    master_volume: f64,
    profile: media::RenderProfile,
    use_vaapi: bool,
}

#[derive(Clone, Debug, PartialEq)]
enum ExportJobStatus {
    Pending,
    Rendering,
    Done,
    Failed(String),
    Canceled,
}

struct ExportQueueItem {
    path: PathBuf,
    label: String,
    status: ExportJobStatus,
    request: ExportRequest,
}

/// Индекс первого ожидающего задания очереди. `pump_export_queue`
/// запускает его после завершения текущего рендера.
fn next_pending_export_job(statuses: &[ExportJobStatus]) -> Option<usize> {
    statuses
        .iter()
        .position(|status| *status == ExportJobStatus::Pending)
}

/// Прошедшее время рендера текстом (без выдуманных ETA).
fn format_export_elapsed(seconds: f64) -> String {
    let total = seconds.max(0.0) as u64;
    if total < 60 {
        format!("{total} с")
    } else {
        format!("{} мин {:02} с", total / 60, total % 60)
    }
}

fn default_width() -> u32 {
    1920
}
fn default_height() -> u32 {
    1080
}
fn default_fps() -> f64 {
    24.0
}

struct KadrixApp {
    events_tx: Sender<AppEvent>,
    events_rx: Receiver<AppEvent>,
    background_tasks: SyncSender<BackgroundTask>,
    wake_context: Arc<Mutex<Option<egui::Context>>>,
    background_shutdown: Arc<AtomicBool>,
    probing_paths: HashSet<PathBuf>,
    pending_thumbnail_ids: HashSet<u64>,
    thumbnail_waiting: VecDeque<(u64, PathBuf, f64)>,
    thumbnail_order: VecDeque<u64>,
    pending_timeline_thumbnail_keys: HashSet<(u64, i64)>,
    failed_timeline_thumbnail_keys: HashSet<(u64, i64)>,
    timeline_thumbnail_waiting: VecDeque<(u64, PathBuf, f64, i64)>,
    timeline_thumbnail_order: VecDeque<(u64, i64)>,
    pending_waveform_ids: HashSet<u64>,
    waveform_waiting: VecDeque<(u64, PathBuf)>,
    browser_scan_in_flight: bool,
    project_scan_in_flight: bool,
    frame_requests: FrameRequestQueue,
    frame_worker_started: bool,
    repaint_context: Option<egui::Context>,
    frame_tx: SyncSender<Frame>,
    frame_rx: Receiver<Frame>,
    source_generation: Arc<AtomicU64>,
    timeline_generation: Arc<AtomicU64>,
    media: Vec<Media>,
    clips: Vec<Clip>,
    markers: Vec<TimelineMarker>,
    selected_media: Option<u64>,
    /// Медиа, ожидающее подтверждения удаления из проекта (`None` — нет запроса).
    pending_media_removal: Option<u64>,
    /// Ширина области таймлайна в px с прошлого кадра (для fit_zoom).
    timeline_view_width: f32,
    selected_clip: Option<u64>,
    /// Правый клип выбранного на таймлайне перехода (стык).
    selected_transition: Option<u64>,
    /// Вид перехода, перетаскиваемый с вкладки «Переходы».
    transition_drag: Option<media::TransitionKind>,
    show_transitions_tab: bool,
    apply_all_confirm: bool,
    source_texture: Option<egui::TextureHandle>,
    timeline_texture: Option<egui::TextureHandle>,
    timeline_rgba: Option<Vec<u8>>,
    /// Режим waveform-скопа на странице «Цвет»: false — яркость,
    /// true — RGB-парад (сохраняется только в сессии).
    waveform_parade: bool,
    source_preview_error: Option<String>,
    timeline_preview_error: Option<String>,
    media_thumbnails: HashMap<u64, Vec<egui::TextureHandle>>,
    timeline_thumbnails: HashMap<(u64, i64), egui::TextureHandle>,
    media_waveforms: HashMap<u64, egui::TextureHandle>,
    browser_path: PathBuf,
    browser_entries: Vec<BrowserEntry>,
    browser_tab: bool,
    material_category: MaterialCategory,
    material_search: String,
    material_sort: MaterialSort,
    media_view: MediaView,
    material_sort_asc: bool,
    material_meta_cache: HashMap<u64, (i64, u64)>,
    bins: Vec<MediaBin>,
    active_bin: Option<usize>,
    bin_row_rects: Vec<(usize, Rect)>,
    renaming_bin: bool,
    rename_bin_text: String,
    pending_delete_bin: bool,
    view_drag: Option<ViewDrag>,
    viewer_zoom: [f32; 2],
    viewer_pan: [Vec2; 2],
    pending_browser_insert: HashMap<PathBuf, f64>,
    pending_drag_path: Option<PathBuf>,
    pending_drop_positions: HashMap<PathBuf, (usize, f64)>,
    timeline_rect: Option<Rect>,
    pending_import_after_open: Vec<PathBuf>,
    missing_media: Vec<(u64, PathBuf)>,
    relinking_media: Option<u64>,
    /// Идёт фоновый поиск потерянных исходников по папке (релинк).
    relink_search_in_flight: bool,
    source_playhead: f64,
    loop_source: bool,
    source_timecode_text: String,
    source_in: f64,
    source_out: f64,
    source_playing: bool,
    source_stop: Option<Arc<AtomicBool>>,
    source_decoder: Arc<Mutex<Option<Child>>>,
    source_tick: Instant,
    next_id: u64,
    status: String,
    workspace: Workspace,
    active_preview: PreviewTarget,
    playing: bool,
    last_tick: Instant,
    shuttle_rate: f64,
    shuttle_tick: Instant,
    playhead: f64,
    loop_playback: bool,
    viewer_timecode_text: String,
    playback_clip_ids: Vec<u64>,
    playback_audio_clip_ids: Vec<u64>,
    playback_audio_volumes: Vec<(u64, u32, u32)>,
    playback_stop: Option<Arc<AtomicBool>>,
    playback_decoder: Arc<Mutex<Option<Child>>>,
    next_playback_decoder: Arc<Mutex<Option<Child>>>,
    next_playback_stop: Option<Arc<AtomicBool>>,
    next_playback_hold: Option<Arc<AtomicBool>>,
    next_segment_boundary: f64,
    next_playback_generation: u64,
    audio_engine: audio_engine::AudioEngine,
    /// Кэш битов «Авто бит» по (media_id, source_in, duration, speed)
    /// в сотых секунды: анализ клипа — только один раз за сессию.
    beat_cache: std::sync::Mutex<std::collections::HashMap<(u64, i64, i64, i64), Vec<f64>>>,
    audio_log: std::collections::VecDeque<String>,
    audio_graph_signature: Vec<(u64, u32, u32)>,
    audio_restart_requested: bool,
    timeline_monitor_px: (u32, u32),
    source_monitor_px: (u32, u32),
    timeline_frame_px: (u32, u32),
    source_frame_px: (u32, u32),
    export_process: Arc<Mutex<Option<Child>>>,
    export_worker: Option<thread::JoinHandle<()>>,
    export_cancel: Arc<AtomicBool>,
    export_progress: Arc<Mutex<f64>>,
    export_preset: Option<(u32, u32)>,
    export_platform_preset: usize,
    use_vaapi: bool,
    vaapi_probe: Arc<Mutex<Option<bool>>>,
    vaapi_probe_started: bool,
    loudness_report: Option<media::LoudnessReport>,
    loudness_measuring: bool,
    session_marker: Option<PathBuf>,
    session_setup_done: bool,
    previous_crash_notice: bool,
    export_started_at: Option<Instant>,
    exporting: bool,
    export_choosing: bool,
    pending_export_path: Option<PathBuf>,
    export_queue: Vec<ExportQueueItem>,
    export_choose_for_queue: bool,
    last_export_path: Option<PathBuf>,
    snapping: bool,
    zoom: f32,
    timeline_offset: f64,
    video_tracks: usize,
    audio_tracks: usize,
    tracks: Vec<TrackControl>,
    edit_mode: EditMode,
    trim_tool: TrimTool,
    use_proxies: bool,
    proxy_worker: Option<(u64, thread::JoinHandle<()>)>,
    proxy_cancel: Arc<AtomicBool>,
    proxy_progress: Arc<Mutex<f64>>,
    proxy_media_id: Option<u64>,
    drag: Option<DragState>,
    timeline_scrubbing: bool,
    media_drag: Option<u64>,
    undo_stack: Vec<(
        Vec<Clip>,
        Vec<TimelineMarker>,
        Option<u64>,
        usize,
        usize,
        Vec<TrackControl>,
        f64,
        Vec<MediaBin>,
        Vec<Media>,
    )>,
    redo_stack: Vec<(
        Vec<Clip>,
        Vec<TimelineMarker>,
        Option<u64>,
        usize,
        usize,
        Vec<TrackControl>,
        f64,
        Vec<MediaBin>,
        Vec<Media>,
    )>,
    master_volume: f64,
    /// Пики метронома страницы «Звук» с собственным затуханием
    /// (движок отдаёт мгновенные пики последнего колбэка).
    meter_peak_l: audio_engine::PeakHoldMeter,
    meter_peak_r: audio_engine::PeakHoldMeter,
    /// Баллистика индивидуальных метров дорожек (индекс дорожки → L, R).
    track_meters:
        std::collections::HashMap<i32, (audio_engine::PeakHoldMeter, audio_engine::PeakHoldMeter)>,
    last_coalesced_edit: Option<Instant>,
    project_name: String,
    screen: AppScreen,
    active_project_path: Option<PathBuf>,
    last_autosave: Instant,
    saving_project: bool,
    project_save_worker: Option<(u64, thread::JoinHandle<()>)>,
    project_save_queued: bool,
    next_project_save_id: u64,
    completed_project_save_id: u64,
    project_dirty: bool,
    width: u32,
    height: u32,
    fps: f64,
    render_profile: media::RenderProfile,
    project_cards: Vec<ProjectCard>,
    projects_loaded: bool,
    project_search: String,
    project_sort: ProjectSort,
    create_project_open: bool,
    create_project_name: String,
    create_preset: usize,
    create_width: u32,
    create_height: u32,
    /// Переопределение частоты экспорта (None — как в проекте).
    export_fps_override: Option<f64>,
    /// Кэш найденных системных шрифтов для выбора шрифта титра.
    title_fonts_cache: Option<Vec<media::TitleFont>>,
    create_fps: f64,
    rename_project: Option<PathBuf>,
    rename_value: String,
    delete_project: Option<PathBuf>,
    project_load_error: Option<String>,
    project_open_in_flight: bool,
    editor_settings: user_settings::EditorSettings,
    dock_state: Option<DockState<EditorDockTab>>,
    settings_window_open: bool,
    show_command_palette: bool,
    show_history_panel: bool,
    command_palette_query: String,
    command_palette_index: usize,
    command_palette_focus: bool,
    shortcut_query: String,
    shortcut_capture: Option<(String, Option<usize>)>,
    shortcut_message: String,
    shortcut_preset_name: String,
    editor_settings_dirty: bool,
    last_settings_save: Instant,
}

struct EditorDockTabViewer<'a> {
    app: &'a mut KadrixApp,
}

impl TabViewer for EditorDockTabViewer<'_> {
    type Tab = EditorDockTab;

    fn title(&mut self, tab: &mut Self::Tab) -> egui::WidgetText {
        match tab {
            EditorDockTab::Media => "Медиатека".into(),
            EditorDockTab::Viewer => "Монитор".into(),
            EditorDockTab::Timeline => "Таймлайн".into(),
            EditorDockTab::Inspector => "Инспектор".into(),
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, tab: &mut Self::Tab) {
        match tab {
            EditorDockTab::Media => self.app.draw_media_panel_ui(ui),
            EditorDockTab::Viewer => self.app.draw_viewer_panel_ui(ui),
            EditorDockTab::Timeline => self.app.draw_timeline_panel_ui(ui),
            EditorDockTab::Inspector => {
                egui::ScrollArea::vertical()
                    .id_salt("inspector_scroll")
                    .show(ui, |ui| self.app.draw_inspector_ui(ui));
            }
        }
    }

    fn closeable(&mut self, tab: &mut Self::Tab) -> bool {
        matches!(tab, EditorDockTab::Media | EditorDockTab::Inspector)
    }

    fn on_close(&mut self, tab: &mut Self::Tab) -> bool {
        match tab {
            EditorDockTab::Media => self.app.editor_settings.show_media_panel = false,
            EditorDockTab::Inspector => self.app.editor_settings.show_inspector = false,
            _ => return false,
        }
        self.app.mark_editor_settings_changed();
        true
    }
}

impl Default for KadrixApp {
    fn default() -> Self {
        let (events_tx, events_rx) = mpsc::channel();
        let (background_tasks, background_rx) = mpsc::sync_channel(64);
        let wake_context = Arc::new(Mutex::new(None::<egui::Context>));
        let background_shutdown = Arc::new(AtomicBool::new(false));
        let worker_events = events_tx.clone();
        let worker_wake = wake_context.clone();
        let worker_shutdown = background_shutdown.clone();
        let _ = thread::Builder::new()
            .name("kadrix-media-worker".into())
            .spawn(move || {
                while !worker_shutdown.load(Ordering::Acquire) {
                    let task = match background_rx.recv() {
                        Ok(task) => task,
                        Err(_) => break,
                    };
                    if worker_shutdown.load(Ordering::Acquire) {
                        break;
                    }
                    let event = match task {
                        BackgroundTask::Probe(id, path) => {
                            AppEvent::Probed(path.clone(), media::probe(id, path))
                        }
                        BackgroundTask::CollectMediaFolder(path) => {
                            AppEvent::FolderMediaFiles(collect_media_files(&path, 64))
                        }
                        BackgroundTask::Thumbnail(id, path, duration) => {
                            let at = if duration > 0.01 {
                                (duration * 0.08).min(duration - 0.01)
                            } else {
                                0.0
                            };
                            let result = media::decode_frame(&path, at).and_then(|rgba| {
                                let image = image::RgbaImage::from_raw(
                                    FRAME_WIDTH as u32,
                                    FRAME_HEIGHT as u32,
                                    rgba,
                                )
                                .ok_or_else(|| "неверный размер кадра обложки".to_owned())?;
                                Ok(vec![image::imageops::thumbnail(
                                    &image,
                                    THUMBNAIL_WIDTH as u32,
                                    THUMBNAIL_HEIGHT as u32,
                                )
                                .into_raw()])
                            });
                            AppEvent::ThumbnailReady(id, path, result)
                        }
                        BackgroundTask::TimelineThumbnail(id, path, duration, bucket) => {
                            let at = (bucket as f64 * TIMELINE_THUMBNAIL_INTERVAL_SECS
                                + TIMELINE_THUMBNAIL_INTERVAL_SECS * 0.5)
                                .min((duration - 0.01).max(0.0));
                            let result = media::decode_frame(&path, at).and_then(|rgba| {
                                let image = image::RgbaImage::from_raw(
                                    FRAME_WIDTH as u32,
                                    FRAME_HEIGHT as u32,
                                    rgba,
                                )
                                .ok_or_else(|| "неверный размер кадра таймлайна".to_owned())?;
                                Ok(image::imageops::thumbnail(
                                    &image,
                                    THUMBNAIL_WIDTH as u32,
                                    THUMBNAIL_HEIGHT as u32,
                                )
                                .into_raw())
                            });
                            AppEvent::TimelineThumbnailReady(id, path, bucket, result)
                        }
                        BackgroundTask::Waveform(id, path) => {
                            AppEvent::WaveformReady(id, path.clone(), media::decode_waveform(&path))
                        }
                        BackgroundTask::ScanFolder(path) => {
                            AppEvent::BrowserScanned(path.clone(), scan_folder(&path))
                        }
                        BackgroundTask::ScanProjects => {
                            AppEvent::ProjectsScanned(scan_project_cards())
                        }
                        BackgroundTask::Shutdown => break,
                    };
                    if worker_events.send(event).is_err() {
                        break;
                    }
                    if let Ok(context) = worker_wake.lock() {
                        if let Some(context) = context.as_ref() {
                            context.request_repaint();
                        }
                    }
                }
            });
        let frame_requests = FrameRequestQueue::new();
        let (frame_tx, frame_rx) = mpsc::sync_channel(2);
        let source_generation = Arc::new(AtomicU64::new(0));
        let timeline_generation = Arc::new(AtomicU64::new(0));
        let browser_path = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_default();
        let browser_entries = Vec::new();
        let (editor_settings, settings_status) =
            match user_settings::load(&user_settings::settings_path()) {
                Ok(settings) => (settings, None),
                Err(error) => (user_settings::EditorSettings::default(), Some(error)),
            };
        let default_project_name = i18n::tr(
            i18n::Lang::from_code(&editor_settings.language),
            "proj.default_name",
        )
        .to_owned();
        let initial_workspace = Workspace::from_settings_key(&editor_settings.active_workspace);
        let mut dock_state = editor_settings
            .dock_layout_json
            .as_deref()
            .and_then(|layout| serde_json::from_str::<DockState<EditorDockTab>>(layout).ok())
            .unwrap_or_else(|| {
                default_editor_dock_state(&editor_settings, Vec2::new(1920.0, 1080.0))
            });
        set_dock_tab_visible(
            &mut dock_state,
            EditorDockTab::Media,
            editor_settings.show_media_panel,
        );
        set_dock_tab_visible(
            &mut dock_state,
            EditorDockTab::Inspector,
            editor_settings.show_inspector,
        );
        let _ = background_tasks.try_send(BackgroundTask::ScanFolder(browser_path.clone()));
        Self {
            events_tx,
            events_rx,
            background_tasks,
            wake_context,
            background_shutdown,
            probing_paths: HashSet::new(),
            pending_thumbnail_ids: HashSet::new(),
            thumbnail_waiting: VecDeque::new(),
            thumbnail_order: VecDeque::new(),
            pending_timeline_thumbnail_keys: HashSet::new(),
            failed_timeline_thumbnail_keys: HashSet::new(),
            timeline_thumbnail_waiting: VecDeque::new(),
            timeline_thumbnail_order: VecDeque::new(),
            pending_waveform_ids: HashSet::new(),
            waveform_waiting: VecDeque::new(),
            browser_scan_in_flight: true,
            project_scan_in_flight: false,
            frame_requests,
            frame_worker_started: false,
            repaint_context: None,
            frame_tx,
            frame_rx,
            source_generation,
            timeline_generation,
            media: Vec::new(),
            clips: Vec::new(),
            markers: Vec::new(),
            selected_media: None,
            pending_media_removal: None,
            timeline_view_width: 0.0,
            selected_clip: None,
            selected_transition: None,
            transition_drag: None,
            show_transitions_tab: false,
            apply_all_confirm: false,
            source_texture: None,
            timeline_texture: None,
            timeline_rgba: None,
            waveform_parade: false,
            source_preview_error: None,
            timeline_preview_error: None,
            media_thumbnails: HashMap::new(),
            timeline_thumbnails: HashMap::new(),
            media_waveforms: HashMap::new(),
            browser_path,
            browser_entries,
            browser_tab: false,
            material_category: MaterialCategory::Video,
            material_search: String::new(),
            material_sort: MaterialSort::Name,
            media_view: MediaView::List,
            material_sort_asc: true,
            material_meta_cache: HashMap::new(),
            bins: Vec::new(),
            active_bin: None,
            bin_row_rects: Vec::new(),
            renaming_bin: false,
            rename_bin_text: String::new(),
            pending_delete_bin: false,
            view_drag: None,
            viewer_zoom: [1.0, 1.0],
            viewer_pan: [Vec2::ZERO, Vec2::ZERO],
            pending_browser_insert: HashMap::new(),
            pending_drag_path: None,
            pending_drop_positions: HashMap::new(),
            timeline_rect: None,
            pending_import_after_open: Vec::new(),
            missing_media: Vec::new(),
            relinking_media: None,
            relink_search_in_flight: false,
            source_playhead: 0.0,
            loop_source: false,
            source_timecode_text: String::new(),
            source_in: 0.0,
            source_out: 0.0,
            source_playing: false,
            source_stop: None,
            source_decoder: Arc::new(Mutex::new(None)),
            source_tick: Instant::now(),
            next_id: 1,
            status: settings_status.unwrap_or_else(|| {
                "Импортируйте видео или аудио из папки либо перетащите файл в окно.".into()
            }),
            workspace: initial_workspace,
            active_preview: PreviewTarget::Timeline,
            playing: false,
            last_tick: Instant::now(),
            shuttle_rate: 0.0,
            shuttle_tick: Instant::now(),
            playhead: 0.0,
            loop_playback: false,
            viewer_timecode_text: String::new(),
            playback_clip_ids: Vec::new(),
            playback_audio_clip_ids: Vec::new(),
            playback_audio_volumes: Vec::new(),
            playback_stop: None,
            playback_decoder: Arc::new(Mutex::new(None)),
            next_playback_decoder: Arc::new(Mutex::new(None)),
            next_playback_stop: None,
            next_playback_hold: None,
            next_segment_boundary: 0.0,
            next_playback_generation: 0,
            audio_engine: audio_engine::AudioEngine::new(),
            beat_cache: std::sync::Mutex::new(std::collections::HashMap::new()),
            audio_log: std::collections::VecDeque::new(),
            audio_graph_signature: Vec::new(),
            audio_restart_requested: false,
            timeline_monitor_px: (0, 0),
            source_monitor_px: (0, 0),
            timeline_frame_px: (FRAME_WIDTH as u32, FRAME_HEIGHT as u32),
            source_frame_px: (FRAME_WIDTH as u32, FRAME_HEIGHT as u32),
            export_process: Arc::new(Mutex::new(None)),
            export_worker: None,
            export_cancel: Arc::new(AtomicBool::new(false)),
            export_progress: Arc::new(Mutex::new(0.0)),
            export_preset: None,
            export_platform_preset: 0,
            use_vaapi: false,
            vaapi_probe: Arc::new(Mutex::new(None)),
            vaapi_probe_started: false,
            loudness_report: None,
            loudness_measuring: false,
            session_marker: None,
            session_setup_done: false,
            previous_crash_notice: false,
            export_started_at: None,
            exporting: false,
            export_choosing: false,
            pending_export_path: None,
            export_queue: Vec::new(),
            export_choose_for_queue: false,
            last_export_path: None,
            snapping: true,
            zoom: 1.0,
            timeline_offset: 0.0,
            video_tracks: 1,
            audio_tracks: 1,
            tracks: vec![TrackControl::default(), TrackControl::default()],
            edit_mode: EditMode::Overwrite,
            trim_tool: TrimTool::Selection,
            use_proxies: false,
            master_volume: 1.0,
            meter_peak_l: audio_engine::PeakHoldMeter::default(),
            meter_peak_r: audio_engine::PeakHoldMeter::default(),
            track_meters: std::collections::HashMap::new(),
            proxy_worker: None,
            proxy_cancel: Arc::new(AtomicBool::new(false)),
            proxy_progress: Arc::new(Mutex::new(0.0)),
            proxy_media_id: None,
            drag: None,
            timeline_scrubbing: false,
            media_drag: None,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            last_coalesced_edit: None,
            project_name: default_project_name.clone(),
            screen: AppScreen::Projects,
            active_project_path: None,
            last_autosave: Instant::now(),
            saving_project: false,
            project_save_worker: None,
            project_save_queued: false,
            next_project_save_id: 0,
            completed_project_save_id: 0,
            project_dirty: false,
            width: 1920,
            height: 1080,
            fps: 24.0,
            render_profile: media::RenderProfile::Fast,
            project_cards: Vec::new(),
            projects_loaded: false,
            project_search: String::new(),
            project_sort: ProjectSort::Date,
            create_project_open: false,
            create_project_name: default_project_name,
            create_preset: 0,
            create_width: 1920,
            create_height: 1080,
            create_fps: 24.0,
            export_fps_override: None,
            title_fonts_cache: None,
            rename_project: None,
            rename_value: String::new(),
            delete_project: None,
            project_load_error: None,
            project_open_in_flight: false,
            editor_settings,
            dock_state: Some(dock_state),
            settings_window_open: false,
            show_command_palette: false,
            show_history_panel: false,
            command_palette_query: String::new(),
            command_palette_index: 0,
            command_palette_focus: false,
            shortcut_query: String::new(),
            shortcut_capture: None,
            shortcut_message: String::new(),
            shortcut_preset_name: String::new(),
            editor_settings_dirty: false,
            last_settings_save: Instant::now(),
        }
    }
}

fn shortcut_key(name: &str) -> Option<egui::Key> {
    use egui::Key;
    Some(match name {
        "Space" => Key::Space,
        "ArrowLeft" => Key::ArrowLeft,
        "ArrowRight" => Key::ArrowRight,
        "ArrowUp" => Key::ArrowUp,
        "ArrowDown" => Key::ArrowDown,
        "Home" => Key::Home,
        "End" => Key::End,
        "Delete" => Key::Delete,
        "Backspace" => Key::Backspace,
        "Plus" => Key::Plus,
        "Minus" => Key::Minus,
        "Equals" => Key::Equals,
        "F1" => Key::F1,
        "F2" => Key::F2,
        "F3" => Key::F3,
        "F4" => Key::F4,
        "F5" => Key::F5,
        "F6" => Key::F6,
        "F7" => Key::F7,
        "F8" => Key::F8,
        "F9" => Key::F9,
        "F10" => Key::F10,
        "F11" => Key::F11,
        "F12" => Key::F12,
        "A" => Key::A,
        "B" => Key::B,
        "C" => Key::C,
        "D" => Key::D,
        "E" => Key::E,
        "F" => Key::F,
        "G" => Key::G,
        "H" => Key::H,
        "I" => Key::I,
        "J" => Key::J,
        "K" => Key::K,
        "L" => Key::L,
        "M" => Key::M,
        "N" => Key::N,
        "O" => Key::O,
        "P" => Key::P,
        "Q" => Key::Q,
        "R" => Key::R,
        "S" => Key::S,
        "T" => Key::T,
        "U" => Key::U,
        "V" => Key::V,
        "W" => Key::W,
        "X" => Key::X,
        "Y" => Key::Y,
        "Z" => Key::Z,
        _ => return None,
    })
}

impl eframe::App for KadrixApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        ctx.set_zoom_factor(self.editor_settings.ui_scale.clamp(0.8, 2.0));
        self.repaint_context = Some(ctx.clone());
        if let Ok(mut wake) = self.wake_context.lock() {
            *wake = Some(ctx.clone());
        }
        if !self.frame_worker_started {
            let repaint = ctx.clone();
            let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(move || repaint.request_repaint());
            media::start_frame_worker(
                self.frame_requests.clone(),
                self.frame_tx.clone(),
                self.source_generation.clone(),
                self.timeline_generation.clone(),
                wake,
            );
            self.frame_worker_started = true;
        }
        self.receive_events(ctx);
        self.capture_shortcut_if_requested(ctx);
        self.flush_editor_settings_if_due(ctx);
        if self.project_open_in_flight {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.vertical_centered(|ui| {
                    ui.add_space(ui.available_height() * 0.42);
                    ui.spinner();
                    ui.label("Открываем проект…");
                });
            });
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
            return;
        }
        let dropped_files = ctx.input(|input| input.raw.dropped_files.clone());
        let dropped: Vec<PathBuf> = dropped_files
            .into_iter()
            .take(64)
            .filter_map(|file| {
                if let Some(path) = file.path {
                    return Some(path);
                }
                file.bytes
                    .map(|bytes| save_dropped_bytes(file.name, &bytes))
            })
            .collect();
        if !dropped.is_empty() {
            if self.screen == AppScreen::Projects {
                let projects: Vec<PathBuf> = dropped
                    .iter()
                    .filter(|path| looks_like_project_file(path))
                    .cloned()
                    .collect();
                let media_files: Vec<PathBuf> = dropped
                    .iter()
                    .filter(|path| !looks_like_project_file(path))
                    .cloned()
                    .collect();
                if projects.len() == 1 {
                    self.pending_import_after_open = media_files;
                    self.open_project_path(projects[0].clone());
                } else if projects.is_empty() {
                    if !media_files.is_empty() {
                        self.begin_quick_project();
                        self.probe_paths(media_files);
                    }
                } else {
                    self.status = "Перетащите один файл проекта за раз.".into();
                }
            } else {
                if let Some(target) = ctx
                    .input(|input| {
                        input
                            .pointer
                            .hover_pos()
                            .or_else(|| input.pointer.interact_pos())
                    })
                    .and_then(|point| self.timeline_drop_target(point))
                {
                    for path in dropped.iter().filter(|path| is_media_path(path)) {
                        self.pending_drop_positions.insert(path.clone(), target);
                    }
                }
                self.probe_paths(dropped);
            }
        }
        let paste = ctx.input(|input| {
            input.key_pressed(egui::Key::V)
                && (input.modifiers.ctrl || input.modifiers.command)
                && !ctx.wants_keyboard_input()
        });
        if paste && self.screen == AppScreen::Editor {
            let paths = clipboard_media_paths();
            if !paths.is_empty() {
                self.probe_paths(paths);
            }
        }
        if !self.session_setup_done {
            self.session_setup_done = true;
            if let Some(dir) = app_cache_dir() {
                let _ = std::fs::create_dir_all(&dir);
                let stale = stale_session_markers(&dir, std::process::id());
                if !stale.is_empty() {
                    self.previous_crash_notice = true;
                    for marker in stale {
                        let _ = std::fs::remove_file(marker);
                    }
                }
                let marker = session_marker_path(&dir, std::process::id());
                if std::fs::write(&marker, b"").is_ok() {
                    self.session_marker = Some(marker);
                }
            }
        }
        self.draw_crash_recovery_notice(ctx);
        if self.screen == AppScreen::Editor
            && self.active_project_path.is_some()
            && self.project_dirty
            && !self.saving_project
            && self.last_autosave.elapsed() >= std::time::Duration::from_secs(60)
        {
            self.save_project();
        }
        if self.screen == AppScreen::Projects {
            self.draw_project_home(ctx);
            self.draw_export_overwrite_dialog(ctx);
            if ctx.input(|input| !input.raw.hovered_files.is_empty()) {
                draw_external_drop_overlay(ctx, false);
            }
            if self.create_project_open
                || self.rename_project.is_some()
                || self.delete_project.is_some()
            {
                ctx.request_repaint_after(std::time::Duration::from_millis(100));
            }
            return;
        }
        self.handle_shortcuts(ctx);
        self.draw_command_palette(ctx);
        self.draw_history_panel(ctx);
        self.draw_pending_media_removal(ctx);
        if self.shuttle_rate != 0.0 {
            self.advance_shuttle();
        } else {
            self.advance_playback();
            self.advance_source_playback();
        }
        self.draw_menu_bar(ctx);
        self.draw_editor_settings(ctx);
        self.draw_editor_dock(ctx);
        self.draw_export_overwrite_dialog(ctx);
        self.draw_missing_media_dialog(ctx);
        if ctx.input(|input| !input.raw.hovered_files.is_empty()) {
            draw_external_drop_overlay(ctx, true);
        }
        let workspace_key = self.workspace.settings_key();
        if self.editor_settings.active_workspace.as_str() != workspace_key {
            self.editor_settings.active_workspace = workspace_key.into();
            self.mark_editor_settings_changed();
        }
        if self.playing || self.source_playing || self.exporting || self.proxy_worker.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(33));
        } else if self.screen == AppScreen::Editor
            && self.active_project_path.is_some()
            && self.project_dirty
            && !self.saving_project
        {
            let remaining =
                std::time::Duration::from_secs(60).saturating_sub(self.last_autosave.elapsed());
            ctx.request_repaint_after(remaining.max(std::time::Duration::from_millis(250)));
        }
    }
}

impl Drop for KadrixApp {
    fn drop(&mut self) {
        if let Some(marker) = &self.session_marker {
            let _ = std::fs::remove_file(marker);
        }
        if self.editor_settings_dirty {
            let _ = user_settings::save(&user_settings::settings_path(), &self.editor_settings);
        }
        self.flush_project_save();
        self.stop_playback();
        self.stop_source_playback();
        self.frame_requests.close();
        self.export_cancel.store(true, Ordering::Release);
        self.proxy_cancel.store(true, Ordering::Release);
        self.background_shutdown.store(true, Ordering::Release);
        let _ = self.background_tasks.try_send(BackgroundTask::Shutdown);
        if let Ok(mut process) = self.export_process.lock() {
            if let Some(mut child) = process.take() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
        if let Some(worker) = self.export_worker.take() {
            let _ = worker.join();
        }
        if let Ok(mut wake) = self.wake_context.lock() {
            *wake = None;
        }
    }
}

/// Позиция в исходнике для кадра предпросмотра. Seek за пределы файла
/// (метаданные длительности округлены, клип может быть подрезан по границе
/// медиа) даёт пустой кадр, поэтому результат зажимается к концу медиа.
fn preview_source_at(clip: &Clip, media_duration: f64, playhead: f64) -> f64 {
    let at = clip.source_in + (playhead - clip.start) * clip.speed;
    if media_duration > 0.05 {
        at.min(media_duration - 0.04).max(0.0)
    } else {
        at.max(0.0)
    }
}

/// Чёрный кадр объяснён fade-in из чёрного: в начальной точке перехода
/// gain равен нулю — картинка закономерно чёрная, это не ошибка декодера.

/// Нейтральная цветокоррекция клипа: картинка не изменяется.
fn clip_grade_is_neutral(clip: &Clip) -> bool {
    clip.brightness == 0.0
        && clip.contrast == 1.0
        && clip.saturation == 1.0
        && clip.lift == [0.0; 3]
        && clip.gamma == [0.0; 3]
        && clip.gain == [0.0; 3]
}

/// Сброс коррекции клипа к нейтральной (пресет эффекта не трогает).
fn reset_clip_grade(clip: &mut Clip) {
    clip.brightness = 0.0;
    clip.contrast = 1.0;
    clip.saturation = 1.0;
    clip.lift = [0.0; 3];
    clip.gamma = [0.0; 3];
    clip.gain = [0.0; 3];
}

/// Каталог команд палитры (Ctrl+K): (заголовок, ключевые слова поиска,
/// id действия). Каждое действие выполняется существующим методом —
/// см. `run_command`; фейковых пунктов здесь нет.
fn command_catalog(lang: i18n::Lang) -> Vec<(&'static str, &'static str, &'static str)> {
    vec![
        (
            i18n::tr(lang, "pal.cmd_play_pause"),
            "play pause пробел space",
            "play_pause",
        ),
        (
            i18n::tr(lang, "pal.cmd_shuttle_stop"),
            "stop стоп шаттл shuttle",
            "shuttle_stop",
        ),
        (
            i18n::tr(lang, "pal.cmd_save_project"),
            "save ctrl s сохранить",
            "save_project",
        ),
        (
            i18n::tr(lang, "pal.cmd_open_project"),
            "open открыть проект",
            "open_project",
        ),
        (
            i18n::tr(lang, "pal.cmd_import_media"),
            "import media файлы добавить",
            "import_media",
        ),
        (
            i18n::tr(lang, "pal.cmd_import_folder"),
            "import folder папка",
            "import_folder",
        ),
        (i18n::tr(lang, "pal.cmd_undo"), "undo ctrl z назад", "undo"),
        (i18n::tr(lang, "pal.cmd_redo"), "redo ctrl y вперёд", "redo"),
        (
            i18n::tr(lang, "pal.cmd_history_panel"),
            "history история undo правки",
            "history_panel",
        ),
        (
            i18n::tr(lang, "pal.cmd_split"),
            "split s разрезать",
            "split",
        ),
        (
            i18n::tr(lang, "pal.cmd_delete"),
            "delete del backspace удалить",
            "delete",
        ),
        (
            i18n::tr(lang, "pal.cmd_ripple_delete"),
            "ripple сдвиг удалить",
            "ripple_delete",
        ),
        (
            i18n::tr(lang, "pal.cmd_duplicate"),
            "duplicate copy дублировать",
            "duplicate",
        ),
        (
            i18n::tr(lang, "pal.cmd_marker"),
            "marker m маркер",
            "marker",
        ),
        (
            i18n::tr(lang, "pal.cmd_timeline_start"),
            "home начало старт timeline",
            "timeline_start",
        ),
        (
            i18n::tr(lang, "pal.cmd_timeline_end"),
            "end конец timeline",
            "timeline_end",
        ),
        (
            i18n::tr(lang, "pal.cmd_frame_back"),
            "frame назад влево",
            "frame_back",
        ),
        (
            i18n::tr(lang, "pal.cmd_frame_forward"),
            "frame вперёд вправо",
            "frame_forward",
        ),
        (
            i18n::tr(lang, "pal.cmd_zoom_in"),
            "zoom масштаб плюс приблизить",
            "zoom_in",
        ),
        (
            i18n::tr(lang, "pal.cmd_zoom_out"),
            "zoom масштаб минус отдалить",
            "zoom_out",
        ),
        (
            i18n::tr(lang, "pal.cmd_fit_timeline"),
            "fit вписать масштаб",
            "fit_timeline",
        ),
        (
            i18n::tr(lang, "pal.cmd_snap"),
            "snap прилипание магнит",
            "snap",
        ),
        (
            i18n::tr(lang, "pal.cmd_safe_zones"),
            "safe зоны кадра",
            "safe_zones",
        ),
        (
            i18n::tr(lang, "pal.cmd_ws_montage"),
            "workspace монтаж edit страница",
            "ws_montage",
        ),
        (
            i18n::tr(lang, "pal.cmd_ws_color"),
            "workspace color цвет страница",
            "ws_color",
        ),
        (
            i18n::tr(lang, "pal.cmd_ws_sound"),
            "workspace sound звук страница",
            "ws_sound",
        ),
        (
            i18n::tr(lang, "pal.cmd_ws_export"),
            "workspace export экспорт страница",
            "ws_export",
        ),
        (
            i18n::tr(lang, "pal.cmd_export_queue"),
            "export очередь рендер mp4",
            "export_queue",
        ),
        (
            i18n::tr(lang, "pal.cmd_mark_in"),
            "mark in источник вход",
            "mark_in",
        ),
        (
            i18n::tr(lang, "pal.cmd_mark_out"),
            "mark out источник выход",
            "mark_out",
        ),
        (
            i18n::tr(lang, "pal.cmd_tool_selection"),
            "tool selection выбор v",
            "tool_selection",
        ),
        (
            i18n::tr(lang, "pal.cmd_tool_roll"),
            "tool roll ролл n",
            "tool_roll",
        ),
        (
            i18n::tr(lang, "pal.cmd_tool_slip"),
            "tool slip слип y",
            "tool_slip",
        ),
        (
            i18n::tr(lang, "pal.cmd_tool_slide"),
            "tool slide слайд u",
            "tool_slide",
        ),
        (
            i18n::tr(lang, "pal.cmd_tool_hand"),
            "tool hand рука h",
            "tool_hand",
        ),
        (
            i18n::tr(lang, "pal.cmd_tool_zoom"),
            "tool zoom лупа z",
            "tool_zoom",
        ),
        (
            i18n::tr(lang, "pal.cmd_edit_insert"),
            "edit insert режим вставка",
            "edit_insert",
        ),
        (
            i18n::tr(lang, "pal.cmd_edit_overwrite"),
            "edit overwrite режим перезапись",
            "edit_overwrite",
        ),
    ]
}

/// Индексы команд палитры под запрос: подстрока без регистра по
/// заголовку или ключевым словам; запрос обрезается, пустой — все.
fn filter_command_indices(commands: &[(&str, &str, &str)], query: &str) -> Vec<usize> {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return (0..commands.len()).collect();
    }
    commands
        .iter()
        .enumerate()
        .filter(|(_, (title, keywords, _))| {
            title.to_lowercase().contains(&query) || keywords.to_lowercase().contains(&query)
        })
        .map(|(index, _)| index)
        .collect()
}

impl KadrixApp {
    fn receive_events(&mut self, ctx: &egui::Context) {
        while let Ok(event) = self.events_rx.try_recv() {
            match event {
                AppEvent::Files(paths) => self.probe_paths(paths),
                AppEvent::ImportMediaFolder(path) => match self
                    .background_tasks
                    .try_send(BackgroundTask::CollectMediaFolder(path))
                {
                    Ok(()) => self.status = "Сканируем папку материалов в фоне…".into(),
                    Err(_) => {
                        self.status =
                            "Очередь занята. Дождитесь завершения текущего анализа.".into()
                    }
                },
                AppEvent::FolderMediaFiles(paths) => {
                    if paths.is_empty() {
                        self.status =
                            "В папке не найдено поддерживаемых видео- или аудиофайлов.".into();
                    } else {
                        self.status = format!("Найдено файлов для импорта: {} (за один проход — до 64). Исходники не перемещаются.", paths.len());
                        self.probe_paths(paths);
                    }
                }
                AppEvent::Probed(path, result) => {
                    self.probing_paths.remove(&path);
                    match result {
                        Ok(asset) => {
                            let path = asset.path.clone();
                            let duration = asset.duration;
                            let has_video = asset.has_video;
                            let has_audio = asset.has_audio;
                            let id = asset.id;
                            self.selected_media = Some(id);
                            self.active_preview = PreviewTarget::Source;
                            self.status = format!(
                                "Импортировано в медиатеку: {} · {:.1} сек",
                                asset.name(),
                                duration
                            );
                            self.media.push(asset);
                            self.project_dirty = true;
                            if has_audio {
                                self.request_waveform(id, path.clone());
                            }
                            if has_video {
                                let path = path.clone();
                                self.request_frame(PreviewTarget::Source, path.clone(), 0.0, None);
                                self.request_thumbnail(id, path, duration);
                            } else {
                                self.source_texture = None;
                                self.source_generation.fetch_add(1, Ordering::AcqRel);
                            }
                            self.source_playhead = 0.0;
                            self.source_in = 0.0;
                            self.source_out = duration;
                            if let Some((track, start)) = self.pending_drop_positions.remove(&path)
                            {
                                let requested_track = if has_video {
                                    track
                                } else {
                                    track.saturating_sub(self.video_tracks)
                                };
                                self.add_media_to_timeline(id, requested_track, start);
                            } else if self.pending_drag_path.as_ref() == Some(&path) {
                                self.media_drag = Some(id);
                            } else if let Some(start) = self.pending_browser_insert.remove(&path) {
                                self.add_media_to_timeline(id, 0, start);
                            }
                        }
                        Err(error) => {
                            self.pending_browser_insert.remove(&path);
                            self.pending_drop_positions.remove(&path);
                            if self.pending_drag_path.as_ref() == Some(&path) {
                                self.pending_drag_path = None;
                            }
                            self.status = error;
                        }
                    }
                }
                AppEvent::BrowserScanned(path, entries) => {
                    self.browser_scan_in_flight = false;
                    if path == self.browser_path {
                        self.browser_entries = entries;
                    } else {
                        self.request_browser_scan();
                    }
                }
                AppEvent::ProjectsScanned(cards) => {
                    self.project_scan_in_flight = false;
                    self.project_cards = cards
                        .into_iter()
                        .map(|card| {
                            let thumbnail = card.thumbnail.map(|rgba| {
                                let image = egui::ColorImage::from_rgba_unmultiplied(
                                    [THUMBNAIL_WIDTH, THUMBNAIL_HEIGHT],
                                    &rgba,
                                );
                                ctx.load_texture(
                                    format!("project-cover-{}", card.path.display()),
                                    image,
                                    egui::TextureOptions::LINEAR,
                                )
                            });
                            ProjectCard {
                                path: card.path,
                                name: card.name,
                                width: card.width,
                                height: card.height,
                                fps: card.fps,
                                clips: card.clips,
                                modified: card.modified,
                                modified_order: card.modified_order,
                                thumbnail,
                                problem: card.problem,
                            }
                        })
                        .collect();
                    match self.project_sort {
                        ProjectSort::Date => self
                            .project_cards
                            .sort_by(|a, b| b.modified_order.cmp(&a.modified_order)),
                        ProjectSort::Name => self
                            .project_cards
                            .sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase())),
                    }
                    self.projects_loaded = true;
                }
                AppEvent::ThumbnailReady(id, path, result) => {
                    if !self
                        .media
                        .iter()
                        .any(|asset| asset.id == id && asset.path == path)
                    {
                        continue;
                    }
                    self.pending_thumbnail_ids.remove(&id);
                    match result {
                        Ok(frames)
                            if !frames.is_empty()
                                && frames.iter().all(|rgba| {
                                    rgba.len() == THUMBNAIL_WIDTH * THUMBNAIL_HEIGHT * 4
                                }) =>
                        {
                            let textures = frames
                                .into_iter()
                                .enumerate()
                                .map(|(index, rgba)| {
                                    let image = egui::ColorImage::from_rgba_unmultiplied(
                                        [THUMBNAIL_WIDTH, THUMBNAIL_HEIGHT],
                                        &rgba,
                                    );
                                    ctx.load_texture(
                                        format!("media-thumb-{id}-{index}"),
                                        image,
                                        egui::TextureOptions::LINEAR,
                                    )
                                })
                                .collect();
                            if self.media_thumbnails.insert(id, textures).is_none() {
                                self.thumbnail_order.push_back(id);
                            }
                            while self.thumbnail_order.len() > MAX_THUMBNAILS {
                                if let Some(oldest) = self.thumbnail_order.pop_front() {
                                    self.media_thumbnails.remove(&oldest);
                                }
                            }
                        }
                        Ok(_) => {}
                        Err(error) => {
                            self.status = format!("Не удалось создать миниатюру: {error}")
                        }
                    }
                    self.pump_thumbnail_tasks();
                }
                AppEvent::TimelineThumbnailReady(id, path, bucket, result) => {
                    let key = (id, bucket);
                    self.pending_timeline_thumbnail_keys.remove(&key);
                    if self
                        .media
                        .iter()
                        .any(|asset| asset.id == id && asset.path == path)
                    {
                        match result {
                            Ok(rgba) if rgba.len() == THUMBNAIL_WIDTH * THUMBNAIL_HEIGHT * 4 => {
                                let image = egui::ColorImage::from_rgba_unmultiplied(
                                    [THUMBNAIL_WIDTH, THUMBNAIL_HEIGHT],
                                    &rgba,
                                );
                                let texture = ctx.load_texture(
                                    format!("timeline-thumb-{id}-{bucket}"),
                                    image,
                                    egui::TextureOptions::LINEAR,
                                );
                                if self.timeline_thumbnails.insert(key, texture).is_none() {
                                    self.timeline_thumbnail_order.push_back(key);
                                }
                                while self.timeline_thumbnail_order.len() > MAX_TIMELINE_THUMBNAILS
                                {
                                    if let Some(oldest) = self.timeline_thumbnail_order.pop_front()
                                    {
                                        self.timeline_thumbnails.remove(&oldest);
                                    }
                                }
                            }
                            Ok(_) | Err(_) => {
                                self.failed_timeline_thumbnail_keys.insert(key);
                            }
                        }
                    }
                    self.pump_timeline_thumbnail_tasks();
                }
                AppEvent::WaveformReady(id, path, result) => {
                    if !self
                        .media
                        .iter()
                        .any(|asset| asset.id == id && asset.path == path)
                    {
                        continue;
                    }
                    self.pending_waveform_ids.remove(&id);
                    match result {
                        Ok(rgba) if rgba.len() == WAVEFORM_WIDTH * WAVEFORM_HEIGHT * 4 => {
                            let image = egui::ColorImage::from_rgba_unmultiplied(
                                [WAVEFORM_WIDTH, WAVEFORM_HEIGHT],
                                &rgba,
                            );
                            self.media_waveforms.insert(
                                id,
                                ctx.load_texture(
                                    format!("media-waveform-{id}"),
                                    image,
                                    egui::TextureOptions::LINEAR,
                                ),
                            );
                        }
                        Ok(_) => {}
                        Err(error) => {
                            self.status = format!("Не удалось создать звуковую волну: {error}")
                        }
                    }
                    self.pump_waveform_tasks();
                }
                AppEvent::ProjectLoaded(result) => {
                    self.project_open_in_flight = false;
                    match result {
                        Ok((project, path)) => {
                            if !(1..=9).contains(&project.version) {
                                self.project_load_error = Some("Версия файла проекта не поддерживается. Выберите другой файл проекта.".into());
                            } else {
                                let missing_media: Vec<(u64, PathBuf)> = project
                                    .media
                                    .iter()
                                    .filter(|asset| !asset.path.exists())
                                    .map(|asset| (asset.id, asset.path.clone()))
                                    .collect();
                                self.missing_media = missing_media;
                                self.project_load_error = None;
                                self.stop_playback();
                                self.stop_source_playback();
                                self.project_name = project.name;
                                self.width = project.width.clamp(320, 7680);
                                self.height = project.height.clamp(320, 4320);
                                self.fps = sanitize_fps(project.fps);
                                self.export_fps_override = None;
                                self.active_project_path = Some(path.clone());
                                self.last_autosave = Instant::now();
                                self.project_dirty = false;
                                self.screen = AppScreen::Editor;
                                self.timeline_rgba = None;
                                self.source_texture = None;
                                self.timeline_texture = None;
                                self.source_generation.fetch_add(1, Ordering::AcqRel);
                                self.timeline_generation.fetch_add(1, Ordering::AcqRel);
                                self.undo_stack.clear();
                                self.redo_stack.clear();
                                record_recent_project(&path);
                                self.media = project.media;
                                self.clips = project.clips;
                                self.markers = project.markers;
                                self.video_tracks = project.video_tracks.clamp(1, 3);
                                self.audio_tracks = project.audio_tracks.clamp(1, 3);
                                self.tracks = media::normalize_track_controls(
                                    project.tracks,
                                    self.video_tracks + self.audio_tracks,
                                );
                                self.use_proxies = project.use_proxies;
                                self.master_volume = project.master_volume.clamp(0.0, 4.0);
                                self.bins = project.bins;
                                self.active_bin = None;
                                self.renaming_bin = false;
                                self.pending_delete_bin = false;
                                let known_ids: HashSet<u64> =
                                    self.media.iter().map(|asset| asset.id).collect();
                                for bin in &mut self.bins {
                                    bin.media_ids.retain(|id| known_ids.contains(id));
                                }
                                self.media_thumbnails.clear();
                                self.clear_timeline_thumbnail_cache(None);
                                self.thumbnail_order.clear();
                                self.pending_thumbnail_ids.clear();
                                self.thumbnail_waiting.clear();
                                self.media_waveforms.clear();
                                self.pending_waveform_ids.clear();
                                self.waveform_waiting.clear();
                                let waveforms: Vec<(u64, PathBuf)> = self
                                    .media
                                    .iter()
                                    .filter(|asset| asset.has_audio && asset.path.exists())
                                    .map(|asset| (asset.id, asset.path.clone()))
                                    .collect();
                                for (id, path) in waveforms.into_iter().take(MAX_THUMBNAILS) {
                                    self.request_waveform(id, path);
                                }
                                let thumbnails: Vec<(u64, PathBuf, f64)> = self
                                    .media
                                    .iter()
                                    .filter(|asset| asset.has_video && asset.path.exists())
                                    .map(|asset| (asset.id, asset.path.clone(), asset.duration))
                                    .collect();
                                for (id, path, duration) in
                                    thumbnails.into_iter().take(MAX_THUMBNAILS)
                                {
                                    self.request_thumbnail(id, path, duration);
                                }
                                self.next_id = self
                                    .media
                                    .iter()
                                    .map(|asset| asset.id)
                                    .chain(self.clips.iter().map(|clip| clip.id))
                                    .max()
                                    .unwrap_or(0)
                                    .saturating_add(1);
                                // Загрузка не связывает существующие клипы угадыванием:
                                // без явного link_group пары между чужими клипами не
                                // создаются. Узкое исключение — восстановление
                                // отсутствующего аудиоклипа у видео со звуком
                                // (см. restore_missing_audio_partners); после него
                                // проект помечается изменённым. О повреждённых
                                // группах по-прежнему предупреждаем в статусе ниже.
                                let restored_audio_partners = restore_missing_audio_partners(
                                    &mut self.clips,
                                    &self.media,
                                    self.video_tracks,
                                    self.audio_tracks,
                                    &self.tracks,
                                    &mut self.next_id,
                                );
                                if restored_audio_partners > 0 {
                                    self.project_dirty = true;
                                }
                                let (orphaned_links, ambiguous_links) =
                                    link_group_issues(&self.clips, self.video_tracks);
                                self.playhead = project.playhead.max(0.0);
                                self.selected_media = self
                                    .media
                                    .iter()
                                    .find(|asset| asset.path.exists())
                                    .map(|asset| asset.id);
                                self.selected_clip = self
                                    .clips
                                    .iter()
                                    .find(|clip| clip.track == 0)
                                    .map(|clip| clip.id);
                                if let Some(asset) =
                                    self.media.iter().find(|asset| asset.path.exists())
                                {
                                    self.selected_media = Some(asset.id);
                                    self.source_out = asset.duration;
                                    self.request_frame(
                                        PreviewTarget::Source,
                                        asset.path.clone(),
                                        0.0,
                                        None,
                                    );
                                }
                                self.seek_timeline();
                                self.status = if self.missing_media.is_empty() {
                                    "Проект загружен.".into()
                                } else {
                                    format!("Проект открыт. Не найдены исходники: {}. Выберите их заново.", self.missing_media.len())
                                };
                                if orphaned_links > 0 {
                                    self.status = format!("{} Клипов с группой связи без пары: {} — они ни с чем не связаны; файл проекта не изменён.", self.status, orphaned_links);
                                }
                                if ambiguous_links > 0 {
                                    self.status = format!("{} Повреждённых групп связи (несколько партнёров): {} — редактирование таких клипов заблокировано до разрыва связи.", self.status, ambiguous_links);
                                }
                                if restored_audio_partners > 0 {
                                    self.status = format!("{} Восстановлены недостающие связанные аудиоклипы: {} (на первой аудиодорожке). Сохраните проект (Ctrl+S), чтобы закрепить правку.", self.status, restored_audio_partners);
                                }
                                if !self.pending_import_after_open.is_empty() {
                                    let imports =
                                        std::mem::take(&mut self.pending_import_after_open);
                                    self.probe_paths(imports);
                                }
                            }
                        }
                        Err(error) => {
                            self.pending_import_after_open.clear();
                            self.project_load_error =
                                Some(format!("Не удалось открыть проект: {error}"));
                            self.status =
                                "Проект не открыт. Проверьте файл или выберите его повторно."
                                    .into();
                        }
                    }
                }
                AppEvent::ProjectOpenCancelled => {
                    self.project_open_in_flight = false;
                }
                AppEvent::MediaRelinked(id, result) => {
                    self.relinking_media = None;
                    if let Some(result) = result {
                        match result {
                            Ok(updated) => {
                                let new_path = updated.path.clone();
                                let duration = updated.duration;
                                let has_video = updated.has_video;
                                let has_audio = updated.has_audio;
                                if let Some(asset) =
                                    self.media.iter_mut().find(|asset| asset.id == id)
                                {
                                    *asset = updated;
                                }
                                self.media_thumbnails.remove(&id);
                                self.clear_timeline_thumbnail_cache(Some(id));
                                self.media_waveforms.remove(&id);
                                if has_audio {
                                    self.request_waveform(id, new_path.clone());
                                }
                                self.missing_media
                                    .retain(|(missing_id, _)| *missing_id != id);
                                self.project_dirty = true;
                                self.status = format!("Исходник подключён: {}", new_path.display());
                                if has_video {
                                    self.request_thumbnail(id, new_path.clone(), duration);
                                }
                                if self.selected_media == Some(id) {
                                    self.select_source_media(id);
                                }
                                self.seek_timeline();
                            }
                            Err(error) => {
                                self.status = format!("Не удалось подключить файл: {error}")
                            }
                        }
                    }
                }
                AppEvent::MediaRelinkFolderDone {
                    found,
                    missing_total,
                } => {
                    self.relink_search_in_flight = false;
                    if missing_total > 0 {
                        self.status = if found > 0 {
                            format!(
                                "Поиск по папке: подключено исходников {found} из {missing_total}."
                            )
                        } else {
                            "В выбранной папке не найдены потерянные исходники (имя файла должно совпадать)."
                                .into()
                        };
                    }
                }
                AppEvent::ProjectSaved(save_id, result) => {
                    if save_id <= self.completed_project_save_id {
                        continue;
                    }
                    if let Some((worker_id, worker)) = self.project_save_worker.take() {
                        if worker_id == save_id {
                            let _ = worker.join();
                        } else {
                            self.project_save_worker = Some((worker_id, worker));
                        }
                    }
                    self.completed_project_save_id = save_id;
                    let succeeded = result.is_ok();
                    if !succeeded {
                        self.project_dirty = true;
                    }
                    self.status =
                        result.unwrap_or_else(|error| format!("Ошибка сохранения: {error}"));
                    self.last_autosave = Instant::now();
                    self.saving_project = false;
                    let save_again = succeeded && (self.project_dirty || self.project_save_queued);
                    self.project_save_queued = false;
                    if self.screen == AppScreen::Projects {
                        self.refresh_project_cards(ctx);
                    }
                    if save_again {
                        self.save_project();
                    }
                }
                AppEvent::ExportPathSelected(path) => {
                    self.export_choosing = false;
                    self.export_choose_for_queue = false;
                    if let Some(path) = path {
                        if path.is_dir() {
                            self.status = "Выберите имя файла, а не папку.".into();
                        } else if destination_must_be_confirmed(&path) {
                            self.pending_export_path = Some(path);
                        } else {
                            self.start_export_to(path);
                        }
                    } else {
                        self.status = "Выбор места экспорта отменён.".into();
                    }
                }
                AppEvent::ExportStarted => {
                    self.exporting = true;
                    if let Ok(mut progress) = self.export_progress.lock() {
                        *progress = 0.0;
                    }
                    self.status = "Рендер MP4 выполняется в фоне…".into();
                }
                AppEvent::LoudnessMeasured(result) => {
                    self.loudness_measuring = false;
                    match result {
                        Ok(report) => {
                            self.status = format!(
                                "Громкость таймлайна: {:.1} LUFS, истинный пик {:.1} dBTP.",
                                report.integrated_lufs, report.true_peak_dbtp
                            );
                            self.loudness_report = Some(report);
                        }
                        Err(error) => {
                            self.status = format!("Замер громкости не выполнен: {error}");
                        }
                    }
                }
                AppEvent::ProxyFinished(media_id, result) => {
                    self.proxy_worker.take();
                    self.proxy_media_id = None;
                    match result {
                        Ok(path) => {
                            self.status =
                                format!("Прокси готов и лежит в кэше: {}", path.display());
                            self.clear_timeline_thumbnail_cache(Some(media_id));
                            if self.use_proxies {
                                self.seek_timeline();
                            }
                        }
                        Err(error) => {
                            self.status = format!("Прокси не создан: {error}");
                        }
                    }
                }
                AppEvent::ExportFinished(result, output_path) => {
                    if let Some(worker) = self.export_worker.take() {
                        let _ = worker.join();
                    }
                    if let Ok(mut progress) = self.export_progress.lock() {
                        *progress = 0.0;
                    }
                    self.exporting = false;
                    self.export_started_at = None;
                    self.export_cancel.store(false, Ordering::Release);
                    self.last_export_path = output_path;
                    let job_status = match &result {
                        Ok(_) => ExportJobStatus::Done,
                        Err(error) if error.contains("отмен") => ExportJobStatus::Canceled,
                        Err(error) => ExportJobStatus::Failed(error.clone()),
                    };
                    if let Some(item) = self
                        .export_queue
                        .iter_mut()
                        .find(|item| item.status == ExportJobStatus::Rendering)
                    {
                        item.status = job_status;
                    }
                    self.status = match result {
                        Ok(message) => message,
                        Err(error) if error.contains("отмен") => error,
                        Err(error) => format!("Ошибка экспорта: {error}"),
                    };
                    self.pump_export_queue();
                }
            }
        }
        while let Ok(frame) = self.frame_rx.try_recv() {
            let expected = match frame.target {
                PreviewTarget::Source => self.source_generation.load(Ordering::Acquire),
                PreviewTarget::Timeline => self.timeline_generation.load(Ordering::Acquire),
            };
            if frame.generation != expected {
                continue;
            }
            if let Some(error) = frame.error {
                self.status = format!("Ошибка предпросмотра: {error}");
                match frame.target {
                    PreviewTarget::Source => {
                        self.source_texture = None;
                        self.source_preview_error = Some(error);
                    }
                    PreviewTarget::Timeline => {
                        // Последний хороший кадр не затираем: единичный сбой
                        // декодирования не должен превращать Program в
                        // чёрный экран; причина видна в подсказке монитора.
                        self.timeline_preview_error = Some(error);
                    }
                }
                continue;
            }
            let (frame_w, frame_h) = (frame.width.max(1) as usize, frame.height.max(1) as usize);
            if frame.rgba.len() != frame_w * frame_h * 4 {
                continue;
            }
            let rgba = frame.rgba;
            let image = egui::ColorImage::from_rgba_unmultiplied([frame_w, frame_h], &rgba);
            match frame.target {
                PreviewTarget::Source => {
                    self.source_frame_px = (frame_w as u32, frame_h as u32);
                }
                PreviewTarget::Timeline => {
                    self.timeline_frame_px = (frame_w as u32, frame_h as u32);
                }
            }
            match frame.target {
                PreviewTarget::Source => {
                    self.source_preview_error = None;
                    set_texture(ctx, &mut self.source_texture, "source-frame", image);
                }
                PreviewTarget::Timeline => {
                    self.timeline_preview_error = None;
                    self.timeline_rgba = Some(rgba);
                    set_texture(ctx, &mut self.timeline_texture, "timeline-frame", image);
                }
            }
        }
    }

    fn draw_project_home(&mut self, ctx: &egui::Context) {
        if !self.projects_loaded {
            self.refresh_project_cards(ctx);
        }
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.add_space(22.0);
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new("N")
                        .size(28.0)
                        .strong()
                        .color(theme::ACCENT),
                );
                ui.vertical(|ui| {
                    ui.heading(format!("{} {}", icons::HOUSE, self.t("proj.my_projects")));
                    ui.label(
                        egui::RichText::new(self.t("proj.workspace_subtitle"))
                            .color(Color32::from_gray(155)),
                    );
                });
            });
            ui.add_space(22.0);
            ui.horizontal(|ui| {
                if ui
                    .add_sized(
                        [300.0, 58.0],
                        egui::Button::new(
                            egui::RichText::new(format!(
                                "{} {}",
                                icons::PLUS,
                                self.t("proj.create_new")
                            ))
                            .size(18.0)
                            .strong(),
                        )
                        .fill(Color32::from_rgb(42, 113, 96)),
                    )
                    .clicked()
                {
                    self.create_project_name = self.t("proj.default_name").into();
                    self.create_project_open = true;
                }
                if ui
                    .add_sized(
                        [310.0, 58.0],
                        egui::Button::new(
                            egui::RichText::new(format!(
                                "{} {}",
                                icons::FOLDER_OPEN,
                                self.t("proj.open_from_disk")
                            ))
                            .size(16.0),
                        ),
                    )
                    .clicked()
                {
                    self.open_project();
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(
                        egui::RichText::new(projects_directory().display().to_string())
                            .size(11.0)
                            .color(Color32::from_gray(140)),
                    )
                    .on_hover_text(self.t("proj.default_dir_hover"));
                    if ui
                        .small_button(format!("{} {}", icons::FOLDER, self.t("proj.open_folder")))
                        .clicked()
                    {
                        let folder = projects_directory();
                        let _ = std::fs::create_dir_all(&folder);
                        reveal_in_file_manager(&folder);
                    }
                });
            });
            ui.add_space(26.0);
            ui.horizontal(|ui| {
                ui.heading(self.t("proj.recent"));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let (date_label, name_label) =
                        (self.t("proj.sort_date"), self.t("proj.sort_name"));
                    egui::ComboBox::from_id_salt("project-sort")
                        .selected_text(match self.project_sort {
                            ProjectSort::Date => date_label,
                            ProjectSort::Name => name_label,
                        })
                        .show_ui(ui, |ui| {
                            ui.selectable_value(
                                &mut self.project_sort,
                                ProjectSort::Date,
                                date_label,
                            );
                            ui.selectable_value(
                                &mut self.project_sort,
                                ProjectSort::Name,
                                name_label,
                            );
                        });
                    let search_hint = self.t("proj.search_hint");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.project_search)
                            .hint_text(search_hint)
                            .desired_width(220.0),
                    );
                });
            });
            ui.separator();
            let query = self.project_search.to_lowercase();
            let mut cards: Vec<ProjectCard> = self
                .project_cards
                .iter()
                .filter(|card| {
                    card.name.to_lowercase().contains(&query)
                        || card
                            .path
                            .display()
                            .to_string()
                            .to_lowercase()
                            .contains(&query)
                })
                .cloned()
                .collect();
            match self.project_sort {
                ProjectSort::Date => cards.sort_by(|a, b| b.modified_order.cmp(&a.modified_order)),
                ProjectSort::Name => {
                    cards.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
                }
            }
            if cards.is_empty() {
                ui.add_space(46.0);
                ui.vertical_centered(|ui| {
                    ui.label(
                        egui::RichText::new(if query.is_empty() {
                            self.t("proj.empty_all")
                        } else {
                            self.t("proj.empty_search")
                        })
                        .size(20.0)
                        .color(Color32::from_gray(175)),
                    );
                    ui.label(self.t("proj.empty_hint"));
                });
            } else {
                egui::ScrollArea::vertical()
                    .id_salt("project-cards")
                    .show(ui, |ui| {
                        let available = ui.available_width();
                        let min_card = 280.0_f32;
                        let gap = 12.0_f32;
                        let columns =
                            (((available + gap) / (min_card + gap)).floor() as usize).max(1);
                        let card_width = ((available - gap * (columns.saturating_sub(1)) as f32)
                            / columns as f32)
                            .max(min_card.min(available));
                        for row in cards.chunks(columns) {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = gap;
                                for card in row {
                                    egui::Frame::group(ui.style()).fill(theme::BG_RAISED).show(
                                        ui,
                                        |ui| {
                                            let content_width = (card_width - 16.0).max(120.0);
                                            ui.set_min_width(content_width);
                                            ui.set_max_width(content_width);
                                            ui.vertical(|ui| {
                                                let cover_height = (content_width * 9.0 / 16.0)
                                                    .clamp(120.0, 190.0);
                                                let (cover, cover_response) = ui
                                                    .allocate_exact_size(
                                                        Vec2::new(content_width, cover_height),
                                                        Sense::click(),
                                                    );
                                                ui.painter().rect_filled(cover, 5.0, theme::BG_APP);
                                                if let Some(texture) = &card.thumbnail {
                                                    let image_rect = contain_rect(
                                                        cover,
                                                        FRAME_WIDTH as f32 / FRAME_HEIGHT as f32,
                                                    );
                                                    ui.painter().image(
                                                        texture.id(),
                                                        image_rect,
                                                        Rect::from_min_max(
                                                            Pos2::ZERO,
                                                            Pos2::new(1.0, 1.0),
                                                        ),
                                                        Color32::WHITE,
                                                    );
                                                } else {
                                                    ui.painter().text(
                                                        cover.center(),
                                                        Align2::CENTER_CENTER,
                                                        "KS",
                                                        FontId::proportional(32.0),
                                                        Color32::from_rgb(92, 105, 111),
                                                    );
                                                    ui.painter().text(
                                                        cover.center() + Vec2::new(0.0, 25.0),
                                                        Align2::CENTER_CENTER,
                                                        self.t("proj.no_thumbnail"),
                                                        FontId::proportional(10.0),
                                                        Color32::from_gray(155),
                                                    );
                                                }
                                                if cover_response.clicked() {
                                                    self.open_project_path(card.path.clone());
                                                }
                                                ui.add_space(7.0);
                                                let title = ui.add_sized(
                                                    [content_width, 24.0],
                                                    egui::Label::new(
                                                        egui::RichText::new(&card.name)
                                                            .size(16.0)
                                                            .strong(),
                                                    )
                                                    .sense(Sense::click()),
                                                );
                                                if title.clicked() {
                                                    self.open_project_path(card.path.clone());
                                                }
                                                if let Some(problem) = &card.problem {
                                                    let display_problem = if !card.path.exists() {
                                                        self.t("proj.file_missing")
                                                    } else {
                                                        problem
                                                    };
                                                    let problem_row = ui.add(
                                                        egui::Label::new(
                                                            egui::RichText::new(display_problem)
                                                                .size(11.0)
                                                                .color(Color32::from_rgb(
                                                                    242, 165, 120,
                                                                )),
                                                        )
                                                        .sense(Sense::click()),
                                                    );
                                                    if problem_row.clicked() {
                                                        self.open_project_path(card.path.clone());
                                                    }
                                                } else {
                                                    let format_row = ui.add(
                                                        egui::Label::new(format!(
                                                            "{}×{} · {} FPS",
                                                            card.width,
                                                            card.height,
                                                            format_fps_rate(card.fps)
                                                        ))
                                                        .sense(Sense::click()),
                                                    );
                                                    let modified_row = ui.add(
                                                        egui::Label::new(format!(
                                                            "{} {} · {} {}",
                                                            card.clips,
                                                            i18n::plural(
                                                                self.lang(),
                                                                card.clips as u64,
                                                                ("клип", "клипа", "клипов"),
                                                                "clip",
                                                                "clips"
                                                            ),
                                                            self.t("proj.modified_label"),
                                                            card.modified
                                                        ))
                                                        .sense(Sense::click()),
                                                    );
                                                    if format_row.clicked()
                                                        || modified_row.clicked()
                                                    {
                                                        self.open_project_path(card.path.clone());
                                                    }
                                                }
                                                ui.add_space(5.0);
                                                ui.horizontal(|ui| {
                                                    if ui
                                                        .button(format!(
                                                            "{} {}",
                                                            icons::PLAY,
                                                            self.t("proj.open")
                                                        ))
                                                        .clicked()
                                                    {
                                                        self.open_project_path(card.path.clone());
                                                    }
                                                    if ui
                                                        .button(format!(
                                                            "{} {}",
                                                            icons::COPY,
                                                            self.t("tl.duplicate")
                                                        ))
                                                        .clicked()
                                                        && card.problem.is_none()
                                                    {
                                                        self.duplicate_project(&card.path);
                                                    }
                                                });
                                                ui.horizontal(|ui| {
                                                    if ui
                                                        .button(format!(
                                                            "{} {}",
                                                            icons::PENCIL_SIMPLE,
                                                            self.t("proj.rename_short")
                                                        ))
                                                        .clicked()
                                                        && card.problem.is_none()
                                                    {
                                                        self.rename_value = card.name.clone();
                                                        self.rename_project =
                                                            Some(card.path.clone());
                                                    }
                                                    if ui
                                                        .button(format!(
                                                            "{} {}",
                                                            icons::TRASH,
                                                            self.t("tl.delete")
                                                        ))
                                                        .clicked()
                                                        && card.problem.is_none()
                                                    {
                                                        self.delete_project =
                                                            Some(card.path.clone());
                                                    }
                                                });
                                            });
                                        },
                                    );
                                }
                            });
                            ui.add_space(gap);
                        }
                    });
            }
        });

        if self.create_project_open {
            egui::Window::new(self.t("proj.create_new"))
                .collapsible(false)
                .resizable(false)
                .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
                .show(ctx, |ui| {
                    ui.set_min_width(430.0);
                    ui.label(self.t("dlg.name_label"));
                    ui.add(
                        egui::TextEdit::singleline(&mut self.create_project_name)
                            .desired_width(f32::INFINITY),
                    );
                    ui.add_space(8.0);
                    let lang = self.lang();
                    egui::ComboBox::from_label(self.t("dlg.resolution_label"))
                        .selected_text(create_resolution_label(
                            self.create_width,
                            self.create_height,
                            lang,
                        ))
                        .show_ui(ui, |ui| {
                            for (index, dims) in
                                [(1920, 1080), (3840, 2160), (1080, 1920), (1080, 1080)]
                                    .iter()
                                    .enumerate()
                            {
                                if ui
                                    .selectable_label(
                                        self.create_preset == index,
                                        project_preset_label(index, lang),
                                    )
                                    .clicked()
                                {
                                    self.create_preset = index;
                                    self.create_width = dims.0;
                                    self.create_height = dims.1;
                                }
                            }
                        });
                    ui.horizontal(|ui| {
                        ui.label(self.t("dlg.width_label"));
                        ui.add(
                            egui::DragValue::new(&mut self.create_width)
                                .range(16..=7680)
                                .speed(1.0),
                        );
                        ui.label(self.t("dlg.height_label"));
                        ui.add(
                            egui::DragValue::new(&mut self.create_height)
                                .range(16..=7680)
                                .speed(1.0),
                        );
                    });
                    egui::ComboBox::from_label(self.t("dlg.fps_label"))
                        .selected_text(format!("{} FPS", format_fps_rate(self.create_fps)))
                        .show_ui(ui, |ui| {
                            for (label, fps) in [
                                ("23.976", 24000.0 / 1001.0),
                                ("24", 24.0),
                                ("25", 25.0),
                                ("29.97", 30000.0 / 1001.0),
                                ("30", 30.0),
                                ("50", 50.0),
                                ("59.94", 60000.0 / 1001.0),
                                ("60", 60.0),
                            ] {
                                ui.selectable_value(
                                    &mut self.create_fps,
                                    fps,
                                    format!("{label} FPS"),
                                );
                            }
                        });
                    ui.add_space(12.0);
                    ui.horizontal(|ui| {
                        if ui.button(self.t("dlg.create_button")).clicked() {
                            self.create_configured_project();
                        }
                        if ui.button(self.t("media.cancel")).clicked() {
                            self.create_project_open = false;
                        }
                    });
                });
        }
        if let Some(path) = self.rename_project.clone() {
            egui::Window::new(self.t("dlg.rename_title"))
                .collapsible(false)
                .resizable(false)
                .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
                .show(ctx, |ui| {
                    ui.label(self.t("dlg.new_name_label"));
                    ui.text_edit_singleline(&mut self.rename_value);
                    ui.horizontal(|ui| {
                        if ui.button(self.t("dlg.save_name")).clicked() {
                            self.rename_project_file(&path, &self.rename_value.clone());
                            self.rename_project = None;
                        }
                        if ui.button(self.t("media.cancel")).clicked() {
                            self.rename_project = None;
                        }
                    });
                });
        }
        if let Some(path) = self.delete_project.clone() {
            egui::Window::new(self.t("dlg.delete_title"))
                .collapsible(false)
                .resizable(false)
                .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
                .show(ctx, |ui| {
                    ui.label(self.t("dlg.delete_text"));
                    ui.horizontal(|ui| {
                        if ui.button(self.t("dlg.delete_forever")).clicked() {
                            self.remove_project_file(&path);
                            self.delete_project = None;
                        }
                        if ui.button(self.t("media.cancel")).clicked() {
                            self.delete_project = None;
                        }
                    });
                });
        }
        if let Some(message) = self.project_load_error.clone() {
            egui::Window::new(self.t("dlg.load_error_title"))
                .collapsible(false)
                .resizable(false)
                .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
                .show(ctx, |ui| {
                    ui.set_min_width(420.0);
                    ui.label(message);
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui.button(self.t("dlg.choose_project_file")).clicked() {
                            self.project_load_error = None;
                            self.open_project();
                        }
                        if ui.button(self.t("dlg.close")).clicked() {
                            self.project_load_error = None;
                        }
                    });
                });
        }
    }

    fn refresh_project_cards(&mut self, _ctx: &egui::Context) {
        if self.project_scan_in_flight {
            return;
        }
        match self.background_tasks.try_send(BackgroundTask::ScanProjects) {
            Ok(()) => self.project_scan_in_flight = true,
            Err(_) => self.status = self.t("proj.status_busy").into(),
        }
    }

    fn duplicate_project(&mut self, path: &Path) {
        let Ok(mut document) = read_project_document(path) else {
            self.status = self.t("proj.status_copy_read_failed").into();
            return;
        };
        let new_name = format!("{} {}", document.name, self.t("proj.copy_suffix"));
        document.name = new_name.clone();
        let destination = unique_project_path(&new_name, self.lang());
        let thumbnail = project_thumbnail_path(path)
            .and_then(|thumb| open_bounded_project_thumbnail(&thumb))
            .map(|image| {
                image::imageops::resize(
                    &image,
                    FRAME_WIDTH as u32,
                    FRAME_HEIGHT as u32,
                    image::imageops::FilterType::Triangle,
                )
                .into_raw()
            });
        match write_project_files(&destination, &document, thumbnail) {
            Ok(()) => {
                record_recent_project(&destination);
                self.projects_loaded = false;
            }
            Err(error) => {
                self.status = format!("{} {error}", self.t("proj.status_duplicate_failed_label"))
            }
        }
    }

    fn rename_project_file(&mut self, old: &Path, new_name: &str) {
        let name = new_name.trim();
        if name.is_empty() {
            self.status = self.t("proj.status_enter_name").into();
            return;
        }
        let Ok(mut document) = read_project_document(old) else {
            self.status = self.t("proj.status_read_failed").into();
            return;
        };
        let destination = unique_project_path(name, self.lang());
        if destination == old {
            self.status = self.t("proj.status_name_taken").into();
            return;
        }
        document.name = name.to_owned();
        let thumb_data = project_thumbnail_path(old)
            .and_then(|thumb| open_bounded_project_thumbnail(&thumb))
            .map(|image| {
                image::imageops::resize(
                    &image,
                    FRAME_WIDTH as u32,
                    FRAME_HEIGHT as u32,
                    image::imageops::FilterType::Triangle,
                )
                .into_raw()
            });
        match write_project_files(&destination, &document, thumb_data) {
            Ok(()) => {
                let _ = std::fs::remove_file(old);
                if let Some(thumb) = project_thumbnail_path(old) {
                    let _ = std::fs::remove_file(thumb);
                }
                replace_recent_project(old, &destination);
                self.projects_loaded = false;
            }
            Err(error) => {
                self.status = format!("{} {error}", self.t("proj.status_rename_failed_label"))
            }
        }
    }

    fn remove_project_file(&mut self, path: &Path) {
        match std::fs::remove_file(path) {
            Ok(()) => {
                if let Some(thumb) = project_thumbnail_path(path) {
                    let _ = std::fs::remove_file(thumb);
                }
                remove_recent_project(path);
                self.projects_loaded = false;
            }
            Err(error) => self.status = format!("Не удалось удалить проект: {error}"),
        }
    }

    fn mark_editor_settings_changed(&mut self) {
        self.editor_settings_dirty = true;
        self.last_settings_save = Instant::now();
    }

    fn capture_shortcut_if_requested(&mut self, ctx: &egui::Context) {
        let Some((command, index)) = self.shortcut_capture.clone() else {
            return;
        };
        let captured = ctx.input(|input| {
            if input.key_pressed(egui::Key::Escape) {
                return Some(None);
            }
            input.events.iter().find_map(|event| match event {
                egui::Event::Key {
                    key,
                    pressed: true,
                    repeat: false,
                    ..
                } => Some(Some(user_settings::ShortcutBinding {
                    command: command.clone(),
                    key: format!("{key:?}"),
                    ctrl: input.modifiers.ctrl || input.modifiers.command,
                    shift: input.modifiers.shift,
                    alt: input.modifiers.alt,
                })),
                _ => None,
            })
        });
        if let Some(captured) = captured {
            self.shortcut_capture = None;
            let Some(binding) = captured else {
                self.shortcut_message = "Назначение отменено.".into();
                return;
            };
            if shortcut_key(&binding.key).is_none() || binding.key == "F1" {
                self.shortcut_message = "Эта клавиша пока не поддерживается редактором (F1 зарезервирована для настроек).".into();
                return;
            }
            let conflicts =
                user_settings::find_conflicts(&self.editor_settings.shortcuts, &binding, index);
            if !conflicts.is_empty() {
                let names = conflicts
                    .iter()
                    .filter_map(|i| self.editor_settings.shortcuts.get(*i))
                    .filter_map(|b| user_settings::command(&b.command).map(|c| c.label))
                    .collect::<Vec<_>>()
                    .join(", ");
                self.shortcut_message =
                    format!("Конфликт в пересекающемся контексте: {names}. Привязка не изменена.");
                return;
            }
            if let Some(index) = index {
                if let Some(old) = self.editor_settings.shortcuts.get_mut(index) {
                    *old = binding.clone();
                }
            } else {
                self.editor_settings.shortcuts.push(binding.clone());
            }
            self.shortcut_message = format!("Назначено: {}", binding.label());
            self.mark_editor_settings_changed();
        }
    }

    fn flush_editor_settings_if_due(&mut self, ctx: &egui::Context) {
        if !self.editor_settings_dirty {
            return;
        }
        ctx.request_repaint_after(
            std::time::Duration::from_millis(720).saturating_sub(self.last_settings_save.elapsed()),
        );
        if self.last_settings_save.elapsed() > std::time::Duration::from_millis(700) {
            match user_settings::save(&user_settings::settings_path(), &self.editor_settings) {
                Ok(()) => {
                    self.editor_settings_dirty = false;
                }
                Err(error) => {
                    self.status = error;
                    self.editor_settings_dirty = false;
                }
            }
        }
    }

    fn draw_editor_settings(&mut self, ctx: &egui::Context) {
        if !self.settings_window_open {
            return;
        }
        let lang = self.lang();
        let mut open = self.settings_window_open;
        egui::Window::new(i18n::tr(lang, "set.title"))
            .open(&mut open)
            .default_width(610.0)
            .resizable(true)
            .vscroll(true)
            .show(ctx, |ui| {
                ui.heading(i18n::tr(lang, "set.heading_interface"));
                let mut changed = false;
                let mut media_visible = self
                    .dock_state
                    .as_ref()
                    .is_some_and(|state| state.find_tab(&EditorDockTab::Media).is_some());
                if ui
                    .checkbox(&mut media_visible, i18n::tr(lang, "top.media_pool"))
                    .changed()
                {
                    let state = self.dock_state.get_or_insert_with(|| {
                        default_editor_dock_state(&self.editor_settings, ctx.screen_rect().size())
                    });
                    set_dock_tab_visible(state, EditorDockTab::Media, media_visible);
                    self.editor_settings.show_media_panel = media_visible;
                    changed = true;
                }
                let mut inspector_visible = self
                    .dock_state
                    .as_ref()
                    .is_some_and(|state| state.find_tab(&EditorDockTab::Inspector).is_some());
                if ui
                    .checkbox(&mut inspector_visible, i18n::tr(lang, "insp.ws_inspector"))
                    .changed()
                {
                    let state = self.dock_state.get_or_insert_with(|| {
                        default_editor_dock_state(&self.editor_settings, ctx.screen_rect().size())
                    });
                    set_dock_tab_visible(state, EditorDockTab::Inspector, inspector_visible);
                    self.editor_settings.show_inspector = inspector_visible;
                    changed = true;
                }
                changed |= ui
                    .checkbox(
                        &mut self.editor_settings.single_viewer,
                        i18n::tr(lang, "set.single_viewer"),
                    )
                    .changed();
                ui.label(
                    egui::RichText::new(i18n::tr(lang, "set.dock_hint"))
                        .small()
                        .color(Color32::GRAY),
                );
                ui.horizontal(|ui| {
                    ui.label(self.t("settings.language"));
                    for (code, label) in [("ru", "Русский"), ("en", "English")] {
                        let selected = self.editor_settings.language == code;
                        if ui.selectable_label(selected, label).clicked() && !selected {
                            self.editor_settings.language = code.to_owned();
                            changed = true;
                        }
                    }
                });
                ui.horizontal(|ui| {
                    ui.label(i18n::tr(lang, "set.ui_scale"));
                    changed |= ui
                        .add(
                            egui::Slider::new(&mut self.editor_settings.ui_scale, 0.8..=2.0)
                                .show_value(true),
                        )
                        .changed();
                });
                if ui
                    .button(i18n::tr(lang, "set.reset_layout"))
                    .on_hover_text(i18n::tr(lang, "set.reset_layout_hover"))
                    .clicked()
                {
                    self.reset_editor_layout(ui.ctx().screen_rect().size());
                    changed = true;
                }
                ui.separator();
                ui.heading(i18n::tr(lang, "set.heading_preview"));
                ui.horizontal(|ui| {
                    ui.label(i18n::tr(lang, "set.preview_quality_default"));
                    let quality_label = match self.editor_settings.preview_quality.as_str() {
                        "full" => i18n::tr(lang, "vw.quality_full"),
                        "half" => "1/2",
                        "quarter" => "1/4",
                        _ => i18n::tr(lang, "set.quality_auto"),
                    };
                    egui::ComboBox::from_id_salt("settings-preview-quality")
                        .selected_text(quality_label)
                        .show_ui(ui, |ui| {
                            for (value, label) in [
                                ("auto", i18n::tr(lang, "set.quality_auto")),
                                ("full", i18n::tr(lang, "vw.quality_full")),
                                ("half", "1/2"),
                                ("quarter", "1/4"),
                            ] {
                                if ui
                                    .selectable_label(
                                        self.editor_settings.preview_quality == value,
                                        label,
                                    )
                                    .clicked()
                                {
                                    self.editor_settings.preview_quality = value.to_owned();
                                    changed = true;
                                }
                            }
                        });
                });
                ui.label(
                    egui::RichText::new(i18n::tr(lang, "set.quality_hint"))
                        .small()
                        .color(Color32::GRAY),
                );
                changed |= ui
                    .checkbox(
                        &mut self.editor_settings.show_safe_zones,
                        i18n::tr(lang, "set.safe_zones_default"),
                    )
                    .changed();
                ui.horizontal(|ui| {
                    ui.label(i18n::tr(lang, "set.video_track_height"));
                    changed |= ui
                        .add(egui::Slider::new(
                            &mut self.editor_settings.video_track_height,
                            24.0..=120.0,
                        ))
                        .changed();
                });
                ui.horizontal(|ui| {
                    ui.label(i18n::tr(lang, "set.audio_track_height"));
                    changed |= ui
                        .add(egui::Slider::new(
                            &mut self.editor_settings.audio_track_height,
                            24.0..=120.0,
                        ))
                        .changed();
                });
                let mut swap = self.editor_settings.swap_side_panels;
                if ui
                    .checkbox(&mut swap, i18n::tr(lang, "set.swap_panels"))
                    .changed()
                {
                    self.editor_settings.swap_side_panels = swap;
                    self.dock_state = Some(default_editor_dock_state(
                        &self.editor_settings,
                        ctx.screen_rect().size(),
                    ));
                    changed = true;
                }
                ui.label(
                    egui::RichText::new(i18n::tr(lang, "set.swap_hint"))
                        .small()
                        .color(Color32::GRAY),
                );
                ui.separator();
                ui.heading(i18n::tr(lang, "set.heading_shortcuts"));
                ui.label(i18n::tr(lang, "set.shortcuts_note1"));
                ui.label(i18n::tr(lang, "set.shortcuts_note2"));
                ui.horizontal(|ui| {
                    if ui.button("NexoraStudio").clicked() {
                        self.editor_settings.shortcuts = user_settings::nexora_shortcuts();
                        self.editor_settings.active_shortcut_preset = "NexoraStudio".into();
                        changed = true;
                    }
                    if ui.button("DaVinci-inspired").clicked() {
                        self.editor_settings.shortcuts =
                            user_settings::davinci_inspired_shortcuts();
                        self.editor_settings.active_shortcut_preset = "DaVinci-inspired".into();
                        changed = true;
                    }
                });
                ui.horizontal(|ui| {
                    ui.label(i18n::tr(lang, "set.search"));
                    ui.text_edit_singleline(&mut self.shortcut_query);
                    ui.label(i18n::tr(lang, "set.custom_preset"));
                    ui.text_edit_singleline(&mut self.shortcut_preset_name);
                    if ui.button(i18n::tr(lang, "set.save_preset")).clicked() {
                        let name = self.shortcut_preset_name.trim();
                        if name.is_empty() {
                            self.shortcut_message = i18n::tr(lang, "set.enter_preset_name").into();
                        } else {
                            let preset = user_settings::NamedShortcutPreset {
                                name: name.into(),
                                bindings: self.editor_settings.shortcuts.clone(),
                            };
                            if let Some(existing) = self
                                .editor_settings
                                .custom_shortcut_presets
                                .iter_mut()
                                .find(|p| p.name == name)
                            {
                                *existing = preset;
                            } else {
                                self.editor_settings.custom_shortcut_presets.push(preset);
                            }
                            self.editor_settings.active_shortcut_preset = name.into();
                            changed = true;
                        }
                    }
                });
                let custom = self.editor_settings.custom_shortcut_presets.clone();
                for preset in custom {
                    ui.horizontal(|ui| {
                        ui.label(&preset.name);
                        if ui.small_button(i18n::tr(lang, "set.apply")).clicked() {
                            let has_conflicts =
                                preset.bindings.iter().enumerate().any(|(index, binding)| {
                                    !user_settings::find_conflicts(
                                        &preset.bindings,
                                        binding,
                                        Some(index),
                                    )
                                    .is_empty()
                                });
                            if has_conflicts {
                                self.shortcut_message = i18n::tr(lang, "set.apply_conflict").into();
                            } else {
                                self.editor_settings.shortcuts = preset.bindings;
                                self.editor_settings.active_shortcut_preset = preset.name;
                                changed = true;
                            }
                        }
                    });
                }
                ui.separator();
                egui::ScrollArea::vertical()
                    .max_height(330.0)
                    .show(ui, |ui| {
                        for command in user_settings::SHORTCUT_COMMANDS {
                            let shortcut_query = self.shortcut_query.trim().to_lowercase();
                            let cmd_label = command.label_for(lang);
                            let cmd_category = command.category_for(lang);
                            if !shortcut_query.is_empty()
                                && !cmd_label.to_lowercase().contains(&shortcut_query)
                                && !command.label.to_lowercase().contains(&shortcut_query)
                                && !cmd_category.to_lowercase().contains(&shortcut_query)
                                && !command.category.to_lowercase().contains(&shortcut_query)
                            {
                                continue;
                            }
                            let binding = self
                                .editor_settings
                                .shortcuts
                                .iter()
                                .enumerate()
                                .find(|(_, b)| b.command == command.id)
                                .map(|(index, binding)| (index, binding.label()));
                            ui.horizontal(|ui| {
                                let cmd_context = command.context_for(lang);
                                ui.label(format!(
                                    "{} · {} · {}",
                                    cmd_category, cmd_label, cmd_context
                                ));
                                if let Some((index, binding_label)) = binding {
                                    ui.label(egui::RichText::new(binding_label).monospace());
                                    if ui
                                        .small_button(i18n::tr(lang, "set.edit_binding"))
                                        .clicked()
                                    {
                                        self.shortcut_capture =
                                            Some((command.id.into(), Some(index)));
                                        self.shortcut_message =
                                            i18n::tr(lang, "set.press_keys_hint").into();
                                    }
                                    if ui.small_button(i18n::tr(lang, "col.reset")).clicked() {
                                        let defaults = user_settings::nexora_shortcuts();
                                        if let Some(default) =
                                            defaults.iter().find(|b| b.command == command.id)
                                        {
                                            if user_settings::find_conflicts(
                                                &self.editor_settings.shortcuts,
                                                default,
                                                Some(index),
                                            )
                                            .is_empty()
                                            {
                                                self.editor_settings.shortcuts[index] =
                                                    default.clone();
                                                self.shortcut_message =
                                                    i18n::tr(lang, "set.binding_reset_done").into();
                                                changed = true;
                                            } else {
                                                self.shortcut_message =
                                                    i18n::tr(lang, "set.binding_reset_conflict")
                                                        .into();
                                            }
                                        }
                                    }
                                    if ui
                                        .small_button(i18n::tr(lang, "set.remove_binding"))
                                        .on_hover_text(i18n::tr(lang, "set.remove_binding_hover"))
                                        .clicked()
                                    {
                                        self.editor_settings.shortcuts.remove(index);
                                        changed = true;
                                    }
                                } else if ui
                                    .small_button(i18n::tr(lang, "set.assign_binding"))
                                    .clicked()
                                {
                                    self.shortcut_capture = Some((command.id.into(), None));
                                    self.shortcut_message =
                                        i18n::tr(lang, "set.press_keys_hint").into();
                                }
                            });
                        }
                    });
                if !self.shortcut_message.is_empty() {
                    ui.label(&self.shortcut_message);
                }
                if changed {
                    self.mark_editor_settings_changed();
                }
            });
        self.settings_window_open = open;
        if !open && self.shortcut_capture.is_some() {
            self.shortcut_capture = None;
            self.shortcut_message = i18n::tr(lang, "set.capture_cancelled_closed").into();
        }
    }

    fn reset_editor_layout(&mut self, canvas: Vec2) {
        self.editor_settings.reset_layout();
        self.dock_state = Some(default_editor_dock_state(&self.editor_settings, canvas));
        self.mark_editor_settings_changed();
    }

    fn draw_editor_dock(&mut self, ctx: &egui::Context) {
        let canvas = ctx.screen_rect().size();
        let mut state = self
            .dock_state
            .take()
            .unwrap_or_else(|| default_editor_dock_state(&self.editor_settings, canvas));
        set_dock_tab_visible(
            &mut state,
            EditorDockTab::Media,
            self.editor_settings.show_media_panel || self.workspace == Workspace::Montage,
        );
        set_dock_tab_visible(
            &mut state,
            EditorDockTab::Inspector,
            self.editor_settings.show_inspector,
        );
        {
            let mut viewer = EditorDockTabViewer { app: self };
            DockArea::new(&mut state)
                .style(DockStyle::from_egui(ctx.style().as_ref()))
                .show(ctx, &mut viewer);
        }
        let serialized = serde_json::to_string(&state).ok();
        self.dock_state = Some(state);
        if let Some(serialized) = serialized {
            if self.editor_settings.dock_layout_json.as_deref() != Some(serialized.as_str()) {
                self.editor_settings.dock_layout_json = Some(serialized);
                self.mark_editor_settings_changed();
            }
        }
    }

    /// Метаданные файла для сортировки (mtime unix, размер). Успешные
    /// результаты кэшируются по media id на сессию; ошибки не кэшируются.
    fn material_meta(&mut self, id: u64, path: &Path) -> (i64, u64) {
        if let Some(value) = self.material_meta_cache.get(&id) {
            return *value;
        }
        let value = match std::fs::metadata(path) {
            Ok(metadata) => {
                let modified = metadata
                    .modified()
                    .ok()
                    .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|duration| duration.as_secs() as i64)
                    .unwrap_or(0);
                (modified, metadata.len())
            }
            Err(_) => return (0, 0),
        };
        self.material_meta_cache.insert(id, value);
        value
    }

    /// Стабильная сортировка id материалов: первичный ключ по выбранной
    /// сортировке и направлению, тай-брейк — всегда по возрастанию id.
    fn sort_material_ids(&mut self, ids: &mut Vec<u64>) {
        let mut decorated: Vec<(u64, String, f64, PathBuf)> = Vec::with_capacity(ids.len());
        for asset in self.media.iter().filter(|asset| ids.contains(&asset.id)) {
            decorated.push((
                asset.id,
                asset.name().to_lowercase(),
                asset.duration,
                asset.path.clone(),
            ));
        }
        let mut keyed: Vec<(u64, String, i64, f64, u64)> = Vec::with_capacity(decorated.len());
        for (id, name, duration, path) in decorated {
            let (modified, size) = self.material_meta(id, &path);
            keyed.push((id, name, modified, duration, size));
        }
        let sort = self.material_sort;
        let ascending = self.material_sort_asc;
        keyed.sort_by(|left, right| {
            let ordering = match sort {
                MaterialSort::Name => left.1.cmp(&right.1),
                MaterialSort::Date => left.2.cmp(&right.2),
                MaterialSort::Duration => left.3.total_cmp(&right.3),
                MaterialSort::Size => left.4.cmp(&right.4),
            };
            let ordering = if ascending {
                ordering
            } else {
                ordering.reverse()
            };
            ordering.then_with(|| left.0.cmp(&right.0))
        });
        *ids = keyed.into_iter().map(|item| item.0).collect();
    }

    /// Удаляет материал из проекта со всей связанной очисткой кэшей.
    /// Файл на диске не затрагивается; клипы этого материала уходят вместе
    /// с ним (как в контекстном меню медиатеки).
    /// В скольких бинах лежит материал (для подписи на карточке медиатеки).
    fn bin_membership_count(&self, id: u64) -> usize {
        self.bins
            .iter()
            .filter(|bin| bin.media_ids.contains(&id))
            .count()
    }

    fn request_media_removal(&mut self, id: u64) {
        self.pending_media_removal = Some(id);
    }

    fn confirm_pending_media_removal(&mut self) {
        if let Some(id) = self.pending_media_removal.take() {
            self.remove_media_from_project(id);
        }
    }

    fn cancel_pending_media_removal(&mut self) {
        if self.pending_media_removal.take().is_some() {
            self.status = "Удаление материала из проекта отменено.".into();
        }
    }

    /// Модальное подтверждение удаления материала из проекта: сколько
    /// клипов таймлайна исчезнет вместе с ним. Удаление обратимо (Ctrl+Z).
    fn draw_pending_media_removal(&mut self, ctx: &egui::Context) {
        let Some(id) = self.pending_media_removal else {
            return;
        };
        let Some(asset) = self.media.iter().find(|asset| asset.id == id).cloned() else {
            self.pending_media_removal = None;
            return;
        };
        let clips_count = self.clips.iter().filter(|clip| clip.media_id == id).count();
        let mut remove = false;
        let mut cancel = false;
        egui::Window::new("Удаление материала из проекта")
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                ui.label(format!("Удалить «{}» из проекта?", asset.name()));
                ui.label(format!(
                    "Клипов на таймлайне будет удалено: {clips_count}. Действие можно отменить (Ctrl+Z)."
                ));
                ui.horizontal(|ui| {
                    if ui.button("Удалить").clicked() {
                        remove = true;
                    }
                    if ui.button(self.t("media.cancel")).clicked() {
                        cancel = true;
                    }
                });
            });
        if remove {
            self.confirm_pending_media_removal();
        } else if cancel {
            self.cancel_pending_media_removal();
        }
    }

    fn remove_media_from_project(&mut self, id: u64) {
        // Снимок истории включает медиатеку: удаление полностью обратимо.
        self.remember_edit();
        let removed_clips = self.clips.iter().filter(|clip| clip.media_id == id).count();
        self.media.retain(|item| item.id != id);
        prune_media_from_bins(&mut self.bins, id);
        self.material_meta_cache.remove(&id);
        self.project_dirty = true;
        self.clips.retain(|clip| clip.media_id != id);
        self.media_thumbnails.remove(&id);
        self.clear_timeline_thumbnail_cache(Some(id));
        self.media_waveforms.remove(&id);
        self.thumbnail_order.retain(|cached| *cached != id);
        self.thumbnail_waiting
            .retain(|(queued, _, _)| *queued != id);
        self.pending_thumbnail_ids.remove(&id);
        self.waveform_waiting.retain(|(queued, _)| *queued != id);
        self.pending_waveform_ids.remove(&id);
        if self.selected_media == Some(id) {
            self.selected_media = None;
            self.source_texture = None;
        }
        self.pending_media_removal = None;
        self.status = format!(
            "Материал удалён из проекта. Клипов на таймлайне удалено: {removed_clips}. Отменить: Ctrl+Z."
        );
    }

    /// Переключение страницы: «Монтаж», «Цвет» и «Звук» показывают
    /// таймлайн (источник доступен переключателем монитора), «Экспорт»
    /// превью не трогает. На «Монтаже» медиатека видна всегда.
    fn set_workspace(&mut self, workspace: Workspace) {
        self.workspace = workspace;
        match workspace {
            Workspace::Montage | Workspace::Color | Workspace::Sound => {
                self.active_preview = PreviewTarget::Timeline;
            }
            Workspace::Export => {}
        }
        if workspace == Workspace::Montage {
            self.editor_settings.show_media_panel = true;
        }
    }

    /// Перезапросить кадр источника для выбранного материала.
    fn refresh_source_preview(&mut self) {
        if let Some(id) = self.selected_media {
            if let Some(asset) = self.media.iter().find(|asset| asset.id == id).cloned() {
                if asset.has_video {
                    self.request_frame(
                        PreviewTarget::Source,
                        asset.path,
                        self.source_playhead,
                        None,
                    );
                }
            }
        }
    }

    fn select_source_media(&mut self, id: u64) {
        self.stop_source_playback();
        // Один игрок за раз в любом режиме вьюверов: выбор источника
        // останавливает воспроизведение таймлайна.
        self.stop_playback();
        if let Some(asset) = self.media.iter().find(|asset| asset.id == id).cloned() {
            self.active_preview = PreviewTarget::Source;
            self.selected_media = Some(id);
            self.source_playhead = 0.0;
            self.source_in = 0.0;
            self.source_out = asset.duration;
            if asset.has_video {
                self.request_frame(PreviewTarget::Source, asset.path, 0.0, None);
            } else {
                self.source_texture = None;
                self.source_preview_error = None;
                self.source_generation.fetch_add(1, Ordering::AcqRel);
            }
        }
    }

    fn add_video_track(&mut self) {
        if self.video_tracks >= 3 {
            return;
        }
        self.remember_edit();
        shift_audio_tracks_for_video_insertion(
            &mut self.clips,
            self.video_tracks,
            self.audio_tracks,
        );
        self.tracks.insert(
            self.video_tracks.min(self.tracks.len()),
            TrackControl::default(),
        );
        self.video_tracks += 1;
        self.tracks = media::normalize_track_controls(
            std::mem::take(&mut self.tracks),
            self.video_tracks + self.audio_tracks,
        );
        self.project_dirty = true;
        self.seek_timeline();
    }

    fn add_audio_track(&mut self) {
        if self.audio_tracks >= 3 {
            return;
        }
        self.remember_edit();
        self.audio_tracks += 1;
        self.tracks = media::normalize_track_controls(
            std::mem::take(&mut self.tracks),
            self.video_tracks + self.audio_tracks,
        );
        self.project_dirty = true;
    }

    /// Материал — в конец видеодорожки V1 (для изображений длительность
    /// клипа задаёт add_media_to_timeline: PHOTO_STILL_DURATION).
    fn add_media_to_timeline(&mut self, id: u64, track: usize, start: f64) {
        if let Some(asset) = self.media.iter().find(|asset| asset.id == id).cloned() {
            let track = if asset.has_video {
                track.min(self.video_tracks.saturating_sub(1))
            } else {
                self.video_tracks + track.min(self.audio_tracks.saturating_sub(1))
            };
            // Границы размещения и длительности квантуются к кадрам проекта;
            // доступный остаток источника ограничивается целыми кадрами.
            let fps = self.fps.max(1.0);
            let start = quantize_frame_time(start.max(0.0), fps);
            let (source_in, duration) = if asset.is_image {
                (0.0, PHOTO_STILL_DURATION)
            } else {
                let source_in = if self.selected_media == Some(id) {
                    self.source_in.min(asset.duration)
                } else {
                    0.0
                };
                let source_out = if self.selected_media == Some(id) {
                    self.source_out.clamp(source_in, asset.duration)
                } else {
                    asset.duration
                };
                let available_frames = ((asset.duration - source_in).max(0.0) * fps as f64).floor();
                if available_frames < 1.0 {
                    self.status = "Выбранный диапазон источника короче одного кадра.".into();
                    return;
                }
                let duration_frames = ((source_out - source_in) * fps as f64)
                    .round()
                    .clamp(1.0, available_frames);
                (source_in, duration_frames / fps as f64)
            };
            let new_clips = added_media_clips(
                &asset,
                track,
                start,
                source_in,
                duration,
                self.video_tracks,
                self.audio_tracks,
                self.next_id,
            );
            let linked_audio = new_clips.len() > 1;
            match self.place_new_clips(&new_clips) {
                Ok(()) => {
                    self.status = if linked_audio {
                        format!("Добавлено в монтаж ({}): {} (видео + связанное аудио на A1; встроенный звук видео отключён)", self.edit_mode.label(), asset.name())
                    } else {
                        format!(
                            "Добавлено в монтаж ({}): {}",
                            self.edit_mode.label(),
                            asset.name()
                        )
                    };
                }
                Err(error) => self.status = error,
            }
            self.seek_timeline();
        }
    }

    fn duplicate_clip(&mut self, id: u64) {
        let Some(original) = self.clips.iter().find(|clip| clip.id == id).cloned() else {
            return;
        };
        if let Some(error) = self.ambiguous_link_error_for(&original) {
            self.status = error;
            return;
        }
        let partner = linked_counterpart(&self.clips, &original, self.video_tracks).cloned();
        if let Some(error) = self.clip_edit_error(&original) {
            self.status = error;
            return;
        }
        let mut duplicate = original.clone();
        duplicate.id = self.next_id;
        duplicate.start += duplicate.duration;
        let mut partner_duplicate = partner.map(|partner| {
            let mut copy = partner.clone();
            copy.id = self.next_id.saturating_add(1);
            copy.start += copy.duration;
            copy
        });
        if partner_duplicate.is_some() {
            // Дублированная пара получает новую общую группу — id её видео-стороны.
            let group = if duplicate.track < self.video_tracks {
                duplicate.id
            } else {
                partner_duplicate
                    .as_ref()
                    .map(|copy| copy.id)
                    .unwrap_or(duplicate.id)
            };
            duplicate.link_group = Some(group);
            if let Some(copy) = partner_duplicate.as_mut() {
                copy.link_group = Some(group);
            }
        } else {
            duplicate.link_group = None;
        }
        if duplicate.track == 0
            && v1_clip_conflicts(
                &self.clips,
                duplicate.id,
                duplicate.start,
                duplicate.duration,
            )
        {
            self.status = "Нельзя продублировать клип на V1: место после оригинала занято.".into();
            return;
        }
        if let Some(copy) = &partner_duplicate {
            if copy.track == 0 && v1_clip_conflicts(&self.clips, copy.id, copy.start, copy.duration)
            {
                self.status = "Нельзя продублировать связанный видеоклип на V1: место после оригинала занято.".into();
                return;
            }
        }
        let has_partner = partner_duplicate.is_some();
        self.remember_edit();
        self.next_id = self.next_id.saturating_add(if has_partner { 2 } else { 1 });
        self.selected_clip = Some(duplicate.id);
        self.clips.push(duplicate);
        if let Some(copy) = partner_duplicate {
            self.clips.push(copy);
        }
        self.status = if has_partner {
            "Клип вместе со связанным партнёром продублирован сразу после оригинала.".into()
        } else {
            "Клип продублирован сразу после оригинала.".into()
        };
    }

    /// Завершение перетаскивания с зажатым Alt в момент отпускания кнопки:
    /// вместо перемещения оригинала создаётся его копия в целевой позиции.
    /// Undo-снимок сделан в начале drag, поэтому новой записи истории здесь
    /// не создаётся. Alt можно нажать уже во время перетаскивания.
    fn finish_alt_drag_duplicate(&mut self, drag: &DragState) {
        let spec_of = |clip: &Clip| AltDuplicateSpec {
            start: clip.start,
            track: clip.track,
            source_in: clip.source_in,
            duration: clip.duration,
        };
        let Some(current) = self
            .clips
            .iter()
            .find(|clip| clip.id == drag.clip_id)
            .cloned()
        else {
            self.clips = drag.baseline.clone();
            return;
        };
        let candidate = spec_of(&current);
        let original = AltDuplicateSpec {
            start: drag.start,
            track: drag.track,
            source_in: drag.source_in,
            duration: drag.duration,
        };
        let partner = drag.linked.as_ref().map(|(partner_id, snapshot)| {
            let partner_candidate = self
                .clips
                .iter()
                .find(|clip| clip.id == *partner_id)
                .map(|clip| spec_of(clip))
                .unwrap_or_else(|| AltDuplicateSpec {
                    start: snapshot.start,
                    track: snapshot.track,
                    source_in: snapshot.source_in,
                    duration: snapshot.duration,
                });
            (
                *partner_id,
                AltDuplicateSpec {
                    start: snapshot.start,
                    track: snapshot.track,
                    source_in: snapshot.source_in,
                    duration: snapshot.duration,
                },
                partner_candidate,
            )
        });
        // Неоднозначная связь оригинала: отказываем, как в duplicate_clip.
        let baseline_original = drag
            .baseline
            .iter()
            .find(|clip| clip.id == drag.clip_id)
            .cloned();
        if let Some(baseline_clip) = baseline_original {
            if let Some(error) = self.ambiguous_link_error_for(&baseline_clip) {
                self.clips = drag.baseline.clone();
                self.status = error;
                return;
            }
        }
        let mut locked_track = if self.track_locked(candidate.track) {
            Some(candidate.track)
        } else {
            None
        };
        if locked_track.is_none() {
            if let Some((_, _, partner_candidate)) = &partner {
                if self.track_locked(partner_candidate.track) {
                    locked_track = Some(partner_candidate.track);
                }
            }
        }
        if let Some(track) = locked_track {
            self.clips = drag.baseline.clone();
            self.status = format!(
                "Дорожка {} заблокирована: дублирование перетаскиванием невозможно.",
                track_label(track, self.video_tracks)
            );
            return;
        }
        match alt_drag_duplicate(
            &mut self.clips,
            drag.clip_id,
            &original,
            &candidate,
            partner,
            &mut self.next_id,
            self.video_tracks,
        ) {
            Ok(ids) => {
                self.selected_clip = ids.first().copied();
                self.status = if ids.len() > 1 {
                    "Клип вместе со связанным партнёром продублирован в новую позицию (Alt-перетаскивание); оригинал остался на месте."
                        .into()
                } else {
                    "Клип продублирован в новую позицию (Alt-перетаскивание); оригинал остался на месте."
                        .into()
                };
            }
            Err(error) => self.status = error,
        }
    }

    fn detach_audio(&mut self, id: u64) {
        let Some(index) = self.clips.iter().position(|clip| clip.id == id) else {
            return;
        };
        let clip = self.clips[index].clone();
        if clip.track >= self.video_tracks {
            self.status = "Этот клип уже находится на аудиодорожке.".into();
            return;
        }
        let Some(asset) = self.media.iter().find(|asset| asset.id == clip.media_id) else {
            return;
        };
        if !asset.has_audio {
            self.status = "У выбранного источника нет аудиодорожки.".into();
            return;
        }
        if self.audio_tracks == 0 {
            self.status = "Нет аудиодорожки: добавьте дорожку A перед отсоединением звука.".into();
            return;
        }
        if linked_counterpart(&self.clips, &clip, self.video_tracks).is_some() {
            self.status = "У этого видеоклипа уже есть связанный аудиоклип: отдельное дублирующее аудио не создаётся. Разорвать пару можно пунктом «Разорвать связь» в меню клипа.".into();
            return;
        }
        if let Some(error) = self.ambiguous_link_error_for(&clip) {
            self.status = error;
            return;
        }
        if self.track_locked(clip.track) || self.track_locked(self.video_tracks) {
            self.status =
                "Отсоединение запрещено: дорожка клипа или первая аудиодорожка заблокирована."
                    .into();
            return;
        }
        self.remember_edit();
        let mut audio_clip = clip.clone();
        audio_clip.id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        audio_clip.track = self.video_tracks;
        audio_clip.link_group = Some(clip.id);
        self.clips[index].link_group = Some(clip.id);
        // Встроенный звук видео отключаем, иначе звук играл бы дважды:
        // из видеоклипа и с отдельной дорожки.
        self.clips[index].volume = 0.0;
        self.selected_clip = Some(audio_clip.id);
        self.clips.push(audio_clip);
        self.status = "Аудио отсоединено на дорожку A1 и связано с видео: перемещение, триммы, разрезание и скорость применяются к паре. Встроенный звук видео отключён; отменить можно через Undo.".into();
    }

    /// Блокировка правок клипа с неоднозначной группой связи (см.
    /// ambiguous_link_error). Unlink сознательно НЕ проверяется так — это
    /// легальный выход из повреждённого состояния.
    fn ambiguous_link_error_for(&self, clip: &Clip) -> Option<String> {
        ambiguous_link_error(&self.clips, clip, self.video_tracks)
    }

    fn track_locked(&self, track: usize) -> bool {
        track_is_locked(&self.tracks, track)
    }

    /// Полная проверка редактируемости клипа: неоднозначная группа связи
    /// или заблокированная дорожка клипа/его партнёра. Сообщение — причина отказа.
    fn clip_edit_error(&self, clip: &Clip) -> Option<String> {
        if let Some(error) = self.ambiguous_link_error_for(clip) {
            return Some(error);
        }
        if self.track_locked(clip.track) {
            return Some(format!(
                "Дорожка {} заблокирована: правки запрещены. Снимите замок в заголовке дорожки.",
                track_label(clip.track, self.video_tracks)
            ));
        }
        if let Some(partner) = linked_counterpart(&self.clips, clip, self.video_tracks) {
            if self.track_locked(partner.track) {
                return Some(format!("Связанный партнёр находится на заблокированной дорожке {}: правка пары запрещена.", track_label(partner.track, self.video_tracks)));
            }
        }
        None
    }

    fn preview_path_for(&self, asset: &Media) -> PathBuf {
        media::effective_preview_path(asset, self.use_proxies)
    }

    /// Размещение новых клипов в текущем режиме (Insert/Overwrite) одной
    /// undo-операцией. При отказе модель не меняется, причина — в Err.
    fn place_new_clips(&mut self, new_clips: &[Clip]) -> Result<(), String> {
        let first = new_clips
            .first()
            .ok_or_else(|| "Нет клипов для размещения.".to_owned())?;
        let (at, duration, first_id) = (first.start, first.duration, first.id);
        let result = match self.edit_mode {
            EditMode::Insert => insert_clips_at(
                &self.clips,
                new_clips,
                self.video_tracks,
                &self.tracks,
                self.next_id,
            ),
            EditMode::Overwrite => overwrite_clips_range(
                &self.clips,
                new_clips,
                self.video_tracks,
                &self.tracks,
                self.next_id,
            ),
        };
        match result {
            Ok((clips, consumed_ids)) => {
                self.remember_edit();
                self.next_id = self
                    .next_id
                    .saturating_add(new_clips.len() as u64)
                    .saturating_add(consumed_ids);
                if self.edit_mode == EditMode::Insert {
                    for marker in self
                        .markers
                        .iter_mut()
                        .filter(|marker| marker.at >= at - 1e-6)
                    {
                        marker.at += duration;
                    }
                }
                self.clips = clips;
                self.selected_clip = Some(first_id);
                Ok(())
            }
            Err(error) => Err(error),
        }
    }

    /// Точная подрезка выбранного клипа на delta_frames кадров выбранным
    /// инструментом (Roll/Slip/Slide) — кнопками и горячими клавишами.
    fn apply_trim_delta(&mut self, kind: TrimTool, delta_frames: i32) {
        if delta_frames == 0 {
            return;
        }
        let Some(id) = self.selected_clip else {
            self.status = "Выберите клип на таймлайне.".into();
            return;
        };
        let Some(clip) = self
            .clips
            .iter()
            .find(|candidate| candidate.id == id)
            .cloned()
        else {
            return;
        };
        if let Some(error) = self.clip_edit_error(&clip) {
            self.status = error;
            return;
        }
        let media_duration = |media_id: u64| {
            self.media
                .iter()
                .find(|asset| asset.id == media_id)
                .map(|asset| asset.duration)
                .unwrap_or(f64::MAX)
        };
        let delta = delta_frames as f64 / self.fps;
        let result = match kind {
            TrimTool::Hand | TrimTool::Zoom => return,
            TrimTool::Roll => {
                let left_id = if right_neighbor_clip(&self.clips, &clip).is_some() {
                    clip.id
                } else if let Some(left) = left_neighbor_clip(&self.clips, &clip) {
                    left.id
                } else {
                    self.status = "Roll недоступен: у клипа нет смежного стыка без зазора.".into();
                    return;
                };
                roll_edit_at(
                    &self.clips,
                    left_id,
                    delta,
                    self.fps,
                    &media_duration,
                    self.video_tracks,
                    &self.tracks,
                )
            }
            TrimTool::Slip => slip_clip_by(
                &self.clips,
                id,
                delta,
                self.fps,
                &media_duration,
                self.video_tracks,
                &self.tracks,
            ),
            TrimTool::Slide => slide_clip_by(
                &self.clips,
                id,
                delta,
                self.fps,
                &media_duration,
                self.video_tracks,
                &self.tracks,
            ),
            TrimTool::Selection => {
                self.status = "Выберите инструмент Roll, Slip или Slide в панели таймлайна.".into();
                return;
            }
        };
        match result {
            Ok(clips) => {
                self.remember_edit();
                self.clips = clips;
                self.status = format!("{}: {} кадр(а).", kind.label(), delta_frames);
                self.seek_timeline();
            }
            Err(error) => self.status = error,
        }
    }

    /// Асинхронная генерация прокси выбранного медиа в кэш (XDG_CACHE).
    /// Исходник не трогается; есть прогресс и отмена кнопкой в инспекторе.
    fn start_proxy_generation(&mut self, media_id: u64, force: bool) {
        if self.proxy_worker.is_some() {
            self.status = "Генерация прокси уже идёт — дождитесь окончания или отмените её.".into();
            return;
        }
        let Some(asset) = self
            .media
            .iter()
            .find(|asset| asset.id == media_id)
            .cloned()
        else {
            return;
        };
        if !asset.has_video {
            self.status = "Прокси нужны только видеоисходникам.".into();
            return;
        }
        let destination = media::proxy_path(&asset.path);
        if destination.is_file() && !force {
            self.status = format!("Прокси уже существует в кэше: {}", destination.display());
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.proxy_cancel = cancel.clone();
        if let Ok(mut progress) = self.proxy_progress.lock() {
            *progress = 0.0;
        }
        self.proxy_media_id = Some(media_id);
        let tx = self.events_tx.clone();
        let repaint = self.repaint_context.clone();
        let progress_state = self.proxy_progress.clone();
        let progress_repaint = repaint.clone();
        let progress: Arc<dyn Fn(f64) + Send + Sync> = Arc::new(move |fraction| {
            if let Ok(mut value) = progress_state.lock() {
                *value = fraction;
            }
            wake_gui(&progress_repaint);
        });
        let source = asset.path.clone();
        let source_duration = asset.duration;
        let worker = thread::spawn(move || {
            let result =
                media::generate_proxy(&source, source_duration, &destination, &cancel, &progress);
            let _ = tx.send(AppEvent::ProxyFinished(media_id, result));
            wake_gui(&repaint);
        });
        self.proxy_worker = Some((media_id, worker));
        self.status = format!("Создаём прокси для {} (854px, кэш)…", asset.name());
    }

    /// Смена скорости клипа и его связанного партнёра одним действием:
    /// либо оба меняются под одной записью undo, либо отказ с причиной.
    fn apply_clip_speed(&mut self, id: u64, new_speed: f64, coalesce: bool) -> Result<(), String> {
        let Some(index) = self.clips.iter().position(|clip| clip.id == id) else {
            return Err("Клип не найден.".into());
        };
        let clip = self.clips[index].clone();
        let partner = linked_counterpart(&self.clips, &clip, self.video_tracks).cloned();
        let media_duration = |media_id: u64| {
            self.media
                .iter()
                .find(|asset| asset.id == media_id)
                .map(|asset| asset.duration)
                .unwrap_or(f64::MAX)
        };
        if let Some(error) = self.ambiguous_link_error_for(&clip) {
            return Err(error);
        }
        if let Some(error) = self.clip_edit_error(&clip) {
            return Err(error);
        }
        let clip_span = (media_duration(clip.media_id) - clip.source_in).max(0.05);
        let partner_span = partner
            .as_ref()
            .map(|partner| (media_duration(partner.media_id) - partner.source_in).max(0.05))
            .unwrap_or(0.0);
        let (new_duration, partner_duration) = retimed_pair_durations(&clip, partner.as_ref(), new_speed, clip_span, partner_span)
            .ok_or_else(|| "Новая скорость изменит длительности связанной пары по-разному и нарушит синхронизацию. Операция отменена: разорвите связь, если скорости сторон должны отличаться.".to_string())?;
        if clip.track == 0 && v1_clip_conflicts(&self.clips, clip.id, clip.start, new_duration) {
            return Err("Новая скорость изменит длину клипа и создаст перекрытие на V1. Сначала сдвиньте соседние клипы.".into());
        }
        if let (Some(partner), Some(partner_duration)) = (&partner, partner_duration) {
            if partner.track == 0
                && v1_clip_conflicts(&self.clips, partner.id, partner.start, partner_duration)
            {
                return Err("Новая скорость изменит длину связанного видеоклипа и создаст перекрытие на V1. Сначала сдвиньте соседние клипы.".into());
            }
        }
        if coalesce {
            self.remember_edit_coalesced();
        } else {
            self.remember_edit();
        }
        self.clips[index].speed = new_speed;
        self.clips[index].duration = new_duration;
        if let (Some(partner), Some(partner_duration)) = (&partner, partner_duration) {
            if let Some(partner_index) = self.clips.iter().position(|clip| clip.id == partner.id) {
                self.clips[partner_index].speed = new_speed;
                self.clips[partner_index].duration = partner_duration;
            }
        }
        Ok(())
    }

    /// Слайдер «Начало источника» для клипа и его партнёра: конец исходного
    /// диапазона у каждого свой, новые длительности обязаны совпасть.
    fn apply_clip_source_start(&mut self, id: u64, target_source_in: f64) -> Result<(), String> {
        let Some(index) = self.clips.iter().position(|clip| clip.id == id) else {
            return Err("Клип не найден.".into());
        };
        let clip = self.clips[index].clone();
        let (new_source_in, new_duration) =
            source_start_trim(clip.source_in, clip.duration, clip.speed, target_source_in);
        if let Some(error) = self.ambiguous_link_error_for(&clip) {
            return Err(error);
        }
        if let Some(error) = self.clip_edit_error(&clip) {
            return Err(error);
        }
        let partner = linked_counterpart(&self.clips, &clip, self.video_tracks).cloned();
        let mut partner_values: Option<(f64, f64)> = None;
        if let Some(partner) = &partner {
            match counterpart_source_start_values(new_duration, partner, target_source_in) {
                Some(values) => partner_values = Some(values),
                None => return Err("Новое начало источника изменит длительность связанного клипа иначе, чем основного, и нарушит синхронизацию. Операция отменена: разорвите связь, если границы сторон должны отличаться.".into()),
            }
        }
        self.remember_edit_coalesced();
        self.clips[index].source_in = new_source_in;
        self.clips[index].duration = new_duration;
        if let (Some(partner), Some((partner_source_in, partner_duration))) =
            (&partner, partner_values)
        {
            if let Some(partner_index) = self.clips.iter().position(|clip| clip.id == partner.id) {
                self.clips[partner_index].source_in = partner_source_in;
                self.clips[partner_index].duration = partner_duration;
            }
        }
        Ok(())
    }

    /// Разорвать связь пары: оба клипа остаются на таймлайне как есть и
    /// дальше редактируются по отдельности. Undo возвращает связь.
    fn unlink_clip(&mut self, id: u64) {
        let Some(index) = self.clips.iter().position(|clip| clip.id == id) else {
            return;
        };
        let Some(group) = self.clips[index].link_group else {
            self.status = "Этот клип не связан с другим клипом.".into();
            return;
        };
        if self.clips.iter().any(|candidate| {
            candidate.link_group == Some(group) && self.track_locked(candidate.track)
        }) {
            self.status = "Разрыв связи запрещён: одна из дорожек пары заблокирована. Снимите замок, чтобы разорвать связь.".into();
            return;
        }
        self.remember_edit();
        self.clips[index].link_group = None;
        for clip in self
            .clips
            .iter_mut()
            .filter(|clip| clip.id != id && clip.link_group == Some(group))
        {
            clip.link_group = None;
        }
        self.status = "Связь видео/аудио разорвана: клипы теперь редактируются по отдельности. Undo вернёт связь.".into();
    }

    /// «Убрать аудио»: аудиоклип связанной пары снимается с таймлайна,
    /// видео остаётся и принудительно приглушается (volume = 0), чтобы
    /// встроенный звук не вернулся и не дублировался; связь пары при этом
    /// растворяется (link_group видео очищается). Для несвязанного видео
    /// со звуком действие только отключает встроенный звук. Исходный файл
    /// медиа и библиотека проекта не затрагиваются; undo восстанавливает
    /// пару, громкость и связь целиком.
    fn remove_clip_audio(&mut self, id: u64) {
        let Some(index) = self.clips.iter().position(|clip| clip.id == id) else {
            return;
        };
        let clip = self.clips[index].clone();
        if let Some(error) = self.ambiguous_link_error_for(&clip) {
            self.status = error;
            return;
        }
        let partner = linked_counterpart(&self.clips, &clip, self.video_tracks).cloned();
        if self.track_locked(clip.track)
            || partner
                .as_ref()
                .is_some_and(|candidate| self.track_locked(candidate.track))
        {
            self.status = "Дорожка заблокирована: убрать аудио нельзя, пока заблокирована дорожка клипа или его партнёра. Видео при этом не удаляется ни в каком случае.".into();
            return;
        }
        let clip_is_video = clip.track < self.video_tracks;
        let (video_id, audio_id) = match (&partner, clip_is_video) {
            (Some(partner), true) => (clip.id, Some(partner.id)),
            (Some(partner), false) => (partner.id, Some(clip.id)),
            (None, true) => (clip.id, None),
            (None, false) => {
                self.status = "Этот клип — отдельное аудио без связанного видео. Чтобы убрать его с таймлайна, используйте обычное удаление (Delete).".into();
                return;
            }
        };
        let Some(video_index) = self
            .clips
            .iter()
            .position(|candidate| candidate.id == video_id)
        else {
            return;
        };
        let video = self.clips[video_index].clone();
        let asset_has_audio = self
            .media
            .iter()
            .find(|asset| asset.id == video.media_id)
            .map(|asset| asset.has_audio)
            .unwrap_or(false);
        if audio_id.is_none() && !asset_has_audio {
            self.status = "У этого видеоклипа нет аудиодорожки — убирать нечего.".into();
            return;
        }
        if audio_id.is_none() && video.volume <= 0.0 && video.link_group.is_none() {
            self.status =
                "Аудио уже убрано: связанного аудиоклипа нет, встроенный звук видео отключён."
                    .into();
            return;
        }
        self.remember_edit();
        if let Some(audio_id) = audio_id {
            self.clips.retain(|candidate| candidate.id != audio_id);
            if self.selected_clip == Some(audio_id) {
                self.selected_clip = Some(video_id);
            }
        }
        if let Some(video_slot) = self
            .clips
            .iter_mut()
            .find(|candidate| candidate.id == video_id)
        {
            video_slot.volume = 0.0;
            video_slot.link_group = None;
        }
        self.status = if audio_id.is_some() {
            "Аудио убрано с таймлайна: остался только видеоклип без звука (встроенный звук видео отключён, связь пары снята). Исходный файл не изменён. Undo вернёт пару.".into()
        } else {
            "Встроенный звук видеоклипа отключён: аудио убрано. Undo вернёт громкость.".into()
        };
        self.seek_timeline();
    }

    fn open_browser_folder(&mut self, path: PathBuf) {
        if path == projects_root() {
            let _ = std::fs::create_dir_all(&path);
        }
        self.browser_path = path;
        self.browser_entries.clear();
        self.request_browser_scan();
    }

    fn choose_browser_folder(&mut self) {
        let mut dialog = rfd::FileDialog::new();
        if self.browser_path.is_dir() {
            dialog = dialog.set_directory(&self.browser_path);
        }
        if let Some(path) = dialog.pick_folder() {
            self.open_browser_folder(path);
        }
    }

    /// Список шрифтов титров: ленивый поиск по стандартным корням,
    /// результат кешируется до конца сессии.
    fn title_fonts(&mut self) -> &[media::TitleFont] {
        if self.title_fonts_cache.is_none() {
            self.title_fonts_cache = Some(media::discover_title_fonts(
                &media::default_title_font_roots(),
            ));
        }
        self.title_fonts_cache.as_ref().unwrap()
    }

    fn request_thumbnail(&mut self, id: u64, path: PathBuf, duration: f64) {
        if self.media_thumbnails.contains_key(&id) || !self.pending_thumbnail_ids.insert(id) {
            return;
        }
        if self.pending_thumbnail_ids.len() > MAX_THUMBNAILS {
            self.pending_thumbnail_ids.remove(&id);
            return;
        }
        self.thumbnail_waiting.push_back((id, path, duration));
        self.pump_thumbnail_tasks();
    }

    fn pump_thumbnail_tasks(&mut self) {
        while let Some((id, path, duration)) = self.thumbnail_waiting.pop_front() {
            if self
                .background_tasks
                .try_send(BackgroundTask::Thumbnail(id, path.clone(), duration))
                .is_err()
            {
                self.thumbnail_waiting.push_front((id, path, duration));
                break;
            }
        }
    }

    fn request_timeline_thumbnail(
        &mut self,
        id: u64,
        path: PathBuf,
        duration: f64,
        source_at: f64,
    ) {
        let bucket = timeline_thumbnail_bucket(source_at, duration);
        let key = (id, bucket);
        if self.timeline_thumbnails.contains_key(&key)
            || self.pending_timeline_thumbnail_keys.contains(&key)
            || self.failed_timeline_thumbnail_keys.contains(&key)
        {
            return;
        }
        if self.pending_timeline_thumbnail_keys.len() >= MAX_TIMELINE_THUMBNAILS {
            return;
        }
        self.pending_timeline_thumbnail_keys.insert(key);
        self.timeline_thumbnail_waiting
            .push_back((id, path, duration, bucket));
        self.pump_timeline_thumbnail_tasks();
    }

    fn pump_timeline_thumbnail_tasks(&mut self) {
        while let Some((id, path, duration, bucket)) = self.timeline_thumbnail_waiting.pop_front() {
            if self
                .background_tasks
                .try_send(BackgroundTask::TimelineThumbnail(
                    id,
                    path.clone(),
                    duration,
                    bucket,
                ))
                .is_err()
            {
                self.timeline_thumbnail_waiting
                    .push_front((id, path, duration, bucket));
                break;
            }
        }
    }

    fn clear_timeline_thumbnail_cache(&mut self, media_id: Option<u64>) {
        if let Some(id) = media_id {
            self.timeline_thumbnails.retain(|key, _| key.0 != id);
            self.timeline_thumbnail_order.retain(|key| key.0 != id);
            self.pending_timeline_thumbnail_keys
                .retain(|key| key.0 != id);
            self.failed_timeline_thumbnail_keys
                .retain(|key| key.0 != id);
            self.timeline_thumbnail_waiting
                .retain(|(queued_id, _, _, _)| *queued_id != id);
        } else {
            self.timeline_thumbnails.clear();
            self.timeline_thumbnail_order.clear();
            self.pending_timeline_thumbnail_keys.clear();
            self.failed_timeline_thumbnail_keys.clear();
            self.timeline_thumbnail_waiting.clear();
        }
    }

    fn request_waveform(&mut self, id: u64, path: PathBuf) {
        if self.media_waveforms.contains_key(&id) || !self.pending_waveform_ids.insert(id) {
            return;
        }
        if self.pending_waveform_ids.len() > MAX_THUMBNAILS {
            self.pending_waveform_ids.remove(&id);
            return;
        }
        self.waveform_waiting.push_back((id, path));
        self.pump_waveform_tasks();
    }

    fn pump_waveform_tasks(&mut self) {
        while let Some((id, path)) = self.waveform_waiting.pop_front() {
            if self
                .background_tasks
                .try_send(BackgroundTask::Waveform(id, path.clone()))
                .is_err()
            {
                self.waveform_waiting.push_front((id, path));
                break;
            }
        }
    }

    fn request_browser_scan(&mut self) {
        if self.browser_scan_in_flight {
            return;
        }
        match self
            .background_tasks
            .try_send(BackgroundTask::ScanFolder(self.browser_path.clone()))
        {
            Ok(()) => self.browser_scan_in_flight = true,
            Err(_) => {
                self.status =
                    "Проводник занят анализом файлов. Попробуйте обновить папку ещё раз.".into()
            }
        }
    }

    fn advance_source_playback(&mut self) {
        if !self.source_playing {
            self.source_tick = Instant::now();
            return;
        }
        let delta = self.source_tick.elapsed().as_secs_f64();
        self.source_tick = Instant::now();
        let engine_position = if self.audio_engine.is_running() && self.audio_engine.is_source() {
            self.audio_engine.position()
        } else {
            None
        };
        match engine_position {
            Some(position) => self.source_playhead = position,
            None => self.source_playhead += delta,
        }
        if self.source_playhead >= self.source_out {
            if self.loop_source && self.source_out > self.source_in {
                let overshoot = self.source_playhead - self.source_out;
                self.source_playhead = self.source_in + overshoot;
                self.source_tick = Instant::now();
                if let Some(asset) = self
                    .selected_media
                    .and_then(|id| {
                        self.media
                            .iter()
                            .find(|asset| asset.id == id && (asset.has_audio || asset.has_video))
                    })
                    .cloned()
                {
                    let at = self.source_playhead;
                    let span = self.source_out - at;
                    self.play_source_media(asset, at, span.max(0.1));
                }
            } else {
                self.source_playhead = self.source_out.max(self.source_in);
                self.stop_source_playback();
            }
        } else if self.source_playhead < self.source_in {
            self.source_playhead = self.source_out.max(self.source_in);
            self.stop_source_playback();
        }
    }

    fn play_source_media(&mut self, asset: Media, at: f64, duration: f64) {
        self.stop_source_playback();
        // Один игрок за раз: источник глушит таймлайн и наоборот
        // (в toggle_playback таймлайн глушит источник).
        if self.playing {
            self.stop_playback();
        }
        self.source_playing = true;
        let stop = Arc::new(AtomicBool::new(false));
        self.source_stop = Some(stop.clone());
        if asset.has_audio {
            let (rate, channels) = self.audio_engine.output_format();
            let args = media::source_playback_audio_args(
                &asset.path,
                at.max(0.0),
                duration.max(0.05),
                rate,
                channels,
            );
            let desc = media::AudioSourceDesc {
                clip_id: 0,
                track: 0,
                path: asset.path.clone(),
                volume: 1.0,
                speed: 1.0,
            };
            self.log_audio(format!(
                "start source path={} at={:.2}",
                asset.path.display(),
                at.max(0.0)
            ));
            if let Err(error) = self
                .audio_engine
                .start(args, at.max(0.0), true, vec![desc], None)
            {
                self.log_audio(format!("source audio недоступен: {error}"));
            }
        }
        if asset.has_video {
            let clip_duration = duration.max(0.05);
            let clip = Clip {
                id: 0,
                media_id: asset.id,
                track: 0,
                start: 0.0,
                source_in: 0.0,
                duration: clip_duration,
                speed: 1.0,
                volume: 1.0,
                opacity: 1.0,
                scale: 1.0,
                transform_x: 0.0,
                transform_y: 0.0,
                transform_keys: Vec::new(),
                rotation: 0.0,
                brightness: 0.0,
                contrast: 1.0,
                saturation: 1.0,
                effect: media::EffectPreset::None,
                effect_intensity: 1.0,
                lift: [0.0; 3],
                gamma: [0.0; 3],
                gain: [0.0; 3],
                title: String::new(),
                title_size: 64,
                text_style: None,
                curves: None,
                lut: None,
                transition_in: false,
                transition_kind: None,
                transition_duration: 0.5,
                link_group: None,
            };
            let fps = if asset.fps.is_finite() && asset.fps >= 1.0 {
                asset.fps.round().min(60.0)
            } else {
                24.0
            };
            let generation = self.source_generation.fetch_add(1, Ordering::AcqRel) + 1;
            let (canvas_w, canvas_h) = self.source_canvas_px();
            if let Err(error) = media::start_playback_decoder(
                vec![PreviewLayer {
                    path: asset.path,
                    source_at: at.max(0.0),
                    clip,
                    transition_gain: 1.0,
                    fade_in: 0.0,
                    fade_out: 0.0,
                    elapsed: 0.0,
                    blend_in: None,
                    blend_out: None,
                    text_beats: Vec::new(),
                }],
                duration,
                PreviewTarget::Source,
                fps,
                stop,
                self.frame_tx.clone(),
                generation,
                self.source_decoder.clone(),
                self.repaint_waker(),
                canvas_w,
                canvas_h,
                None,
                self.use_vaapi && media::vaapi_usable(),
            ) {
                self.status = format!("Не удалось запустить предпросмотр источника: {error}");
                self.stop_source_playback();
            }
        }
        self.source_tick = Instant::now();
    }

    fn stop_source_playback(&mut self) {
        self.shuttle_rate = 0.0;
        self.source_playing = false;
        if self.audio_engine.is_running() && self.audio_engine.is_source() {
            for source in self.audio_engine.sources().to_vec() {
                self.log_audio(format!("stop source path={}", source.path.display()));
            }
            self.audio_engine.stop();
        }
        if let Some(stop) = self.source_stop.take() {
            stop.store(true, Ordering::Release);
        }
        if let Ok(mut decoder) = self.source_decoder.lock() {
            if let Some(mut child) = decoder.take() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
        self.source_tick = Instant::now();
    }

    /// Рабочая область Color: только реально работающие параметры коррекции
    /// выбранного клипа, сгруппированные по смыслу. Значения применяются в
    /// превью и экспорте (eq/colorbalance/эффекты FFmpeg) и хранятся в проекте.
    /// Страница «Экспорт» поверх существующего
    /// FFmpeg-пути. Пресеты задают реальные параметры render_mp4 (профиль
    /// кодирования и разрешение); временный файл публикуется только при
    /// успешном рендере. Очередь рендера не имитируется — рендер один.
    fn request_frame(
        &mut self,
        target: PreviewTarget,
        path: PathBuf,
        at: f64,
        grade: Option<ColorGrade>,
    ) {
        // Пауза — всегда оригинал в полном размере: прокси только
        // для воспроизведения (раздел 6).
        match target {
            PreviewTarget::Source => self.source_preview_error = None,
            PreviewTarget::Timeline => self.timeline_preview_error = None,
        }
        let generation = match target {
            PreviewTarget::Source => self.source_generation.fetch_add(1, Ordering::AcqRel) + 1,
            PreviewTarget::Timeline => self.timeline_generation.fetch_add(1, Ordering::AcqRel) + 1,
        };
        let (width, height) = match target {
            PreviewTarget::Source => self.source_canvas_px(),
            PreviewTarget::Timeline => self.timeline_canvas_px(false),
        };
        self.frame_requests.push(FrameRequest {
            target,
            path,
            at,
            generation,
            grade,
            layers: Vec::new(),
            width,
            height,
            use_vaapi: self.use_vaapi && media::vaapi_usable(),
        });
    }

    fn request_timeline_composite(&mut self, at: f64, layers: Vec<PreviewLayer>) {
        self.timeline_preview_error = None;
        let generation = self.timeline_generation.fetch_add(1, Ordering::AcqRel) + 1;
        let (width, height) = self.timeline_canvas_px(false);
        self.frame_requests.push(FrameRequest {
            target: PreviewTarget::Timeline,
            path: PathBuf::new(),
            at,
            generation,
            grade: None,
            layers,
            width,
            height,
            use_vaapi: self.use_vaapi && media::vaapi_usable(),
        });
    }

    fn seek_timeline(&mut self) {
        if self.playing {
            // Воспроизведение продолжается с новой позиции: декодеры
            // и аудиопоток перезапускаются от playhead, паузы нет.
            self.playback_clip_ids.clear();
            self.playback_audio_clip_ids.clear();
            self.playback_audio_volumes.clear();
            self.audio_restart_requested = true;
            self.clear_next_playback();
            self.active_preview = PreviewTarget::Timeline;
            if !self.timeline_scrubbing {
                self.start_playback_for_cursor();
            }
            return;
        }
        self.active_preview = PreviewTarget::Timeline;
        let layers = self.video_layers_for_range(self.playhead, self.playhead, true, false);
        if layers.is_empty() {
            self.timeline_preview_error = None;
            self.timeline_texture = None;
            self.timeline_rgba = None;
            self.timeline_generation.fetch_add(1, Ordering::AcqRel);
        } else {
            self.request_timeline_composite(self.playhead, layers);
        }
    }

    fn timeline_drop_target(&self, pointer: Pos2) -> Option<(usize, f64)> {
        let rect = self.timeline_rect?;
        let label_width = TIMELINE_LABEL_WIDTH;
        let ruler_h = TIMELINE_RULER_HEIGHT;
        let track_count = self.video_tracks + self.audio_tracks;
        if track_count == 0
            || !rect.contains(pointer)
            || pointer.x < rect.left() + label_width
            || pointer.y < rect.top() + ruler_h
        {
            return None;
        }
        let (video_lane_h, audio_lane_h) = timeline_lane_heights(
            rect.height(),
            ruler_h,
            self.video_tracks,
            self.audio_tracks,
            self.editor_settings.video_track_height,
            self.editor_settings.audio_track_height,
        );
        let lane_tops = timeline_lane_tops(
            ruler_h,
            self.video_tracks,
            self.audio_tracks,
            video_lane_h,
            audio_lane_h,
        );
        let track = timeline_track_at_offset(pointer.y - rect.top(), &lane_tops);
        let pps = 9.0 * self.zoom;
        let start = timeline_time_at_x(
            pointer.x,
            rect.left() + label_width,
            self.timeline_offset,
            pps,
        );
        Some((track, start))
    }

    fn choose_relink_file(&mut self, id: u64) {
        if self.relinking_media.is_some() {
            return;
        }
        self.relinking_media = Some(id);
        let tx = self.events_tx.clone();
        let repaint = self.repaint_context.clone();
        thread::spawn(move || {
            let result = rfd::FileDialog::new()
                .pick_file()
                .map(|path| media::probe(id, path));
            let _ = tx.send(AppEvent::MediaRelinked(id, result));
            wake_gui(&repaint);
        });
    }

    /// Фонowy поиск всех потерянных исходников в выбранной папке:
    /// поток рекурсивно обходит дерево (глубина ≤8, ≤20000 файлов),
    /// файлы сопоставляются по имени, при нескольких совпадениях
    /// выбирается ближайшее по длительности; найденные подключения
    /// идут обычным путём `MediaRelinked`.
    fn choose_relink_folder(&mut self) {
        if self.relink_search_in_flight
            || self.relinking_media.is_some()
            || self.missing_media.is_empty()
        {
            return;
        }
        self.relink_search_in_flight = true;
        let missing: Vec<(u64, PathBuf, f64)> = self
            .missing_media
            .iter()
            .map(|(id, old_path)| {
                let duration = self
                    .media
                    .iter()
                    .find(|asset| asset.id == *id)
                    .map(|asset| asset.duration)
                    .unwrap_or(0.0);
                (*id, old_path.clone(), duration)
            })
            .collect();
        let total = missing.len();
        let tx = self.events_tx.clone();
        let repaint = self.repaint_context.clone();
        thread::spawn(move || {
            let folder = match rfd::FileDialog::new().pick_folder() {
                Some(folder) => folder,
                None => {
                    let _ = tx.send(AppEvent::MediaRelinkFolderDone {
                        found: 0,
                        missing_total: 0,
                    });
                    wake_gui(&repaint);
                    return;
                }
            };
            let mut found = 0_usize;
            for (id, old_path, expected_duration) in &missing {
                let Some(name) = old_path.file_name() else {
                    continue;
                };
                let candidates = find_relink_candidates(&folder, name);
                let mut best: Option<(f64, Media)> = None;
                for candidate in candidates.iter().take(4) {
                    if let Ok(probed) = media::probe(*id, candidate.clone()) {
                        let diff = if *expected_duration > 0.0 {
                            (probed.duration - expected_duration).abs()
                        } else {
                            0.0
                        };
                        if best.as_ref().is_none_or(|(best_diff, _)| diff < *best_diff) {
                            best = Some((diff, probed));
                        }
                    }
                }
                if let Some((_, probed)) = best {
                    found += 1;
                    let _ = tx.send(AppEvent::MediaRelinked(*id, Some(Ok(probed))));
                }
            }
            let _ = tx.send(AppEvent::MediaRelinkFolderDone {
                found,
                missing_total: total,
            });
            wake_gui(&repaint);
        });
    }

    fn junction_right_ids(&self) -> Vec<u64> {
        let mut out = Vec::new();
        for track in 0..self.video_tracks {
            let mut row: Vec<&Clip> = self
                .clips
                .iter()
                .filter(|clip| clip.track == track)
                .collect();
            row.sort_by(|a, b| a.start.total_cmp(&b.start));
            for pair in row.windows(2) {
                let (left, right) = (pair[0], pair[1]);
                if left.id != right.id && (left.end() - right.start).abs() <= 0.02 {
                    out.push(right.id);
                }
            }
        }
        out
    }

    fn eff_duration_for(&self, right_id: u64) -> Option<f64> {
        media::effective_transitions(&self.clips, &self.media, self.video_tracks)
            .iter()
            .find(|e| e.right_id == right_id)
            .map(|e| e.duration)
    }

    fn transition_added_status(&self, right_id: u64, prefix: &str) -> String {
        match self.eff_duration_for(right_id) {
            Some(eff) => {
                let requested = self
                    .clips
                    .iter()
                    .find(|clip| clip.id == right_id)
                    .and_then(|clip| clip.transition())
                    .map(|t| t.duration)
                    .unwrap_or(eff);
                if eff + 0.001 < requested {
                    format!("{prefix}: фактически {eff:.2} с (ограничено запасными кадрами).")
                } else {
                    format!("{prefix}.")
                }
            }
            None => format!("{prefix}, но запасных кадров нет: переход пока не действует."),
        }
    }

    fn apply_transition_to_junction(
        &mut self,
        right_id: u64,
        kind: media::TransitionKind,
        duration: f64,
        remember: bool,
    ) {
        if remember {
            self.remember_edit();
        }
        if let Some(clip) = self.clips.iter_mut().find(|clip| clip.id == right_id) {
            clip.set_transition(Some(media::ClipTransition {
                kind,
                duration: duration.clamp(0.1, 2.0),
            }));
        }
        self.project_dirty = true;
        self.selected_transition = Some(right_id);
        self.apply_all_confirm = false;
        self.seek_timeline();
    }

    fn remove_transition_at(&mut self, right_id: u64, remember: bool) {
        if remember {
            self.remember_edit();
        }
        if let Some(clip) = self.clips.iter_mut().find(|clip| clip.id == right_id) {
            clip.set_transition(None);
        }
        if self.selected_transition == Some(right_id) {
            self.selected_transition = None;
        }
        self.apply_all_confirm = false;
        self.project_dirty = true;
        self.seek_timeline();
    }

    fn apply_transition_to_all(&mut self, kind: media::TransitionKind, duration: f64) -> usize {
        let targets = self.junction_right_ids();
        if targets.is_empty() {
            return 0;
        }
        self.remember_edit();
        for right_id in &targets {
            if let Some(clip) = self.clips.iter_mut().find(|clip| clip.id == *right_id) {
                clip.set_transition(Some(media::ClipTransition {
                    kind,
                    duration: duration.clamp(0.1, 2.0),
                }));
            }
        }
        self.project_dirty = true;
        self.apply_all_confirm = false;
        self.seek_timeline();
        targets.len()
    }

    fn apply_transition_kind(&mut self, kind: media::TransitionKind) {
        let target = self
            .selected_transition
            .filter(|id| self.clips.iter().any(|clip| clip.id == *id))
            .or_else(|| {
                let selected = self.selected_clip?;
                self.junction_right_ids()
                    .contains(&selected)
                    .then_some(selected)
            });
        let Some(right_id) = target else {
            self.status = "Сначала выберите стык на таймлайне или клип после стыка.".into();
            return;
        };
        let duration = self
            .clips
            .iter()
            .find(|clip| clip.id == right_id)
            .and_then(|clip| clip.transition())
            .map(|t| t.duration)
            .unwrap_or(0.5);
        self.apply_transition_to_junction(right_id, kind, duration, true);
        self.status = self.transition_added_status(right_id, "Переход применён");
    }

    fn delete_selected_transition(&mut self) -> bool {
        let Some(right_id) = self.selected_transition else {
            return false;
        };
        let has = self
            .clips
            .iter()
            .any(|clip| clip.id == right_id && clip.transition().is_some());
        if !has {
            self.selected_transition = None;
            return false;
        }
        self.remove_transition_at(right_id, true);
        self.status = "Переход удалён.".into();
        true
    }

    fn draw_missing_media_dialog(&mut self, ctx: &egui::Context) {
        let Some((id, path)) = self.missing_media.first().cloned() else {
            return;
        };
        egui::Window::new("Нужно найти исходный файл")
            .collapsible(false).resizable(false).anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.set_min_width(430.0);
                ui.label("Проект уже открыт, но для этого клипа исходный файл по старому пути не найден:");
                ui.label(egui::RichText::new(path.file_name().unwrap_or_default().to_string_lossy()).strong());
                ui.horizontal(|ui| {
                    let choose = ui.add_enabled(self.relinking_media.is_none() && !self.relink_search_in_flight, egui::Button::new(if self.relinking_media == Some(id) { "Поиск файла…" } else { "Выбрать файл…" }));
                    if choose.clicked() { self.choose_relink_file(id); }
                    let folder_search = ui.add_enabled(!self.relink_search_in_flight && self.relinking_media.is_none(), egui::Button::new(if self.relink_search_in_flight { "Поиск по папке…" } else { "Найти все в папке…" }));
                    if folder_search.clicked() { self.choose_relink_folder(); }
                    if ui.button("Позже").clicked() {
                        self.missing_media.remove(0);
                        self.status = "Проект открыт. Некоторые источники пока не подключены.".into();
                    }
                });
                ui.label(egui::RichText::new("«Найти все в папке…» рекурсивно ищет потерянные файлы по имени в выбранной папке и подключает найденные.").small().color(Color32::GRAY));
            });
    }

    fn choose_media(&self) {
        let tx = self.events_tx.clone();
        let repaint = self.repaint_context.clone();
        let start_dir = self.browser_path.clone();
        thread::spawn(move || {
            let mut dialog = rfd::FileDialog::new();
            if start_dir.is_dir() {
                dialog = dialog.set_directory(&start_dir);
            }
            let paths = dialog
                .add_filter(
                    "Видео, аудио и изображения",
                    &[
                        "mp4", "mov", "mkv", "webm", "avi", "mpeg", "mpg", "m4v", "mp3", "wav",
                        "flac", "aac", "m4a", "ogg", "opus", "png", "jpg", "jpeg", "webp", "bmp",
                        "gif", "tif", "tiff", "avif",
                    ],
                )
                .pick_files();
            if let Some(paths) = paths {
                let _ = tx.send(AppEvent::Files(paths));
            }
            wake_gui(&repaint);
        });
    }

    fn choose_media_folder(&self) {
        let tx = self.events_tx.clone();
        let repaint = self.repaint_context.clone();
        let start_dir = self.browser_path.clone();
        thread::spawn(move || {
            let mut dialog = rfd::FileDialog::new();
            if start_dir.is_dir() {
                dialog = dialog.set_directory(&start_dir);
            }
            if let Some(path) = dialog.pick_folder() {
                let _ = tx.send(AppEvent::ImportMediaFolder(path));
            }
            wake_gui(&repaint);
        });
    }

    fn probe_paths(&mut self, paths: Vec<PathBuf>) {
        let mut queued = 0usize;
        for path in paths.into_iter().take(64) {
            if !path.is_file()
                || self.media.iter().any(|asset| asset.path == path)
                || !self.probing_paths.insert(path.clone())
            {
                continue;
            }
            let id = self.next_id;
            match self
                .background_tasks
                .try_send(BackgroundTask::Probe(id, path.clone()))
            {
                Ok(()) => {
                    self.next_id = self.next_id.saturating_add(1);
                    queued += 1;
                }
                Err(_) => {
                    self.probing_paths.remove(&path);
                    self.status = "Очередь импорта заполнена. Подождите завершения анализа.".into();
                    break;
                }
            }
        }
        if queued > 0 {
            self.status = format!("Анализируем {queued} файл(ов) в фоне…");
        }
    }

    fn flush_project_save(&mut self) -> bool {
        let pending_save = self.project_save_worker.take();
        let had_pending_save = pending_save.is_some();
        if let Some((save_id, worker)) = pending_save {
            let _ = worker.join();
            self.completed_project_save_id = self.completed_project_save_id.max(save_id);
        }
        self.saving_project = false;
        self.project_save_queued = false;
        if !self.project_dirty && !had_pending_save {
            return true;
        }
        if self.active_project_path.is_none() && !self.project_dirty {
            return true;
        }

        let path = self
            .active_project_path
            .clone()
            .unwrap_or_else(|| project_path_for_name(&self.project_name, self.lang()));
        self.active_project_path = Some(path.clone());
        let document = self.project_document();
        let thumbnail = Some(self.timeline_rgba.clone().unwrap_or_default());
        match write_project_files(&path, &document, thumbnail) {
            Ok(()) => {
                self.project_dirty = false;
                self.last_autosave = Instant::now();
                self.status = format!("Проект сохранён: {}", path.display());
                true
            }
            Err(error) => {
                self.project_dirty = true;
                self.status = format!("Не удалось сохранить проект: {error}");
                false
            }
        }
    }

    fn save_project(&mut self) {
        if self.saving_project {
            self.project_save_queued = true;
            self.status = "Изменения будут сохранены после текущего сохранения.".into();
            return;
        }
        if let Some((save_id, worker)) = self.project_save_worker.take() {
            let _ = worker.join();
            self.completed_project_save_id = self.completed_project_save_id.max(save_id);
        }
        let path = self
            .active_project_path
            .clone()
            .unwrap_or_else(|| project_path_for_name(&self.project_name, self.lang()));
        self.active_project_path = Some(path.clone());
        self.last_autosave = Instant::now();
        self.saving_project = true;
        self.status = "Сохранение проекта…".into();
        self.next_project_save_id = self.next_project_save_id.saturating_add(1);
        let save_id = self.next_project_save_id;
        let document = self.project_document();
        self.project_dirty = false;
        let thumbnail = self.timeline_rgba.clone().map(|rgba| {
            let (thumb_w, thumb_h) = (
                self.timeline_frame_px.0.max(1),
                self.timeline_frame_px.1.max(1),
            );
            if (thumb_w, thumb_h) == (FRAME_WIDTH as u32, FRAME_HEIGHT as u32) {
                rgba
            } else {
                match image::RgbaImage::from_raw(thumb_w, thumb_h, rgba) {
                    Some(img) => image::imageops::resize(
                        &img,
                        FRAME_WIDTH as u32,
                        FRAME_HEIGHT as u32,
                        image::imageops::FilterType::Triangle,
                    )
                    .into_raw(),
                    None => Vec::new(),
                }
            }
        });
        let tx = self.events_tx.clone();
        let repaint = self.repaint_context.clone();
        let worker = thread::spawn(move || {
            let result = write_project_files(&path, &document, thumbnail)
                .map(|_| format!("Проект сохранён: {}", path.display()));
            let _ = tx.send(AppEvent::ProjectSaved(save_id, result));
            wake_gui(&repaint);
        });
        self.project_save_worker = Some((save_id, worker));
    }

    fn project_document(&self) -> ProjectDocument {
        ProjectDocument {
            version: 9,
            name: self.project_name.clone(),
            media: self.media.clone(),
            clips: self.clips.clone(),
            markers: self.markers.clone(),
            video_tracks: self.video_tracks,
            audio_tracks: self.audio_tracks,
            tracks: self.tracks.clone(),
            use_proxies: self.use_proxies,
            bins: self.bins.clone(),
            master_volume: self.master_volume,
            width: self.width,
            height: self.height,
            fps: self.fps,
            playhead: self.playhead,
        }
    }

    fn open_project(&mut self) {
        if self.project_open_in_flight {
            return;
        }
        if self.screen == AppScreen::Editor && !self.flush_project_save() {
            return;
        }
        self.project_open_in_flight = true;
        let tx = self.events_tx.clone();
        let repaint = self.repaint_context.clone();
        thread::spawn(move || {
            let result = rfd::FileDialog::new()
                .add_filter("Проект Kadrix", &["json", "kadrix"])
                .pick_file()
                .map(|path| read_project_document(&path).map(|document| (document, path)));
            match result {
                Some(result) => {
                    let _ = tx.send(AppEvent::ProjectLoaded(result));
                }
                None => {
                    let _ = tx.send(AppEvent::ProjectOpenCancelled);
                }
            }
            wake_gui(&repaint);
        });
    }

    fn open_project_path(&mut self, path: PathBuf) {
        if self.project_open_in_flight {
            return;
        }
        if self.screen == AppScreen::Editor && !self.flush_project_save() {
            return;
        }
        self.project_open_in_flight = true;
        let tx = self.events_tx.clone();
        let repaint = self.repaint_context.clone();
        thread::spawn(move || {
            let result = read_project_document(&path).map(|document| (document, path));
            let _ = tx.send(AppEvent::ProjectLoaded(result));
            wake_gui(&repaint);
        });
    }

    fn begin_quick_project(&mut self) {
        self.missing_media.clear();
        let default_name = self.t("proj.default_name");
        self.project_name = default_name.to_owned();
        let lang = self.lang();
        self.active_project_path = Some(unique_project_path(&self.project_name, lang));
        self.media.clear();
        self.bins.clear();
        self.active_bin = None;
        self.renaming_bin = false;
        self.pending_delete_bin = false;
        self.clips.clear();
        self.markers.clear();
        self.next_id = 1;
        self.media_thumbnails.clear();
        self.clear_timeline_thumbnail_cache(None);
        self.thumbnail_order.clear();
        self.thumbnail_waiting.clear();
        self.pending_thumbnail_ids.clear();
        self.media_waveforms.clear();
        self.waveform_waiting.clear();
        self.pending_waveform_ids.clear();
        self.selected_media = None;
        self.selected_clip = None;
        self.active_preview = PreviewTarget::Timeline;
        self.timeline_texture = None;
        self.timeline_rgba = None;
        self.playhead = 0.0;
        self.timeline_offset = 0.0;
        self.video_tracks = 1;
        self.audio_tracks = 1;
        self.tracks = vec![TrackControl::default(), TrackControl::default()];
        self.use_proxies = false;
        self.edit_mode = EditMode::Overwrite;
        self.trim_tool = TrimTool::Selection;
        self.width = 1920;
        self.height = 1080;
        self.fps = 24.0;
        self.export_fps_override = None;
        self.undo_stack.clear();
        self.redo_stack.clear();
        self.last_coalesced_edit = None;
        self.last_autosave = Instant::now();
        self.project_dirty = false;
        self.status = self.t("proj.status_created").into();
        self.save_project();
    }

    fn create_configured_project(&mut self) {
        self.missing_media.clear();
        let (width, height) = sanitize_resolution(self.create_width, self.create_height);
        let name = self.create_project_name.trim();
        self.project_name = if name.is_empty() {
            self.t("proj.default_name").into()
        } else {
            name.to_owned()
        };
        self.width = width;
        self.height = height;
        self.fps = sanitize_fps(self.create_fps);
        self.export_fps_override = None;
        self.media.clear();
        self.bins.clear();
        self.active_bin = None;
        self.renaming_bin = false;
        self.pending_delete_bin = false;
        self.clips.clear();
        self.markers.clear();
        self.next_id = 1;
        self.media_thumbnails.clear();
        self.clear_timeline_thumbnail_cache(None);
        self.thumbnail_order.clear();
        self.thumbnail_waiting.clear();
        self.pending_thumbnail_ids.clear();
        self.media_waveforms.clear();
        self.waveform_waiting.clear();
        self.pending_waveform_ids.clear();
        self.selected_media = None;
        self.selected_clip = None;
        self.active_preview = PreviewTarget::Timeline;
        self.timeline_texture = None;
        self.timeline_rgba = None;
        self.playhead = 0.0;
        self.timeline_offset = 0.0;
        self.video_tracks = 1;
        self.audio_tracks = 1;
        self.tracks = vec![TrackControl::default(), TrackControl::default()];
        self.use_proxies = false;
        self.edit_mode = EditMode::Overwrite;
        self.trim_tool = TrimTool::Selection;
        self.undo_stack.clear();
        self.redo_stack.clear();
        self.last_coalesced_edit = None;
        let lang = self.lang();
        self.active_project_path = Some(unique_project_path(&self.project_name, lang));
        self.screen = AppScreen::Editor;
        self.create_project_open = false;
        self.last_autosave = Instant::now();
        self.project_dirty = false;
        self.save_project();
    }

    fn return_to_projects(&mut self, ctx: &egui::Context) {
        if !self.flush_project_save() {
            return;
        }
        self.stop_playback();
        self.stop_source_playback();
        self.screen = AppScreen::Projects;
        self.projects_loaded = false;
        self.refresh_project_cards(ctx);
    }

    fn has_exportable_video(&self) -> bool {
        self.clips.iter().any(|clip| {
            clip.track < self.video_tracks
                && self.media.iter().any(|asset| {
                    asset.id == clip.media_id && asset.has_video && asset.path.is_file()
                })
        })
    }

    fn choose_export(&mut self) {
        if (self.exporting && !self.export_choose_for_queue)
            || self.export_choosing
            || self.pending_export_path.is_some()
        {
            return;
        }
        if !self.has_exportable_video() {
            self.status = "Добавьте доступный видеоклип на дорожку V1–V3 перед экспортом.".into();
            return;
        }
        self.export_choosing = true;
        self.status = "Выберите место сохранения MP4…".into();
        let tx = self.events_tx.clone();
        let repaint = self.repaint_context.clone();
        thread::spawn(move || {
            let path = rfd::FileDialog::new()
                .add_filter("Видео MP4", &["mp4"])
                .set_file_name("kadrix-export.mp4")
                .save_file();
            let _ = tx.send(AppEvent::ExportPathSelected(path));
            wake_gui(&repaint);
        });
    }

    /// Уведомление о предыдущей аварийно завершённой сессии. Проект при
    /// этом не потерян: автосейв пишет файл проекта каждые 60 секунд
    /// атомарно (temp + rename), поэтому достаточно открыть проект.
    fn draw_crash_recovery_notice(&mut self, ctx: &egui::Context) {
        if !self.previous_crash_notice {
            return;
        }
        let mut action: Option<bool> = None;
        egui::Window::new("Предыдущая сессия завершена аварийно")
            .id(egui::Id::new("crash-recovery-notice"))
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.set_min_width(420.0);
                ui.label("Обнаружен след предыдущей сессии NexoraStudio, завершившейся без штатного закрытия.");
                ui.label("Изменения проекта автосохраняются в файл проекта каждые 60 секунд и записываются атомарно, поэтому откройте нужный проект из списка — в нём будет состояние не старше одной минуты правок.");
                ui.horizontal(|ui| {
                    if ui.button("Открыть проекты").clicked() {
                        action = Some(true);
                    }
                    if ui.button("Понятно").clicked() {
                        action = Some(false);
                    }
                });
            });
        if let Some(open_projects) = action {
            self.previous_crash_notice = false;
            if open_projects {
                self.screen = AppScreen::Projects;
                self.status = "Откройте проект со свежим автосохранением.".into();
            }
        }
    }

    fn draw_export_overwrite_dialog(&mut self, ctx: &egui::Context) {
        let Some(path) = self.pending_export_path.clone() else {
            return;
        };
        let mut action = None;
        egui::Window::new("Подтвердить замену файла")
            .id(egui::Id::new("export-overwrite-confirmation"))
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.set_min_width(400.0);
                ui.label("Файл с таким именем уже существует:");
                ui.label(egui::RichText::new(path.display().to_string()).strong());
                ui.label("Заменить его только после успешного завершения нового экспорта?");
                ui.horizontal(|ui| {
                    if ui.button("Заменить после экспорта").clicked() {
                        action = Some(true);
                    }
                    if ui.button(self.t("media.cancel")).clicked() {
                        action = Some(false);
                    }
                });
            });
        if let Some(approved) = action {
            self.pending_export_path = None;
            if approved {
                self.start_export_to(path);
            } else {
                self.status = self.t("export.overwrite_cancelled").into();
            }
        }
    }

    /// Добавить задание в очередь экспорта со снимком текущих параметров.
    /// Если рендер сейчас не выполняется, задание запускается сразу.
    fn enqueue_export(&mut self, path: PathBuf) {
        if path.is_dir() {
            self.status = self.t("export.folder_instead_of_file").into();
            return;
        }
        let (width, height) = export_dimensions(self.export_preset, (self.width, self.height));
        let request = ExportRequest {
            clips: self.clips.clone(),
            assets: self.media.clone(),
            width,
            height,
            fps: sanitize_fps(self.export_fps_override.unwrap_or(self.fps)),
            video_tracks: self.video_tracks,
            audio_tracks: self.audio_tracks,
            tracks: self.tracks.clone(),
            master_volume: self.master_volume,
            profile: self.render_profile,
            use_vaapi: self.use_vaapi && media::vaapi_usable(),
        };
        let label = format!(
            "{width}×{height} · {}",
            self.render_profile.label_for(self.lang())
        );
        let file_name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string());
        self.export_queue.push(ExportQueueItem {
            path,
            label,
            status: ExportJobStatus::Pending,
            request,
        });
        let added = self.t("export.added_to_queue");
        self.status = format!("{added}: {file_name}");
        self.pump_export_queue();
    }

    /// Запустить первое ожидающее задание очереди, если рендер свободен.
    fn pump_export_queue(&mut self) {
        if self.exporting {
            return;
        }
        let statuses: Vec<ExportJobStatus> = self
            .export_queue
            .iter()
            .map(|item| item.status.clone())
            .collect();
        let Some(index) = next_pending_export_job(&statuses) else {
            return;
        };
        let path = self.export_queue[index].path.clone();
        let request = self.export_queue[index].request.clone();
        self.export_queue[index].status = ExportJobStatus::Rendering;
        self.exporting = true;
        self.export_started_at = Some(Instant::now());
        self.last_export_path = None;
        self.export_cancel.store(false, Ordering::Release);
        if let Ok(mut progress) = self.export_progress.lock() {
            *progress = 0.0;
        }
        self.status = "Подготовка MP4-экспорта…".into();
        let tx = self.events_tx.clone();
        let repaint = self.repaint_context.clone();
        let process_slot = self.export_process.clone();
        let cancel = self.export_cancel.clone();
        let export_progress = self.export_progress.clone();
        let worker = thread::spawn(move || {
            let _ = tx.send(AppEvent::ExportStarted);
            wake_gui(&repaint);
            let progress_slot = export_progress.clone();
            let progress_callback: Arc<dyn Fn(f64) + Send + Sync> =
                Arc::new(move |fraction: f64| {
                    if let Ok(mut exported) = progress_slot.lock() {
                        *exported = fraction;
                    }
                });
            let result = media::render_mp4(
                &request.clips,
                &request.assets,
                request.width,
                request.height,
                request.fps,
                request.video_tracks,
                request.audio_tracks,
                &request.tracks,
                request.master_volume,
                request.profile,
                request.use_vaapi,
                &path,
                process_slot,
                cancel,
                progress_callback,
            );
            let output_path = result.is_ok().then_some(path);
            let _ = tx.send(AppEvent::ExportFinished(result, output_path));
            wake_gui(&repaint);
        });
        self.export_worker = Some(worker);
    }

    fn start_export_to(&mut self, path: PathBuf) {
        self.enqueue_export(path);
    }

    fn shortcut_pressed(&self, ctx: &egui::Context, command: &str) -> bool {
        let Some(binding) = self
            .editor_settings
            .shortcuts
            .iter()
            .find(|binding| binding.command == command)
        else {
            return false;
        };
        let active_context = user_settings::command(command)
            .map(|item| item.context)
            .unwrap_or("Общее");
        if (active_context == "Источник" && self.active_preview != PreviewTarget::Source)
            || (active_context == "Таймлайн" && self.active_preview != PreviewTarget::Timeline)
        {
            return false;
        }
        let Some(key) = shortcut_key(&binding.key) else {
            return false;
        };
        ctx.input(|input| {
            let control = input.modifiers.ctrl || input.modifiers.command;
            input.key_pressed(key)
                && user_settings::binding_matches(
                    binding,
                    &format!("{key:?}"),
                    control,
                    input.modifiers.shift,
                    input.modifiers.alt,
                )
        })
    }

    /// Открыть командную палитру с чистым запросом и фокусом в поиске.
    fn open_command_palette(&mut self) {
        self.show_command_palette = true;
        self.command_palette_query.clear();
        self.command_palette_index = 0;
        self.command_palette_focus = true;
    }

    /// Окно командной палитры: поиск, ↑↓/Enter/Esc, клик мышью.
    /// Пока открыта, обычные шорткаты отключены (см. handle_shortcuts).
    fn draw_command_palette(&mut self, ctx: &egui::Context) {
        if !self.show_command_palette {
            return;
        }
        let lang = self.lang();
        let catalog = command_catalog(lang);
        let filtered = filter_command_indices(&catalog, &self.command_palette_query);
        if !filtered.is_empty() && self.command_palette_index >= filtered.len() {
            self.command_palette_index = filtered.len() - 1;
        }
        let (up, down, enter, escape) = ctx.input(|input| {
            (
                input.key_pressed(egui::Key::ArrowUp),
                input.key_pressed(egui::Key::ArrowDown),
                input.key_pressed(egui::Key::Enter),
                input.key_pressed(egui::Key::Escape),
            )
        });
        if escape {
            self.show_command_palette = false;
            return;
        }
        if up {
            self.command_palette_index = self.command_palette_index.saturating_sub(1);
        }
        if down && !filtered.is_empty() {
            self.command_palette_index = (self.command_palette_index + 1).min(filtered.len() - 1);
        }
        if enter && !filtered.is_empty() {
            let id = catalog[filtered[self.command_palette_index]].2;
            self.show_command_palette = false;
            self.run_command(id);
            return;
        }
        let mut open = self.show_command_palette;
        let mut chosen: Option<&'static str> = None;
        egui::Window::new(i18n::tr(lang, "pal.title"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .fixed_size([440.0, 340.0])
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                let response = ui.add(
                    egui::TextEdit::singleline(&mut self.command_palette_query)
                        .hint_text(i18n::tr(lang, "pal.search_hint")),
                );
                if self.command_palette_focus {
                    response.request_focus();
                    self.command_palette_focus = false;
                }
                if response.changed() {
                    self.command_palette_index = 0;
                }
                ui.add_space(6.0);
                egui::ScrollArea::vertical()
                    .max_height(250.0)
                    .show(ui, |ui| {
                        if filtered.is_empty() {
                            ui.label(i18n::tr(lang, "pal.empty"));
                        }
                        for (position, &catalog_index) in filtered.iter().enumerate() {
                            let (title, _keywords, id) = catalog[catalog_index];
                            let item =
                                ui.selectable_label(position == self.command_palette_index, title);
                            if position == self.command_palette_index && (up || down) {
                                item.scroll_to_me(Some(egui::Align::Center));
                            }
                            if item.clicked() {
                                chosen = Some(id);
                            }
                        }
                    });
                ui.add_space(4.0);
                ui.label(
                    egui::RichText::new(i18n::tr(lang, "pal.footer_hint"))
                        .size(12.0)
                        .color(theme::TEXT_SECONDARY),
                );
            });
        self.show_command_palette = open;
        if let Some(id) = chosen {
            self.show_command_palette = false;
            self.run_command(id);
        }
    }

    /// Выполнить команду палитры по id — тела повторяют обработчики
    /// существующих шорткатов и кнопок (без новых механизмов).
    fn run_command(&mut self, id: &str) {
        match id {
            "play_pause" => self.toggle_active_playback(),
            "shuttle_stop" => self.shuttle_stop(),
            "save_project" => self.save_project(),
            "open_project" => self.open_project(),
            "import_media" => self.choose_media(),
            "import_folder" => self.choose_media_folder(),
            "undo" => self.undo(),
            "redo" => self.redo(),
            "history_panel" => self.show_history_panel = !self.show_history_panel,
            "split" => self.split_selected(),
            "delete" => {
                if !self.delete_selected_transition() {
                    self.delete_selected();
                }
            }
            "ripple_delete" => self.ripple_delete_selected(),
            "duplicate" => {
                if let Some(clip_id) = self.selected_clip {
                    self.duplicate_clip(clip_id);
                } else {
                    let msg = self.t("pal.select_clip_first");
                    self.status = msg.into();
                }
            }
            "marker" => self.add_marker(),
            "timeline_start" => {
                self.stop_playback();
                self.playhead = 0.0;
                self.timeline_offset = 0.0;
                self.project_dirty = true;
                self.seek_timeline();
            }
            "timeline_end" => {
                self.stop_playback();
                self.playhead = self.timeline_duration();
                self.project_dirty = true;
                self.seek_timeline();
            }
            "frame_back" => {
                self.stop_playback();
                self.playhead = (self.playhead - 1.0 / self.fps).max(0.0);
                self.project_dirty = true;
                self.seek_timeline();
            }
            "frame_forward" => {
                self.stop_playback();
                self.playhead += 1.0 / self.fps;
                self.project_dirty = true;
                self.seek_timeline();
            }
            "zoom_in" => self.zoom = (self.zoom * 1.15).min(TIMELINE_ZOOM_MAX),
            "zoom_out" => self.zoom = (self.zoom / 1.15).max(TIMELINE_ZOOM_MIN),
            "fit_timeline" => {
                self.timeline_offset = 0.0;
                let duration = self.timeline_duration().max(1.0);
                self.zoom = fit_zoom(duration, self.timeline_view_width);
            }
            "snap" => self.snapping = !self.snapping,
            "safe_zones" => {
                self.editor_settings.show_safe_zones = !self.editor_settings.show_safe_zones;
                self.editor_settings_dirty = true;
            }
            "ws_montage" => self.set_workspace(Workspace::Montage),
            "ws_color" => self.set_workspace(Workspace::Color),
            "ws_sound" => self.set_workspace(Workspace::Sound),
            "ws_export" => self.set_workspace(Workspace::Export),
            "export_queue" => {
                if self.export_choosing || self.pending_export_path.is_some() {
                    let msg = self.t("pal.export_busy");
                    self.status = msg.into();
                } else {
                    self.export_choose_for_queue = true;
                    self.choose_export();
                }
            }
            "mark_in" => self.source_in = self.source_playhead,
            "mark_out" => {
                if let Some(asset) = self
                    .selected_media
                    .and_then(|asset_id| self.media.iter().find(|asset| asset.id == asset_id))
                {
                    self.source_out = self
                        .source_playhead
                        .max(self.source_in + 0.05)
                        .min(asset.duration);
                }
            }
            "tool_selection" => self.trim_tool = TrimTool::Selection,
            "tool_roll" => self.trim_tool = TrimTool::Roll,
            "tool_slip" => self.trim_tool = TrimTool::Slip,
            "tool_slide" => self.trim_tool = TrimTool::Slide,
            "tool_hand" => {
                self.trim_tool = TrimTool::Hand;
                self.view_drag = None;
            }
            "tool_zoom" => {
                self.trim_tool = TrimTool::Zoom;
                self.view_drag = None;
            }
            "edit_insert" => {
                self.edit_mode = EditMode::Insert;
                self.status =
                    "Режим размещения: Insert — новые клипы раздвигают затронутые дорожки в точке курсора."
                        .into();
            }
            "edit_overwrite" => {
                self.edit_mode = EditMode::Overwrite;
                self.status =
                    "Режим размещения: Overwrite — новые клипы заменяют диапазон на затронутых дорожках."
                        .into();
            }
            _ => {}
        }
    }

    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        // Командная палитра (Ctrl+K) — отдельный слой над обычными
        // шорткатами: пока она открыта поиску, остальные не работают.
        if ctx.input(|input| {
            (input.modifiers.ctrl || input.modifiers.command) && input.key_pressed(egui::Key::K)
        }) {
            if self.show_command_palette {
                self.show_command_palette = false;
            } else {
                self.open_command_palette();
            }
            return;
        }
        if self.show_command_palette {
            return;
        }
        if !user_settings::dispatch_allowed(ctx.wants_keyboard_input(), false) {
            return;
        }
        if self.settings_window_open {
            if ctx.input(|input| input.key_pressed(egui::Key::F1)) {
                self.settings_window_open = false;
            }
            return;
        }
        let modal_open = self.create_project_open
            || self.rename_project.is_some()
            || self.delete_project.is_some()
            || self.export_choosing
            || self.pending_export_path.is_some()
            || self.project_load_error.is_some()
            || self.relinking_media.is_some()
            || self.project_open_in_flight
            || !self.missing_media.is_empty();
        if !user_settings::dispatch_allowed(false, modal_open) {
            return;
        }
        if ctx.input(|input| input.key_pressed(egui::Key::F1)) {
            self.settings_window_open = true;
            return;
        }
        if self.shortcut_pressed(ctx, "save_project") {
            self.save_project();
        }
        if self.shortcut_pressed(ctx, "import_media") {
            self.choose_media();
        }
        if self.shortcut_pressed(ctx, "play_pause") {
            self.toggle_active_playback();
        }
        if self.shortcut_pressed(ctx, "shuttle_reverse") {
            self.shuttle_press(false);
        }
        if self.shortcut_pressed(ctx, "shuttle_forward") {
            self.shuttle_press(true);
        }
        if self.shortcut_pressed(ctx, "shuttle_stop") {
            self.shuttle_stop();
        }
        if self.shortcut_pressed(ctx, "toggle_safe_zones") {
            self.editor_settings.show_safe_zones = !self.editor_settings.show_safe_zones;
            self.editor_settings_dirty = true;
        }
        if self.shortcut_pressed(ctx, "mark_in") {
            self.source_in = self.source_playhead;
        }
        if self.shortcut_pressed(ctx, "mark_out") {
            if let Some(asset) = self
                .selected_media
                .and_then(|id| self.media.iter().find(|asset| asset.id == id))
            {
                self.source_out = self
                    .source_playhead
                    .max(self.source_in + 0.05)
                    .min(asset.duration);
            }
        }
        if self.shortcut_pressed(ctx, "timeline_start") {
            self.stop_playback();
            self.playhead = 0.0;
            self.timeline_offset = 0.0;
            self.project_dirty = true;
            self.seek_timeline();
        }
        if self.shortcut_pressed(ctx, "timeline_end") {
            self.stop_playback();
            self.playhead = self.timeline_duration();
            self.project_dirty = true;
            self.seek_timeline();
        }
        if self.shortcut_pressed(ctx, "frame_back") {
            self.stop_playback();
            self.playhead = (self.playhead - 1.0 / self.fps).max(0.0);
            self.project_dirty = true;
            self.seek_timeline();
        }
        if self.shortcut_pressed(ctx, "frame_forward") {
            self.stop_playback();
            self.playhead += 1.0 / self.fps;
            self.project_dirty = true;
            self.seek_timeline();
        }
        if self.shortcut_pressed(ctx, "split_clip") {
            self.split_selected();
        }
        if self.shortcut_pressed(ctx, "ripple_delete") {
            self.ripple_delete_selected();
        } else if self.shortcut_pressed(ctx, "delete_clip") {
            if !self.delete_selected_transition() {
                self.delete_selected();
            }
        }
        if self.shortcut_pressed(ctx, "trim_start") {
            self.ripple_trim_start();
        }
        if self.shortcut_pressed(ctx, "trim_end") {
            self.ripple_trim_end();
        }
        if self.shortcut_pressed(ctx, "toggle_snap") {
            self.snapping = !self.snapping;
        }
        if self.shortcut_pressed(ctx, "edit_mode_insert") {
            self.edit_mode = EditMode::Insert;
            self.status = "Режим размещения: Insert — новые клипы раздвигают затронутые дорожки в точке курсора.".into();
        }
        if self.shortcut_pressed(ctx, "edit_mode_overwrite") {
            self.edit_mode = EditMode::Overwrite;
            self.status = "Режим размещения: Overwrite — новые клипы заменяют диапазон на затронутых дорожках.".into();
        }
        if self.shortcut_pressed(ctx, "tool_selection") {
            self.trim_tool = TrimTool::Selection;
        }
        if self.shortcut_pressed(ctx, "tool_roll") {
            self.trim_tool = TrimTool::Roll;
        }
        if self.shortcut_pressed(ctx, "tool_slip") {
            self.trim_tool = TrimTool::Slip;
        }
        if self.shortcut_pressed(ctx, "tool_slide") {
            self.trim_tool = TrimTool::Slide;
        }
        if self.shortcut_pressed(ctx, "tool_hand") {
            self.trim_tool = TrimTool::Hand;
            self.view_drag = None;
        }
        if self.shortcut_pressed(ctx, "tool_zoom") {
            self.trim_tool = TrimTool::Zoom;
            self.view_drag = None;
        }
        if self.shortcut_pressed(ctx, "roll_prev") {
            self.apply_trim_delta(TrimTool::Roll, -1);
        }
        if self.shortcut_pressed(ctx, "roll_next") {
            self.apply_trim_delta(TrimTool::Roll, 1);
        }
        if self.shortcut_pressed(ctx, "slip_prev") {
            self.apply_trim_delta(TrimTool::Slip, -1);
        }
        if self.shortcut_pressed(ctx, "slip_next") {
            self.apply_trim_delta(TrimTool::Slip, 1);
        }
        if self.shortcut_pressed(ctx, "slide_prev") {
            self.apply_trim_delta(TrimTool::Slide, -1);
        }
        if self.shortcut_pressed(ctx, "slide_next") {
            self.apply_trim_delta(TrimTool::Slide, 1);
        }
        if self.shortcut_pressed(ctx, "add_marker") {
            self.add_marker();
        }
        if self.shortcut_pressed(ctx, "undo") {
            self.undo();
        }
        if self.shortcut_pressed(ctx, "redo") {
            self.redo();
        }
        if self.shortcut_pressed(ctx, "zoom_in") {
            self.zoom = (self.zoom * 1.15).min(TIMELINE_ZOOM_MAX);
        }
        if self.shortcut_pressed(ctx, "zoom_out") {
            self.zoom = (self.zoom / 1.15).max(TIMELINE_ZOOM_MIN);
        }
        if self.shortcut_pressed(ctx, "fit_timeline") {
            self.timeline_offset = 0.0;
            let duration = self.timeline_duration().max(1.0);
            self.zoom = fit_zoom(duration, self.timeline_view_width);
        }
    }

    fn edit_snapshot(
        &self,
    ) -> (
        Vec<Clip>,
        Vec<TimelineMarker>,
        Option<u64>,
        usize,
        usize,
        Vec<TrackControl>,
        f64,
        Vec<MediaBin>,
        Vec<Media>,
    ) {
        (
            self.clips.clone(),
            self.markers.clone(),
            self.selected_clip,
            self.video_tracks,
            self.audio_tracks,
            self.tracks.clone(),
            self.master_volume,
            self.bins.clone(),
            self.media.clone(),
        )
    }

    fn remember_edit(&mut self) {
        self.project_dirty = true;
        self.undo_stack.push(self.edit_snapshot());
        self.trim_history();
        self.redo_stack.clear();
        self.last_coalesced_edit = None;
    }

    fn remember_edit_coalesced(&mut self) {
        let now = Instant::now();
        if self
            .last_coalesced_edit
            .map(|last| now.duration_since(last) < std::time::Duration::from_millis(180))
            .unwrap_or(false)
        {
            return;
        }
        self.remember_edit();
        self.last_coalesced_edit = Some(now);
    }

    fn trim_history(&mut self) {
        let snapshot_items = self.clips.len().saturating_add(self.markers.len()).max(1);
        let limit = (10_000 / snapshot_items).clamp(1, 40);
        while self.undo_stack.len() > limit {
            self.undo_stack.remove(0);
        }
        while self.redo_stack.len() > limit {
            self.redo_stack.remove(0);
        }
    }

    fn split_selected(&mut self) {
        let Some(id) = self.selected_clip else {
            return;
        };
        let Some(clip) = self.clips.iter().find(|clip| clip.id == id).cloned() else {
            return;
        };
        let has_partner = linked_counterpart(&self.clips, &clip, self.video_tracks).is_some();
        if let Some(error) = self.ambiguous_link_error_for(&clip) {
            self.status = error;
            return;
        }
        if let Some(error) = self.clip_edit_error(&clip) {
            self.status = error;
            return;
        }
        let Some(outcome) = split_clip_with_linked(
            &self.clips,
            id,
            self.playhead,
            self.next_id,
            self.video_tracks,
        ) else {
            self.status = if has_partner {
                "Курсор должен находиться внутри обоих связанных клипов.".into()
            } else {
                "Курсор должен находиться внутри выбранного клипа.".into()
            };
            return;
        };
        self.remember_edit();
        self.next_id = self.next_id.saturating_add(outcome.consumed_ids);
        self.clips = outcome.clips;
        self.selected_clip = Some(outcome.right_id);
        self.status = if outcome.consumed_ids > 1 {
            "Связанная пара разрезана в позиции курсора.".into()
        } else {
            "Клип разделён.".into()
        };
        self.seek_timeline();
    }

    fn delete_selected(&mut self) {
        let Some(id) = self.selected_clip else {
            return;
        };
        let Some(clip) = self.clips.iter().find(|clip| clip.id == id).cloned() else {
            return;
        };
        let ids = linked_delete_ids(&self.clips, &clip, self.video_tracks);
        if let Some(error) = self.ambiguous_link_error_for(&clip) {
            self.status = error;
            return;
        }
        if let Some(error) = self.clip_edit_error(&clip) {
            self.status = error;
            return;
        }
        let has_partner = ids.len() > 1;
        self.remember_edit();
        self.clips.retain(|clip| !ids.contains(&clip.id));
        self.selected_clip = None;
        self.status = if has_partner {
            "Клип и его связанный партнёр удалены с таймлайна (исходники в медиатеке сохранены). Undo вернёт пару.".into()
        } else {
            "Клип удалён.".into()
        };
        self.seek_timeline();
    }

    fn ripple_delete_selected(&mut self) {
        let Some(id) = self.selected_clip else {
            return;
        };
        let Some(removed) = self.clips.iter().find(|clip| clip.id == id).cloned() else {
            return;
        };
        if let Some(error) = self.ambiguous_link_error_for(&removed) {
            self.status = error;
            return;
        }
        let partner = linked_counterpart(&self.clips, &removed, self.video_tracks).cloned();
        if let Some(error) = self.clip_edit_error(&removed) {
            self.status = error;
            return;
        }
        if let Some(partner) = &partner {
            if (partner.start - removed.start).abs() > 1e-9
                || (partner.end() - removed.end()).abs() > 1e-9
            {
                self.status = "У связанной пары разные границы — ripple-удаление со сдвигом невозможно без рассинхронизации. Разорвите связь и удалите клипы по отдельности.".into();
                return;
            }
        }
        let mut ids = vec![id];
        if let Some(partner) = &partner {
            ids.push(partner.id);
        }
        let has_partner = ids.len() > 1;
        self.remember_edit();
        self.clips.retain(|clip| !ids.contains(&clip.id));
        // Сдвиг — по каждой дорожке отдельно: заблокированная дорожка не
        // двигается, на остальных пустота закрывается; клип, наезжающий на
        // границу удалённого диапазона, не сдвигается и не перекрывается.
        let track_total = self.video_tracks + self.audio_tracks;
        let mut any_locked = false;
        for track in 0..track_total {
            if self.track_locked(track) {
                any_locked = true;
                continue;
            }
            let mut ordered: Vec<(u64, f64, f64)> = self
                .clips
                .iter()
                .filter(|clip| clip.track == track)
                .map(|clip| (clip.id, clip.start, clip.end()))
                .collect();
            ordered.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
            let intervals: Vec<(f64, f64)> = ordered
                .iter()
                .map(|&(_, start, end)| (start, end))
                .collect();
            let new_starts = ripple_delete_starts(&intervals, removed.start, removed.end(), false);
            for ((clip_id, _, _), new_start) in ordered.iter().zip(new_starts) {
                if let Some(clip) = self.clips.iter_mut().find(|clip| clip.id == *clip_id) {
                    clip.start = new_start;
                }
            }
        }
        self.markers
            .retain(|marker| marker.at < removed.start || marker.at >= removed.end());
        for marker in self
            .markers
            .iter_mut()
            .filter(|marker| marker.at >= removed.end())
        {
            marker.at -= removed.duration;
        }
        if self.playhead >= removed.end() {
            self.playhead -= removed.duration;
        } else if self.playhead >= removed.start {
            self.playhead = removed.start;
        }
        self.selected_clip = None;
        self.status = if any_locked {
            "Клип удалён со сдвигом на разблокированных дорожках; заблокированные дорожки не сдвинулись."
                .into()
        } else if has_partner {
            "Связанная пара удалена, таймлайн схлопнут.".into()
        } else {
            "Клип удалён, дорожка схлопнута.".into()
        };
        self.seek_timeline();
    }

    fn ripple_trim_start(&mut self) {
        let Some(id) = self.selected_clip else {
            return;
        };
        let Some(index) = self.clips.iter().position(|clip| clip.id == id) else {
            return;
        };
        let clip = self.clips[index].clone();
        let Some((cut, new_source_in, new_duration)) = trimmed_start_at(&clip, self.playhead)
        else {
            self.status = "Курсор должен находиться внутри клипа для Q.".into();
            return;
        };
        if let Some(error) = self.clip_edit_error(&clip) {
            self.status = error;
            return;
        }
        let partner = linked_counterpart(&self.clips, &clip, self.video_tracks).cloned();
        let mut partner_values: Option<(f64, f64)> = None;
        if let Some(partner) = &partner {
            match counterpart_trimmed_start_values(&clip, partner, self.playhead) {
                Some(values) => partner_values = Some(values),
                None => {
                    self.status =
                        "Курсор должен находиться внутри обоих связанных клипов (Q).".into();
                    return;
                }
            }
        }
        self.remember_edit();
        self.clips[index].source_in = new_source_in;
        self.clips[index].duration = new_duration;
        if let (Some(partner), Some((partner_source_in, partner_duration))) =
            (&partner, partner_values)
        {
            if let Some(partner_index) = self.clips.iter().position(|clip| clip.id == partner.id) {
                self.clips[partner_index].source_in = partner_source_in;
                self.clips[partner_index].duration = partner_duration;
            }
        }
        for later in self
            .clips
            .iter_mut()
            .filter(|other| other.id != id && other.start >= clip.end() - 0.001)
        {
            later.start = (later.start - cut).max(0.0);
        }
        let trim_at = clip.start + cut;
        self.markers
            .retain(|marker| marker.at < clip.start || marker.at >= trim_at);
        for marker in self
            .markers
            .iter_mut()
            .filter(|marker| marker.at >= trim_at)
        {
            marker.at -= cut;
        }
        self.playhead = (self.playhead - cut).max(clip.start);
        self.status = "Начало обрезано в позиции курсора с ripple-сдвигом.".into();
        self.seek_timeline();
    }

    fn ripple_trim_end(&mut self) {
        let Some(id) = self.selected_clip else {
            return;
        };
        let Some(index) = self.clips.iter().position(|clip| clip.id == id) else {
            return;
        };
        let clip = self.clips[index].clone();
        let keep = self.playhead - clip.start;
        if keep < 0.05 || keep >= clip.duration - 0.05 {
            self.status = "Курсор должен находиться внутри клипа для W.".into();
            return;
        }
        let removed_tail = clip.duration - keep;
        if let Some(error) = self.clip_edit_error(&clip) {
            self.status = error;
            return;
        }
        let partner = linked_counterpart(&self.clips, &clip, self.video_tracks).cloned();
        let mut partner_keep: Option<f64> = None;
        if let Some(partner) = &partner {
            match counterpart_trim_end_keep(&clip, partner, self.playhead) {
                Some(partner_keep_value) => partner_keep = Some(partner_keep_value),
                None => {
                    self.status =
                        "Курсор должен находиться внутри обоих связанных клипов (W).".into();
                    return;
                }
            }
        }
        self.remember_edit();
        self.clips[index].duration = keep;
        if let (Some(partner), Some(partner_keep)) = (&partner, partner_keep) {
            if let Some(partner_index) = self.clips.iter().position(|clip| clip.id == partner.id) {
                self.clips[partner_index].duration = partner_keep;
            }
        }
        for later in self
            .clips
            .iter_mut()
            .filter(|other| other.id != id && other.start >= clip.end() - 0.001)
        {
            later.start = (later.start - removed_tail).max(0.0);
        }
        let trim_at = self.playhead;
        let old_end = clip.end();
        self.markers
            .retain(|marker| marker.at < trim_at || marker.at >= old_end);
        for marker in self
            .markers
            .iter_mut()
            .filter(|marker| marker.at >= old_end)
        {
            marker.at -= removed_tail;
        }
        self.status = "Конец обрезан в позиции курсора с ripple-сдвигом.".into();
        self.seek_timeline();
    }

    fn add_marker(&mut self) {
        let colors = [
            [56, 189, 248],
            [250, 204, 21],
            [248, 113, 113],
            [192, 132, 252],
            [74, 222, 128],
        ];
        let number = next_marker_number(&self.markers);
        self.remember_edit();
        self.markers.push(TimelineMarker {
            at: self.playhead.max(0.0),
            label: format!("M{number}"),
            color: colors[(number - 1) % colors.len()],
        });
        self.status = format!(
            "Маркер M{number} добавлен на {:.2} сек.",
            self.playhead.max(0.0)
        );
    }

    /// Прыжок по истории назад на N шагов существующим undo()
    /// (каждый шаг двигает снимки между стеками как Ctrl+Z).
    fn history_jump_back(&mut self, steps: usize) {
        for _ in 0..steps {
            if self.undo_stack.is_empty() {
                break;
            }
            self.undo();
        }
    }

    /// Прыжок по истории вперёд на N шагов существующим redo().
    fn history_jump_forward(&mut self, steps: usize) {
        for _ in 0..steps {
            if self.redo_stack.is_empty() {
                break;
            }
            self.redo();
        }
    }

    /// Панель истории правок: список снимков undo-стека (сверху старые),
    /// текущее состояние и будущие состояния redo-стека. Клик по строке —
    /// прыжок к этому состоянию серией undo/redo; снимки остаются
    /// доступными для обычных Ctrl+Z/Ctrl+Y после прыжка.
    fn draw_history_panel(&mut self, ctx: &egui::Context) {
        if !self.show_history_panel {
            return;
        }
        let lang = self.lang();
        let mut open = self.show_history_panel;
        let mut jump_back: Option<usize> = None;
        let mut jump_forward: Option<usize> = None;
        egui::Window::new(i18n::tr(lang, "hist.title"))
            .open(&mut open)
            .anchor(egui::Align2::RIGHT_CENTER, Vec2::new(-12.0, 0.0))
            .default_width(300.0)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(
                            !self.undo_stack.is_empty(),
                            egui::Button::new(i18n::tr(lang, "hist.undo")),
                        )
                        .clicked()
                    {
                        self.undo();
                    }
                    if ui
                        .add_enabled(
                            !self.redo_stack.is_empty(),
                            egui::Button::new(i18n::tr(lang, "hist.redo")),
                        )
                        .clicked()
                    {
                        self.redo();
                    }
                });
                ui.add_space(4.0);
                egui::ScrollArea::vertical()
                    .max_height(420.0)
                    .show(ui, |ui| {
                        let undo_len = self.undo_stack.len();
                        if undo_len == 0 && self.redo_stack.is_empty() {
                            ui.label(i18n::tr(lang, "hist.empty"));
                        }
                        for (index, snapshot) in self.undo_stack.iter().enumerate() {
                            let label = format!(
                                "№{} · {}: {} · {}: {}",
                                index + 1,
                                i18n::tr(lang, "hist.clips_word"),
                                snapshot.0.len(),
                                i18n::tr(lang, "hist.markers_word"),
                                snapshot.1.len()
                            );
                            if ui.selectable_label(false, label).clicked() {
                                jump_back = Some(undo_len - index);
                            }
                        }
                        ui.label(
                            egui::RichText::new(format!(
                                "{} · {}: {} · {}: {}",
                                i18n::tr(lang, "hist.now"),
                                i18n::tr(lang, "hist.clips_word"),
                                self.clips.len(),
                                i18n::tr(lang, "hist.markers_word"),
                                self.markers.len()
                            ))
                            .strong(),
                        );
                        let redo_len = self.redo_stack.len();
                        for position in 0..redo_len {
                            let snapshot = &self.redo_stack[redo_len - 1 - position];
                            let label = format!(
                                "№{} · {}: {} · {}: {}",
                                undo_len + 2 + position,
                                i18n::tr(lang, "hist.clips_word"),
                                snapshot.0.len(),
                                i18n::tr(lang, "hist.markers_word"),
                                snapshot.1.len()
                            );
                            let text = egui::RichText::new(label).color(theme::TEXT_SECONDARY);
                            if ui.selectable_label(false, text).clicked() {
                                jump_forward = Some(position + 1);
                            }
                        }
                    });
                ui.add_space(4.0);
                ui.label(
                    egui::RichText::new(i18n::tr(lang, "hist.footer_hint"))
                        .size(12.0)
                        .color(theme::TEXT_SECONDARY),
                );
            });
        self.show_history_panel = open;
        if let Some(steps) = jump_back {
            self.history_jump_back(steps);
        }
        if let Some(steps) = jump_forward {
            self.history_jump_forward(steps);
        }
    }

    fn undo(&mut self) {
        if let Some(previous) = self.undo_stack.pop() {
            self.project_dirty = true;
            self.redo_stack.push(self.edit_snapshot());
            (
                self.clips,
                self.markers,
                self.selected_clip,
                self.video_tracks,
                self.audio_tracks,
                self.tracks,
                self.master_volume,
                self.bins,
                self.media,
            ) = previous;
            self.trim_history();
            self.seek_timeline();
        }
    }

    fn redo(&mut self) {
        if let Some(next) = self.redo_stack.pop() {
            self.project_dirty = true;
            self.undo_stack.push(self.edit_snapshot());
            (
                self.clips,
                self.markers,
                self.selected_clip,
                self.video_tracks,
                self.audio_tracks,
                self.tracks,
                self.master_volume,
                self.bins,
                self.media,
            ) = next;
            self.trim_history();
            self.seek_timeline();
        }
    }

    fn toggle_active_playback(&mut self) {
        if self.active_preview == PreviewTarget::Source {
            if self.source_playing {
                self.stop_source_playback();
            } else if let Some(asset) = self
                .selected_media
                .and_then(|id| {
                    self.media
                        .iter()
                        .find(|asset| asset.id == id && (asset.has_audio || asset.has_video))
                })
                .cloned()
            {
                self.play_source_media(
                    asset,
                    self.source_playhead,
                    (self.source_out - self.source_playhead).max(0.1),
                );
            }
        } else {
            self.toggle_playback();
        }
    }

    /// Нажатие J/L: обычные стримы останавливаются (звук на шаттле
    /// отключён — обратного звука у прямого ffplay нет), скорость растёт
    /// по лестнице shuttle_step_rate. Дальше позиция едет в advance_shuttle.
    fn shuttle_press(&mut self, forward: bool) {
        let rate = shuttle_step_rate(self.shuttle_rate, forward);
        self.stop_playback();
        self.stop_source_playback();
        self.shuttle_rate = rate;
        self.shuttle_tick = Instant::now();
        self.status = format!(
            "Шаттл: {rate}× — J быстрее назад, L быстрее вперёд, K или пробел — стоп (звук отключён)."
        );
        if self.active_preview == PreviewTarget::Timeline {
            self.seek_timeline();
        }
        if let Some(ctx) = &self.repaint_context {
            ctx.request_repaint();
        }
    }

    fn shuttle_stop(&mut self) {
        if self.shuttle_rate != 0.0 {
            self.shuttle_rate = 0.0;
            self.status = "Шаттл остановлен.".into();
            match self.active_preview {
                PreviewTarget::Timeline => self.seek_timeline(),
                PreviewTarget::Source => self.refresh_source_preview(),
            }
        }
    }

    /// Кадровый ход шаттла: позиция активного монитора едет со скоростью
    /// shuttle_rate через обычный paused-seek путь (поколения кадров
    /// отбрасывают устаревшие запросы). На границе диапазона — стоп.
    fn advance_shuttle(&mut self) {
        let now = Instant::now();
        let dt = now
            .duration_since(self.shuttle_tick)
            .as_secs_f64()
            .clamp(0.0, 0.25);
        self.shuttle_tick = now;
        match self.active_preview {
            PreviewTarget::Timeline => {
                let duration = self.timeline_duration();
                let next = self.playhead + self.shuttle_rate * dt;
                if (self.shuttle_rate > 0.0 && next >= duration)
                    || (self.shuttle_rate < 0.0 && next <= 0.0)
                {
                    self.playhead = if self.shuttle_rate > 0.0 {
                        duration
                    } else {
                        0.0
                    };
                    self.shuttle_rate = 0.0;
                    self.status = "Шаттл остановлен на границе таймлайна.".into();
                } else {
                    self.playhead = next.clamp(0.0, duration.max(0.0));
                }
                self.project_dirty = true;
                if self.playhead > self.timeline_offset + 35.0 {
                    self.timeline_offset = self.playhead - 30.0;
                } else if self.playhead < self.timeline_offset {
                    self.timeline_offset = self.playhead;
                }
                self.seek_timeline();
            }
            PreviewTarget::Source => {
                let Some(asset) = self
                    .selected_media
                    .and_then(|id| self.media.iter().find(|asset| asset.id == id))
                    .cloned()
                else {
                    self.shuttle_rate = 0.0;
                    return;
                };
                let lo = self.source_in.min(asset.duration).max(0.0);
                let hi = self.source_out.clamp(lo, asset.duration.max(lo));
                let next = self.source_playhead + self.shuttle_rate * dt;
                if (self.shuttle_rate > 0.0 && next >= hi)
                    || (self.shuttle_rate < 0.0 && next <= lo)
                {
                    self.source_playhead = if self.shuttle_rate > 0.0 { hi } else { lo };
                    self.shuttle_rate = 0.0;
                    self.status = "Шаттл остановлен на границе источника.".into();
                } else {
                    self.source_playhead = next.clamp(lo, hi);
                }
                if asset.has_video {
                    self.request_frame(
                        PreviewTarget::Source,
                        asset.path,
                        self.source_playhead.max(0.0),
                        None,
                    );
                }
            }
        }
        if let Some(ctx) = &self.repaint_context {
            ctx.request_repaint();
        }
    }

    fn toggle_playback(&mut self) {
        if self.playing {
            self.stop_playback();
        } else {
            self.stop_source_playback();
            self.active_preview = PreviewTarget::Timeline;
            self.playing = true;
            self.last_tick = Instant::now();
            self.playback_clip_ids.clear();
            self.playback_audio_clip_ids.clear();
            self.playback_audio_volumes.clear();
            self.audio_restart_requested = true;
            self.start_playback_for_cursor();
            self.last_tick = Instant::now();
        }
    }

    fn advance_playback(&mut self) {
        let now = Instant::now();
        if self.playing {
            if self.timeline_scrubbing {
                // Позицию ведёт рука на линейке, а не аудиочасы.
            } else {
                let audio_position =
                    if self.audio_engine.is_running() && !self.audio_engine.is_source() {
                        self.audio_engine.position()
                    } else {
                        None
                    };
                match audio_position {
                    Some(position) => self.playhead = position,
                    None => {
                        self.playhead += now
                            .duration_since(self.last_tick)
                            .as_secs_f64()
                            .clamp(0.0, 1.0);
                    }
                }
            }
            let duration = self.timeline_duration();
            if !self.timeline_scrubbing
                && self.loop_playback
                && duration > 0.0
                && self.playhead >= duration
            {
                self.playhead %= duration;
                self.timeline_offset = 0.0;
                self.playback_clip_ids.clear();
                self.playback_audio_clip_ids.clear();
                self.playback_audio_volumes.clear();
                self.audio_restart_requested = true;
                self.clear_next_playback();
                self.start_playback_for_cursor();
            }
            self.project_dirty = true;
            if self.playhead > self.timeline_offset + 35.0 {
                self.timeline_offset = self.playhead - 30.0;
            }
            if !self.timeline_scrubbing {
                let (video_ids, audio_ids, audio_volumes) =
                    self.playback_clip_signatures(self.playhead);
                if video_ids != self.playback_clip_ids
                    || audio_ids != self.playback_audio_clip_ids
                    || audio_volumes != self.playback_audio_volumes
                {
                    self.start_playback_for_cursor();
                }
                self.maybe_preroll_next_segment();
            }
            if self.playback_clip_ids.is_empty()
                && self.playback_audio_clip_ids.is_empty()
                && self.playhead > self.timeline_duration()
            {
                self.stop_playback();
            }
        }
        self.last_tick = now;
    }

    fn timeline_duration(&self) -> f64 {
        self.clips
            .iter()
            .filter(|clip| clip.track < self.video_tracks + self.audio_tracks)
            .map(Clip::end)
            .fold(0.0, f64::max)
    }

    fn active_playback_clips(&self, at: f64) -> Vec<Clip> {
        let mut active: Vec<Clip> = self
            .clips
            .iter()
            .filter(|clip| {
                if at < clip.start || at >= clip.end() {
                    return false;
                }
                let Some(asset) = self
                    .media
                    .iter()
                    .find(|asset| asset.id == clip.media_id && asset.path.is_file())
                else {
                    return false;
                };
                if clip.track < self.video_tracks {
                    asset.has_video || asset.has_audio
                } else {
                    clip.track < self.video_tracks + self.audio_tracks && asset.has_audio
                }
            })
            .cloned()
            .collect();
        active.sort_by(|left, right| {
            left.track
                .cmp(&right.track)
                .then_with(|| left.start.total_cmp(&right.start))
        });
        active
    }

    fn playback_clip_signatures(&self, at: f64) -> (Vec<u64>, Vec<u64>, Vec<(u64, u32, u32)>) {
        let active = self.active_playback_clips(at);
        let mut video_ids: Vec<u64> = active
            .iter()
            .filter(|clip| {
                clip.track < self.video_tracks
                    && media::video_track_visible(&self.tracks, clip.track, self.video_tracks)
                    && self
                        .media
                        .iter()
                        .any(|asset| asset.id == clip.media_id && asset.has_video)
            })
            .map(|clip| clip.id)
            .collect();
        for e in media::effective_transitions(&self.clips, &self.media, self.video_tracks) {
            let (w0, w1) = e.window();
            if at >= w0
                && at < w1
                && media::video_track_visible(&self.tracks, e.track, self.video_tracks)
            {
                for id in [e.left_id, e.right_id] {
                    if !video_ids.contains(&id) {
                        video_ids.push(id);
                    }
                }
            }
        }
        let audible = |clip: &Clip| {
            media::audible_volume(clip, &self.tracks, self.master_volume) > 0.0001
                && media::track_audio_audible(&self.tracks, clip.track, self.video_tracks)
                && self
                    .media
                    .iter()
                    .any(|asset| asset.id == clip.media_id && asset.has_audio)
        };
        let audio_ids = active
            .iter()
            .filter(|clip| audible(clip))
            .map(|clip| clip.id)
            .collect();
        let audio_volumes = active
            .iter()
            .filter(|clip| audible(clip))
            .map(|clip| {
                let millis = (media::audible_volume(clip, &self.tracks, self.master_volume)
                    * 1000.0)
                    .round()
                    .clamp(0.0, 8000.0) as u32;
                let speed_millis = (clip.speed.clamp(0.25, 4.0) * 1000.0).round() as u32;
                (clip.id, millis, speed_millis)
            })
            .collect();
        (video_ids, audio_ids, audio_volumes)
    }

    /// Биты клипа для «Авто бит»: из кэша сессии или одноразовый
    /// потоковый анализ его аудио (0.2–180 с моно 8 кГц). Возвращает
    /// времена в локальной шкале таймлайна клипа.
    fn clip_beats_for(&self, clip: &Clip) -> Vec<f64> {
        let key = (
            clip.media_id,
            (clip.source_in * 100.0).round() as i64,
            (clip.duration * 100.0).round() as i64,
            (clip.speed * 100.0).round() as i64,
        );
        if let Ok(cache) = self.beat_cache.lock() {
            if let Some(beats) = cache.get(&key) {
                return beats.clone();
            }
        }
        let beats = match self.media.iter().find(|asset| asset.id == clip.media_id) {
            Some(asset) => {
                let speed = clip.speed.clamp(0.25, 4.0);
                media::detect_beats(&asset.path, clip.source_in, clip.duration * speed)
                    .into_iter()
                    .map(|beat| beat / speed)
                    .collect()
            }
            None => Vec::new(),
        };
        if let Ok(mut cache) = self.beat_cache.lock() {
            cache.insert(key, beats.clone());
        }
        beats
    }

    fn video_layers_for_range(
        &self,
        seg_start: f64,
        seg_end: f64,
        instant: bool,
        proxy: bool,
    ) -> Vec<PreviewLayer> {
        let effs = media::effective_transitions(&self.clips, &self.media, self.video_tracks);
        let mut layers: Vec<PreviewLayer> = Vec::new();
        for clip in &self.clips {
            if clip.track >= self.video_tracks
                || !media::video_track_visible(&self.tracks, clip.track, self.video_tracks)
            {
                continue;
            }
            let Some(asset) = self
                .media
                .iter()
                .find(|asset| asset.id == clip.media_id && asset.has_video && asset.path.is_file())
            else {
                continue;
            };
            let nominal = if instant {
                seg_start >= clip.start && seg_start < clip.end()
            } else {
                clip.start < seg_end && clip.end() > seg_start
            };
            let eff_in = effs.iter().find(|e| e.right_id == clip.id).copied();
            let eff_out = effs.iter().find(|e| e.left_id == clip.id).copied();
            let in_window = eff_in.map_or(false, |e| {
                let (w0, w1) = e.window();
                if instant {
                    seg_start >= w0 && seg_start < w1
                } else {
                    w0 < seg_end && w1 > seg_start
                }
            });
            let out_window = eff_out.map_or(false, |e| {
                let (w0, w1) = e.window();
                if instant {
                    seg_start >= w0 && seg_start < w1
                } else {
                    w0 < seg_end && w1 > seg_start
                }
            });
            if !nominal && !in_window && !out_window {
                continue;
            }
            let blend_in = if in_window {
                eff_in.map(|e| {
                    let (w0, _) = e.window();
                    media::LayerBlend {
                        kind: e.kind,
                        progress: ((seg_start - w0) / e.duration.max(0.001)).clamp(0.0, 1.0),
                        offset: w0 - seg_start,
                        duration: e.duration,
                    }
                })
            } else {
                None
            };
            let blend_out = if out_window {
                eff_out.map(|e| {
                    let (w0, _) = e.window();
                    media::LayerBlend {
                        kind: e.kind,
                        progress: ((seg_start - w0) / e.duration.max(0.001)).clamp(0.0, 1.0),
                        offset: w0 - seg_start,
                        duration: e.duration,
                    }
                })
            } else {
                None
            };
            layers.push(PreviewLayer {
                path: if proxy {
                    self.preview_path_for(asset)
                } else {
                    asset.path.clone()
                },
                source_at: preview_source_at(clip, asset.duration, seg_start),
                clip: clip.clone(),
                transition_gain: 1.0,
                fade_in: 0.0,
                fade_out: 0.0,
                elapsed: seg_start - clip.start,
                blend_in,
                blend_out,
                text_beats: Vec::new(),
            });
        }
        for layer in &mut layers {
            if !layer.clip.title.trim().is_empty() && layer.clip.resolved_text_style().beat_sync {
                layer.text_beats = self.clip_beats_for(&layer.clip);
            }
        }
        layers.sort_by(|a, b| {
            a.clip
                .track
                .cmp(&b.clip.track)
                .then_with(|| a.clip.start.total_cmp(&b.clip.start))
        });
        layers
    }

    fn active_video_layers(&self, seg_start: f64) -> Vec<PreviewLayer> {
        let seg_end = self.next_video_boundary(seg_start);
        self.video_layers_for_range(seg_start, seg_end, false, true)
    }

    fn start_playback_for_cursor(&mut self) {
        let (video_ids, audio_ids, audio_volumes) = self.playback_clip_signatures(self.playhead);
        let video_changed = video_ids != self.playback_clip_ids;
        let audio_changed = audio_ids != self.playback_audio_clip_ids
            || audio_volumes != self.playback_audio_volumes;
        if !video_changed && !audio_changed && !self.audio_restart_requested {
            return;
        }
        self.playback_clip_ids = video_ids;
        self.playback_audio_clip_ids = audio_ids;
        self.playback_audio_volumes = audio_volumes;

        if video_changed {
            let boundary = self.next_video_boundary(self.playhead);
            let promoted = self.next_playback_stop.is_some()
                && self.playhead >= self.next_segment_boundary - 0.001;
            self.stop_video_playback_stream();
            if promoted {
                if let Some(hold) = self.next_playback_hold.take() {
                    hold.store(true, Ordering::Release);
                }
                self.playback_stop = self.next_playback_stop.take();
                if let Ok(mut dst) = self.playback_decoder.lock() {
                    if let Ok(mut src) = self.next_playback_decoder.lock() {
                        *dst = src.take();
                    }
                }
                self.timeline_generation
                    .store(self.next_playback_generation, Ordering::Release);
            } else {
                self.clear_next_playback();
                let segment_duration = (boundary - self.playhead).max(0.05);
                let generation = self.timeline_generation.fetch_add(1, Ordering::AcqRel) + 1;
                let stopped = Arc::new(AtomicBool::new(false));
                self.playback_stop = Some(stopped.clone());
                let (canvas_w, canvas_h) = self.timeline_canvas_px(true);
                if let Err(error) = media::start_playback_decoder(
                    self.active_video_layers(self.playhead),
                    segment_duration,
                    PreviewTarget::Timeline,
                    self.fps,
                    stopped,
                    self.frame_tx.clone(),
                    generation,
                    self.playback_decoder.clone(),
                    self.repaint_waker(),
                    canvas_w,
                    canvas_h,
                    None,
                    self.use_vaapi && media::vaapi_usable(),
                ) {
                    self.status = format!("Не удалось запустить предпросмотр: {error}");
                }
            }
            self.next_segment_boundary = 0.0;
        }

        if audio_changed || self.audio_restart_requested {
            self.restart_timeline_audio();
        }
    }

    fn next_video_boundary(&self, from: f64) -> f64 {
        let mut best = self.timeline_duration();
        for clip in &self.clips {
            if clip.track < self.video_tracks {
                for time in [clip.start, clip.end()] {
                    if time > from + 0.0001 && time < best {
                        best = time;
                    }
                }
            }
        }
        for e in media::effective_transitions(&self.clips, &self.media, self.video_tracks) {
            let (w0, w1) = e.window();
            for time in [w0, w1] {
                if time > from + 0.0001 && time < best {
                    best = time;
                }
            }
        }
        best
    }

    fn clear_next_playback(&mut self) {
        if let Some(stop) = self.next_playback_stop.take() {
            stop.store(true, Ordering::Release);
        }
        if let Some(hold) = self.next_playback_hold.take() {
            hold.store(true, Ordering::Release);
        }
        if let Ok(mut decoder) = self.next_playback_decoder.lock() {
            if let Some(mut child) = decoder.take() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
        self.next_segment_boundary = 0.0;
    }

    /// Готовит декодер следующего сегмента заранее (минимум за 2 с до
    /// стыка): процесс уже запущен и перемотан, кадры удерживаются до
    /// промоушена на границе, поэтому стык проходит без паузы.
    fn maybe_preroll_next_segment(&mut self) {
        if !self.playing || self.next_playback_stop.is_some() {
            return;
        }
        let boundary = self.next_video_boundary(self.playhead);
        if boundary - self.playhead > 2.0 || boundary <= self.playhead {
            return;
        }
        let layers = self.active_video_layers(boundary + 0.0001);
        if layers.is_empty() {
            return;
        }
        let seg_end = self.next_video_boundary(boundary + 0.0001);
        let generation = self.timeline_generation.fetch_add(1, Ordering::AcqRel) + 1;
        let stopped = Arc::new(AtomicBool::new(false));
        let hold = Arc::new(AtomicBool::new(false));
        let (canvas_w, canvas_h) = self.timeline_canvas_px(true);
        if media::start_playback_decoder(
            layers,
            (seg_end - boundary).max(0.05),
            PreviewTarget::Timeline,
            self.fps,
            stopped.clone(),
            self.frame_tx.clone(),
            generation,
            self.next_playback_decoder.clone(),
            self.repaint_waker(),
            canvas_w,
            canvas_h,
            Some(hold.clone()),
            self.use_vaapi && media::vaapi_usable(),
        )
        .is_ok()
        {
            self.next_playback_stop = Some(stopped);
            self.next_playback_hold = Some(hold);
            self.next_playback_generation = generation;
            self.next_segment_boundary = boundary;
        }
    }

    fn audio_graph_signature_at(&self, from: f64) -> Vec<(u64, u32, u32)> {
        let mut signature: Vec<(u64, u32, u32)> = self
            .clips
            .iter()
            .filter(|clip| clip.duration > 0.0 && clip.end() > from)
            .filter(|clip| {
                self.media.iter().any(|asset| {
                    asset.id == clip.media_id && asset.has_audio && asset.path.is_file()
                })
            })
            .filter(|clip| {
                media::track_audio_audible(&self.tracks, clip.track, self.video_tracks)
                    && media::audible_volume(clip, &self.tracks, self.master_volume) > 0.0001
            })
            .map(|clip| {
                let millis = (media::audible_volume(clip, &self.tracks, self.master_volume)
                    * 1000.0)
                    .round()
                    .clamp(0.0, 8000.0) as u32;
                let speed_millis = (clip.speed.clamp(0.25, 4.0) * 1000.0).round() as u32;
                (clip.id, millis, speed_millis)
            })
            .collect();
        signature.sort_unstable();
        signature
    }

    /// Перезапуск единого аудиопотока таймлайна с текущей позиции.
    /// Обычный ход по стыкам поток не трогает: граф уже содержит
    /// будущие клипы; перезапуск нужен только при смене слышимого
    /// снимка (громкости/скорости/монтаж) или по явному запросу (seek).
    fn restart_timeline_audio(&mut self) {
        let from = self.playhead;
        let signature = self.audio_graph_signature_at(from);
        if !self.audio_restart_requested
            && signature == self.audio_graph_signature
            && self.audio_engine.is_running()
        {
            return;
        }
        self.audio_restart_requested = false;
        self.audio_graph_signature = signature;
        if self.audio_engine.is_running() {
            for source in self.audio_engine.sources().to_vec() {
                self.log_audio(format!(
                    "stop stream clip={} track={} {}",
                    source.clip_id,
                    source.track,
                    source.path.display()
                ));
            }
            self.audio_engine.stop();
        }
        let (rate, channels) = self.audio_engine.output_format();
        let total = self.timeline_duration();
        // Отводы индивидуальных дорожек (best-effort): дорожки клипов
        // с аудио; граф оставит только реально слышимые.
        let mut tap_tracks: Vec<i32> = Vec::new();
        for clip in &self.clips {
            let track = clip.track as i32;
            if clip.duration > 0.0
                && !tap_tracks.contains(&track)
                && self
                    .media
                    .iter()
                    .any(|asset| asset.id == clip.media_id && asset.has_audio)
            {
                tap_tracks.push(track);
            }
        }
        let taps = audio_engine::TrackTaps::create(&tap_tracks);
        let tap_dir = taps.as_ref().map(|set| set.dir().to_path_buf());
        let (args, sources) = media::timeline_playback_audio_args(
            &self.clips,
            &self.media,
            &self.tracks,
            self.video_tracks,
            self.master_volume,
            from,
            rate,
            channels,
            total,
            tap_dir.as_deref(),
        );
        if sources.is_empty() {
            self.log_audio("timeline: слышимых источников нет".to_owned());
            return;
        }
        for source in &sources {
            self.log_audio(format!(
                "start timeline clip={} track={} vol={:.3} speed={:.2} {}",
                source.clip_id,
                source.track,
                source.volume,
                source.speed,
                source.path.display()
            ));
        }
        if let Err(error) = self.audio_engine.start(args, from, false, sources, taps) {
            self.log_audio(format!("timeline audio недоступен: {error}"));
            self.status = format!("Звук недоступен: {error}");
        }
    }

    fn log_audio(&mut self, line: String) {
        eprintln!("[audio] {line}");
        push_audio_log(&mut self.audio_log, line);
    }

    fn timeline_canvas_px(&self, playing: bool) -> (u32, u32) {
        let full = media::preview_canvas_size(
            self.width,
            self.height,
            self.timeline_monitor_px.0,
            self.timeline_monitor_px.1,
        );
        media::preview_playback_size(full, &self.editor_settings.preview_quality, playing)
    }

    fn source_canvas_px(&self) -> (u32, u32) {
        media::preview_canvas_size(
            self.width,
            self.height,
            self.source_monitor_px.0,
            self.source_monitor_px.1,
        )
    }

    fn repaint_waker(&self) -> Arc<dyn Fn() + Send + Sync> {
        let context = self.repaint_context.clone();
        Arc::new(move || {
            if let Some(context) = &context {
                context.request_repaint();
            }
        })
    }

    fn stop_video_playback_stream(&mut self) {
        if let Some(stop) = self.playback_stop.take() {
            stop.store(true, Ordering::Release);
        }
        if let Ok(mut decoder) = self.playback_decoder.lock() {
            if let Some(mut child) = decoder.take() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }

    fn stop_audio_playback_streams(&mut self) {
        if self.audio_engine.is_running() && !self.audio_engine.is_source() {
            for source in self.audio_engine.sources().to_vec() {
                self.log_audio(format!(
                    "stop timeline clip={} track={} {}",
                    source.clip_id,
                    source.track,
                    source.path.display()
                ));
            }
            self.audio_engine.stop();
        }
    }

    fn stop_playback_streams(&mut self) {
        self.stop_video_playback_stream();
        self.clear_next_playback();
        self.stop_audio_playback_streams();
    }

    fn stop_playback(&mut self) {
        self.shuttle_rate = 0.0;
        self.playing = false;
        self.playback_clip_ids.clear();
        self.playback_audio_clip_ids.clear();
        self.playback_audio_volumes.clear();
        self.stop_playback_streams();
    }
}

/// Следующая скорость шаттла: повторные J/L наращивают модуль по лестнице
/// 1×, 2×, 4×, 8×, встречное направление сбрасывает на 1× в свою сторону.
/// Журнал аудио-источников: последние 500 событий, FIFO.
fn push_audio_log(queue: &mut std::collections::VecDeque<String>, line: String) {
    queue.push_back(line);
    while queue.len() > 500 {
        queue.pop_front();
    }
}

fn shuttle_step_rate(current: f64, forward: bool) -> f64 {
    if !current.is_finite() || current.abs() < 0.5 || (current > 0.0) != forward {
        return if forward { 1.0 } else { -1.0 };
    }
    let direction = if forward { 1.0 } else { -1.0 };
    let magnitude = current.abs();
    let next = [1.0, 2.0, 4.0, 8.0]
        .into_iter()
        .find(|rate| *rate > magnitude + 1e-9)
        .unwrap_or(8.0);
    direction * next
}

fn color_wheel_widget(ui: &mut egui::Ui, label: &str, grade: &mut [f64; 3]) -> bool {
    let mut changed = false;
    ui.vertical(|ui| {
        ui.label(egui::RichText::new(label).size(10.0).strong());
        let (rect, response) = ui.allocate_exact_size(Vec2::splat(66.0), Sense::click_and_drag());
        let center = rect.center();
        let radius = rect.width() * 0.45;
        let painter = ui.painter();
        for segment in 0..36 {
            let start = std::f32::consts::TAU * segment as f32 / 36.0;
            let end = std::f32::consts::TAU * (segment + 1) as f32 / 36.0;
            let points = vec![
                center,
                center + Vec2::angled(start) * radius,
                center + Vec2::angled(end) * radius,
            ];
            painter.add(egui::Shape::convex_polygon(
                points,
                hue_color(segment as f32 / 36.0),
                Stroke::NONE,
            ));
        }
        painter.circle_filled(center, radius * 0.23, Color32::from_rgb(31, 35, 40));
        painter.circle_stroke(
            center,
            radius,
            Stroke::new(1.0_f32, Color32::from_gray(150)),
        );
        if response.dragged() || response.clicked() {
            if let Some(pointer) = response.interact_pointer_pos() {
                let offset = pointer - center;
                let nx = (offset.x / radius).clamp(-1.0, 1.0);
                let ny = (offset.y / radius).clamp(-1.0, 1.0);
                if nx * nx + ny * ny <= 1.0 {
                    *grade = [
                        (0.55 * nx - 0.25 * ny) as f64,
                        (-0.55 * nx - 0.25 * ny) as f64,
                        (0.5 * ny) as f64,
                    ];
                    changed = true;
                }
            }
        }
        let nx = ((grade[0] - grade[1]) as f32 / 1.1).clamp(-1.0, 1.0);
        let ny = (grade[2] as f32 * 2.0).clamp(-1.0, 1.0);
        let marker = center + Vec2::new(nx, ny) * radius * 0.78;
        painter.circle_filled(marker, 4.0, Color32::WHITE);
        painter.circle_stroke(
            marker,
            5.5,
            Stroke::new(1.0_f32, Color32::from_rgb(20, 24, 28)),
        );
    });
    changed
}

fn hue_color(hue: f32) -> Color32 {
    let value = (hue.rem_euclid(1.0) * 6.0).floor() as i32;
    let fraction = hue.rem_euclid(1.0) * 6.0 - value as f32;
    let p = 0.16;
    let q = 1.0 - fraction * 0.84;
    let t = 0.16 + fraction * 0.84;
    let (r, g, b) = match value % 6 {
        0 => (1.0, t, p),
        1 => (q, 1.0, p),
        2 => (p, 1.0, t),
        3 => (p, q, 1.0),
        4 => (t, p, 1.0),
        _ => (1.0, p, q),
    };
    Color32::from_rgb((r * 255.0) as u8, (g * 255.0) as u8, (b * 255.0) as u8)
}

/// Прямоугольник картинки вьювера при заданном зуме относительно
/// вписывания (1.0 = Fit) и панораме в пикселях.
/// Гистограммы кадра (яркость, R, G, B) из RGBA превью. Полностью
/// прозрачные пиксели (a < 16) пропускаются — это letterbox-области
/// композиции, а не картинка. Возвращает (luma, r, g, b).
/// Разрешение сетки waveform-скопа: 192 колонки × 128 уровней яркости
/// (парад режет колонки на три группы по 64).
const WAVEFORM_COLS: usize = 192;
const WAVEFORM_ROWS: usize = 128;
/// Сторона сетки вектороскопа (бинов по каждой оси Cb/Cr).
const VECTOR_BINS: usize = 128;

/// Бины waveform-скопа по кадру RGBA: сетка cols×rows, индекс
/// `col * rows + level`, level 0 — чёрный (0), rows−1 — белый (255).
/// Канал: 0 — яркость (BT.601, как в гистограмме), 1/2/3 — R/G/B.
/// Прозрачные пиксели (alpha < 16) пропускаются, как в гистограмме.
/// Короткий буфер не паникует: недостающие пиксели просто отсутствуют.
fn waveform_bins(
    rgba: &[u8],
    width: usize,
    height: usize,
    cols: usize,
    rows: usize,
    channel: u8,
) -> Vec<u32> {
    let mut bins = vec![0u32; cols.saturating_mul(rows)];
    if width == 0 || height == 0 || cols == 0 || rows == 0 {
        return bins;
    }
    let full = width.saturating_mul(height).min(rgba.len() / 4);
    for index in 0..full {
        let pixel = &rgba[index * 4..index * 4 + 4];
        if pixel[3] < 16 {
            continue;
        }
        let (r, g, b) = (pixel[0] as u32, pixel[1] as u32, pixel[2] as u32);
        let value = match channel {
            1 => r,
            2 => g,
            3 => b,
            _ => (r * 299 + g * 587 + b * 114 + 500) / 1000,
        }
        .min(255) as usize;
        let col = (index % width) * cols / width;
        let level = value * (rows - 1) / 255;
        bins[col * rows + level] += 1;
    }
    bins
}

fn frame_histograms(rgba: &[u8]) -> ([u32; 256], [u32; 256], [u32; 256], [u32; 256]) {
    let mut luma = [0u32; 256];
    let mut red = [0u32; 256];
    let mut green = [0u32; 256];
    let mut blue = [0u32; 256];
    for pixel in rgba.chunks_exact(4) {
        if pixel[3] < 16 {
            continue;
        }
        let (r, g, b) = (pixel[0] as u32, pixel[1] as u32, pixel[2] as u32);
        let y = ((r * 299 + g * 587 + b * 114 + 500) / 1000).min(255) as usize;
        luma[y] += 1;
        red[pixel[0] as usize] += 1;
        green[pixel[1] as usize] += 1;
        blue[pixel[2] as usize] += 1;
    }
    (luma, red, green, blue)
}

/// Смещение цветности от серой точки: (Cb−128, Cr−128) по BT.601,
/// целочисленно (коэффициенты в тысячных, деление с округлением к нулю).
fn rgb_to_cbcr_offsets(r: u32, g: u32, b: u32) -> (i32, i32) {
    let cb = (-169 * r as i32 - 331 * g as i32 + 500 * b as i32) / 1000;
    let cr = (500 * r as i32 - 419 * g as i32 - 81 * b as i32) / 1000;
    (cb.clamp(-128, 127), cr.clamp(-128, 127))
}

/// Бины вектороскопа: сетка size×size по смещениям Cb/Cr (−128..127),
/// индекс `row_cr * size + col_cb`; строка 0 — Cr=−128 (низ).
/// Прозрачные пиксели (alpha < 16) пропускаются, как в остальных скопах.
fn vectorscope_bins(rgba: &[u8], size: usize) -> Vec<u32> {
    let mut bins = vec![0u32; size.saturating_mul(size)];
    if size == 0 {
        return bins;
    }
    for pixel in rgba.chunks_exact(4) {
        if pixel[3] < 16 {
            continue;
        }
        let (cb, cr) = rgb_to_cbcr_offsets(pixel[0] as u32, pixel[1] as u32, pixel[2] as u32);
        let ix = ((cb + 128) as usize * size / 256).min(size - 1);
        let iy = ((cr + 128) as usize * size / 256).min(size - 1);
        bins[iy * size + ix] += 1;
    }
    bins
}

/// Скопы Color по текущему кадру Program: гистограмма яркости и
/// RGB-парад, ниже — waveform (яркость или RGB-парад по режиму)
/// и вектроскоп цветности.
fn draw_frame_scopes(
    ui: &mut egui::Ui,
    rgba: Option<&[u8]>,
    waveform_parade: &mut bool,
    lang: i18n::Lang,
) {
    ui.label(egui::RichText::new(i18n::tr(lang, "col.scope_histogram")).strong());
    let (rect, _) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), 118.0), egui::Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, 3.0, theme::BG_APP);
    let Some(rgba) = rgba.filter(|data| !data.is_empty()) else {
        painter.text(
            rect.center(),
            Align2::CENTER_CENTER,
            i18n::tr(lang, "col.scope_no_frame"),
            FontId::proportional(12.0),
            theme::TEXT_SECONDARY,
        );
        ui.add_space(4.0);
        ui.label(egui::RichText::new(i18n::tr(lang, "col.scope_waveform")).strong());
        let (wave_rect, _) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), 150.0), egui::Sense::hover());
        // Свежий painter: прежний заимствовал ui до виджетных вызовов выше.
        let painter = ui.painter();
        painter.rect_filled(wave_rect, 3.0, theme::BG_APP);
        painter.text(
            wave_rect.center(),
            Align2::CENTER_CENTER,
            i18n::tr(lang, "col.scope_no_frame"),
            FontId::proportional(12.0),
            theme::TEXT_SECONDARY,
        );
        ui.add_space(4.0);
        ui.label(egui::RichText::new(i18n::tr(lang, "col.scope_vectorscope")).strong());
        let (vec_rect, _) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), 170.0), egui::Sense::hover());
        let painter = ui.painter();
        painter.rect_filled(vec_rect, 3.0, theme::BG_APP);
        painter.text(
            vec_rect.center(),
            Align2::CENTER_CENTER,
            i18n::tr(lang, "col.scope_no_frame"),
            FontId::proportional(12.0),
            theme::TEXT_SECONDARY,
        );
        return;
    };
    let (luma, red, green, blue) = frame_histograms(rgba);
    let draw_bars = |area: Rect, bins: &[u32; 256], color: Color32| {
        let peak = bins.iter().copied().max().unwrap_or(1).max(1) as f32;
        let bar_w = (area.width() / 256.0).max(1.0);
        for (bin, count) in bins.iter().enumerate() {
            if *count == 0 {
                continue;
            }
            let frac = (*count as f32 / peak).sqrt() * area.height();
            let x = area.left() + bin as f32 * bar_w;
            painter.rect_filled(
                Rect::from_min_max(
                    Pos2::new(x, area.bottom() - frac),
                    Pos2::new((x + bar_w).min(area.right()), area.bottom()),
                ),
                0.0,
                color,
            );
        }
    };
    let parade_w = rect.width() * 0.38;
    let luma_area = Rect::from_min_size(
        rect.min,
        Vec2::new(rect.width() - parade_w - 8.0, rect.height()),
    );
    draw_bars(luma_area, &luma, Color32::from_white_alpha(190));
    let group_w = parade_w / 3.0;
    for (group, (bins, color)) in [
        (&red, Color32::from_rgba_unmultiplied(255, 90, 90, 170)),
        (&green, Color32::from_rgba_unmultiplied(110, 220, 120, 170)),
        (&blue, Color32::from_rgba_unmultiplied(100, 140, 255, 170)),
    ]
    .into_iter()
    .enumerate()
    {
        let area = Rect::from_min_size(
            Pos2::new(rect.right() - parade_w + group_w * group as f32, rect.top()),
            Vec2::new(group_w, rect.height()),
        );
        draw_bars(area, bins, color);
    }
    ui.label(
        egui::RichText::new(i18n::tr(lang, "col.scope_parade_hint"))
            .size(12.0)
            .color(theme::TEXT_SECONDARY),
    );
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new(i18n::tr(lang, "col.scope_waveform")).strong());
        if ui
            .selectable_label(!*waveform_parade, i18n::tr(lang, "col.scope_luma"))
            .clicked()
        {
            *waveform_parade = false;
        }
        if ui
            .selectable_label(*waveform_parade, i18n::tr(lang, "col.scope_parade"))
            .clicked()
        {
            *waveform_parade = true;
        }
    });
    let (wave_rect, _) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), 150.0), egui::Sense::hover());
    // Свежий painter: прежний заимствовал ui до подписи и аллокации выше.
    let painter = ui.painter();
    painter.rect_filled(wave_rect, 3.0, theme::BG_APP);
    // Шкала IRE: вертикаль кадра — 0 (чёрный) внизу, 255 (белый) вверху.
    for (label, value) in [
        ("100", 255u32),
        ("75", 191),
        ("50", 128),
        ("25", 64),
        ("0", 0),
    ] {
        let y = wave_rect.bottom() - value as f32 / 255.0 * wave_rect.height();
        painter.line_segment(
            [
                Pos2::new(wave_rect.left(), y),
                Pos2::new(wave_rect.right(), y),
            ],
            Stroke::new(1.0, Color32::from_white_alpha(28)),
        );
        painter.text(
            Pos2::new(wave_rect.left() + 3.0, y - 6.0),
            Align2::LEFT_TOP,
            label,
            FontId::proportional(9.0),
            theme::TEXT_SECONDARY,
        );
    }
    // Плотность бина — ярко; нормировка по максимуму своего поля.
    let draw_wave = |area: Rect, bins: &[u32], cols: usize, tint: (u8, u8, u8)| {
        let rows = WAVEFORM_ROWS;
        let peak = bins.iter().copied().max().unwrap_or(1).max(1) as f32;
        let bin_w = (area.width() / cols.max(1) as f32).max(1.0);
        let bin_h = area.height() / rows as f32;
        for col in 0..cols {
            let x = area.left() + col as f32 * bin_w;
            for level in 0..rows {
                let count = bins.get(col * rows + level).copied().unwrap_or(0);
                if count == 0 {
                    continue;
                }
                let alpha = (36.0 + 219.0 * (count as f32 / peak).sqrt()) as u8;
                let y_bottom = area.bottom() - level as f32 * bin_h;
                painter.rect_filled(
                    Rect::from_min_max(
                        Pos2::new(x, (y_bottom - bin_h).max(area.top())),
                        Pos2::new((x + bin_w).min(area.right()), y_bottom),
                    ),
                    0.0,
                    Color32::from_rgba_unmultiplied(tint.0, tint.1, tint.2, alpha),
                );
            }
        }
    };
    if *waveform_parade {
        let cols = WAVEFORM_COLS / 3;
        let gap = 4.0;
        let group_w = (wave_rect.width() - gap * 2.0) / 3.0;
        for (group, (channel, tint)) in [
            (1u8, (255u8, 90u8, 90u8)),
            (2u8, (110u8, 220u8, 120u8)),
            (3u8, (100u8, 140u8, 255u8)),
        ]
        .into_iter()
        .enumerate()
        {
            let area = Rect::from_min_size(
                Pos2::new(
                    wave_rect.left() + (group_w + gap) * group as f32,
                    wave_rect.top(),
                ),
                Vec2::new(group_w, wave_rect.height()),
            );
            let bins = waveform_bins(
                rgba,
                media::FRAME_WIDTH,
                media::FRAME_HEIGHT,
                cols,
                WAVEFORM_ROWS,
                channel,
            );
            draw_wave(area, &bins, cols, tint);
        }
    } else {
        let bins = waveform_bins(
            rgba,
            media::FRAME_WIDTH,
            media::FRAME_HEIGHT,
            WAVEFORM_COLS,
            WAVEFORM_ROWS,
            0,
        );
        draw_wave(wave_rect, &bins, WAVEFORM_COLS, (255, 255, 255));
    }
    ui.label(
        egui::RichText::new(i18n::tr(lang, "col.scope_waveform_hint"))
            .size(12.0)
            .color(theme::TEXT_SECONDARY),
    );
    ui.add_space(4.0);
    ui.label(egui::RichText::new(i18n::tr(lang, "col.scope_vectorscope")).strong());
    let (vec_rect, _) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), 170.0), egui::Sense::hover());
    // Свежий painter: прежний заимствовал ui до виджетных вызовов выше.
    let painter = ui.painter();
    painter.rect_filled(vec_rect, 3.0, theme::BG_APP);
    let side = vec_rect.width().min(vec_rect.height());
    let plot = Rect::from_center_size(vec_rect.center(), Vec2::new(side, side));
    let center = plot.center();
    let half = side / 2.0;
    // Линия телесного тона: от центра к ~127° (Cr вверх, Cb вправо).
    let skin_angle = 127.0f32.to_radians();
    let skin_dir = Vec2::new(skin_angle.cos(), -skin_angle.sin());
    painter.line_segment(
        [center - skin_dir * half, center + skin_dir * half],
        Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 180, 120, 70)),
    );
    // Оси и окружности 50% / 100% насыщенности.
    let grid = Stroke::new(1.0, Color32::from_white_alpha(36));
    painter.line_segment(
        [
            Pos2::new(plot.left(), center.y),
            Pos2::new(plot.right(), center.y),
        ],
        grid,
    );
    painter.line_segment(
        [
            Pos2::new(center.x, plot.top()),
            Pos2::new(center.x, plot.bottom()),
        ],
        grid,
    );
    painter.circle_stroke(center, half * 0.5, grid);
    painter.circle_stroke(
        center,
        half,
        Stroke::new(1.0, Color32::from_white_alpha(52)),
    );
    // Плотность цветности: бины сетки, яркость — корень нормировки.
    let bins = vectorscope_bins(rgba, VECTOR_BINS);
    let peak = bins.iter().copied().max().unwrap_or(1).max(1) as f32;
    let cell = side / VECTOR_BINS as f32;
    for (index, count) in bins.iter().enumerate() {
        if *count == 0 {
            continue;
        }
        let ix = index % VECTOR_BINS;
        let iy = index / VECTOR_BINS;
        let alpha = (30.0 + 225.0 * (*count as f32 / peak).sqrt()) as u8;
        painter.rect_filled(
            Rect::from_min_size(
                Pos2::new(
                    plot.left() + ix as f32 * cell,
                    plot.top() + (VECTOR_BINS - 1 - iy) as f32 * cell,
                ),
                Vec2::new(cell.max(1.0), cell.max(1.0)),
            ),
            0.0,
            Color32::from_rgba_unmultiplied(170, 240, 200, alpha),
        );
    }
    // Цели R/G/B/C/M/Y на 75%: точки по той же конверсии, что и данные.
    for (label, color) in [
        ("R", (255u8, 0u8, 0u8)),
        ("G", (0u8, 255u8, 0u8)),
        ("B", (0u8, 0u8, 255u8)),
        ("C", (0u8, 255u8, 255u8)),
        ("M", (255u8, 0u8, 255u8)),
        ("Y", (255u8, 255u8, 0u8)),
    ] {
        let scaled = |v: u8| 128 + (v as i32 - 128) * 3 / 4;
        let (cb, cr) = rgb_to_cbcr_offsets(
            scaled(color.0) as u32,
            scaled(color.1) as u32,
            scaled(color.2) as u32,
        );
        let pos = Pos2::new(
            center.x + cb as f32 / 128.0 * half,
            center.y - cr as f32 / 128.0 * half,
        );
        let tint = Color32::from_rgba_unmultiplied(color.0, color.1, color.2, 220);
        painter.circle_filled(pos, 2.0, tint);
        painter.text(
            Pos2::new(pos.x + 3.0, pos.y - 2.0),
            Align2::LEFT_BOTTOM,
            label,
            FontId::proportional(9.0),
            tint,
        );
    }
    ui.label(
        egui::RichText::new(i18n::tr(lang, "col.scope_vectorscope_hint"))
            .size(12.0)
            .color(theme::TEXT_SECONDARY),
    );
}

fn safe_zone_rect(frame: Rect, inset_fraction: f32) -> Rect {
    let inset = Vec2::new(
        frame.width() * inset_fraction,
        frame.height() * inset_fraction,
    );
    Rect::from_min_max(frame.min + inset, frame.max - inset)
}

/// Безопасные зоны поверх кадра: рамка действия (95%), рамка текста (90%)
/// и центральные оси. Рисуются в координатах видимого кадра (image_rect
/// вьювера, включая зум/панораму) и обрезаются областью вьювера.
fn draw_safe_zones(painter: &egui::Painter, frame: Rect) {
    let stroke = Stroke::new(1.0, Color32::from_white_alpha(120));
    for inset in [0.05f32, 0.10] {
        painter.rect_stroke(
            safe_zone_rect(frame, inset),
            0.0,
            stroke,
            egui::StrokeKind::Inside,
        );
    }
    let center = frame.center();
    let cross = Stroke::new(1.0, Color32::from_white_alpha(70));
    painter.line_segment(
        [
            Pos2::new(center.x, frame.top()),
            Pos2::new(center.x, frame.bottom()),
        ],
        cross,
    );
    painter.line_segment(
        [
            Pos2::new(frame.left(), center.y),
            Pos2::new(frame.right(), center.y),
        ],
        cross,
    );
}

fn viewer_image_rect(viewer: Rect, zoom: f32, pan: Vec2, aspect: f32) -> Rect {
    let fit = contain_rect(viewer, aspect);
    Rect::from_center_size(fit.center() + pan, fit.size() * zoom.max(0.05))
}

/// Новый зум и панорама после Ctrl+колеса: точка под курсором остаётся
/// неподвижной; зум ограничен 25–400% от вписывания.
fn zoom_at_cursor(viewer: Rect, zoom: f32, pan: Vec2, cursor: Pos2, factor: f32) -> (f32, Vec2) {
    let new_zoom = (zoom * factor).clamp(0.25, 4.0);
    let scale = new_zoom / zoom.max(0.0001);
    let center = viewer.center();
    let anchored = center + pan;
    let new_center = cursor - (cursor - anchored) * scale;
    (new_zoom, new_center - center)
}

fn contain_rect(bounds: Rect, aspect: f32) -> Rect {
    let mut size = bounds.size();
    if size.x / size.y > aspect {
        size.x = size.y * aspect;
    } else {
        size.y = size.x / aspect;
    }
    Rect::from_center_size(bounds.center(), size)
}

fn looks_like_project_file(path: &Path) -> bool {
    let name = path
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if name.ends_with(".kadrix.json")
        || path
            .extension()
            .and_then(|value| value.to_str())
            .is_some_and(|extension| extension.eq_ignore_ascii_case("kadrix"))
    {
        return true;
    }
    if !path
        .extension()
        .and_then(|value| value.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("json"))
        || std::fs::metadata(path)
            .map(|metadata| metadata.len() > 16 * 1024 * 1024)
            .unwrap_or(true)
    {
        return false;
    }
    std::fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        .is_some_and(|value| {
            value.get("version").is_some()
                && value.get("name").is_some()
                && value.get("media").is_some()
                && value.get("clips").is_some()
        })
}

fn projects_directory() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default()
        .join("KadrixProjects")
}

fn project_path_for_name(name: &str, lang: i18n::Lang) -> PathBuf {
    unique_project_path(name, lang)
}

fn unique_project_path(name: &str, lang: i18n::Lang) -> PathBuf {
    let root = projects_directory();
    let clean: String = name
        .trim()
        .chars()
        .map(|ch| {
            if ch.is_alphanumeric() || matches!(ch, ' ' | '-' | '_' | '.') {
                ch
            } else {
                '_'
            }
        })
        .collect();
    let clean = clean.trim_matches(|ch| ch == ' ' || ch == '.').to_owned();
    let base = if clean.is_empty() {
        i18n::tr(lang, "proj.default_name")
    } else {
        &clean
    };
    let first = root.join(format!("{base}.kadrix.json"));
    if !first.exists() {
        return first;
    }
    for n in 2..10000 {
        let candidate = root.join(format!("{base} ({n}).kadrix.json"));
        if !candidate.exists() {
            return candidate;
        }
    }
    root.join(format!("{base}-{}.kadrix.json", std::process::id()))
}

fn project_thumbnail_path(path: &Path) -> Option<PathBuf> {
    let name = path.file_stem()?.to_string_lossy();
    Some(path.with_file_name(format!("{name}.png")))
}

fn recent_projects_file() -> PathBuf {
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
        .unwrap_or_else(|| PathBuf::from("."));
    config.join("kadrix-studio").join("recent_projects.json")
}

fn read_recent_projects() -> Vec<PathBuf> {
    std::fs::read(recent_projects_file())
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Vec<PathBuf>>(&bytes).ok())
        .unwrap_or_default()
}

fn write_recent_projects(paths: &[PathBuf]) {
    let file = recent_projects_file();
    if let Some(parent) = file.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(bytes) = serde_json::to_vec_pretty(paths) {
        let _ = std::fs::write(file, bytes);
    }
}

fn record_recent_project(path: &Path) {
    let mut paths = read_recent_projects();
    paths.retain(|item| item != path);
    paths.insert(0, path.to_path_buf());
    paths.truncate(30);
    write_recent_projects(&paths);
}

fn replace_recent_project(old: &Path, new: &Path) {
    let mut paths = read_recent_projects();
    for item in &mut paths {
        if item == old {
            *item = new.to_path_buf();
        }
    }
    paths.retain(|item| item.exists());
    paths.dedup();
    write_recent_projects(&paths);
}

fn remove_recent_project(path: &Path) {
    let mut paths = read_recent_projects();
    paths.retain(|item| item != path && item.exists());
    write_recent_projects(&paths);
}

fn read_project_document(path: &Path) -> Result<ProjectDocument, String> {
    // Проектные JSON маленькие (медиа подключаются по ссылкам); огромный файл —
    // почти наверняка не проект, не читаем его целиком в память.
    const MAX_PROJECT_BYTES: u64 = 128 * 1024 * 1024;
    if let Ok(metadata) = std::fs::metadata(path) {
        if metadata.len() > MAX_PROJECT_BYTES {
            return Err(format!("файл проекта слишком большой: {} МБ (медиа должны подключаться по ссылкам, а не встраиваться)", metadata.len() / 1024 / 1024));
        }
    }
    let bytes =
        std::fs::read(path).map_err(|error| format!("не удалось прочитать проект: {error}"))?;
    serde_json::from_slice(&bytes).map_err(|error| format!("неверный файл проекта: {error}"))
}

/// Каталог кэша приложения для служебных файлов сессии
/// (маркеры аварийного завершения).
fn app_cache_dir() -> Option<PathBuf> {
    if let Ok(xdg) = std::env::var("XDG_CACHE_HOME") {
        if !xdg.is_empty() {
            return Some(PathBuf::from(xdg).join("kadrix-studio"));
        }
    }
    std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache").join("kadrix-studio"))
}

fn session_marker_path(dir: &Path, pid: u32) -> PathBuf {
    dir.join(format!("session-{pid}.active"))
}

/// Маркеры сессий, чьи процессы уже не существуют (аварийное завершение):
/// pid из имени файла отсутствует в /proc. Собственный pid не считается.
fn stale_session_markers(dir: &Path, own_pid: u32) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut stale = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
        else {
            continue;
        };
        let Some(pid) = name
            .strip_prefix("session-")
            .and_then(|rest| rest.strip_suffix(".active"))
            .and_then(|rest| rest.parse::<u32>().ok())
        else {
            continue;
        };
        if pid != own_pid && !Path::new(&format!("/proc/{pid}")).exists() {
            stale.push(path);
        }
    }
    stale
}

fn write_project_files(
    path: &Path,
    document: &ProjectDocument,
    thumbnail: Option<Vec<u8>>,
) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    let bytes = serde_json::to_vec_pretty(document).map_err(|error| error.to_string())?;
    let temporary = path.with_extension("kadrix-tmp");
    std::fs::write(&temporary, bytes).map_err(|error| error.to_string())?;
    std::fs::rename(&temporary, path).map_err(|error| error.to_string())?;
    let rgba = thumbnail.or_else(|| {
        let clip = document
            .clips
            .iter()
            .filter(|clip| {
                document
                    .media
                    .iter()
                    .any(|asset| asset.id == clip.media_id && asset.has_video)
            })
            .min_by(|a, b| a.start.total_cmp(&b.start))?;
        let asset = document
            .media
            .iter()
            .find(|asset| asset.id == clip.media_id)?;
        media::decode_frame(&asset.path, clip.source_in).ok()
    });
    // Обложка — дополнение к уже сохранённому проекту: её сбой не должен
    // превращать успешное сохранение в ошибку и пропускать запись в недавние.
    if let Some(rgba) = rgba {
        let expected = FRAME_WIDTH * FRAME_HEIGHT * 4;
        if rgba.len() == expected {
            if let Some(image) =
                image::RgbaImage::from_raw(FRAME_WIDTH as u32, FRAME_HEIGHT as u32, rgba)
            {
                if let Some(thumb_path) = project_thumbnail_path(path) {
                    let _ = image.save(&thumb_path);
                }
            }
        }
    }
    record_recent_project(path);
    Ok(())
}

fn discover_projects() -> Vec<(PathBuf, String, u64)> {
    let mut paths = read_recent_projects();
    if paths.len() < 500 {
        if let Ok(entries) = std::fs::read_dir(projects_directory()) {
            for entry in entries.flatten() {
                if paths.len() >= 500 {
                    break;
                }
                let path = entry.path();
                if path.is_file()
                    && path
                        .file_name()
                        .and_then(|name| name.to_str())
                        .map(|name| name.ends_with(".kadrix.json") || name.ends_with(".json"))
                        .unwrap_or(false)
                {
                    paths.push(path);
                }
            }
        }
    }
    let mut unique: Vec<(PathBuf, std::time::SystemTime, u64)> = Vec::new();
    for path in paths {
        if unique.iter().any(|(existing, _, _)| existing == &path) {
            continue;
        }
        let modified_time = std::fs::metadata(&path)
            .and_then(|meta| meta.modified())
            .unwrap_or(std::time::UNIX_EPOCH);
        let modified_order = modified_time
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        unique.push((path, modified_time, modified_order));
    }
    let dates = format_system_times(&unique.iter().map(|(_, time, _)| *time).collect::<Vec<_>>());
    unique
        .into_iter()
        .zip(dates)
        .map(|((path, _, order), date)| (path, date, order))
        .collect()
}

fn format_system_times(times: &[std::time::SystemTime]) -> Vec<String> {
    if times.is_empty() {
        return Vec::new();
    }
    let input = times
        .iter()
        .map(|time| {
            format!(
                "@{}",
                time.duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_secs()
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    let formatted = (|| {
        let mut child = Command::new("date")
            .args(["-f", "-", "+%d.%m.%Y %H:%M"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        if let Some(mut stdin) = child.stdin.take() {
            std::io::Write::write_all(&mut stdin, input.as_bytes()).ok()?;
        }
        let output = child.wait_with_output().ok()?;
        if !output.status.success() {
            return None;
        }
        Some(
            String::from_utf8_lossy(&output.stdout)
                .lines()
                .map(str::to_owned)
                .collect::<Vec<_>>(),
        )
    })();
    formatted
        .filter(|values| values.len() == times.len())
        .unwrap_or_else(|| {
            times
                .iter()
                .map(|time| {
                    format!(
                        "{} сек. от начала эпохи",
                        time.duration_since(std::time::UNIX_EPOCH)
                            .unwrap_or_default()
                            .as_secs()
                    )
                })
                .collect()
        })
}

fn open_bounded_project_thumbnail(path: &Path) -> Option<image::RgbaImage> {
    let (width, height) = image::image_dimensions(path).ok()?;
    if width == 0
        || height == 0
        || width > 8192
        || height > 8192
        || u64::from(width) * u64::from(height) > 9_000_000
    {
        return None;
    }
    image::open(path).ok().map(|image| image.to_rgba8())
}

fn load_project_thumbnail(path: &Path) -> Option<Vec<u8>> {
    let image = open_bounded_project_thumbnail(path)?;
    Some(
        image::imageops::resize(
            &image,
            THUMBNAIL_WIDTH as u32,
            THUMBNAIL_HEIGHT as u32,
            image::imageops::FilterType::Triangle,
        )
        .into_raw(),
    )
}

fn scan_project_cards() -> Vec<ProjectScanCard> {
    let mut cards = Vec::new();
    for (path, modified, modified_order) in discover_projects() {
        let (name, width, height, fps, clips, thumbnail, problem) =
            match read_project_document(&path) {
                Ok(document) => {
                    let thumbnail = if cards.len() < MAX_THUMBNAILS {
                        project_thumbnail_path(&path)
                            .and_then(|thumb| load_project_thumbnail(&thumb))
                    } else {
                        None
                    };
                    (
                        document.name,
                        document.width,
                        document.height,
                        document.fps,
                        document.clips.len(),
                        thumbnail,
                        None,
                    )
                }
                Err(error) => (
                    path.file_stem()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned(),
                    0,
                    0,
                    0.0,
                    0,
                    None,
                    Some(format!("Файл недоступен или повреждён: {error}")),
                ),
            };
        let modified = if path.exists() {
            modified
        } else {
            "Файл не найден".to_owned()
        };
        cards.push(ProjectScanCard {
            path,
            name,
            width,
            height,
            fps,
            clips,
            modified,
            modified_order,
            thumbnail,
            problem,
        });
    }
    cards
}

/// Приведение разрешения проекта: кламп 16..=7680 и чётность
/// (требуется yuv420p; нечётное округляется вниз).
fn sanitize_resolution(width: u32, height: u32) -> (u32, u32) {
    let even = |value: u32| {
        let value = value.clamp(16, 7680);
        if value % 2 == 1 {
            value - 1
        } else {
            value
        }
    };
    (even(width), even(height))
}

/// Подпись разрешения в диалоге создания: пресет при совпадении,
/// иначе «Своё разрешение · W×H».
fn create_resolution_label(width: u32, height: u32, lang: i18n::Lang) -> String {
    let presets = [(1920, 1080), (3840, 2160), (1080, 1920), (1080, 1080)];
    if let Some(position) = presets.iter().position(|preset| *preset == (width, height)) {
        project_preset_label(position, lang).to_owned()
    } else {
        format!(
            "{} · {width}×{height}",
            i18n::tr(lang, "proj.custom_resolution_label")
        )
    }
}

fn project_preset_label(index: usize, lang: i18n::Lang) -> &'static str {
    i18n::tr(
        lang,
        match index {
            1 => "proj.preset_4k",
            2 => "proj.preset_916",
            3 => "proj.preset_square",
            _ => "proj.preset_169",
        },
    )
}

/// Разрешение стандартной пользовательской папки через XDG user-dirs.dirs
/// (с учётом XDG_CONFIG_HOME; при изолированных HOME/XDG путь остаётся
/// внутри изолированного окружения — чужие каталоги не подменяются).
/// Fallback без файла конфигурации — классическое $HOME/<Name>.
fn user_dir(key: &str, fallback_name: &str) -> Option<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from)?;
    if let Some(dirs) = xdg_user_dirs(&home) {
        if let Some(dir) = dirs.get(key) {
            return Some(dir.clone());
        }
    }
    Some(home.join(fallback_name))
}

fn xdg_user_dirs(home: &Path) -> Option<HashMap<String, PathBuf>> {
    let config_home = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| home.join(".config"));
    let content = std::fs::read_to_string(config_home.join("user-dirs.dirs")).ok()?;
    Some(parse_xdg_user_dirs(&content, Some(home)))
}

/// Чистый парсер user-dirs.dirs: кавычки, $HOME-префикс, пробелы и
/// не-ASCII в значениях; комментарии и посторонние строки игнорируются.
fn parse_xdg_user_dirs(content: &str, home: Option<&Path>) -> HashMap<String, PathBuf> {
    let mut dirs = HashMap::new();
    for line in content.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        if !key.starts_with("XDG_") || !key.ends_with("_DIR") {
            continue;
        }
        let mut value = value.trim().trim_matches('"').to_string();
        if let Some(rest) = value.strip_prefix("$HOME") {
            if let Some(home) = home {
                value = format!("{}{rest}", home.display());
            }
        }
        if !value.is_empty() {
            dirs.insert(key.to_string(), PathBuf::from(value));
        }
    }
    dirs
}

fn dirs_music() -> Option<PathBuf> {
    user_dir("XDG_MUSIC_DIR", "Music")
}
fn dirs_pictures() -> Option<PathBuf> {
    user_dir("XDG_PICTURES_DIR", "Pictures")
}
fn projects_root() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default()
        .join("KadrixProjects")
}

fn dirs_video() -> Option<PathBuf> {
    user_dir("XDG_VIDEOS_DIR", "Videos")
}
fn dirs_downloads() -> Option<PathBuf> {
    user_dir("XDG_DOWNLOAD_DIR", "Downloads")
}

fn save_dropped_bytes(name: String, bytes: &[u8]) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let safe_name = Path::new(&name)
        .file_name()
        .unwrap_or_default()
        .to_string_lossy();
    let path = std::env::temp_dir().join(format!(
        "nexora-drop-{}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed),
        safe_name
    ));
    if let Err(error) = std::fs::write(&path, bytes) {
        eprintln!("Не удалось сохранить перетаскиваемый файл: {error}");
    }
    path
}

fn clipboard_media_paths() -> Vec<PathBuf> {
    let output = Command::new("wl-paste")
        .args(["--no-newline", "--type", "text/uri-list"])
        .output()
        .ok()
        .filter(|output| output.status.success() && !output.stdout.is_empty())
        .or_else(|| {
            Command::new("xclip")
                .args(["-selection", "clipboard", "-o", "-t", "text/uri-list"])
                .output()
                .ok()
                .filter(|o| o.status.success() && !o.stdout.is_empty())
        })
        .or_else(|| {
            Command::new("xclip")
                .args(["-selection", "clipboard", "-o"])
                .output()
                .ok()
                .filter(|o| o.status.success())
        })
        .or_else(|| {
            Command::new("wl-paste")
                .args(["--no-newline"])
                .output()
                .ok()
                .filter(|o| o.status.success())
        });
    let Some(output) = output else {
        return Vec::new();
    };
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') || line == "copy" || line == "cut" {
                return None;
            }
            let decoded = if let Some(uri) = line.strip_prefix("file://") {
                percent_decode(uri)
            } else {
                percent_decode(line)
            };
            let path = PathBuf::from(decoded);
            (path.is_file() && is_media_path(&path)).then_some(path)
        })
        .collect()
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(a), Some(b)) = (
                (bytes[i + 1] as char).to_digit(16),
                (bytes[i + 2] as char).to_digit(16),
            ) {
                out.push((a * 16 + b) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn collect_media_files(root: &Path, limit: usize) -> Vec<PathBuf> {
    fn visit(
        path: &Path,
        depth: usize,
        limit: usize,
        budget: &mut usize,
        files: &mut Vec<PathBuf>,
    ) {
        if depth > 5 || files.len() >= limit || *budget == 0 {
            return;
        }
        let Ok(entries) = std::fs::read_dir(path) else {
            return;
        };
        let mut entries: Vec<_> = entries.flatten().take(512).collect();
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            if files.len() >= limit || *budget == 0 {
                break;
            }
            *budget -= 1;
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let entry_path = entry.path();
            if kind.is_dir() {
                visit(&entry_path, depth + 1, limit, budget, files);
            } else if kind.is_file() && is_media_path(&entry_path) {
                files.push(entry_path);
            }
        }
    }

    let mut files = Vec::new();
    let mut budget = 4096;
    if root.is_dir() && limit > 0 {
        visit(root, 0, limit.min(64), &mut budget, &mut files);
    }
    files
}

/// Подсказка для пустого списка браузера: различает отсутствующую папку,
/// не-папку, нечитаемую папку и пустую (или без медиа) — вместо молча
/// пустой области. Путь всегда виден в интерфейсе над списком.
fn browser_empty_hint(
    path: &Path,
    entry_count: usize,
    scan_in_flight: bool,
    lang: i18n::Lang,
) -> Option<String> {
    if entry_count > 0 || scan_in_flight {
        return None;
    }
    if !path.exists() {
        Some(format!(
            "{} {}{}",
            i18n::tr(lang, "media.browser_missing_1"),
            path.display(),
            i18n::tr(lang, "media.browser_missing_2")
        ))
    } else if !path.is_dir() {
        Some(format!(
            "{} {}",
            i18n::tr(lang, "media.browser_not_folder"),
            path.display()
        ))
    } else if std::fs::read_dir(path).is_err() {
        Some(format!(
            "{} {}",
            i18n::tr(lang, "media.browser_unreadable"),
            path.display()
        ))
    } else {
        Some(i18n::tr(lang, "media.browser_empty").to_owned())
    }
}

fn scan_folder(path: &Path) -> Vec<BrowserEntry> {
    let Ok(entries) = std::fs::read_dir(path) else {
        return Vec::new();
    };
    let mut directories = Vec::with_capacity(150);
    let mut files = Vec::with_capacity(300);
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let path = entry.path();
        let is_dir = entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false);
        if is_dir {
            if directories.len() < 150 {
                directories.push(BrowserEntry {
                    path,
                    name,
                    is_dir: true,
                });
            }
        } else if is_media_path(&path) && files.len() < 300 {
            files.push(BrowserEntry {
                path,
                name,
                is_dir: false,
            });
        }
    }
    directories.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    files.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    directories.extend(files);
    directories.truncate(300);
    directories
}

fn is_media_path(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or("")
            .to_ascii_lowercase()
            .as_str(),
        "mp4"
            | "mov"
            | "mkv"
            | "webm"
            | "avi"
            | "mpeg"
            | "mpg"
            | "m4v"
            | "mp3"
            | "wav"
            | "flac"
            | "aac"
            | "m4a"
            | "ogg"
            | "opus"
            | "png"
            | "jpg"
            | "jpeg"
            | "webp"
            | "bmp"
            | "gif"
            | "tif"
            | "tiff"
            | "avif"
    )
}

fn reveal_in_file_manager(path: &Path) {
    let folder = if path.is_dir() {
        path
    } else {
        path.parent().unwrap_or(path)
    };
    let _ = Command::new("xdg-open").arg(folder).spawn();
}

fn format_duration(seconds: f64) -> String {
    let total = seconds.max(0.0) as u64;
    format!("{:02}:{:02}", total / 60, total % 60)
}

fn destination_must_be_confirmed(path: &Path) -> bool {
    match std::fs::symlink_metadata(path) {
        Ok(_) => true,
        Err(error) => error.kind() != std::io::ErrorKind::NotFound,
    }
}

fn v1_clip_conflicts(clips: &[Clip], moving_id: u64, start: f64, duration: f64) -> bool {
    if !start.is_finite() || !duration.is_finite() || start < 0.0 || duration <= 0.0 {
        return true;
    }
    let end = start + duration;
    if !end.is_finite() {
        return true;
    }
    clips
        .iter()
        .filter(|clip| clip.track == 0 && clip.id != moving_id)
        .any(|other| {
            if !other.start.is_finite() || !other.duration.is_finite() || other.duration <= 0.0 {
                return true;
            }
            start < other.end() - 0.001 && end > other.start + 0.001
        })
}

fn track_label(track: usize, video_tracks: usize) -> String {
    if track < video_tracks {
        format!("V{}", track + 1)
    } else {
        format!("A{}", track - video_tracks + 1)
    }
}

fn wake_gui(context: &Option<egui::Context>) {
    if let Some(context) = context {
        context.request_repaint();
    }
}

fn set_texture(
    ctx: &egui::Context,
    slot: &mut Option<egui::TextureHandle>,
    name: &str,
    image: egui::ColorImage,
) {
    if let Some(texture) = slot {
        texture.set(image, egui::TextureOptions::LINEAR);
    } else {
        *slot = Some(ctx.load_texture(name, image, egui::TextureOptions::LINEAR));
    }
}

fn format_timecode(seconds: f64, fps: f64) -> String {
    let fps = sanitize_fps(fps);
    let seconds = if seconds.is_finite() {
        seconds.max(0.0)
    } else {
        0.0
    };
    if let Some((nominal, drop)) = drop_frame_params(fps) {
        return format_drop_frame_timecode(seconds, fps, nominal, drop);
    }
    // Реальные секунды + номинальный кадр: при целых fps результат
    // бит-в-бит как у прежнего целочисленного алгоритма; при дробных —
    // монотонно и обратимо парсится, без дрейфа номинального деления.
    let total_seconds = seconds.floor() as u64;
    let fraction = seconds - total_seconds as f64;
    let nominal = fps.ceil() as u64;
    let frame = ((fraction * fps).floor() as u64).min(nominal - 1);
    format!(
        "{:02}:{:02}:{:02}:{:02}",
        total_seconds / 3_600,
        (total_seconds / 60) % 60,
        total_seconds % 60,
        frame
    )
}

/// Разбор пользовательского ввода таймкода вьювера Program.
/// Поддерживается: `HH:MM:SS:FF` (старшие части можно опускать), голое число
/// группами по две цифры справа (FF, SS, MM, HH), `+N`/`-N` — сдвиг в кадрах
/// от текущего времени. Результат ограничивается `[0, duration]`.
fn parse_timecode_input(input: &str, fps: f64, current: f64, duration: f64) -> Option<f64> {
    let fps = sanitize_fps(fps);
    let text = input.trim();
    if text.is_empty() {
        return None;
    }
    let relative_sign = if text.starts_with('-') { -1.0 } else { 1.0 };
    let relative_rest = text.strip_prefix('+').or_else(|| text.strip_prefix('-'));
    let absolute_seconds = |fields: [i64; 4]| -> Option<f64> {
        let [hours, minutes, secs, frames] = fields;
        if minutes > 59 || secs > 59 || frames < 0 {
            return None;
        }
        if let Some((nominal, drop)) = drop_frame_params(fps) {
            let real_frames =
                drop_frame_nominal_to_real(hours, minutes, secs, frames, nominal, drop)?;
            return Some(real_frames as f64 / fps);
        }
        if frames as f64 >= fps {
            return None;
        }
        Some((hours * 3600 + minutes * 60 + secs) as f64 + frames as f64 / fps)
    };
    let seconds = if let Some(rest) = relative_rest {
        if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let frames: i64 = rest.parse().ok()?;
        current + relative_sign * frames as f64 / fps
    } else if text.contains(':') {
        let parts: Vec<&str> = text.split(':').collect();
        if parts.is_empty() || parts.len() > 4 {
            return None;
        }
        let mut fields = [0i64; 4];
        for (index, part) in parts.iter().enumerate() {
            if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            fields[3 - (parts.len() - 1 - index)] = part.parse().ok()?;
        }
        absolute_seconds(fields)?
    } else {
        if !text.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let mut fields = [0i64; 4];
        let mut rest = text;
        for field in fields.iter_mut().rev() {
            if rest.is_empty() {
                break;
            }
            let take = rest.len().min(2);
            let (group, tail) = rest.split_at(rest.len() - take);
            *field = tail.parse().ok()?;
            rest = group;
        }
        if !rest.is_empty() {
            return None;
        }
        absolute_seconds(fields)?
    };
    Some(seconds.clamp(0.0, duration.max(0.0)))
}

const NOTO_SANS: &[u8] = include_bytes!("../assets/fonts/NotoSans-Regular.ttf");
const NOTO_SANS_BOLD: &[u8] = include_bytes!("../assets/fonts/NotoSans-Bold.ttf");

/// Шрифты приложения: Noto Sans (OFL, кириллица) первым в пропорциональном
/// семействе и фолбэком в моноширинном; иконки Phosphor остаются в списке
/// фолбэком для своих PUA-глифов.
fn bundled_font_definitions() -> egui::FontDefinitions {
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert(
        "NotoSans".to_owned(),
        egui::FontData::from_static(NOTO_SANS).into(),
    );
    fonts.font_data.insert(
        "NotoSans-Bold".to_owned(),
        egui::FontData::from_static(NOTO_SANS_BOLD).into(),
    );
    fonts
        .families
        .entry(egui::FontFamily::Proportional)
        .or_default()
        .insert(0, "NotoSans".to_owned());
    fonts
        .families
        .entry(egui::FontFamily::Proportional)
        .or_default()
        .push("NotoSans-Bold".to_owned());
    fonts
        .families
        .entry(egui::FontFamily::Name("NotoSans-Bold".into()))
        .or_default()
        .push("NotoSans-Bold".to_owned());
    fonts
        .families
        .entry(egui::FontFamily::Monospace)
        .or_default()
        .push("NotoSans".to_owned());
    // Иконки Phosphor должны быть фолбэком во ВСЕХ семействах, включая
    // именное Bold-заголовочное: иначе значки в заголовках — квадраты/«?».
    let before: Vec<String> = fonts.font_data.keys().cloned().collect();
    egui_phosphor::add_to_fonts(&mut fonts, egui_phosphor::Variant::Regular);
    let phosphor_names: Vec<String> = fonts
        .font_data
        .keys()
        .filter(|name| !before.contains(*name))
        .cloned()
        .collect();
    fonts
        .families
        .entry(egui::FontFamily::Name("NotoSans-Bold".into()))
        .or_default()
        .extend(phosphor_names);
    fonts
}

fn main() -> eframe::Result<()> {
    let mut options = eframe::NativeOptions::default();
    let mut viewport = options
        .viewport
        .clone()
        .with_app_id("kadrix-studio")
        .with_inner_size([1440.0, 900.0])
        .with_min_inner_size([960.0, 640.0]);
    if let Ok(icon_image) = image::load_from_memory(include_bytes!("../assets/icon.png")) {
        let rgba = icon_image.into_rgba8();
        viewport = viewport.with_icon(egui::IconData {
            width: rgba.width(),
            height: rgba.height(),
            rgba: rgba.into_raw(),
        });
    }
    options.viewport = viewport;
    eframe::run_native(
        "NexoraStudio",
        options,
        Box::new(|cc| {
            cc.egui_ctx.set_fonts(bundled_font_definitions());
            egui_extras::install_image_loaders(&cc.egui_ctx);
            let mut visuals = egui::Visuals::dark();
            visuals.panel_fill = theme::BG_PANEL;
            visuals.window_fill = theme::BG_RAISED;
            visuals.extreme_bg_color = theme::BG_APP;
            visuals.selection.bg_fill = theme::ACCENT;
            visuals.widgets.inactive.bg_fill = theme::CONTROL_RAIL;
            visuals.widgets.noninteractive.bg_fill = theme::CONTROL_RAIL;
            visuals.widgets.hovered.bg_fill = theme::CONTROL_HOVER;
            visuals.widgets.active.bg_fill = theme::ACCENT;
            cc.egui_ctx.set_visuals(visuals);
            let mut text_style = (*cc.egui_ctx.style()).clone();
            text_style.text_styles.insert(
                egui::TextStyle::Heading,
                egui::FontId::new(26.0, egui::FontFamily::Name("NotoSans-Bold".into())),
            );
            cc.egui_ctx.set_style(text_style);
            Ok(Box::new(KadrixApp::default()))
        }),
    )
}

#[cfg(test)]
mod project_tests {
    use super::{
        add_media_to_bin, added_media_clips, ambiguous_link_error, browser_empty_hint,
        clip_drag_is_video, collect_media_files, command_catalog, counterpart_source_start_values,
        counterpart_trim_end_keep, counterpart_trimmed_start_values, destination_must_be_confirmed,
        drag_trim_end_values, drag_trim_start_values, filter_command_indices, format_fps_rate,
        format_timecode, frame_histograms, insert_clips_at, link_group_issues, linked_counterpart,
        linked_delete_ids, linked_drag_candidate, linked_partner_lookup, looks_like_project_file,
        next_marker_number, overwrite_clips_range, parse_xdg_user_dirs, quantize_frame_time,
        read_project_document, restore_missing_audio_partners, retimed_duration,
        retimed_pair_durations, rgb_to_cbcr_offsets, roll_edit_at, safe_zone_rect, sanitize_fps,
        shift_audio_tracks_for_video_insertion, shuttle_step_rate, slide_clip_by, slip_clip_by,
        source_start_trim, split_clip_at, split_clip_with_linked, timeline_lane_heights,
        timeline_lane_tops, timeline_thumbnail_bucket, timeline_thumbnail_index,
        timeline_time_at_x, timeline_track_at_offset, timeline_x_at_time, trimmed_start_at,
        v1_clip_conflicts, vectorscope_bins, waveform_bins, waveform_clip_uv, Clip, DragMode,
        DragSnapshot, EditMode, KadrixApp, Media, MediaBin, PartnerLookup, ProjectDocument,
        TimelineMarker, TrackControl, TrimTool, Workspace,
    };
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn temp_project_path() -> PathBuf {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        std::env::temp_dir().join(format!(
            "kadrix-project-test-{}-{}.json",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ))
    }

    #[test]
    fn export_confirmation_detects_existing_destination() {
        let path = temp_project_path();
        assert!(!destination_must_be_confirmed(&path));
        std::fs::write(&path, b"existing export").unwrap();
        assert!(destination_must_be_confirmed(&path));
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn v1_collision_rules_allow_adjacency_but_reject_overlap_and_invalid_times() {
        let clip = Clip {
            id: 1,
            media_id: 1,
            track: 0,
            start: 2.0,
            source_in: 0.0,
            duration: 2.0,
            speed: 1.0,
            volume: 1.0,
            opacity: 1.0,
            scale: 1.0,
            transform_x: 0.0,
            transform_y: 0.0,
            transform_keys: Vec::new(),
            rotation: 0.0,
            brightness: 0.0,
            contrast: 1.0,
            saturation: 1.0,
            effect: super::media::EffectPreset::None,
            effect_intensity: 1.0,
            lift: [0.0; 3],
            gamma: [0.0; 3],
            gain: [0.0; 3],
            title: String::new(),
            title_size: 64,
            text_style: None,
            curves: None,
            lut: None,
            transition_in: false,
            transition_kind: None,
            transition_duration: 0.5,
            link_group: None,
        };
        let clips = [clip];
        assert!(!v1_clip_conflicts(&clips, 2, 0.0, 2.0));
        assert!(v1_clip_conflicts(&clips, 2, 1.5, 1.0));
        assert!(!v1_clip_conflicts(&clips, 1, 2.0, 2.0));
        assert!(v1_clip_conflicts(&clips, 2, f64::NAN, 1.0));
    }

    #[test]
    fn folder_import_finds_local_video_and_audio_without_touching_other_files() {
        let root = temp_project_path().with_extension("media-folder");
        let nested = root.join("nested");
        std::fs::create_dir_all(&nested).unwrap();
        let video = root.join("clip.mp4");
        let audio = nested.join("sound.wav");
        let unrelated = root.join("notes.txt");
        std::fs::write(&video, b"not decoded by this scanner").unwrap();
        std::fs::write(&audio, b"not decoded by this scanner").unwrap();
        std::fs::write(&unrelated, b"leave unchanged").unwrap();

        let found = collect_media_files(&root, 64);
        assert_eq!(found, vec![video.clone(), audio.clone()]);
        assert_eq!(std::fs::read(&unrelated).unwrap(), b"leave unchanged");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn folder_import_respects_file_limit() {
        let root = temp_project_path().with_extension("media-folder-limit");
        std::fs::create_dir_all(&root).unwrap();
        for name in ["a.mp4", "b.wav", "c.mov"] {
            std::fs::write(root.join(name), b"test").unwrap();
        }
        assert_eq!(collect_media_files(&root, 2).len(), 2);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn project_json_round_trip_keeps_favorites_clip_position_and_effect() {
        let asset = Media {
            id: 7,
            path: PathBuf::from("/tmp/test-video.mp4"),
            duration: 12.0,
            width: 1920,
            height: 1080,
            fps: 24.0,
            has_video: true,
            has_audio: true,
            favorite: true,
            is_image: false,
        };
        let clip = Clip {
            id: 11,
            media_id: 7,
            track: 0,
            start: 3.25,
            source_in: 1.0,
            duration: 4.5,
            speed: 1.0,
            volume: 1.0,
            opacity: 1.0,
            scale: 1.0,
            transform_x: 0.0,
            transform_y: 0.0,
            transform_keys: Vec::new(),
            rotation: 0.0,
            brightness: 0.1,
            contrast: 1.1,
            saturation: 0.9,
            effect: super::media::EffectPreset::Vintage,
            effect_intensity: 0.7,
            lift: [0.0; 3],
            gamma: [0.0; 3],
            gain: [0.0; 3],
            title: String::new(),
            title_size: 64,
            text_style: None,
            curves: None,
            lut: None,
            transition_in: true,
            transition_kind: None,
            transition_duration: 0.75,
            link_group: None,
        };
        let project = ProjectDocument {
            version: 6,
            name: "Material round trip".into(),
            media: vec![asset],
            clips: vec![clip],
            markers: Vec::new(),
            video_tracks: 1,
            audio_tracks: 1,
            tracks: vec![
                TrackControl {
                    locked: true,
                    muted: false,
                    solo: false,
                    hidden: true,
                    volume: 1.0,
                    pan: 0.0,
                },
                TrackControl {
                    locked: false,
                    muted: true,
                    solo: true,
                    hidden: false,
                    volume: 0.5,
                    pan: 0.0,
                },
            ],
            use_proxies: true,
            bins: Vec::new(),
            master_volume: 1.0,
            width: 1920,
            height: 1080,
            fps: 24.0,
            playhead: 3.25,
        };
        let json = serde_json::to_vec(&project).unwrap();
        let reloaded: ProjectDocument = serde_json::from_slice(&json).unwrap();
        assert!(reloaded.media[0].favorite);
        assert_eq!(reloaded.clips[0].start, 3.25);
        assert_eq!(
            reloaded.clips[0].effect,
            super::media::EffectPreset::Vintage
        );
        assert_eq!(reloaded.version, 6);
        assert!(reloaded.bins.is_empty());
        assert!(reloaded.tracks[0].locked && reloaded.tracks[0].hidden);
        assert!(reloaded.tracks[1].muted && reloaded.tracks[1].solo);
        assert!(reloaded.use_proxies);
        assert_eq!(reloaded.clips[0].transition_duration, 0.75);
        assert_eq!(
            reloaded.clips[0].transition(),
            Some(super::media::ClipTransition {
                kind: super::media::TransitionKind::DipBlack,
                duration: 0.75,
            })
        );
    }

    #[test]
    fn custom_resolution_sanitizes_and_labels() {
        use super::{create_resolution_label, sanitize_resolution};
        assert_eq!(sanitize_resolution(1920, 1080), (1920, 1080));
        assert_eq!(sanitize_resolution(0, 0), (16, 16));
        assert_eq!(sanitize_resolution(1919, 1079), (1918, 1078));
        assert_eq!(sanitize_resolution(8000, 9000), (7680, 7680));
        assert_eq!(sanitize_resolution(17, 15), (16, 16));
        assert_eq!(
            create_resolution_label(1920, 1080, crate::i18n::Lang::Ru),
            "16:9 YouTube · 1920×1080"
        );
        assert_eq!(
            create_resolution_label(1080, 1080, crate::i18n::Lang::Ru),
            "1:1 Квадрат · 1080×1080"
        );
        assert_eq!(
            create_resolution_label(1440, 720, crate::i18n::Lang::Ru),
            "Своё разрешение · 1440×720"
        );
        assert_eq!(
            create_resolution_label(1080, 1080, crate::i18n::Lang::En),
            "1:1 Square · 1080×1080"
        );
        assert_eq!(
            create_resolution_label(1440, 720, crate::i18n::Lang::En),
            "Custom resolution · 1440×720"
        );
    }

    #[test]
    fn media_view_modes_and_grid_columns() {
        use super::{media_grid_columns, MediaView};
        assert_eq!(MediaView::default(), MediaView::List);
        assert_eq!(MediaView::ALL.len(), 3);
        let mut seen = Vec::new();
        for (view, label) in MediaView::ALL {
            assert!(!label.is_empty());
            assert_eq!(view.label(), label);
            assert!(!seen.contains(&view), "duplicate view {view:?}");
            seen.push(view);
        }
        assert_eq!(media_grid_columns(0.0), 1);
        assert_eq!(media_grid_columns(100.0), 1);
        assert_eq!(media_grid_columns(156.0), 1);
        assert_eq!(media_grid_columns(320.0), 2);
        assert_eq!(media_grid_columns(480.0), 3);
        assert_eq!(media_grid_columns(1200.0), 7);
    }

    #[test]
    fn material_sorting_orders_by_name_duration_size_and_direction() {
        use super::MaterialSort;
        let dir = std::env::temp_dir().join(format!("nexora-sort-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let make = |id: u64, name: &str, duration: f64, bytes: usize| {
            let path = dir.join(name);
            std::fs::write(&path, vec![0u8; bytes]).unwrap();
            Media {
                id,
                path,
                duration,
                width: 0,
                height: 0,
                fps: 0.0,
                has_video: true,
                has_audio: false,
                favorite: false,
                is_image: false,
            }
        };
        let mut app = KadrixApp::default();
        app.media = vec![
            make(3, "bravo.mp4", 10.0, 30),
            make(1, "Alpha.mp4", 30.0, 10),
            make(2, "charlie.mp4", 20.0, 20),
        ];
        let mut ids = vec![3, 1, 2];
        app.material_sort = MaterialSort::Name;
        app.material_sort_asc = true;
        app.sort_material_ids(&mut ids);
        assert_eq!(ids, vec![1, 3, 2]);
        app.material_sort = MaterialSort::Duration;
        app.sort_material_ids(&mut ids);
        assert_eq!(ids, vec![3, 2, 1]);
        app.material_sort_asc = false;
        app.sort_material_ids(&mut ids);
        assert_eq!(ids, vec![1, 2, 3]);
        app.material_sort = MaterialSort::Size;
        app.material_sort_asc = true;
        app.sort_material_ids(&mut ids);
        assert_eq!(ids, vec![1, 2, 3]);
        app.material_sort = MaterialSort::Date;
        app.sort_material_ids(&mut ids);
        assert_eq!(ids, vec![1, 2, 3]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bins_toggle_prune_and_unique_names() {
        use super::{bin_toggle_membership, next_bin_name, prune_media_from_bins, MediaBin};
        let mut bins = vec![MediaBin {
            name: "Отбор".into(),
            media_ids: vec![1],
        }];
        assert!(bin_toggle_membership(&mut bins, 0, 2));
        assert_eq!(bins[0].media_ids, vec![1, 2]);
        assert!(!bin_toggle_membership(&mut bins, 0, 1));
        assert_eq!(bins[0].media_ids, vec![2]);
        assert!(!bin_toggle_membership(&mut bins, 9, 2));
        prune_media_from_bins(&mut bins, 2);
        assert!(bins[0].media_ids.is_empty());
        assert_eq!(next_bin_name(&bins), "Новый бин");
        bins.push(MediaBin {
            name: "Новый бин".into(),
            media_ids: Vec::new(),
        });
        assert_eq!(next_bin_name(&bins), "Новый бин 2");
    }

    #[test]
    fn project_v6_round_trips_bins_and_v5_defaults_to_empty() {
        let path = temp_project_path();
        std::fs::write(
            &path,
            r#"{"version":6,"name":"Bins","media":[],"clips":[],"playhead":0.0,"bins":[{"name":"Отбор","media_ids":[5,9]}]}"#,
        )
        .unwrap();
        let document = read_project_document(&path).unwrap();
        assert_eq!(document.version, 6);
        assert_eq!(document.bins.len(), 1);
        assert_eq!(document.bins[0].name, "Отбор");
        assert_eq!(document.bins[0].media_ids, vec![5, 9]);
        std::fs::write(
            &path,
            r#"{"version":5,"name":"OldBins","media":[],"clips":[],"playhead":0.0}"#,
        )
        .unwrap();
        let document = read_project_document(&path).unwrap();
        assert!(document.bins.is_empty());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn loads_legacy_project_with_omitted_track_and_resolution_defaults() {
        let path = temp_project_path();
        std::fs::write(
            &path,
            r#"{"version":1,"name":"Existing project","media":[],"clips":[],"playhead":0.5}"#,
        )
        .unwrap();
        let project = read_project_document(&path).unwrap();
        let _ = std::fs::remove_file(path);
        assert_eq!(project.name, "Existing project");
        assert_eq!(project.video_tracks, 1);
        assert_eq!(project.audio_tracks, 1);
        assert_eq!(project.width, 1920);
        assert_eq!(project.height, 1080);
        assert_eq!(project.fps, 24.0);
    }

    #[test]
    fn rejects_corrupt_project_json_with_an_error() {
        let path = temp_project_path();
        std::fs::write(&path, b"{broken").unwrap();
        let result = read_project_document(&path);
        let _ = std::fs::remove_file(path);
        match result {
            Err(error) => assert!(error.contains("неверный файл проекта")),
            Ok(_) => panic!("повреждённый JSON не должен загружаться как проект"),
        }
    }

    #[test]
    fn detects_a_dropped_kadrix_project_file() {
        let path = temp_project_path();
        std::fs::write(
            &path,
            r#"{"version":4,"name":"Dropped","media":[],"clips":[],"playhead":0.0}"#,
        )
        .unwrap();
        assert!(looks_like_project_file(&path));
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn timeline_pixel_time_conversion_round_trips_with_scroll_offset() {
        let origin = 128.0;
        let offset = 17.25;
        let pps = 18.0;
        let target = 42.75;
        let x = timeline_x_at_time(target, origin, offset, pps);
        let restored = timeline_time_at_x(x, origin, offset, pps);
        assert!((restored - target).abs() < 0.0001);
        assert_eq!(
            timeline_time_at_x(origin - 20.0, origin, offset, pps),
            offset
        );
        assert_eq!(
            timeline_time_at_x(origin + 50.0, origin, offset, 0.0),
            offset
        );
    }

    #[test]
    fn workspace_selection_serializes_and_defaults_unknown_values_to_montage() {
        for (workspace, _, _) in Workspace::ALL {
            assert_eq!(
                Workspace::from_settings_key(workspace.settings_key()),
                workspace
            );
        }
        assert_eq!(Workspace::from_settings_key("unknown"), Workspace::Montage);
        // Легаси-ключи старых настроек открываются на ближайшей странице.
        assert_eq!(Workspace::from_settings_key("Fairlight"), Workspace::Sound);
        assert_eq!(Workspace::from_settings_key("Deliver"), Workspace::Export);
        assert_eq!(Workspace::from_settings_key("Media"), Workspace::Montage);
        assert_eq!(Workspace::from_settings_key("Edit"), Workspace::Montage);
        assert_eq!(Workspace::from_settings_key("Fusion"), Workspace::Montage);
        assert_eq!(Workspace::from_settings_key("Photo"), Workspace::Montage);
        assert_eq!(Workspace::from_settings_key("Cut"), Workspace::Montage);
    }

    #[test]
    fn plural_ru_follows_russian_rules() {
        assert_eq!(super::plural_ru(1, "файл", "файла", "файлов"), "файл");
        assert_eq!(super::plural_ru(2, "файл", "файла", "файлов"), "файла");
        assert_eq!(super::plural_ru(5, "файл", "файла", "файлов"), "файлов");
        assert_eq!(super::plural_ru(11, "файл", "файла", "файлов"), "файлов");
        assert_eq!(super::plural_ru(21, "файл", "файла", "файлов"), "файл");
        assert_eq!(super::plural_ru(24, "файл", "файла", "файлов"), "файла");
        assert_eq!(super::plural_ru(111, "файл", "файла", "файлов"), "файлов");
        assert_eq!(super::clips_word(3), "клипа");
    }

    #[test]
    fn timecode_uses_the_project_frame_rate() {
        assert_eq!(format_timecode(61.5, 30.0), "00:01:01:15");
        assert_eq!(format_timecode(1.0, 24.0), "00:00:01:00");
    }

    #[test]
    fn timecode_fractional_rates_and_drop_frame() {
        use super::{format_timecode, parse_timecode_input};
        let ntsc29 = 30000.0 / 1001.0;
        let ntsc59 = 60000.0 / 1001.0;
        let p976 = 24000.0 / 1001.0;
        // Обычный (не DF) дробный режим: реальные секунды + номинальный кадр.
        assert_eq!(format_timecode(60.0, p976), "00:01:00:00");
        assert_eq!(format_timecode(59.99, p976), "00:00:59:23");
        assert_eq!(format_timecode(1.5, p976), "00:00:01:11");
        // Drop-frame 29.97: границы минут и десятой минуты.
        assert_eq!(format_timecode(1799.5 / ntsc29, ntsc29), "00:00:59:29");
        assert_eq!(format_timecode(1800.5 / ntsc29, ntsc29), "00:01:00:02");
        assert_eq!(format_timecode(17982.5 / ntsc29, ntsc29), "00:10:00:00");
        assert_eq!(format_timecode(19782.5 / ntsc29, ntsc29), "00:11:00:02");
        // Парсинг DF: пропущенные номера недействительны, валидные обратимы.
        assert_eq!(
            parse_timecode_input("00:01:00:00", ntsc29, 0.0, 100000.0),
            None
        );
        assert_eq!(
            parse_timecode_input("00:01:00:01", ntsc29, 0.0, 100000.0),
            None
        );
        let parsed = parse_timecode_input("00:01:00:02", ntsc29, 0.0, 100000.0).unwrap();
        assert!((parsed - 1800.0 / ntsc29).abs() < 1e-9);
        assert_eq!(format_timecode(parsed, ntsc29), "00:01:00:02");
        let parsed10 = parse_timecode_input("00:10:00:00", ntsc29, 0.0, 100000.0).unwrap();
        assert!((parsed10 - 17982.0 / ntsc29).abs() < 1e-9);
        // 59.94: пропуск четырёх номеров в начале минуты.
        assert_eq!(format_timecode(3600.5 / ntsc59, ntsc59), "00:01:00:04");
        assert_eq!(
            parse_timecode_input("00:01:00:03", ntsc59, 0.0, 100000.0),
            None
        );
        let parsed59 = parse_timecode_input("00:01:00:04", ntsc59, 0.0, 100000.0).unwrap();
        assert!((parsed59 - 3600.0 / ntsc59).abs() < 1e-9);
        // Квантование к кадрам 29.97: граница на полкадра.
        let step = 1.0 / ntsc29;
        assert!((quantize_frame_time(step * 10.49, ntsc29) - step * 10.0).abs() < 1e-9);
        assert!((quantize_frame_time(step * 10.51, ntsc29) - step * 11.0).abs() < 1e-9);
        // Сохранение дробного fps: round-trip через JSON бит-в-бит.
        for value in [ntsc29, ntsc59, p976, 24.0] {
            let raw = serde_json::to_string(&value).unwrap();
            let back: f64 = serde_json::from_str(&raw).unwrap();
            assert_eq!(back, value);
        }
        // Легаси-целое читается в f64; sanitize приводит мусор к норме.
        let legacy: f64 = serde_json::from_str("24").unwrap();
        assert_eq!(legacy, 24.0);
        assert_eq!(sanitize_fps(f64::NAN), 24.0);
        assert_eq!(sanitize_fps(0.0), 1.0);
        assert_eq!(sanitize_fps(500.0), 120.0);
        assert_eq!(format_fps_rate(24.0), "24");
        assert_eq!(format_fps_rate(ntsc29), "29.97");
        assert_eq!(format_fps_rate(ntsc59), "59.94");
        assert_eq!(format_fps_rate(p976), "23.976");
    }

    #[test]
    fn timecode_input_parses_absolute_relative_and_rejects_invalid() {
        use super::parse_timecode_input;
        let frames = |input: &str, current: f64| {
            parse_timecode_input(input, 25.0, current, 600.0).map(|s| (s * 25.0).round() as i64)
        };
        assert_eq!(frames("1000", 0.0), Some(250));
        assert_eq!(frames("00:01:00:12", 0.0), Some(1512));
        assert_eq!(frames("01:12", 0.0), Some(37));
        assert_eq!(frames("12", 0.0), Some(12));
        assert_eq!(frames("+12", 5.0), Some(137));
        assert_eq!(frames("-5", 5.0), Some(120));
        assert_eq!(frames("00:00:00:25", 0.0), None);
        assert_eq!(frames("abc", 0.0), None);
        assert_eq!(frames("", 0.0), None);
        assert_eq!(frames("23595924", 0.0), Some(15000));
        assert_eq!(frames("+99999", 0.0), Some(15000));
        assert_eq!(frames("-99999", 0.0), Some(0));
    }

    #[test]
    fn hover_bucket_maps_fraction_to_five_second_buckets() {
        use super::hover_bucket;
        assert_eq!(hover_bucket(0.0, 100.0).0, 0);
        assert_eq!(hover_bucket(0.5, 100.0), (10, 50.0));
        assert_eq!(hover_bucket(1.0, 100.0).0, 19);
        assert_eq!(hover_bucket(-2.0, 100.0).0, 0);
        assert_eq!(hover_bucket(2.0, 100.0).0, 19);
        assert_eq!(hover_bucket(0.5, 0.0), (0, 0.0));
    }

    #[test]
    fn fit_zoom_makes_whole_project_fit_view() {
        use super::fit_zoom;
        for &(duration, width) in &[
            (11.0, 900.0),
            (1000.0, 900.0),
            (4000.0, 900.0),
            (60.0, 1366.0),
            (0.5, 900.0),
        ] {
            let zoom = fit_zoom(duration, width);
            let visible = (width as f64) / (9.0 * zoom as f64);
            assert!(
                visible >= duration.max(1.0) - 1e-3,
                "duration {duration} width {width} zoom {zoom} visible {visible}"
            );
        }
        assert!((fit_zoom(100.0, 0.0) - 1.0).abs() < 1e-6);
        assert_eq!(fit_zoom(1.0, 2000.0), super::TIMELINE_ZOOM_MAX);
        assert_eq!(fit_zoom(1_000_000.0, 900.0), super::TIMELINE_ZOOM_MIN);
    }

    #[test]
    fn zoom_range_fits_range_and_clamps() {
        use super::zoom_range;
        assert_eq!(zoom_range(10.0, 20.0, 900.0), Some((10.0, 10.0)));
        assert_eq!(zoom_range(20.0, 10.0, 900.0), Some((10.0, 10.0)));
        assert_eq!(zoom_range(0.0, 1000.0, 900.0), Some((0.0, 0.1)));
        assert_eq!(zoom_range(5.0, 5.0, 900.0), None);
        assert_eq!(zoom_range(0.0, 10.0, 0.0), None);
        assert_eq!(zoom_range(-5.0, 5.0, 900.0), Some((0.0, 20.0)));
    }

    #[test]
    fn viewer_zoom_keeps_cursor_point_and_clamps() {
        use super::{viewer_image_rect, zoom_at_cursor, Pos2, Rect, Vec2};
        let viewer = Rect::from_min_size(Pos2::new(0.0, 0.0), Vec2::new(800.0, 600.0));
        let fit = viewer_image_rect(viewer, 1.0, Vec2::ZERO, 16.0 / 9.0);
        assert_eq!(fit.center(), viewer.center());
        let cursor = Pos2::new(600.0, 150.0);
        let (zoom, pan) = zoom_at_cursor(viewer, 1.0, Vec2::ZERO, cursor, 2.0);
        assert_eq!(zoom, 2.0);
        let after = viewer_image_rect(viewer, zoom, pan, 16.0 / 9.0);
        let uv_before = (
            (cursor.x - fit.left()) / fit.width(),
            (cursor.y - fit.top()) / fit.height(),
        );
        let uv_after = (
            (cursor.x - after.left()) / after.width(),
            (cursor.y - after.top()) / after.height(),
        );
        assert!((uv_before.0 - uv_after.0).abs() < 0.001);
        assert!((uv_before.1 - uv_after.1).abs() < 0.001);
        assert_eq!(
            zoom_at_cursor(viewer, 2.0, Vec2::ZERO, cursor, 100.0).0,
            4.0
        );
        assert_eq!(
            zoom_at_cursor(viewer, 1.0, Vec2::ZERO, cursor, 0.001).0,
            0.25
        );
    }

    #[test]
    fn timeline_thumbnail_selection_advances_with_source_time_and_clamps_edges() {
        assert_eq!(timeline_thumbnail_index(0.0, 10.0, 6), 0);
        assert_eq!(timeline_thumbnail_index(4.0, 10.0, 6), 2);
        assert_eq!(timeline_thumbnail_index(10.0, 10.0, 6), 5);
        assert_eq!(timeline_thumbnail_index(0.0, 0.0, 6), 0);
        assert_eq!(timeline_thumbnail_bucket(4.9, 100.0), 0);
        assert_eq!(timeline_thumbnail_bucket(5.0, 100.0), 1);
        assert_eq!(timeline_thumbnail_bucket(100.0, 100.0), 19);
    }

    #[test]
    fn preview_source_at_clamps_to_media_end() {
        use super::preview_source_at;
        let clip = Clip {
            id: 1,
            media_id: 1,
            track: 0,
            start: 10.0,
            source_in: 100.0,
            duration: 5.0,
            speed: 2.0,
            volume: 1.0,
            opacity: 1.0,
            scale: 1.0,
            transform_x: 0.0,
            transform_y: 0.0,
            transform_keys: Vec::new(),
            rotation: 0.0,
            brightness: 0.0,
            contrast: 1.0,
            saturation: 1.0,
            effect: super::media::EffectPreset::None,
            effect_intensity: 0.0,
            lift: [0.0; 3],
            gamma: [0.0; 3],
            gain: [0.0; 3],
            title: String::new(),
            title_size: 64,
            text_style: None,
            curves: None,
            lut: None,
            transition_in: false,
            transition_kind: None,
            transition_duration: 0.0,
            link_group: None,
        };
        // Внутри медиа значение не меняется: 100 + (12-10)*2 = 104.
        assert_eq!(preview_source_at(&clip, 600.0, 12.0), 104.0);
        // За концом медиа (метаданные 110.0) — зажато к последним кадрам.
        let clamped = preview_source_at(&clip, 110.0, 15.0);
        assert!((clamped - 109.96).abs() < 1e-9, "clamped={clamped}");
        // Неизвестная длительность: без зажатия сверху.
        let unclamped = preview_source_at(&clip, 0.0, 14.9);
        assert!((unclamped - 109.8).abs() < 1e-9, "unclamped={unclamped}");
        // До начала клипа кадровая позиция идёт назад от source_in.
        assert_eq!(preview_source_at(&clip, 600.0, 0.0), 80.0);
        let mut head_trimmed = clip.clone();
        head_trimmed.source_in = 0.5;
        assert_eq!(preview_source_at(&head_trimmed, 600.0, 0.0), 0.0);
    }

    #[test]
    #[test]
    fn clip_grade_neutral_reset_roundtrip() {
        use super::{clip_grade_is_neutral, reset_clip_grade};
        let mut clip = Clip {
            id: 1,
            media_id: 1,
            track: 0,
            start: 0.0,
            source_in: 0.0,
            duration: 1.0,
            speed: 1.0,
            volume: 1.0,
            opacity: 1.0,
            scale: 1.0,
            transform_x: 0.0,
            transform_y: 0.0,
            transform_keys: Vec::new(),
            rotation: 0.0,
            brightness: 0.0,
            contrast: 1.0,
            saturation: 1.0,
            effect: super::media::EffectPreset::None,
            effect_intensity: 0.0,
            lift: [0.0; 3],
            gamma: [0.0; 3],
            gain: [0.0; 3],
            title: String::new(),
            title_size: 64,
            text_style: None,
            curves: None,
            lut: None,
            transition_in: false,
            transition_kind: None,
            transition_duration: 0.0,
            link_group: None,
        };
        assert!(clip_grade_is_neutral(&clip));
        clip.brightness = 0.2;
        assert!(!clip_grade_is_neutral(&clip));
        clip.brightness = 0.0;
        clip.lift = [0.1, 0.0, -0.1];
        assert!(!clip_grade_is_neutral(&clip));
        reset_clip_grade(&mut clip);
        assert!(clip_grade_is_neutral(&clip));
        assert_eq!(clip.contrast, 1.0);
        assert_eq!(clip.saturation, 1.0);
        assert_eq!(clip.gamma, [0.0; 3]);
    }

    #[test]
    fn master_volume_participates_in_undo_redo() {
        let mut app = linked_pair_app();
        app.master_volume = 0.5;
        app.remember_edit();
        app.master_volume = 0.8;
        app.undo();
        assert_eq!(app.master_volume, 0.5);
        app.redo();
        assert_eq!(app.master_volume, 0.8);
    }

    #[test]
    fn v6_project_loads_with_neutral_master_volume() {
        let document: ProjectDocument = serde_json::from_str(
            r#"{"version":6,"name":"V6","media":[],"clips":[],"playhead":0.5}"#,
        )
        .unwrap();
        assert_eq!(document.master_volume, 1.0);
    }

    #[test]
    fn export_dimensions_and_elapsed_formatting() {
        use super::{export_dimensions, format_export_elapsed};
        assert_eq!(export_dimensions(None, (1920, 1080)), (1920, 1080));
        assert_eq!(
            export_dimensions(Some((854, 480)), (1920, 1080)),
            (854, 480)
        );
        assert_eq!(format_export_elapsed(0.0), "0 с");
        assert_eq!(format_export_elapsed(42.9), "42 с");
        assert_eq!(format_export_elapsed(83.0), "1 мин 23 с");
        assert_eq!(format_export_elapsed(-5.0), "0 с");
    }

    #[test]
    fn v6_clip_loads_with_full_opacity() {
        let document: ProjectDocument = serde_json::from_str(
            r#"{"version":6,"name":"V6","media":[],"clips":[{"id":10,"media_id":7,"track":0,"start":0.0,"source_in":1.0,"duration":4.0,"speed":1.0,"volume":1.0,"scale":1.0,"brightness":0.0,"contrast":1.0,"saturation":1.0,"lift":[0.0,0.0,0.0],"gamma":[0.0,0.0,0.0],"gain":[0.0,0.0,0.0],"title":"","title_size":64}],"playhead":0.0}"#,
        )
        .unwrap();
        assert_eq!(document.clips[0].opacity, 1.0);
    }

    #[test]
    fn adding_video_track_shifts_existing_audio_tracks_without_moving_video_clips() {
        let make_clip = |id, track| Clip {
            id,
            media_id: id,
            track,
            start: 0.0,
            source_in: 0.0,
            duration: 1.0,
            speed: 1.0,
            volume: 1.0,
            opacity: 1.0,
            scale: 1.0,
            transform_x: 0.0,
            transform_y: 0.0,
            transform_keys: Vec::new(),
            rotation: 0.0,
            brightness: 0.0,
            contrast: 1.0,
            saturation: 1.0,
            effect: super::media::EffectPreset::None,
            effect_intensity: 1.0,
            lift: [0.0; 3],
            gamma: [0.0; 3],
            gain: [0.0; 3],
            title: String::new(),
            title_size: 64,
            text_style: None,
            curves: None,
            lut: None,
            transition_in: false,
            transition_kind: None,
            transition_duration: 0.5,
            link_group: None,
        };
        let mut clips = vec![
            make_clip(1, 0),
            make_clip(2, 1),
            make_clip(3, 2),
            make_clip(4, 4),
        ];
        shift_audio_tracks_for_video_insertion(&mut clips, 1, 2);
        assert_eq!(
            clips.iter().map(|clip| clip.track).collect::<Vec<_>>(),
            vec![0, 2, 3, 4]
        );
    }

    #[test]
    fn timeline_lane_heights_default_fit_and_shrink_proportionally() {
        // Стандарт Stage 4: видео 72, аудио 56 — помещаются без ужимания.
        assert_eq!(
            timeline_lane_heights(400.0, 28.0, 2, 2, 72.0, 56.0),
            (72.0, 56.0)
        );
        // Панель ниже нужной суммы: обе высоты режутся одним коэффициентом.
        // Доступно 200 px, нужно 2*72 + 2*56 = 256 — масштаб 200/256.
        assert_eq!(
            timeline_lane_heights(228.0, 28.0, 2, 2, 72.0, 56.0),
            (56.25, 43.75)
        );
        // Минимумы не дают дорожкам сложиться, даже на крошечной панели.
        assert_eq!(
            timeline_lane_heights(88.0, 28.0, 3, 3, 72.0, 56.0),
            (24.0, 24.0)
        );
        // Значения ниже минимума поднимаются до него; без дорожек — как задано.
        assert_eq!(
            timeline_lane_heights(400.0, 28.0, 0, 0, 10.0, 12.0),
            (24.0, 24.0)
        );
        assert_eq!(
            timeline_lane_heights(400.0, 28.0, 1, 1, 92.0, 68.0),
            (92.0, 68.0)
        );
    }

    #[test]
    fn timeline_lane_tops_and_track_at_offset_are_inverse() {
        let tops = timeline_lane_tops(28.0, 2, 1, 72.0, 56.0);
        assert_eq!(tops, vec![28.0, 100.0, 172.0]);
        assert_eq!(timeline_track_at_offset(0.0, &tops), 0);
        assert_eq!(timeline_track_at_offset(27.9, &tops), 0);
        assert_eq!(timeline_track_at_offset(28.0, &tops), 0);
        assert_eq!(timeline_track_at_offset(99.9, &tops), 0);
        assert_eq!(timeline_track_at_offset(100.0, &tops), 1);
        assert_eq!(timeline_track_at_offset(171.9, &tops), 1);
        assert_eq!(timeline_track_at_offset(172.0, &tops), 2);
        assert_eq!(timeline_track_at_offset(9999.0, &tops), 2);
        assert_eq!(timeline_track_at_offset(50.0, &[]), 0);
        assert!(timeline_lane_tops(28.0, 0, 0, 72.0, 56.0).is_empty());
    }

    fn speed_test_clip(start: f64, source_in: f64, duration: f64, speed: f64) -> Clip {
        Clip {
            id: 1,
            media_id: 7,
            track: 0,
            start,
            source_in,
            duration,
            speed,
            volume: 1.0,
            opacity: 1.0,
            scale: 1.0,
            transform_x: 0.0,
            transform_y: 0.0,
            transform_keys: Vec::new(),
            rotation: 0.0,
            brightness: 0.0,
            contrast: 1.0,
            saturation: 1.0,
            effect: super::media::EffectPreset::None,
            effect_intensity: 1.0,
            lift: [0.0; 3],
            gamma: [0.0; 3],
            gain: [0.0; 3],
            title: String::new(),
            title_size: 64,
            text_style: None,
            curves: None,
            lut: None,
            transition_in: false,
            transition_kind: None,
            transition_duration: 0.5,
            link_group: None,
        }
    }

    #[test]
    fn split_clip_at_scales_source_offset_by_speed_and_rejects_edges() {
        let clip = speed_test_clip(10.0, 2.0, 4.0, 2.0);
        let (left, right) = split_clip_at(&clip, 12.0, 99).unwrap();
        assert_eq!(left.duration, 2.0);
        assert_eq!(right.start, 12.0);
        assert_eq!(right.source_in, 6.0);
        assert_eq!(right.duration, 2.0);
        assert_eq!(right.id, 99);
        assert!(!right.transition_in);
        assert!(split_clip_at(&clip, 10.01, 99).is_none());
        assert!(split_clip_at(&clip, 13.99, 99).is_none());
        assert!(split_clip_at(&clip, 15.0, 99).is_none());
    }

    #[test]
    fn trimmed_start_at_scales_source_offset_by_speed() {
        let clip = speed_test_clip(0.0, 1.0, 4.0, 0.5);
        let (cut, source_in, duration) = trimmed_start_at(&clip, 1.0).unwrap();
        assert_eq!((cut, source_in, duration), (1.0, 1.5, 3.0));
        assert!(trimmed_start_at(&clip, 0.01).is_none());
        assert!(trimmed_start_at(&clip, 3.99).is_none());
    }

    #[test]
    fn drag_trim_start_uses_speed_and_never_inverts_clamp_bounds() {
        let (start, source_in, duration) = drag_trim_start_values(5.0, 3.0, 4.0, 2.0, 0.5);
        assert_eq!((start, source_in, duration), (5.5, 4.0, 3.5));
        let (start, source_in, duration) = drag_trim_start_values(5.0, 3.0, 4.0, 2.0, -10.0);
        assert_eq!((start, source_in, duration), (3.5, 0.0, 5.5));
        let (_, _, duration) = drag_trim_start_values(0.0, 0.0, 0.03, 1.0, -1.0);
        assert_eq!(duration, 0.05);
    }

    #[test]
    fn drag_trim_end_limits_duration_by_remaining_source_at_speed() {
        let (_, _, duration) = drag_trim_end_values(0.0, 3.0, 4.0, 2.0, 10.0, 1.0);
        assert_eq!(duration, 3.5);
        let (_, _, duration) = drag_trim_end_values(0.0, 3.0, 2.0, 2.0, 10.0, 1.0);
        assert_eq!(duration, 3.0);
        let (_, _, duration) = drag_trim_end_values(0.0, 3.0, 2.0, 1.0, 10.0, f64::NAN);
        assert_eq!(duration, 2.0);
    }

    #[test]
    fn source_start_trim_keeps_source_end_at_speed() {
        assert_eq!(source_start_trim(2.0, 3.0, 2.0, 1.0), (1.0, 3.5));
        assert_eq!(source_start_trim(2.0, 3.0, 1.0, 4.0), (4.0, 1.0));
        let (start, duration) = source_start_trim(2.0, 3.0, 2.0, 100.0);
        assert!(start <= 7.9 && duration >= 0.05);
    }

    #[test]
    fn retimed_duration_keeps_source_span_and_caps_it() {
        assert_eq!(retimed_duration(4.0, 1.0, 2.0, 100.0), 2.0);
        assert_eq!(retimed_duration(4.0, 1.0, 0.5, 100.0), 8.0);
        assert_eq!(retimed_duration(4.0, 2.0, 1.0, 5.0), 5.0);
        assert_eq!(retimed_duration(4.0, 1.0, f64::NAN, 100.0), 4.0);
        assert_eq!(retimed_duration(4.0, 0.0, 2.0, 100.0), 2.0);
    }

    fn import_test_asset(has_video: bool, has_audio: bool) -> Media {
        Media {
            id: 7,
            path: PathBuf::from("imported.mp4"),
            duration: 12.0,
            width: 1920,
            height: 1080,
            fps: 30.0,
            has_video,
            has_audio,
            favorite: false,
            is_image: false,
        }
    }

    #[test]
    fn added_media_clips_links_audio_and_mutes_embedded_sound() {
        let asset = import_test_asset(true, true);
        let clips = added_media_clips(&asset, 0, 3.0, 1.0, 4.0, 1, 1, 10);
        assert_eq!(clips.len(), 2);
        assert_eq!((clips[0].id, clips[0].track, clips[0].volume), (10, 0, 0.0));
        assert_eq!((clips[1].id, clips[1].track, clips[1].volume), (11, 1, 1.0));
        assert_eq!(
            (clips[1].start, clips[1].source_in, clips[1].duration),
            (3.0, 1.0, 4.0)
        );
        assert_eq!(clips[0].link_group, Some(10));
        assert_eq!(clips[1].link_group, Some(10));
        assert!(linked_counterpart(&clips, &clips[0], 1).is_some());
    }

    #[test]
    fn added_media_clips_without_audio_track_or_sound_stays_single() {
        let video_only = import_test_asset(true, false);
        let clips = added_media_clips(&video_only, 0, 0.0, 0.0, 5.0, 1, 1, 10);
        assert_eq!(clips.len(), 1);
        assert_eq!(clips[0].volume, 1.0);
        let av = import_test_asset(true, true);
        let clips = added_media_clips(&av, 0, 0.0, 0.0, 5.0, 1, 0, 10);
        assert_eq!(clips.len(), 1);
        assert_eq!(clips[0].volume, 1.0);
        let audio_only = import_test_asset(false, true);
        let clips = added_media_clips(&audio_only, 1, 0.0, 0.0, 5.0, 1, 1, 10);
        assert_eq!(clips.len(), 1);
        assert_eq!(clips[0].track, 1);
        assert_eq!(clips[0].link_group, None);
    }

    #[test]
    fn linked_counterpart_matches_by_group_only() {
        let asset = import_test_asset(true, true);
        let mut clips = added_media_clips(&asset, 0, 3.0, 1.0, 4.0, 1, 1, 10);
        assert_eq!(
            linked_counterpart(&clips, &clips[0], 1).map(|clip| clip.id),
            Some(11)
        );
        assert_eq!(
            linked_counterpart(&clips, &clips[1], 1).map(|clip| clip.id),
            Some(10)
        );
        // Группа — единственный критерий: расхождение параметров не отменяет связь.
        clips[1].duration = 2.0;
        assert!(linked_counterpart(&clips, &clips[0], 1).is_some());
        // Без link_group связи нет, даже при одинаковых параметрах (не угадываем).
        let mut unlinked = clips.clone();
        unlinked[0].link_group = None;
        unlinked[1].link_group = None;
        unlinked[1].duration = 4.0;
        assert!(linked_counterpart(&unlinked, &unlinked[0], 1).is_none());
        // Группа есть, партнёра нет (осиротевшая связь) — None, без паники.
        unlinked[1].link_group = Some(10);
        assert!(linked_counterpart(&unlinked, &unlinked[0], 1).is_none());
        assert!(linked_counterpart(&unlinked, &unlinked[1], 1).is_none());
        // Два кандидата с той же группой — неоднозначно, None.
        let mut extra = clips.clone();
        let mut third = clips[1].clone();
        third.id = 12;
        extra.push(third);
        assert!(linked_counterpart(&extra, &extra[0], 1).is_none());
    }

    fn linked_pair_fixture() -> Vec<Clip> {
        let asset = import_test_asset(true, true);
        added_media_clips(&asset, 0, 0.0, 0.0, 4.0, 1, 1, 10)
    }

    #[test]
    fn split_clip_with_linked_splits_both_sides_and_regroups_right_halves() {
        let clips = linked_pair_fixture();
        let outcome = split_clip_with_linked(&clips, 10, 2.0, 12, 1).unwrap();
        assert_eq!(outcome.consumed_ids, 2);
        assert_eq!(outcome.right_id, 12);
        assert_eq!(outcome.clips.len(), 4);
        let by_id = |id: u64| {
            outcome
                .clips
                .iter()
                .find(|clip| clip.id == id)
                .unwrap()
                .clone()
        };
        assert_eq!((by_id(10).duration, by_id(10).link_group), (2.0, Some(10)));
        assert_eq!((by_id(11).duration, by_id(11).link_group), (2.0, Some(10)));
        assert_eq!(
            (by_id(12).start, by_id(12).duration, by_id(12).link_group),
            (2.0, 2.0, Some(12))
        );
        assert_eq!(
            (by_id(13).start, by_id(13).duration, by_id(13).link_group),
            (2.0, 2.0, Some(12))
        );
        // Входной вектор не тронут: отказ/успех чистой функции не мутирует вход.
        assert_eq!(clips.len(), 2);
        assert_eq!(clips[0].duration, 4.0);
    }

    #[test]
    fn split_clip_with_linked_refuses_when_point_is_outside_counterpart() {
        let mut clips = linked_pair_fixture();
        clips[1].start = 10.0; // партнёр вручную сдвинут — пара рассинхронизирована
        assert!(split_clip_with_linked(&clips, 10, 2.0, 12, 1).is_none());
        assert_eq!(clips.len(), 2);
        assert_eq!(clips[0].duration, 4.0);
    }

    #[test]
    fn split_clip_with_linked_splits_single_clip_without_partner() {
        let mut clips = linked_pair_fixture();
        clips.retain(|clip| clip.id != 11);
        clips[0].link_group = None;
        let outcome = split_clip_with_linked(&clips, 10, 2.0, 12, 1).unwrap();
        assert_eq!(outcome.consumed_ids, 1);
        assert_eq!(outcome.clips.len(), 2);
        assert_eq!(outcome.clips[1].link_group, None);
    }

    #[test]
    fn linked_drag_trim_start_refuses_when_partner_clamp_diverges() {
        let orig = DragSnapshot {
            start: 5.0,
            source_in: 5.0,
            duration: 4.0,
            speed: 1.0,
            track: 0,
            source_duration: 12.0,
        };
        let same = DragSnapshot {
            start: 5.0,
            source_in: 5.0,
            duration: 4.0,
            speed: 1.0,
            track: 1,
            source_duration: 12.0,
        };
        let candidate =
            drag_trim_start_values(orig.start, orig.source_in, orig.duration, orig.speed, -2.0);
        assert!(linked_drag_candidate(DragMode::TrimStart, orig, candidate, same, -2.0).is_some());
        // Партнёр у начала исходника: его кламп не даст тот же сдвиг.
        let divergent = DragSnapshot {
            source_in: 0.5,
            ..same
        };
        assert!(
            linked_drag_candidate(DragMode::TrimStart, orig, candidate, divergent, -2.0).is_none()
        );
    }

    #[test]
    fn linked_drag_trim_end_refuses_when_partner_media_is_shorter() {
        let orig = DragSnapshot {
            start: 0.0,
            source_in: 6.0,
            duration: 2.0,
            speed: 1.0,
            track: 0,
            source_duration: 10.0,
        };
        let same = DragSnapshot { track: 1, ..orig };
        let candidate = drag_trim_end_values(
            orig.start,
            orig.source_in,
            orig.duration,
            orig.speed,
            orig.source_duration,
            5.0,
        );
        assert!(linked_drag_candidate(DragMode::TrimEnd, orig, candidate, same, 5.0).is_some());
        let divergent = DragSnapshot {
            source_duration: 7.0,
            ..same
        };
        assert!(
            linked_drag_candidate(DragMode::TrimEnd, orig, candidate, divergent, 5.0).is_none()
        );
    }

    #[test]
    fn counterpart_ripple_trim_helpers_require_matching_timeline_ranges() {
        let clips = linked_pair_fixture();
        let (video, audio) = (&clips[0], &clips[1]);
        assert_eq!(
            counterpart_trimmed_start_values(video, audio, 1.0),
            Some((1.0, 3.0))
        );
        assert_eq!(counterpart_trim_end_keep(video, audio, 3.0), Some(3.0));
        assert!(counterpart_trimmed_start_values(video, audio, 0.01).is_none());
        assert!(counterpart_trim_end_keep(video, audio, 3.99).is_none());
        let mut shifted = clips.clone();
        shifted[1].start = 5.0;
        assert!(counterpart_trimmed_start_values(&shifted[0], &shifted[1], 2.0).is_none());
        assert!(counterpart_trim_end_keep(&shifted[0], &shifted[1], 2.0).is_none());
    }

    #[test]
    fn retimed_pair_durations_refuses_divergent_sides() {
        let clips = linked_pair_fixture();
        let (video, audio) = (&clips[0], &clips[1]);
        assert_eq!(
            retimed_pair_durations(video, Some(audio), 2.0, 12.0, 12.0),
            Some((2.0, Some(2.0)))
        );
        assert_eq!(
            retimed_pair_durations(video, None, 2.0, 12.0, 0.0),
            Some((2.0, None))
        );
        let mut divergent = clips.clone();
        divergent[1].duration = 2.0; // span пары разный — длительности разойдутся
        assert!(
            retimed_pair_durations(&divergent[0], Some(&divergent[1]), 0.5, 12.0, 12.0).is_none()
        );
    }

    #[test]
    fn counterpart_source_start_values_requires_equal_new_duration() {
        let clips = linked_pair_fixture();
        assert_eq!(
            counterpart_source_start_values(3.0, &clips[1], 1.0),
            Some((1.0, 3.0))
        );
        assert!(counterpart_source_start_values(2.5, &clips[1], 1.0).is_none());
    }

    #[test]
    fn linked_delete_ids_includes_partner_only_when_linked() {
        let clips = linked_pair_fixture();
        assert_eq!(linked_delete_ids(&clips, &clips[0], 1), vec![10, 11]);
        let mut unlinked = clips.clone();
        unlinked[0].link_group = None;
        unlinked[1].link_group = None;
        assert_eq!(linked_delete_ids(&unlinked, &unlinked[0], 1), vec![10]);
    }

    #[test]
    fn project_round_trip_preserves_link_groups() {
        let asset = import_test_asset(true, true);
        let clips = added_media_clips(&asset, 0, 0.0, 0.0, 4.0, 1, 1, 10);
        let project = ProjectDocument {
            version: 4,
            name: "Linked".into(),
            media: vec![asset],
            clips,
            markers: Vec::new(),
            video_tracks: 1,
            audio_tracks: 1,
            tracks: Vec::new(),
            use_proxies: false,
            bins: Vec::new(),
            master_volume: 1.0,
            width: 1920,
            height: 1080,
            fps: 24.0,
            playhead: 0.0,
        };
        let json = serde_json::to_vec(&project).unwrap();
        let reloaded: ProjectDocument = serde_json::from_slice(&json).unwrap();
        assert_eq!(reloaded.clips[0].link_group, Some(10));
        assert_eq!(reloaded.clips[1].link_group, Some(10));
    }

    #[test]
    fn legacy_project_clips_without_link_group_load_unlinked() {
        let path = temp_project_path();
        std::fs::write(&path, r#"{"version":2,"name":"Old","media":[{"id":7,"path":"/tmp/old.mp4","duration":12.0,"width":1920,"height":1080,"fps":24.0,"has_video":true,"has_audio":true}],"clips":[{"id":10,"media_id":7,"track":0,"start":0.0,"source_in":0.0,"duration":4.0,"speed":1.0,"volume":0.0,"scale":1.0,"brightness":0.0,"contrast":1.0,"saturation":1.0,"lift":[0.0,0.0,0.0],"gamma":[0.0,0.0,0.0],"gain":[0.0,0.0,0.0],"title":"","title_size":64},{"id":11,"media_id":7,"track":1,"start":0.0,"source_in":0.0,"duration":4.0,"volume":1.0,"scale":1.0,"brightness":0.0,"contrast":1.0,"saturation":1.0,"lift":[0.0,0.0,0.0],"gamma":[0.0,0.0,0.0],"gain":[0.0,0.0,0.0],"title":"","title_size":64}],"markers":[],"video_tracks":1,"audio_tracks":1,"width":1920,"height":1080,"fps":24,"playhead":0.0}"#).unwrap();
        let project = read_project_document(&path).unwrap();
        let _ = std::fs::remove_file(path);
        assert_eq!(project.clips.len(), 2);
        assert_eq!(project.clips[0].link_group, None);
        assert_eq!(project.clips[1].link_group, None);
        // Никакого автоматического связывания при загрузке: даже попарно
        // одинаковые клипы остаются несвязанными без явной группы в файле.
        assert!(
            linked_counterpart(&project.clips, &project.clips[0], project.video_tracks).is_none()
        );
        assert!(
            linked_counterpart(&project.clips, &project.clips[1], project.video_tracks).is_none()
        );
        assert_eq!(
            link_group_issues(&project.clips, project.video_tracks),
            (0, 0)
        );
    }

    fn linked_pair_app() -> KadrixApp {
        let mut app = KadrixApp::default();
        let asset = import_test_asset(true, true);
        app.media = vec![asset.clone()];
        app.clips = added_media_clips(
            &asset,
            0,
            0.0,
            0.0,
            4.0,
            app.video_tracks,
            app.audio_tracks,
            10,
        );
        app.next_id = 12;
        app.selected_clip = Some(10);
        app
    }

    #[test]
    fn history_jump_back_and_forward_restore_states() {
        let mut app = linked_pair_app();
        let initial_ids: Vec<u64> = app.clips.iter().map(|clip| clip.id).collect();
        // Три правки: remember_edit до изменения, как в UI.
        for _ in 0..3 {
            app.remember_edit();
            app.clips.pop();
        }
        assert_eq!(app.undo_stack.len(), 3);
        // Прыжок к самому старому состоянию.
        app.history_jump_back(3);
        let restored: Vec<u64> = app.clips.iter().map(|clip| clip.id).collect();
        assert_eq!(restored, initial_ids);
        assert_eq!(app.redo_stack.len(), 3);
        // Прыжок вперёд на два шага: две правки применены снова.
        app.history_jump_forward(2);
        assert_eq!(app.clips.len(), initial_ids.len() - 2);
        assert_eq!(app.undo_stack.len(), 2);
        assert_eq!(app.redo_stack.len(), 1);
    }

    #[test]
    fn linked_split_undo_redo_together() {
        let mut app = linked_pair_app();
        app.playhead = 2.0;
        app.split_selected();
        assert_eq!(app.clips.len(), 4);
        assert!(app
            .clips
            .iter()
            .any(|clip| clip.id == 12 && clip.track == 0 && clip.link_group == Some(12)));
        assert!(app
            .clips
            .iter()
            .any(|clip| clip.id == 13 && clip.track == 1 && clip.link_group == Some(12)));
        app.undo();
        assert_eq!(app.clips.len(), 2);
        assert!(app
            .clips
            .iter()
            .all(|clip| clip.duration == 4.0 && clip.link_group == Some(10)));
        app.redo();
        assert_eq!(app.clips.len(), 4);
    }

    #[test]
    fn linked_delete_removes_both_sides_and_undo_restores() {
        let mut app = linked_pair_app();
        app.delete_selected();
        assert!(app.clips.is_empty());
        app.undo();
        assert_eq!(app.clips.len(), 2);
        assert!(app.clips.iter().any(|clip| clip.id == 10));
        assert!(app.clips.iter().any(|clip| clip.id == 11));
    }

    #[test]
    fn linked_ripple_trims_apply_to_both_sides() {
        let mut app = linked_pair_app();
        app.playhead = 1.0;
        app.ripple_trim_start();
        assert!(app
            .clips
            .iter()
            .all(|clip| clip.source_in == 1.0 && clip.duration == 3.0));
        app.undo();
        assert!(app
            .clips
            .iter()
            .all(|clip| clip.source_in == 0.0 && clip.duration == 4.0));
        app.playhead = 3.0;
        app.ripple_trim_end();
        assert!(app.clips.iter().all(|clip| clip.duration == 3.0));
        app.undo();
        assert!(app.clips.iter().all(|clip| clip.duration == 4.0));
    }

    #[test]
    fn linked_ripple_delete_removes_pair_and_shifts_following() {
        let mut app = linked_pair_app();
        let mut follower = app.clips[0].clone();
        follower.id = 20;
        follower.start = 4.0;
        follower.duration = 2.0;
        follower.link_group = None;
        follower.volume = 1.0;
        app.clips.push(follower);
        app.selected_clip = Some(10);
        app.ripple_delete_selected();
        assert_eq!(app.clips.len(), 1);
        assert_eq!((app.clips[0].id, app.clips[0].start), (20, 0.0));
        app.undo();
        assert_eq!(app.clips.len(), 3);
        assert!(app
            .clips
            .iter()
            .any(|clip| clip.id == 20 && clip.start == 4.0));
    }

    #[test]
    fn linked_speed_change_applies_to_both_and_blocks_overlap_atomically() {
        let mut app = linked_pair_app();
        app.apply_clip_speed(10, 2.0, false).unwrap();
        assert!(app
            .clips
            .iter()
            .all(|clip| clip.speed == 2.0 && clip.duration == 2.0));
        app.undo();
        assert!(app
            .clips
            .iter()
            .all(|clip| clip.speed == 1.0 && clip.duration == 4.0));
        // Сосед на V1 сразу после пары: замедление заблокировано целиком.
        let mut neighbor = app.clips[0].clone();
        neighbor.id = 20;
        neighbor.start = 4.0;
        neighbor.duration = 4.0;
        neighbor.link_group = None;
        app.clips.push(neighbor);
        assert!(app.apply_clip_speed(10, 0.5, false).is_err());
        let video = app.clips.iter().find(|clip| clip.id == 10).unwrap();
        let audio = app.clips.iter().find(|clip| clip.id == 11).unwrap();
        assert_eq!((video.speed, video.duration), (1.0, 4.0));
        assert_eq!((audio.speed, audio.duration), (1.0, 4.0));
    }

    #[test]
    fn linked_source_start_applies_to_both() {
        let mut app = linked_pair_app();
        app.apply_clip_source_start(10, 1.0).unwrap();
        assert!(app
            .clips
            .iter()
            .all(|clip| clip.source_in == 1.0 && clip.duration == 3.0));
        app.undo();
        assert!(app
            .clips
            .iter()
            .all(|clip| clip.source_in == 0.0 && clip.duration == 4.0));
    }

    #[test]
    fn detach_creates_linked_pair_and_second_detach_is_refused() {
        let mut app = KadrixApp::default();
        let asset = import_test_asset(true, true);
        app.media = vec![asset.clone()];
        app.clips = added_media_clips(&asset, 0, 0.0, 0.0, 4.0, 1, 0, 10); // без аудиодорожки — один клип
        app.next_id = 11;
        app.selected_clip = Some(10);
        app.audio_tracks = 1;
        app.detach_audio(10);
        assert_eq!(app.clips.len(), 2);
        let video = app.clips.iter().find(|clip| clip.id == 10).unwrap();
        let audio = app.clips.iter().find(|clip| clip.id == 11).unwrap();
        assert_eq!((video.volume, video.link_group), (0.0, Some(10)));
        assert_eq!((audio.track, audio.link_group), (1, Some(10)));
        app.detach_audio(10);
        assert_eq!(app.clips.len(), 2);
        assert!(app.status.contains("уже есть связанный"));
        app.undo();
        assert_eq!(app.clips.len(), 1);
        assert_eq!(app.clips[0].volume, 1.0);
    }

    #[test]
    fn unlink_breaks_pair_and_undo_restores_link() {
        let mut app = linked_pair_app();
        app.unlink_clip(10);
        assert!(app.clips.iter().all(|clip| clip.link_group.is_none()));
        app.undo();
        assert!(app.clips.iter().all(|clip| clip.link_group == Some(10)));
    }

    #[test]
    fn duplicate_linked_pair_gets_fresh_group() {
        let mut app = linked_pair_app();
        app.duplicate_clip(10);
        assert_eq!(app.clips.len(), 4);
        let new_video = app.clips.iter().find(|clip| clip.id == 12).unwrap();
        let new_audio = app.clips.iter().find(|clip| clip.id == 13).unwrap();
        assert_eq!((new_video.start, new_video.link_group), (4.0, Some(12)));
        assert_eq!((new_audio.start, new_audio.link_group), (4.0, Some(12)));
        assert_eq!(
            app.clips
                .iter()
                .filter(|clip| clip.link_group == Some(10))
                .count(),
            2
        );
        app.undo();
        assert_eq!(app.clips.len(), 2);
    }

    #[test]
    fn linked_split_refused_when_playhead_outside_counterpart() {
        let mut app = linked_pair_app();
        app.clips[1].start = 10.0;
        app.playhead = 2.0;
        app.split_selected();
        assert_eq!(app.clips.len(), 2);
        assert!(app.undo_stack.is_empty());
        assert!(app.status.contains("обоих связанных"));
    }

    #[test]
    fn partner_lookup_distinguishes_linked_orphaned_and_ambiguous() {
        let clips = linked_pair_fixture();
        assert_eq!(
            linked_partner_lookup(&clips, &clips[0], 1),
            PartnerLookup::One(11)
        );
        assert_eq!(
            linked_partner_lookup(&clips, &clips[1], 1),
            PartnerLookup::One(10)
        );
        assert!(ambiguous_link_error(&clips, &clips[0], 1).is_none());
        assert_eq!(link_group_issues(&clips, 1), (0, 0));
        // Осиротевшая группа: партнёра нет, редактирование не блокируется.
        let mut orphaned = clips.clone();
        orphaned.retain(|clip| clip.id != 11);
        assert_eq!(
            linked_partner_lookup(&orphaned, &orphaned[0], 1),
            PartnerLookup::None
        );
        assert!(ambiguous_link_error(&orphaned, &orphaned[0], 1).is_none());
        assert_eq!(link_group_issues(&orphaned, 1), (1, 0));
        // Неоднозначная группа: два аудиоклипа с той же группой.
        let mut ambiguous = clips.clone();
        let mut extra = clips[1].clone();
        extra.id = 12;
        ambiguous.push(extra);
        assert_eq!(
            linked_partner_lookup(&ambiguous, &ambiguous[0], 1),
            PartnerLookup::Ambiguous
        );
        let error = ambiguous_link_error(&ambiguous, &ambiguous[0], 1).unwrap();
        assert!(error.contains("несколько клипов претендуют"));
        assert_eq!(link_group_issues(&ambiguous, 1), (0, 1));
    }

    #[test]
    fn ambiguous_group_blocks_edits_until_unlink() {
        let mut app = linked_pair_app();
        let mut extra_audio = app.clips[1].clone();
        extra_audio.id = 12;
        app.next_id = 13;
        app.clips.push(extra_audio);
        app.playhead = 2.0;
        app.split_selected();
        assert_eq!(app.clips.len(), 3);
        assert!(app.undo_stack.is_empty());
        assert!(app.status.contains("несколько клипов претендуют"));
        app.delete_selected();
        assert_eq!(app.clips.len(), 3);
        assert!(app.apply_clip_speed(10, 2.0, false).is_err());
        assert!(app.apply_clip_source_start(10, 1.0).is_err());
        assert!(app
            .clips
            .iter()
            .all(|clip| clip.speed == 1.0 && clip.source_in == 0.0));
        app.duplicate_clip(10);
        assert_eq!(app.clips.len(), 3);
        // Unlink — легальный выход: снимает группу со всех трёх клипов,
        // после чего обычные правки снова работают.
        app.unlink_clip(10);
        assert!(app.clips.iter().all(|clip| clip.link_group.is_none()));
        app.split_selected();
        assert_eq!(app.clips.len(), 4);
    }

    #[test]
    fn orphaned_group_edits_single_clip_without_partner() {
        let mut app = linked_pair_app();
        app.clips.retain(|clip| clip.id != 11);
        // Группа осталась, партнёра нет: правки идут по одному клипу.
        app.apply_clip_speed(10, 2.0, false).unwrap();
        assert_eq!((app.clips[0].speed, app.clips[0].duration), (2.0, 2.0));
        app.playhead = 1.0;
        app.split_selected();
        assert_eq!(app.clips.len(), 2);
    }

    #[test]
    fn xdg_user_dirs_parse_quoted_spaces_home_and_non_ascii() {
        let content = "# виртуалка\nXDG_DOWNLOAD_DIR=\"$HOME/Загрузки с пробелом\"\nXDG_VIDEOS_DIR=\"/mnt/media/Видео\"\nXDG_MUSIC_DIR=$HOME/Music\nNOT_A_DIR=1\n";
        let home = PathBuf::from("/home/tester");
        let dirs = parse_xdg_user_dirs(content, Some(&home));
        assert_eq!(
            dirs.get("XDG_DOWNLOAD_DIR"),
            Some(&PathBuf::from("/home/tester/Загрузки с пробелом"))
        );
        assert_eq!(
            dirs.get("XDG_VIDEOS_DIR"),
            Some(&PathBuf::from("/mnt/media/Видео"))
        );
        assert_eq!(
            dirs.get("XDG_MUSIC_DIR"),
            Some(&PathBuf::from("/home/tester/Music"))
        );
        assert!(!dirs.contains_key("NOT_A_DIR"));
        // Без HOME префикс $HOME не раскрывается, но запись не теряется.
        let dirs = parse_xdg_user_dirs(content, None);
        assert_eq!(
            dirs.get("XDG_MUSIC_DIR"),
            Some(&PathBuf::from("$HOME/Music"))
        );
    }

    #[test]
    fn browser_empty_hint_distinguishes_missing_file_and_empty_states() {
        let root = temp_project_path().with_extension("пустая папка");
        std::fs::create_dir_all(&root).unwrap();
        let hint = browser_empty_hint(&root, 0, false, crate::i18n::Lang::Ru).unwrap();
        assert!(hint.contains("нет медиафайлов"));
        assert!(browser_empty_hint(&root, 3, false, crate::i18n::Lang::Ru).is_none());
        assert!(browser_empty_hint(&root, 0, true, crate::i18n::Lang::Ru).is_none());
        let missing = root.join("нет такой папки");
        assert!(
            browser_empty_hint(&missing, 0, false, crate::i18n::Lang::Ru)
                .unwrap()
                .contains("не существует")
        );
        let file = root.join("файл.txt");
        std::fs::write(&file, b"x").unwrap();
        assert!(browser_empty_hint(&file, 0, false, crate::i18n::Lang::Ru)
            .unwrap()
            .contains("не папка"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn linked_drag_move_shifts_partner_in_time_but_keeps_its_track() {
        let orig = DragSnapshot {
            start: 0.0,
            source_in: 0.0,
            duration: 4.0,
            speed: 1.0,
            track: 0,
            source_duration: 12.0,
        };
        let partner = DragSnapshot {
            start: 0.0,
            source_in: 0.0,
            duration: 4.0,
            speed: 1.0,
            track: 1,
            source_duration: 12.0,
        };
        // Основное видео тянут по времени на +5 и на другую дорожку:
        // аудио следует только по времени, его дорожка A1 не меняется.
        let (start, source_in, duration, track) =
            linked_drag_candidate(DragMode::Move, orig, (5.0, 0.0, 4.0), partner, 5.0).unwrap();
        assert_eq!((start, source_in, duration, track), (5.0, 0.0, 4.0, 1));
    }

    #[test]
    fn clip_drag_side_falls_back_to_current_track_without_media() {
        assert!(clip_drag_is_video(Some(true), 3, 2));
        assert!(!clip_drag_is_video(Some(false), 0, 2));
        assert!(clip_drag_is_video(None, 0, 2));
        assert!(!clip_drag_is_video(None, 2, 2));
    }

    #[test]
    fn alt_drag_duplicate_copies_pair_and_keeps_originals() {
        let asset = import_test_asset(true, true);
        let mut clips = added_media_clips(&asset, 0, 0.0, 0.0, 4.0, 2, 1, 10);
        assert_eq!(clips.len(), 2);
        let original_video = super::AltDuplicateSpec {
            start: clips[0].start,
            track: clips[0].track,
            source_in: clips[0].source_in,
            duration: clips[0].duration,
        };
        let original_audio = super::AltDuplicateSpec {
            start: clips[1].start,
            track: clips[1].track,
            source_in: clips[1].source_in,
            duration: clips[1].duration,
        };
        let mut candidate_video = original_video.clone();
        candidate_video.start = 8.0;
        let mut candidate_audio = original_audio.clone();
        candidate_audio.start = 8.0;
        // Живое перетаскивание уже сдвинуло оригиналы — alt_drag_duplicate
        // обязан вернуть их на исходные места.
        clips[0].start = 8.0;
        clips[1].start = 8.0;
        let mut next_id = 12u64;
        let (video_id, audio_id) = (clips[0].id, clips[1].id);
        let ids = super::alt_drag_duplicate(
            &mut clips,
            video_id,
            &original_video,
            &candidate_video,
            Some((audio_id, original_audio, candidate_audio)),
            &mut next_id,
            2,
        )
        .unwrap();
        assert_eq!(ids, vec![12, 13]);
        assert_eq!(next_id, 14);
        assert_eq!(clips.len(), 4);
        assert_eq!((clips[0].id, clips[0].start, clips[0].track), (10, 0.0, 0));
        assert_eq!((clips[1].id, clips[1].start), (11, 0.0));
        assert_eq!(
            (
                clips[2].id,
                clips[2].start,
                clips[2].track,
                clips[2].link_group
            ),
            (12, 8.0, 0, Some(12))
        );
        assert_eq!(
            (
                clips[3].id,
                clips[3].start,
                clips[3].track,
                clips[3].link_group
            ),
            (13, 8.0, clips[1].track, Some(12))
        );
    }

    #[test]
    fn alt_drag_duplicate_rejects_overlapping_copy_and_restores_original() {
        let asset = import_test_asset(true, true);
        let mut clips = added_media_clips(&asset, 0, 0.0, 0.0, 4.0, 2, 1, 10);
        let original = super::AltDuplicateSpec {
            start: clips[0].start,
            track: clips[0].track,
            source_in: clips[0].source_in,
            duration: clips[0].duration,
        };
        let mut candidate = original.clone();
        candidate.start = 2.0; // перекрывает оригинал после его возврата
        clips[0].start = 2.0; // живое перетаскивание
        let mut next_id = 12u64;
        let video_id = clips[0].id;
        let result = super::alt_drag_duplicate(
            &mut clips,
            video_id,
            &original,
            &candidate,
            None,
            &mut next_id,
            2,
        );
        assert!(result.is_err());
        assert_eq!(clips.len(), 2);
        assert_eq!(clips[0].start, 0.0);
        assert_eq!(next_id, 12);
    }

    #[test]
    fn platform_export_presets_have_even_dimensions_and_profiles() {
        assert!(super::platform_export_preset(0).is_none());
        assert!(super::platform_export_preset(usize::MAX).is_none());
        assert!(!super::PLATFORM_EXPORT_PRESETS.is_empty());
        for selection in 1..=super::PLATFORM_EXPORT_PRESETS.len() {
            let (name, (width, height), _profile) =
                super::platform_export_preset(selection).unwrap();
            assert!(!name.is_empty());
            for lang in [crate::i18n::Lang::Ru, crate::i18n::Lang::En] {
                assert_ne!(
                    crate::i18n::tr(lang, name),
                    name,
                    "{name}: ключ отсутствует в каталоге"
                );
            }
            assert!(width >= 2 && height >= 2, "{name}: вырожденное разрешение");
            assert_eq!(
                (width % 2, height % 2),
                (0, 0),
                "H.264 требует чётных размеров: {name}"
            );
        }
        let (_, dims, _) = super::platform_export_preset(1).unwrap();
        assert_eq!(dims, (1920, 1080));
    }

    #[test]
    fn next_pending_export_job_finds_first_waiting() {
        use super::ExportJobStatus::{Canceled, Done, Failed, Pending, Rendering};
        assert_eq!(super::next_pending_export_job(&[]), None);
        assert_eq!(
            super::next_pending_export_job(&[Done, Failed("x".into())]),
            None
        );
        assert_eq!(super::next_pending_export_job(&[Pending, Done]), Some(0));
        assert_eq!(
            super::next_pending_export_job(&[Done, Rendering, Pending, Canceled]),
            Some(2)
        );
    }

    #[test]
    fn loudness_measurement_reads_synthetic_timeline_audio() {
        let ffmpeg_ok = std::process::Command::new("ffmpeg")
            .arg("-version")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|status| status.success());
        if !ffmpeg_ok {
            return;
        }
        let dir = std::env::temp_dir().join(format!("nexora-loudness-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("tone.mp4");
        let generated = std::process::Command::new("ffmpeg")
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=duration=6:size=640x360:rate=25",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:duration=6:sample_rate=48000",
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-pix_fmt",
                "yuv420p",
                "-c:a",
                "aac",
                "-shortest",
            ])
            .arg(&source)
            .status()
            .unwrap();
        assert!(generated.success(), "lavfi tone generation failed");
        let asset = Media {
            id: 7,
            path: source,
            duration: 6.0,
            width: 640,
            height: 360,
            fps: 25.0,
            has_video: true,
            has_audio: true,
            favorite: false,
            is_image: false,
        };
        let clips = added_media_clips(&asset, 0, 0.0, 0.0, 4.0, 1, 1, 10);
        let result = super::media::measure_timeline_loudness(&clips, &[asset], 1, 1, &[], 1.0);
        assert!(result.is_ok(), "{result:?}");
        let report = result.unwrap();
        assert!(report.integrated_lufs.is_finite(), "{report:?}");
        assert!(report.integrated_lufs < 0.0, "{report:?}");
        assert!(report.true_peak_dbtp.is_finite(), "{report:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stale_session_markers_detects_dead_pid_and_ignores_own() {
        let dir = std::env::temp_dir().join(format!("nexora-session-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let own_pid = std::process::id();
        std::fs::write(super::session_marker_path(&dir, own_pid), "").unwrap();
        std::fs::write(super::session_marker_path(&dir, u32::MAX), "").unwrap();
        std::fs::write(dir.join("other.txt"), "").unwrap();
        let stale = super::stale_session_markers(&dir, own_pid);
        assert_eq!(stale.len(), 1);
        assert!(stale[0].ends_with("session-4294967295.active"));
        assert!(super::stale_session_markers(&dir.join("missing"), own_pid).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn export_applies_position_keyframes_differing_from_static() {
        let ffmpeg_ok = std::process::Command::new("ffmpeg")
            .arg("-version")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|status| status.success());
        if !ffmpeg_ok {
            return;
        }
        let dir = std::env::temp_dir().join(format!("nexora-keys-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("keys-source.mp4");
        let generated = std::process::Command::new("ffmpeg")
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=duration=6:size=640x360:rate=25",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:duration=6:sample_rate=48000",
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-pix_fmt",
                "yuv420p",
                "-c:a",
                "aac",
                "-shortest",
            ])
            .arg(&source)
            .status()
            .unwrap();
        assert!(
            generated.success(),
            "lavfi keyframe source generation failed"
        );
        let asset = Media {
            id: 7,
            path: source,
            duration: 6.0,
            width: 640,
            height: 360,
            fps: 25.0,
            has_video: true,
            has_audio: true,
            favorite: false,
            is_image: false,
        };
        let mut clips = added_media_clips(&asset, 0, 0.0, 0.0, 4.0, 1, 1, 10);
        clips[0].scale = 1.6;
        let render_to = |clips: &[super::media::Clip], name: &str| {
            let out = dir.join(name);
            let rendered = super::media::render_mp4(
                clips,
                &[asset.clone()],
                640,
                360,
                25.0,
                1,
                1,
                &[],
                1.0,
                super::media::RenderProfile::Fast,
                false,
                &out,
                std::sync::Arc::new(std::sync::Mutex::new(None)),
                std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
                std::sync::Arc::new(|_| {}),
            );
            assert!(rendered.is_ok(), "{rendered:?}");
            out
        };
        let static_out = render_to(&clips, "static.mp4");
        super::media::upsert_transform_key(
            &mut clips[0].transform_keys,
            super::media::TransformKey {
                time: 0.0,
                x: -120.0,
                y: 0.0,
                opacity: None,
                scale: None,
                rotation: None,
            },
        );
        super::media::upsert_transform_key(
            &mut clips[0].transform_keys,
            super::media::TransformKey {
                time: 2.0,
                x: 0.0,
                y: 0.0,
                opacity: None,
                scale: None,
                rotation: None,
            },
        );
        super::media::upsert_transform_key(
            &mut clips[0].transform_keys,
            super::media::TransformKey {
                time: 4.0,
                x: 120.0,
                y: 0.0,
                opacity: None,
                scale: None,
                rotation: None,
            },
        );
        let animated_out = render_to(&clips, "animated.mp4");
        let grab = |path: &std::path::Path, at: f64| -> Vec<u8> {
            let output = std::process::Command::new("ffmpeg")
                .args([
                    "-hide_banner",
                    "-loglevel",
                    "error",
                    "-ss",
                    &format!("{at:.2}"),
                    "-i",
                ])
                .arg(path)
                .args([
                    "-frames:v",
                    "1",
                    "-f",
                    "rawvideo",
                    "-pix_fmt",
                    "rgba",
                    "pipe:1",
                ])
                .output()
                .unwrap();
            assert!(output.status.success(), "frame grab failed");
            output.stdout
        };
        let static_frame = grab(&static_out, 3.8);
        let animated_frame = grab(&animated_out, 3.8);
        assert_eq!(static_frame.len(), 640 * 360 * 4);
        assert_eq!(animated_frame.len(), 640 * 360 * 4);
        let differing = static_frame
            .iter()
            .zip(animated_frame.iter())
            .filter(|(a, b)| a != b)
            .count();
        assert!(
            differing > static_frame.len() / 20,
            "ключевая анимация должна заметно менять кадр: {differing}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn remove_audio_keeps_video_mutes_unlinks_and_undo_restores_pair() {
        let mut app = linked_pair_app();
        app.clips[0].volume = 0.7; // встроенный звук специально включён — действие должно заглушить
        app.remove_clip_audio(10);
        assert_eq!(app.clips.len(), 1);
        assert_eq!(
            (
                app.clips[0].id,
                app.clips[0].volume,
                app.clips[0].link_group
            ),
            (10, 0.0, None)
        );
        assert_eq!(app.media.len(), 1); // исходник в библиотеке на месте
        app.undo();
        assert_eq!(app.clips.len(), 2);
        let video = app.clips.iter().find(|clip| clip.id == 10).unwrap();
        assert_eq!((video.volume, video.link_group), (0.7, Some(10)));
        app.redo();
        assert_eq!(app.clips.len(), 1);
        assert_eq!(app.clips[0].volume, 0.0);
    }

    #[test]
    fn remove_audio_from_audio_side_acts_on_the_pair() {
        let mut app = linked_pair_app();
        app.selected_clip = Some(11);
        app.remove_clip_audio(11);
        assert_eq!(app.clips.len(), 1);
        assert_eq!(app.clips[0].id, 10);
        assert_eq!(app.selected_clip, Some(10));
    }

    #[test]
    fn remove_audio_unlinked_video_mutes_embedded_and_repeat_is_noop() {
        let mut app = KadrixApp::default();
        let asset = import_test_asset(true, true);
        app.media = vec![asset.clone()];
        app.clips = added_media_clips(&asset, 0, 0.0, 0.0, 4.0, 1, 0, 10);
        app.next_id = 11;
        app.selected_clip = Some(10);
        app.remove_clip_audio(10);
        assert_eq!(app.clips.len(), 1);
        assert_eq!(app.clips[0].volume, 0.0);
        let snapshot_count = app.undo_stack.len();
        app.remove_clip_audio(10);
        assert_eq!(app.undo_stack.len(), snapshot_count);
        assert!(app.status.contains("уже убрано"));
        app.undo();
        assert_eq!(app.clips[0].volume, 1.0);
    }

    #[test]
    fn remove_audio_leaves_unrelated_clips_and_survives_reopen() {
        let mut app = linked_pair_app();
        let mut unrelated = app.clips[1].clone();
        unrelated.id = 20;
        unrelated.media_id = 99;
        unrelated.link_group = None;
        unrelated.start = 8.0;
        app.clips.push(unrelated);
        app.remove_clip_audio(10);
        assert!(app.clips.iter().any(|clip| clip.id == 20));
        assert_eq!(app.clips.len(), 2);
        // Save/reopen: собираем документ как сохранение и читаем обратно.
        let project = ProjectDocument {
            version: 4,
            name: "NoAudio".into(),
            media: app.media.clone(),
            clips: app.clips.clone(),
            markers: Vec::new(),
            video_tracks: app.video_tracks,
            audio_tracks: app.audio_tracks,
            tracks: Vec::new(),
            use_proxies: false,
            bins: Vec::new(),
            master_volume: 1.0,
            width: 1920,
            height: 1080,
            fps: 24.0,
            playhead: 0.0,
        };
        let json = serde_json::to_vec(&project).unwrap();
        let reloaded: ProjectDocument = serde_json::from_slice(&json).unwrap();
        assert!(reloaded.clips.iter().all(|clip| clip.id != 11));
        let video = reloaded.clips.iter().find(|clip| clip.id == 10).unwrap();
        assert_eq!((video.volume, video.link_group), (0.0, None));
    }

    #[test]
    fn remove_audio_refused_for_ambiguous_group() {
        let mut app = linked_pair_app();
        let mut extra = app.clips[1].clone();
        extra.id = 12;
        app.clips.push(extra);
        app.remove_clip_audio(10);
        assert_eq!(app.clips.len(), 3);
        assert!(app.status.contains("несколько клипов претендуют"));
        assert!(app.undo_stack.is_empty());
    }

    #[test]
    fn waveform_clip_uv_maps_the_visible_source_range() {
        let clip = speed_test_clip(0.0, 10.0, 5.0, 2.0);
        assert_eq!(waveform_clip_uv(&clip, 100.0), (0.1, 0.2));
        let clip = speed_test_clip(0.0, 0.0, 25.0, 1.0);
        assert_eq!(waveform_clip_uv(&clip, 100.0), (0.0, 0.25));
        assert_eq!(waveform_clip_uv(&clip, 0.0), (0.0, 1.0));
        let clip = speed_test_clip(0.0, 90.0, 25.0, 1.0);
        assert_eq!(waveform_clip_uv(&clip, 100.0), (0.9, 1.0));
    }

    fn op_clip(id: u64, track: usize, start: f64, source_in: f64, duration: f64) -> Clip {
        let mut clip = speed_test_clip(start, source_in, duration, 1.0);
        clip.id = id;
        clip.track = track;
        clip
    }

    fn op_clip_by_id<'a>(clips: &'a [Clip], id: u64) -> &'a Clip {
        clips
            .iter()
            .find(|clip| clip.id == id)
            .expect("clip exists")
    }

    #[test]
    fn quantize_frame_time_rounds_to_project_frames() {
        assert_eq!(quantize_frame_time(0.061, 25.0), 0.08);
        assert_eq!(quantize_frame_time(1.0, 25.0), 1.0);
        assert_eq!(quantize_frame_time(0.0, 25.0), 0.0);
        assert_eq!(quantize_frame_time(f64::NAN, 25.0), 0.0);
    }

    #[test]
    fn insert_splits_straddler_and_shifts_following_on_affected_track_only() {
        let clips = vec![
            op_clip(1, 0, 0.0, 0.0, 4.0),
            op_clip(2, 0, 4.0, 0.0, 4.0),
            op_clip(3, 1, 0.0, 0.0, 8.0),
        ];
        let new_clips = vec![op_clip(50, 0, 2.0, 0.0, 3.0)];
        let (result, consumed) = insert_clips_at(&clips, &new_clips, 1, &[], 100).unwrap();
        assert_eq!(consumed, 1);
        assert_eq!((op_clip_by_id(&result, 1).duration), 2.0);
        let right_half = op_clip_by_id(&result, 101);
        assert_eq!(
            (right_half.start, right_half.source_in, right_half.duration),
            (5.0, 2.0, 2.0)
        );
        assert_eq!(op_clip_by_id(&result, 2).start, 7.0);
        assert_eq!(
            (
                op_clip_by_id(&result, 50).start,
                op_clip_by_id(&result, 50).duration
            ),
            (2.0, 3.0)
        );
        // Аудиодорожка (не затронута) не сдвинулась.
        assert_eq!(op_clip_by_id(&result, 3).start, 0.0);
    }

    #[test]
    fn insert_and_overwrite_refuse_when_linked_partner_track_unaffected() {
        let clips = linked_pair_fixture();
        let single_video = vec![op_clip(50, 0, 2.0, 0.0, 2.0)];
        assert!(insert_clips_at(&clips, &single_video, 1, &[], 100).is_err());
        assert!(overwrite_clips_range(&clips, &single_video, 1, &[], 100).is_err());
        assert_eq!(clips.len(), 2);
    }

    #[test]
    fn insert_linked_pair_shifts_both_sides_and_keeps_links() {
        let asset = import_test_asset(true, true);
        let mut clips = linked_pair_fixture();
        clips.extend(added_media_clips(&asset, 0, 4.0, 0.0, 4.0, 1, 1, 20));
        let new_pair = added_media_clips(&asset, 0, 2.0, 0.0, 2.0, 1, 1, 50);
        let (result, consumed) = insert_clips_at(&clips, &new_pair, 1, &[], 100).unwrap();
        assert_eq!(consumed, 2);
        assert_eq!(
            (
                op_clip_by_id(&result, 10).duration,
                op_clip_by_id(&result, 10).link_group
            ),
            (2.0, Some(10))
        );
        assert_eq!(
            (
                op_clip_by_id(&result, 11).duration,
                op_clip_by_id(&result, 11).link_group
            ),
            (2.0, Some(10))
        );
        let right_video = op_clip_by_id(&result, 102);
        let right_audio = op_clip_by_id(&result, 103);
        assert_eq!(
            (
                right_video.start,
                right_video.duration,
                right_video.link_group
            ),
            (4.0, 2.0, Some(102))
        );
        assert_eq!(
            (right_audio.start, right_audio.link_group),
            (4.0, Some(102))
        );
        assert_eq!(
            (
                op_clip_by_id(&result, 50).start,
                op_clip_by_id(&result, 51).start
            ),
            (2.0, 2.0)
        );
        // Следующая пара сдвинулась целиком на длительность вставки.
        assert_eq!(
            (
                op_clip_by_id(&result, 20).start,
                op_clip_by_id(&result, 21).start
            ),
            (6.0, 6.0)
        );
    }

    #[test]
    fn overwrite_replaces_range_without_shifting_downstream() {
        let clips = vec![
            op_clip(1, 0, 0.0, 0.0, 4.0),
            op_clip(2, 0, 4.0, 0.0, 4.0),
            op_clip(3, 0, 8.0, 0.0, 4.0),
        ];
        let new_clips = vec![op_clip(50, 0, 3.0, 0.0, 3.0)];
        let (result, _consumed) = overwrite_clips_range(&clips, &new_clips, 1, &[], 100).unwrap();
        assert_eq!(op_clip_by_id(&result, 1).duration, 3.0);
        assert!(result.iter().all(|clip| clip.id != 2));
        let right_remainder = result
            .iter()
            .find(|clip| clip.start == 6.0 && clip.id != 50)
            .unwrap();
        assert_eq!(
            (right_remainder.source_in, right_remainder.duration),
            (2.0, 2.0)
        );
        assert_eq!(
            (
                op_clip_by_id(&result, 50).start,
                op_clip_by_id(&result, 50).duration
            ),
            (3.0, 3.0)
        );
        // Ниже диапазона ничего не сдвинулось.
        assert_eq!(op_clip_by_id(&result, 3).start, 8.0);
    }

    #[test]
    fn overwrite_refuses_when_linked_pair_boundaries_diverge() {
        let mut clips = linked_pair_fixture();
        clips[1].start = 2.0;
        clips[1].duration = 4.0;
        let asset = import_test_asset(true, true);
        let new_pair = added_media_clips(&asset, 0, 3.0, 0.0, 2.0, 1, 1, 50);
        assert!(overwrite_clips_range(&clips, &new_pair, 1, &[], 100).is_err());
    }

    #[test]
    fn locked_track_refuses_placement_and_trim_operations() {
        let clips = linked_pair_fixture();
        let locked_audio = vec![
            TrackControl::default(),
            TrackControl {
                locked: true,
                ..Default::default()
            },
        ];
        let new_pair =
            added_media_clips(&import_test_asset(true, true), 0, 2.0, 0.0, 2.0, 1, 1, 50);
        let error = insert_clips_at(&clips, &new_pair, 1, &locked_audio, 100)
            .expect_err("locked placement must fail");
        assert!(error.contains("заблокирована"), "{error}");
        let locked_video = vec![
            TrackControl {
                locked: true,
                ..Default::default()
            },
            TrackControl::default(),
        ];
        assert!(slip_clip_by(&clips, 10, 1.0, 25.0, &|_| 100.0, 1, &locked_video).is_err());
    }

    #[test]
    fn roll_moves_cut_point_and_preserves_total_duration() {
        let clips = vec![op_clip(1, 0, 0.0, 10.0, 4.0), op_clip(2, 0, 4.0, 20.0, 4.0)];
        let result = roll_edit_at(&clips, 1, 1.0, 25.0, &|_| 100.0, 1, &[]).unwrap();
        assert_eq!(op_clip_by_id(&result, 1).duration, 5.0);
        let right = op_clip_by_id(&result, 2);
        assert_eq!(
            (right.start, right.source_in, right.duration, right.end()),
            (5.0, 21.0, 3.0, 8.0)
        );
        // Слишком большой сдвиг влево убьёт левый клип — отказ.
        assert!(roll_edit_at(&clips, 1, -5.0, 25.0, &|_| 100.0, 1, &[]).is_err());
        // Зазор между клипами — roll неприменим.
        let gapped = vec![op_clip(1, 0, 0.0, 10.0, 4.0), op_clip(2, 0, 5.0, 20.0, 4.0)];
        assert!(roll_edit_at(&gapped, 1, 1.0, 25.0, &|_| 100.0, 1, &[]).is_err());
        // Нет ручки источника после конца левого клипа — отказ.
        assert!(roll_edit_at(&clips, 1, 1.0, 25.0, &|_| 13.0, 1, &[]).is_err());
    }

    #[test]
    fn roll_applies_to_linked_pair_atomically() {
        let asset = import_test_asset(true, true);
        let mut clips = linked_pair_fixture();
        clips.extend(added_media_clips(&asset, 0, 4.0, 0.0, 4.0, 1, 1, 20));
        let result = roll_edit_at(&clips, 10, 1.0, 25.0, &|_| 100.0, 1, &[]).unwrap();
        assert_eq!(op_clip_by_id(&result, 10).duration, 5.0);
        assert_eq!(
            (
                op_clip_by_id(&result, 20).start,
                op_clip_by_id(&result, 20).source_in,
                op_clip_by_id(&result, 20).duration
            ),
            (5.0, 1.0, 3.0)
        );
        assert_eq!(op_clip_by_id(&result, 11).duration, 5.0);
        assert_eq!(
            (
                op_clip_by_id(&result, 21).start,
                op_clip_by_id(&result, 21).duration
            ),
            (5.0, 3.0)
        );
    }

    #[test]
    fn slip_shifts_source_window_without_moving_clip() {
        let clips = vec![op_clip(1, 0, 4.0, 10.0, 4.0)];
        let result = slip_clip_by(&clips, 1, 1.0, 25.0, &|_| 100.0, 1, &[]).unwrap();
        assert_eq!(
            (
                op_clip_by_id(&result, 1).start,
                op_clip_by_id(&result, 1).source_in,
                op_clip_by_id(&result, 1).duration
            ),
            (4.0, 11.0, 4.0)
        );
        assert!(slip_clip_by(&clips, 1, -20.0, 25.0, &|_| 100.0, 1, &[]).is_err());
        assert!(slip_clip_by(&clips, 1, 1.0, 25.0, &|_| 13.0, 1, &[]).is_err());
    }

    #[test]
    fn slide_moves_clip_and_trims_neighbors_without_gaps() {
        let clips = vec![
            op_clip(1, 0, 0.0, 0.0, 4.0),
            op_clip(2, 0, 4.0, 10.0, 4.0),
            op_clip(3, 0, 8.0, 20.0, 4.0),
        ];
        let result = slide_clip_by(&clips, 2, 1.0, 25.0, &|_| 100.0, 1, &[]).unwrap();
        assert_eq!(op_clip_by_id(&result, 1).duration, 5.0);
        assert_eq!(op_clip_by_id(&result, 2).start, 5.0);
        let right = op_clip_by_id(&result, 3);
        assert_eq!(
            (right.start, right.source_in, right.duration, right.end()),
            (9.0, 21.0, 3.0, 12.0)
        );
        assert!(slide_clip_by(&clips, 2, -5.0, 25.0, &|_| 100.0, 1, &[]).is_err());
        // Первый клип не имеет левого соседа — slide отказывается.
        assert!(slide_clip_by(&clips, 1, 1.0, 25.0, &|_| 100.0, 1, &[]).is_err());
    }

    #[test]
    fn insert_mode_placement_undoes_and_redoes_as_one_operation() {
        let mut app = linked_pair_app();
        app.edit_mode = EditMode::Insert;
        let asset = app.media[0].clone();
        let new_pair = added_media_clips(&asset, 0, 2.0, 0.0, 2.0, 1, 1, app.next_id);
        app.place_new_clips(&new_pair).unwrap();
        assert_eq!(app.clips.len(), 6);
        assert!(app
            .clips
            .iter()
            .any(|clip| clip.id == 10 && clip.duration == 2.0));
        app.undo();
        assert_eq!(app.clips.len(), 2);
        assert_eq!(op_clip_by_id(&app.clips, 10).duration, 4.0);
        app.redo();
        assert_eq!(app.clips.len(), 6);
    }

    #[test]
    fn overwrite_add_media_replaces_range_and_undo_restores() {
        let mut app = linked_pair_app();
        app.selected_media = Some(7);
        app.source_in = 0.0;
        app.source_out = 2.0;
        assert_eq!(app.edit_mode, EditMode::Overwrite);
        app.add_media_to_timeline(7, 0, 2.0);
        assert_eq!(app.clips.len(), 4);
        assert!(app.clips.iter().all(|clip| clip.end() <= 4.0));
        assert!(app
            .clips
            .iter()
            .any(|clip| clip.id == 10 && clip.duration == 2.0 && clip.track == 0));
        app.undo();
        assert_eq!(app.clips.len(), 2);
        assert_eq!(op_clip_by_id(&app.clips, 10).duration, 4.0);
    }

    #[test]
    fn locked_track_blocks_split_remove_audio_and_trim_delta() {
        let mut app = linked_pair_app();
        app.tracks[0].locked = true;
        app.playhead = 2.0;
        app.split_selected();
        assert_eq!(app.clips.len(), 2);
        assert!(app.status.contains("заблокирована"), "{}", app.status);
        assert!(app.undo_stack.is_empty());
        app.remove_clip_audio(10);
        // Видео не удалено ни в каком случае; аудио тоже на месте (отказ целиком).
        assert!(app.clips.iter().any(|clip| clip.id == 10));
        assert!(app.clips.iter().any(|clip| clip.id == 11));
        let source_before = op_clip_by_id(&app.clips, 10).source_in;
        app.apply_trim_delta(TrimTool::Slip, 24);
        assert_eq!(op_clip_by_id(&app.clips, 10).source_in, source_before);
    }

    #[test]
    fn track_settings_are_part_of_undo_snapshot() {
        let mut app = linked_pair_app();
        app.tracks[0].locked = true;
        app.remember_edit();
        app.tracks[0].locked = false;
        app.undo();
        assert!(app.tracks[0].locked);
        app.redo();
        assert!(!app.tracks[0].locked);
    }

    #[test]
    fn apply_trim_delta_slip_moves_source_window_by_frames() {
        let mut app = linked_pair_app();
        app.apply_trim_delta(TrimTool::Slip, 24);
        assert_eq!(op_clip_by_id(&app.clips, 10).source_in, 1.0);
        assert_eq!(op_clip_by_id(&app.clips, 11).source_in, 1.0);
        assert_eq!(op_clip_by_id(&app.clips, 10).start, 0.0);
    }

    #[test]
    fn shuttle_rate_ladder_steps_and_reverses() {
        assert_eq!(shuttle_step_rate(0.0, false), -1.0);
        assert_eq!(shuttle_step_rate(-1.0, false), -2.0);
        assert_eq!(shuttle_step_rate(-2.0, false), -4.0);
        assert_eq!(shuttle_step_rate(-4.0, false), -8.0);
        assert_eq!(shuttle_step_rate(-8.0, false), -8.0);
        assert_eq!(shuttle_step_rate(-8.0, true), 1.0);
        assert_eq!(shuttle_step_rate(1.0, true), 2.0);
        assert_eq!(shuttle_step_rate(4.0, true), 8.0);
        assert_eq!(shuttle_step_rate(2.0, false), -1.0);
        assert_eq!(shuttle_step_rate(f64::NAN, true), 1.0);
    }

    #[test]
    fn safe_zone_rect_insets_frame() {
        use super::{Pos2, Rect, Vec2};
        let frame = Rect::from_min_size(Pos2::ZERO, Vec2::new(640.0, 360.0));
        let action = safe_zone_rect(frame, 0.05);
        assert_eq!((action.min.x, action.min.y), (32.0, 18.0));
        assert_eq!((action.max.x, action.max.y), (608.0, 342.0));
        let title = safe_zone_rect(frame, 0.10);
        assert_eq!((title.min.x, title.min.y), (64.0, 36.0));
        assert_eq!((title.max.x, title.max.y), (576.0, 324.0));
    }

    #[test]
    fn add_media_to_bin_adds_once_and_ignores_bad_index() {
        let mut bins = vec![
            MediaBin {
                name: "A".into(),
                media_ids: vec![7],
            },
            MediaBin {
                name: "B".into(),
                media_ids: vec![],
            },
        ];
        assert!(!add_media_to_bin(&mut bins, 0, 7));
        assert!(add_media_to_bin(&mut bins, 0, 9));
        assert!(add_media_to_bin(&mut bins, 1, 7));
        assert!(!add_media_to_bin(&mut bins, 5, 7));
        assert_eq!(bins[0].media_ids, vec![7, 9]);
        assert_eq!(bins[1].media_ids, vec![7]);
    }

    #[test]
    fn bin_changes_participate_in_undo_redo() {
        let mut app = linked_pair_app();
        app.bins = vec![MediaBin {
            name: "A".into(),
            media_ids: vec![7],
        }];
        app.remember_edit();
        app.bins[0].media_ids.push(9);
        app.bins.push(MediaBin {
            name: "B".into(),
            media_ids: vec![],
        });
        app.undo();
        assert_eq!(app.bins.len(), 1);
        assert_eq!(app.bins[0].media_ids, vec![7]);
        app.redo();
        assert_eq!(app.bins.len(), 2);
        assert_eq!(app.bins[0].media_ids, vec![7, 9]);
    }

    #[test]
    fn media_removal_is_undoable_and_reports_clip_count() {
        let mut app = linked_pair_app();
        app.bins = vec![MediaBin {
            name: "A".into(),
            media_ids: vec![7],
        }];
        app.remove_media_from_project(7);
        assert!(app.media.is_empty());
        assert!(app.clips.is_empty());
        assert!(app.bins.iter().all(|bin| bin.media_ids.is_empty()));
        assert!(
            app.status.contains("Клипов на таймлайне удалено: 2"),
            "status: {}",
            app.status
        );
        app.undo();
        assert_eq!(app.media.len(), 1);
        assert_eq!(app.clips.len(), 2);
        assert_eq!(app.bins[0].media_ids, vec![7]);
        app.redo();
        assert!(app.media.is_empty());
        assert!(app.clips.is_empty());
    }

    #[test]
    fn pending_media_removal_confirm_and_cancel() {
        let mut app = linked_pair_app();
        app.pending_media_removal = Some(7);
        app.cancel_pending_media_removal();
        assert_eq!(app.pending_media_removal, None);
        assert_eq!(app.media.len(), 1);
        assert!(app.status.contains("отменено"), "status: {}", app.status);
        app.pending_media_removal = Some(7);
        app.confirm_pending_media_removal();
        assert_eq!(app.pending_media_removal, None);
        assert!(app.media.is_empty());
        app.undo();
        assert_eq!(app.media.len(), 1);
    }

    #[test]
    fn bin_membership_count_counts_bins() {
        let mut app = linked_pair_app();
        app.bins = vec![
            MediaBin {
                name: "A".into(),
                media_ids: vec![7],
            },
            MediaBin {
                name: "B".into(),
                media_ids: vec![7, 9],
            },
            MediaBin {
                name: "C".into(),
                media_ids: vec![],
            },
        ];
        assert_eq!(app.bin_membership_count(7), 2);
        assert_eq!(app.bin_membership_count(9), 1);
        assert_eq!(app.bin_membership_count(123), 0);
    }

    #[test]
    fn ripple_delete_skips_locked_track() {
        let mut app = linked_pair_app();
        for clip in app.clips.iter_mut() {
            clip.link_group = None;
        }
        let audio_track = app.clips.iter().find(|clip| clip.id == 11).unwrap().track;
        let mut follower = app.clips[0].clone();
        follower.id = 20;
        follower.start = 4.0;
        follower.duration = 2.0;
        app.clips.push(follower);
        while app.tracks.len() <= audio_track {
            app.tracks.push(TrackControl::default());
        }
        app.tracks[audio_track].locked = true;
        app.selected_clip = Some(10);
        app.ripple_delete_selected();
        let audio = app
            .clips
            .iter()
            .find(|clip| clip.id == 11)
            .expect("audio stays");
        assert_eq!((audio.start, audio.duration), (0.0, 4.0));
        let shifted = app
            .clips
            .iter()
            .find(|clip| clip.id == 20)
            .expect("follower stays");
        assert_eq!(shifted.start, 0.0);
        assert!(app.clips.iter().all(|clip| clip.id != 10));
        assert!(
            app.status.contains("заблокированные"),
            "status: {}",
            app.status
        );
    }

    #[test]
    fn ripple_delete_never_overlaps_boundary_clip() {
        let mut app = linked_pair_app();
        for clip in app.clips.iter_mut() {
            clip.link_group = None;
        }
        let mut overlap = app.clips[0].clone();
        overlap.id = 20;
        overlap.start = 3.0;
        overlap.duration = 5.0;
        let mut tail = app.clips[0].clone();
        tail.id = 21;
        tail.start = 8.0;
        tail.duration = 1.0;
        app.clips.push(overlap);
        app.clips.push(tail);
        app.selected_clip = Some(10);
        app.ripple_delete_selected();
        let overlap = app.clips.iter().find(|clip| clip.id == 20).unwrap();
        assert_eq!(overlap.start, 3.0);
        let tail = app.clips.iter().find(|clip| clip.id == 21).unwrap();
        assert_eq!(tail.start, 8.0);
        let mut intervals: Vec<(f64, f64)> = app
            .clips
            .iter()
            .filter(|clip| clip.track == 0)
            .map(|clip| (clip.start, clip.end()))
            .collect();
        intervals.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
        for pair in intervals.windows(2) {
            assert!(pair[1].0 >= pair[0].1 - 1e-9, "{intervals:?}");
        }
    }

    #[test]
    fn apply_transition_to_all_covers_every_junction_and_undoes() {
        let mut app = linked_pair_app();
        let mut second = app.clips[0].clone();
        second.id = 20;
        second.start = 4.0;
        second.duration = 2.0;
        second.link_group = None;
        let mut third = second.clone();
        third.id = 21;
        third.start = 6.0;
        app.clips.push(second);
        app.clips.push(third);
        assert_eq!(app.junction_right_ids(), vec![20, 21]);
        let count = app.apply_transition_to_all(super::media::TransitionKind::Crossfade, 1.0);
        assert_eq!(count, 2);
        for id in [20, 21] {
            let clip = app.clips.iter().find(|clip| clip.id == id).unwrap();
            assert_eq!(
                clip.transition(),
                Some(super::media::ClipTransition {
                    kind: super::media::TransitionKind::Crossfade,
                    duration: 1.0,
                })
            );
        }
        app.undo();
        for id in [20, 21] {
            let clip = app.clips.iter().find(|clip| clip.id == id).unwrap();
            assert_eq!(clip.transition(), None);
        }
    }

    #[test]
    fn delete_selected_transition_keeps_clip_and_undoes() {
        let mut app = linked_pair_app();
        let mut follower = app.clips[0].clone();
        follower.id = 20;
        follower.start = 4.0;
        follower.duration = 2.0;
        follower.link_group = None;
        app.clips.push(follower);
        app.apply_transition_to_junction(20, super::media::TransitionKind::DipWhite, 0.8, true);
        app.selected_transition = Some(20);
        assert!(app.delete_selected_transition());
        let clip = app
            .clips
            .iter()
            .find(|clip| clip.id == 20)
            .expect("clip stays");
        assert_eq!(clip.transition(), None);
        assert_eq!(app.selected_transition, None);
        app.undo();
        let clip = app.clips.iter().find(|clip| clip.id == 20).unwrap();
        assert_eq!(
            clip.transition().map(|t| t.kind),
            Some(super::media::TransitionKind::DipWhite)
        );
    }

    #[test]
    fn audio_log_is_capped_and_keeps_latest() {
        let mut queue = std::collections::VecDeque::new();
        for i in 0..600 {
            super::push_audio_log(&mut queue, format!("line {i}"));
        }
        assert_eq!(queue.len(), 500);
        assert_eq!(queue.front().map(|s| s.as_str()), Some("line 100"));
        assert_eq!(queue.back().map(|s| s.as_str()), Some("line 599"));
    }

    #[test]
    fn frame_histograms_counts_channels_and_skips_transparent() {
        // Красный, зелёный, синий, белый — и прозрачный пиксель (игнор).
        let rgba: Vec<u8> = vec![
            255, 0, 0, 255, //
            0, 255, 0, 255, //
            0, 0, 255, 255, //
            255, 255, 255, 255, //
            255, 255, 255, 0,
        ];
        let (luma, red, green, blue) = frame_histograms(&rgba);
        assert_eq!(red[255], 2);
        assert_eq!(red[0], 2);
        assert_eq!(green[255], 2);
        assert_eq!(blue[255], 2);
        assert_eq!(luma[76], 1);
        assert_eq!(luma[150], 1);
        assert_eq!(luma[29], 1);
        assert_eq!(luma[255], 1);
        assert_eq!(luma.iter().sum::<u32>(), 4);
    }

    #[test]
    fn waveform_bins_maps_columns_levels_and_channels() {
        // Кадр 2×2: белый, чёрный, красный (яркость 76), прозрачный белый.
        let rgba: Vec<u8> = vec![
            255, 255, 255, 255, // (0,0) белый
            0, 0, 0, 255, // (1,0) чёрный
            255, 0, 0, 255, // (0,1) красный
            255, 255, 255, 0, // (1,1) прозрачный — игнор
        ];
        let (cols, rows) = (2usize, 128usize);
        let luma = waveform_bins(&rgba, 2, 2, cols, rows, 0);
        assert_eq!(luma.len(), cols * rows);
        assert_eq!(luma[127], 1); // белый: колонка 0, верх (255 → 127)
        assert_eq!(luma[128], 1); // чёрный: колонка 1, низ (0)
        assert_eq!(luma[37], 1); // красный: колонка 0, яркость 76 * 127 / 255 = 37
        assert_eq!(luma.iter().sum::<u32>(), 3);
        // Канал R: белый и красный оба дают 255 в колонке 0.
        let red = waveform_bins(&rgba, 2, 2, cols, rows, 1);
        assert_eq!(red[127], 2);
        assert_eq!(red[128], 1);
        // Канал B: у красного синий 0 — колонка 0, низ.
        let blue = waveform_bins(&rgba, 2, 2, cols, rows, 3);
        assert_eq!(blue[127], 1);
        assert_eq!(blue[0], 1);
        // Пустой буфер и нулевые размеры — нули без паники.
        assert!(waveform_bins(&[], 640, 360, 8, 8, 0)
            .iter()
            .all(|&v| v == 0));
        assert!(waveform_bins(&rgba, 0, 0, 4, 4, 0).iter().all(|&v| v == 0));
        assert_eq!(waveform_bins(&rgba, 2, 2, 0, 0, 0).len(), 0);
    }

    #[test]
    fn vectorscope_bins_center_and_color_targets() {
        // Серый — центр (0,0); красный Cb −43 / Cr 127; синий Cb 127 / Cr −20;
        // зелёный Cb −84 / Cr −106 (целочисленная BT.601).
        assert_eq!(rgb_to_cbcr_offsets(128, 128, 128), (0, 0));
        assert_eq!(rgb_to_cbcr_offsets(255, 0, 0), (-43, 127));
        assert_eq!(rgb_to_cbcr_offsets(0, 0, 255), (127, -20));
        assert_eq!(rgb_to_cbcr_offsets(0, 255, 0), (-84, -106));
        let rgba: Vec<u8> = vec![
            128, 128, 128, 255, // серый → центр (64,64)
            255, 0, 0, 255, // красный → колонка 42, строка 127
            0, 0, 255, 255, // синий → колонка 127, строка 54
            255, 255, 255, 0, // прозрачный — игнор
        ];
        let size = 128usize;
        let bins = vectorscope_bins(&rgba, size);
        assert_eq!(bins.len(), size * size);
        assert_eq!(bins[64 * size + 64], 1);
        assert_eq!(bins[127 * size + 42], 1);
        assert_eq!(bins[54 * size + 127], 1);
        assert_eq!(bins.iter().sum::<u32>(), 3);
        assert!(vectorscope_bins(&[], 8).iter().all(|&v| v == 0));
        assert_eq!(vectorscope_bins(&rgba, 0).len(), 0);
    }

    #[test]
    fn command_palette_filter_matches_title_and_keywords() {
        let catalog: Vec<(&str, &str, &str)> = vec![
            ("Сохранить проект", "save ctrl", "save"),
            ("Экспорт MP4", "export render", "export"),
        ];
        assert_eq!(filter_command_indices(&catalog, ""), vec![0, 1]);
        assert_eq!(filter_command_indices(&catalog, "сохранить"), vec![0]);
        assert_eq!(filter_command_indices(&catalog, "SAVE"), vec![0]);
        assert_eq!(filter_command_indices(&catalog, "export"), vec![1]);
        assert!(filter_command_indices(&catalog, "qwerty").is_empty());
        assert_eq!(filter_command_indices(&catalog, "  экспорт "), vec![1]);
    }

    #[test]
    fn command_catalog_ids_unique_and_titled() {
        let catalog = command_catalog(crate::i18n::Lang::Ru);
        let catalog_en = command_catalog(crate::i18n::Lang::En);
        assert!(catalog_en
            .iter()
            .all(|command| !command.0.trim().is_empty() && !command.0.starts_with("pal.")));
        assert!(!catalog.is_empty());
        let mut ids: Vec<&str> = catalog.iter().map(|command| command.2).collect();
        let total = ids.len();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), total);
        assert!(catalog.iter().all(|command| !command.0.trim().is_empty()));
    }

    fn orphan_video_clip() -> Clip {
        // Видеоклип аудиовидеофайла без пары, как в проектах старых сборок:
        // встроенный звук включён (volume = 1), связи нет.
        Clip {
            id: 10,
            media_id: 7,
            track: 0,
            start: 2.0,
            source_in: 1.5,
            duration: 3.0,
            speed: 1.0,
            volume: 1.0,
            opacity: 1.0,
            scale: 1.0,
            transform_x: 0.0,
            transform_y: 0.0,
            transform_keys: Vec::new(),
            rotation: 0.0,
            brightness: 0.0,
            contrast: 1.0,
            saturation: 1.0,
            effect: super::media::EffectPreset::None,
            effect_intensity: 1.0,
            lift: [0.0; 3],
            gamma: [0.0; 3],
            gain: [0.0; 3],
            title: String::new(),
            title_size: 64,
            text_style: None,
            curves: None,
            lut: None,
            transition_in: false,
            transition_kind: None,
            transition_duration: 0.5,
            link_group: None,
        }
    }

    #[test]
    fn restore_missing_audio_partners_repairs_legacy_orphan() {
        let asset = import_test_asset(true, true);
        let tracks = vec![TrackControl::default(), TrackControl::default()];
        let mut clips = vec![orphan_video_clip()];
        let mut next_id = 20;
        let restored =
            restore_missing_audio_partners(&mut clips, &[asset], 1, 1, &tracks, &mut next_id);
        assert_eq!(restored, 1);
        assert_eq!(clips.len(), 2);
        let video = op_clip_by_id(&clips, 10);
        assert_eq!(video.volume, 0.0);
        assert_eq!(video.link_group, Some(10));
        let audio = op_clip_by_id(&clips, 20);
        assert_eq!(audio.track, 1);
        assert_eq!(audio.media_id, 7);
        assert_eq!(audio.start, 2.0);
        assert_eq!(audio.duration, 3.0);
        assert_eq!(audio.source_in, 1.5);
        assert_eq!(audio.volume, 1.0);
        assert_eq!(audio.link_group, Some(10));
        assert_eq!(next_id, 21);
        // Идемпотентно: второй запуск ничего не добавляет.
        let again = restore_missing_audio_partners(
            &mut clips,
            &[import_test_asset(true, true)],
            1,
            1,
            &tracks,
            &mut next_id,
        );
        assert_eq!(again, 0);
        assert_eq!(clips.len(), 2);
    }

    #[test]
    fn restore_missing_audio_partners_respects_intentional_states() {
        let asset = import_test_asset(true, true);
        let tracks = vec![TrackControl::default(), TrackControl::default()];
        let mut next_id = 20;
        // Намеренно убранное аудио («Убрать аудио» оставляет volume = 0).
        let mut muted = orphan_video_clip();
        muted.volume = 0.0;
        let mut clips = vec![muted];
        assert_eq!(
            restore_missing_audio_partners(
                &mut clips,
                &[asset.clone()],
                1,
                1,
                &tracks,
                &mut next_id
            ),
            0
        );
        assert_eq!(clips.len(), 1);
        // Синхронный аудиоклип уже на месте (связь разорвана) — дубль не нужен
        // даже при включённом встроенном звуке видео.
        let mut audio_copy = orphan_video_clip();
        audio_copy.id = 11;
        audio_copy.track = 1;
        let mut clips = vec![orphan_video_clip(), audio_copy];
        assert_eq!(
            restore_missing_audio_partners(
                &mut clips,
                &[asset.clone()],
                1,
                1,
                &tracks,
                &mut next_id
            ),
            0
        );
        assert_eq!(clips.len(), 2);
        // Первая аудиодорожка занята другим клипом в том же диапазоне.
        let mut occupied = orphan_video_clip();
        occupied.id = 12;
        occupied.media_id = 99;
        occupied.track = 1;
        let mut clips = vec![orphan_video_clip(), occupied];
        assert_eq!(
            restore_missing_audio_partners(
                &mut clips,
                &[asset.clone()],
                1,
                1,
                &tracks,
                &mut next_id
            ),
            0
        );
        assert_eq!(clips.len(), 2);
        // Первая аудиодорожка заблокирована.
        let mut locked_tracks = tracks.clone();
        locked_tracks[1].locked = true;
        let mut clips = vec![orphan_video_clip()];
        assert_eq!(
            restore_missing_audio_partners(
                &mut clips,
                &[asset.clone()],
                1,
                1,
                &locked_tracks,
                &mut next_id
            ),
            0
        );
        assert_eq!(clips.len(), 1);
        // Видеофайл без аудиопотока: восстанавливать нечего.
        let silent = import_test_asset(true, false);
        let mut clips = vec![orphan_video_clip()];
        assert_eq!(
            restore_missing_audio_partners(&mut clips, &[silent], 1, 1, &tracks, &mut next_id),
            0
        );
        assert_eq!(clips.len(), 1);
    }

    #[test]
    fn add_media_to_timeline_adds_synchronous_audio_partner() {
        let mut app = KadrixApp::default();
        app.media = vec![import_test_asset(true, true)];
        app.edit_mode = EditMode::Insert;
        app.next_id = 30;
        app.add_media_to_timeline(7, 0, 2.0);
        assert_eq!(app.clips.len(), 2, "{}", app.status);
        let video = app.clips.iter().find(|clip| clip.track == 0).unwrap();
        let audio = app
            .clips
            .iter()
            .find(|clip| clip.track == app.video_tracks)
            .unwrap();
        assert_eq!(audio.start, video.start);
        assert_eq!(audio.duration, video.duration);
        assert_eq!(audio.source_in, video.source_in);
        assert_eq!(audio.link_group, video.link_group);
        assert!(audio.link_group.is_some());
        assert_eq!(video.volume, 0.0);
        assert_eq!(audio.volume, 1.0);
        // Видео без аудиопотока добавляется одним видеоклипом.
        let mut app = KadrixApp::default();
        app.media = vec![import_test_asset(true, false)];
        app.edit_mode = EditMode::Insert;
        app.next_id = 30;
        app.add_media_to_timeline(7, 0, 0.0);
        assert_eq!(app.clips.len(), 1, "{}", app.status);
    }

    #[test]
    fn synthetic_export_restored_audio_partner_has_sound() {
        use std::sync::atomic::AtomicBool;
        use std::sync::{Arc, Mutex};
        let ffmpeg_ok = std::process::Command::new("ffmpeg")
            .arg("-version")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|status| status.success());
        if !ffmpeg_ok {
            eprintln!("ffmpeg unavailable, synthetic export test skipped");
            return;
        }
        let dir = std::env::temp_dir().join(format!("nexora-synth-export-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("av.mp4");
        let generated = std::process::Command::new("ffmpeg")
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=duration=2:size=640x360:rate=25",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:sample_rate=48000:duration=2",
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-crf",
                "18",
                "-pix_fmt",
                "yuv420p",
                "-c:a",
                "aac",
                "-b:a",
                "128k",
                "-shortest",
            ])
            .arg(&source)
            .status()
            .unwrap();
        assert!(generated.success(), "lavfi AV source generation failed");
        let asset = Media {
            id: 7,
            path: source.clone(),
            duration: 2.0,
            width: 640,
            height: 360,
            fps: 25.0,
            has_video: true,
            has_audio: true,
            favorite: false,
            is_image: false,
        };
        let mut orphan = orphan_video_clip();
        orphan.start = 0.0;
        orphan.duration = 2.0;
        orphan.source_in = 0.0;
        let mut clips = vec![orphan];
        let tracks = vec![TrackControl::default(), TrackControl::default()];
        let mut next_id = 20;
        assert_eq!(
            restore_missing_audio_partners(
                &mut clips,
                &[asset.clone()],
                1,
                1,
                &tracks,
                &mut next_id
            ),
            1
        );
        let out = dir.join("out.mp4");
        let rendered = super::media::render_mp4(
            &clips,
            &[asset],
            640,
            360,
            25.0,
            1,
            1,
            &tracks,
            1.0,
            super::media::RenderProfile::Fast,
            false,
            &out,
            Arc::new(Mutex::new(None)),
            Arc::new(AtomicBool::new(false)),
            Arc::new(|_| {}),
        );
        assert!(rendered.is_ok(), "{rendered:?}");
        let detect = std::process::Command::new("ffmpeg")
            .args(["-hide_banner", "-i"])
            .arg(&out)
            .args(["-vn", "-af", "volumedetect", "-f", "null", "-"])
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&detect.stderr);
        let mean_volume: f64 = text
            .lines()
            .find_map(|line| {
                let rest = line.split("mean_volume:").nth(1)?;
                rest.trim().trim_end_matches(" dB").trim().parse().ok()
            })
            .unwrap_or(f64::NEG_INFINITY);
        let tail_start = text.len().saturating_sub(400);
        assert!(
            mean_volume > -60.0,
            "exported audio is silent or missing: mean_volume={mean_volume}; {}",
            &text[tail_start..]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_v4_project_without_track_fields_loads_with_defaults() {
        let path = temp_project_path();
        std::fs::write(
            &path,
            r#"{"version":4,"name":"V4","media":[],"clips":[],"playhead":0.5}"#,
        )
        .unwrap();
        let project = read_project_document(&path).unwrap();
        let _ = std::fs::remove_file(path);
        assert!(project.tracks.is_empty());
        assert!(!project.use_proxies);
        let normalized = super::media::normalize_track_controls(
            project.tracks,
            project.video_tracks + project.audio_tracks,
        );
        assert_eq!(
            normalized,
            vec![TrackControl::default(), TrackControl::default()]
        );
    }

    #[test]
    fn marker_number_uses_first_free_label_after_ripple_removal() {
        let markers = vec![
            TimelineMarker {
                at: 5.0,
                label: "M2".into(),
                color: [0; 3],
            },
            TimelineMarker {
                at: 8.0,
                label: "custom".into(),
                color: [0; 3],
            },
        ];
        assert_eq!(next_marker_number(&markers), 1);
    }

    #[test]
    fn bundled_noto_sans_loads_and_is_first_proportional_font() {
        use eframe::egui;
        let definitions = super::bundled_font_definitions();
        assert!(definitions.font_data.contains_key("NotoSans"));
        let proportional = &definitions.families[&egui::FontFamily::Proportional];
        assert_eq!(
            proportional[0], "NotoSans",
            "Noto Sans must be the first proportional font"
        );
        let monospace = &definitions.families[&egui::FontFamily::Monospace];
        assert!(monospace.iter().any(|f| f == "NotoSans"));
        assert!(definitions.font_data.contains_key("NotoSans-Bold"));
        assert!(definitions
            .families
            .contains_key(&egui::FontFamily::Name("NotoSans-Bold".into())));
        let bold_family = &definitions.families[&egui::FontFamily::Name("NotoSans-Bold".into())];
        assert!(
            bold_family.iter().any(|name| name != "NotoSans-Bold"),
            "heading family must fall back to Phosphor so icons are not squares"
        );
        // Constructing Fonts parses every bundled font face; a corrupt or
        // unsupported font file panics here instead of at application startup.
        let _fonts = egui::epaint::text::Fonts::new(1.0, 1024, definitions);
    }

    #[test]
    fn find_relink_candidates_walks_nested_and_respects_depth() {
        let dir = std::env::temp_dir().join(format!("nexora-relink-{}", std::process::id()));
        let nested = dir.join("a/b/c");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(nested.join("movie.mp4"), b"x").unwrap();
        std::fs::write(dir.join("other.mp4"), b"x").unwrap();
        // глубже капа глубины (8) — файл не должен находиться
        let mut deep = dir.clone();
        for index in 0..10 {
            deep = deep.join(format!("d{index}"));
        }
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::write(deep.join("movie.mp4"), b"x").unwrap();

        let found = super::find_relink_candidates(&dir, std::ffi::OsStr::new("movie.mp4"));
        assert_eq!(found, vec![nested.join("movie.mp4")]);
        assert!(super::find_relink_candidates(&dir, std::ffi::OsStr::new("absent.mp4")).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
