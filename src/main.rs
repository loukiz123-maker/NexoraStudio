mod media;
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
    Clip, ColorGrade, Frame, FrameRequest, FrameRequestQueue, Media, PreviewLayer, PreviewTarget,
    TrackControl, FRAME_HEIGHT, FRAME_WIDTH, WAVEFORM_HEIGHT, WAVEFORM_WIDTH,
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
    pub const ACCENT: Color32 = Color32::from_rgb(76, 141, 255);
    pub const PLAYHEAD: Color32 = Color32::from_rgb(255, 90, 95);
    pub const CLIP_VIDEO: Color32 = Color32::from_rgb(62, 108, 158);
    pub const CLIP_AUDIO: Color32 = Color32::from_rgb(46, 132, 102);
    pub const WARNING: Color32 = Color32::from_rgb(229, 162, 58);
    pub const ERROR: Color32 = Color32::from_rgb(229, 72, 77);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Workspace {
    Media,
    Cut,
    Edit,
    Fusion,
    Color,
    Fairlight,
    Deliver,
    Photo,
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

#[derive(Clone)]
/// Русская плюрализация счётчика клипов: 1 клип, 2 клипа, 5 клипов.
fn clips_word(count: u64) -> &'static str {
    let last_two = count % 100;
    let last_one = count % 10;
    if (11..=19).contains(&last_two) {
        "клипов"
    } else if last_one == 1 {
        "клип"
    } else if (2..=4).contains(&last_one) {
        "клипа"
    } else {
        "клипов"
    }
}

struct ProjectCard {
    path: PathBuf,
    name: String,
    width: u32,
    height: u32,
    fps: u32,
    clips: usize,
    modified: String,
    modified_order: u64,
    thumbnail: Option<egui::TextureHandle>,
    problem: Option<String>,
}

impl Workspace {
    fn settings_key(self) -> &'static str {
        match self {
            Self::Media => "Media",
            Self::Cut => "Cut",
            Self::Edit => "Edit",
            Self::Fusion => "Fusion",
            Self::Color => "Color",
            Self::Fairlight => "Fairlight",
            Self::Deliver => "Deliver",
            Self::Photo => "Photo",
        }
    }

    fn from_settings_key(key: &str) -> Self {
        match key {
            "Media" => Self::Media,
            "Cut" => Self::Cut,
            "Fusion" => Self::Fusion,
            "Color" => Self::Color,
            "Fairlight" => Self::Fairlight,
            "Deliver" => Self::Deliver,
            "Photo" => Self::Photo,
            _ => Self::Edit,
        }
    }

    const ALL: [(Self, &'static str, &'static str); 8] = [
        (Self::Media, icons::FOLDER_NOTCH_OPEN, "MEDIA"),
        (Self::Cut, icons::SCISSORS, "CUT"),
        (Self::Edit, icons::FILM_STRIP, "EDIT"),
        (Self::Fusion, icons::FILE, "FUSION"),
        (Self::Color, icons::PALETTE, "COLOR"),
        (Self::Fairlight, icons::WAVEFORM, "FAIRLIGHT"),
        (Self::Deliver, icons::EXPORT, "DELIVER"),
        (Self::Photo, icons::FOLDER, "PHOTO"),
    ];
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum EditorDockTab {
    Media,
    Viewer,
    Timeline,
    Inspector,
}

fn default_editor_dock_state(settings: &user_settings::EditorSettings) -> DockState<EditorDockTab> {
    // Approximate the legacy pixel widths/heights on a 1280×720 logical canvas.
    // Once the user adjusts a dock, its serialized tree takes precedence.
    let canvas_width = 1280.0_f32;
    let canvas_height = 720.0_f32;
    let media_width = settings.media_width.clamp(200.0, 480.0);
    let inspector_width = settings.inspector_width.clamp(200.0, 480.0);
    let timeline_height = settings.timeline_height.clamp(190.0, 480.0);
    let left_fraction = (media_width / canvas_width).clamp(0.16, 0.36);
    let remaining_width = (canvas_width - media_width).max(1.0);
    let center_fraction = ((remaining_width - inspector_width) / remaining_width).clamp(0.50, 0.90);
    let viewer_fraction = (1.0 - timeline_height / canvas_height).clamp(0.35, 0.78);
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
fn zoom_range(start: f64, end: f64, view_width_px: f32) -> Option<(f64, f32)> {
    let from = start.min(end).max(0.0);
    let span = end.max(start) - from;
    if span <= 0.0 || view_width_px <= 0.0 {
        return None;
    }
    let zoom = (view_width_px as f64 / span / 9.0).clamp(0.25, 20.0) as f32;
    Some((from, zoom))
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

const TIMELINE_LABEL_WIDTH: f32 = 148.0;
const TIMELINE_RULER_HEIGHT: f32 = 28.0;
const TIMELINE_MIN_LANE_HEIGHT: f32 = 24.0;

/// Высота одной дорожки таймлайна. `cap == 0` — «авто»: дорожки равномерно
/// заполняют высоту панели. Положительный cap ограничивает высоту только
/// сверху, поэтому большее число дорожек никогда не выходит за панель.
fn timeline_lane_height(panel_height: f32, ruler_height: f32, track_count: usize, cap: f32) -> f32 {
    if track_count == 0 {
        return TIMELINE_MIN_LANE_HEIGHT;
    }
    let auto = ((panel_height - ruler_height) / track_count as f32).max(TIMELINE_MIN_LANE_HEIGHT);
    if cap > 0.0 {
        auto.min(cap).max(TIMELINE_MIN_LANE_HEIGHT)
    } else {
        auto
    }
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
        transition_in: false,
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

/// Округление таймлайн-момента к ближайшему кадру проекта.
fn quantize_frame_time(seconds: f64, fps: u32) -> f64 {
    let fps = fps.max(1) as f64;
    if !seconds.is_finite() {
        return 0.0;
    }
    (seconds * fps).round() / fps
}

fn frame_duration(fps: u32) -> f64 {
    1.0 / fps.max(1) as f64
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
    fps: u32,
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
    fps: u32,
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
    fps: u32,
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
    fps: u32,
    playhead: f64,
}

struct ProjectScanCard {
    path: PathBuf,
    name: String,
    width: u32,
    height: u32,
    fps: u32,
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
/// Индекс выбора 0 означает «нет пресета»: параметры задаются вручную.
const PLATFORM_EXPORT_PRESETS: &[(&str, (u32, u32), media::RenderProfile)] = &[
    (
        "YouTube · 1080p",
        (1920, 1080),
        media::RenderProfile::Balanced,
    ),
    ("YouTube · 4K", (3840, 2160), media::RenderProfile::Balanced),
    (
        "Вертикаль 9:16 (Shorts, Reels, Клипы)",
        (1080, 1920),
        media::RenderProfile::Fast,
    ),
    ("Telegram · 720p", (1280, 720), media::RenderProfile::Fast),
    (
        "Квадрат 1:1 для соцсетей",
        (1080, 1080),
        media::RenderProfile::Fast,
    ),
    ("Веб · 480p", (854, 480), media::RenderProfile::Fast),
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
    fps: u32,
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
fn default_fps() -> u32 {
    24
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
    selected_clip: Option<u64>,
    transition_target: Option<u64>,
    source_texture: Option<egui::TextureHandle>,
    timeline_texture: Option<egui::TextureHandle>,
    timeline_rgba: Option<Vec<u8>>,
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
    playback_audio_volumes: Vec<(u64, u32)>,
    playback_stop: Option<Arc<AtomicBool>>,
    playback_decoder: Arc<Mutex<Option<Child>>>,
    audio_players: HashMap<u64, Child>,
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
    photo_asset_id: Option<u64>,
    photo_texture: Option<egui::TextureHandle>,
    photo_decoded_id: Option<u64>,
    photo_size: (u32, u32),
    photo_error: Option<String>,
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
    )>,
    master_volume: f64,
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
    fps: u32,
    render_profile: media::RenderProfile,
    project_cards: Vec<ProjectCard>,
    projects_loaded: bool,
    project_search: String,
    project_sort: ProjectSort,
    create_project_open: bool,
    create_project_name: String,
    create_preset: usize,
    create_fps: u32,
    rename_project: Option<PathBuf>,
    rename_value: String,
    delete_project: Option<PathBuf>,
    project_load_error: Option<String>,
    project_open_in_flight: bool,
    editor_settings: user_settings::EditorSettings,
    dock_state: Option<DockState<EditorDockTab>>,
    settings_window_open: bool,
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
        let initial_workspace = Workspace::from_settings_key(&editor_settings.active_workspace);
        let mut dock_state = editor_settings
            .dock_layout_json
            .as_deref()
            .and_then(|layout| serde_json::from_str::<DockState<EditorDockTab>>(layout).ok())
            .unwrap_or_else(|| default_editor_dock_state(&editor_settings));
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
            selected_clip: None,
            transition_target: None,
            source_texture: None,
            timeline_texture: None,
            timeline_rgba: None,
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
            audio_players: HashMap::new(),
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
            photo_asset_id: None,
            photo_texture: None,
            photo_decoded_id: None,
            photo_size: (0, 0),
            photo_error: None,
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
            project_name: "Новый проект".into(),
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
            fps: 24,
            render_profile: media::RenderProfile::Fast,
            project_cards: Vec::new(),
            projects_loaded: false,
            project_search: String::new(),
            project_sort: ProjectSort::Date,
            create_project_open: false,
            create_project_name: "Новый проект".into(),
            create_preset: 0,
            create_fps: 24,
            rename_project: None,
            rename_value: String::new(),
            delete_project: None,
            project_load_error: None,
            project_open_in_flight: false,
            editor_settings,
            dock_state: Some(dock_state),
            settings_window_open: false,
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
        if self.shuttle_rate != 0.0 {
            self.advance_shuttle();
        } else {
            self.advance_playback();
            self.advance_source_playback();
        }
        self.draw_menu_bar(ctx);
        self.draw_editor_settings(ctx);
        self.draw_editor_dock(ctx);
        self.draw_transition_dialog(ctx);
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
fn fade_boundary_black(gain: f64, fade_in: f64) -> bool {
    fade_in > 0.0 && gain <= 0.001
}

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
                            if !(1..=8).contains(&project.version) {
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
                                self.fps = project.fps.clamp(1, 120);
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
                                self.master_volume = project.master_volume.clamp(0.0, 2.0);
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
            if frame.rgba.len() != FRAME_WIDTH * FRAME_HEIGHT * 4 {
                continue;
            }
            let rgba = frame.rgba;
            let image =
                egui::ColorImage::from_rgba_unmultiplied([FRAME_WIDTH, FRAME_HEIGHT], &rgba);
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
                    ui.heading(format!("{} Мои проекты", icons::HOUSE));
                    ui.label(
                        egui::RichText::new("Рабочее пространство NexoraStudio")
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
                            egui::RichText::new(format!("{} Создать новый проект", icons::PLUS))
                                .size(18.0)
                                .strong(),
                        )
                        .fill(Color32::from_rgb(42, 113, 96)),
                    )
                    .clicked()
                {
                    self.create_project_name = "Новый проект".into();
                    self.create_project_open = true;
                }
                if ui
                    .add_sized(
                        [310.0, 58.0],
                        egui::Button::new(
                            egui::RichText::new(format!(
                                "{} Открыть проект с диска…",
                                icons::FOLDER_OPEN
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
                    .on_hover_text("По умолчанию проекты хранятся в ~/KadrixProjects");
                    if ui
                        .small_button(format!("{} Открыть папку", icons::FOLDER))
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
                ui.heading("Недавние проекты");
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    egui::ComboBox::from_id_salt("project-sort")
                        .selected_text(match self.project_sort {
                            ProjectSort::Date => "По дате",
                            ProjectSort::Name => "По имени",
                        })
                        .show_ui(ui, |ui| {
                            ui.selectable_value(
                                &mut self.project_sort,
                                ProjectSort::Date,
                                "По дате",
                            );
                            ui.selectable_value(
                                &mut self.project_sort,
                                ProjectSort::Name,
                                "По имени",
                            );
                        });
                    ui.add(
                        egui::TextEdit::singleline(&mut self.project_search)
                            .hint_text("Поиск проектов…")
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
                            "Здесь появятся ваши проекты"
                        } else {
                            "Проекты не найдены"
                        })
                        .size(20.0)
                        .color(Color32::from_gray(175)),
                    );
                    ui.label("Создайте проект или откройте файл проекта с диска.");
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
                                            let cover_height =
                                                (content_width * 9.0 / 16.0).clamp(120.0, 190.0);
                                            let (cover, cover_response) = ui.allocate_exact_size(
                                                Vec2::new(content_width, cover_height),
                                                Sense::click(),
                                            );
                                            ui.painter().rect_filled(
                                                cover,
                                                5.0,
                                                theme::BG_APP,
                                            );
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
                                                    "Миниатюра отсутствует",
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
                                                    "Файл проекта не найден по сохранённому пути."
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
                                                        card.width, card.height, card.fps
                                                    ))
                                                    .sense(Sense::click()),
                                                );
                                                let modified_row = ui.add(
                                                    egui::Label::new(format!(
                                                        "{} {} · изменён {}",
                                                        card.clips,
                                                        clips_word(card.clips as u64),
                                                        card.modified
                                                    ))
                                                    .sense(Sense::click()),
                                                );
                                                if format_row.clicked() || modified_row.clicked() {
                                                    self.open_project_path(card.path.clone());
                                                }
                                            }
                                            ui.add_space(5.0);
                                            ui.horizontal(|ui| {
                                                if ui
                                                    .button(format!("{} Открыть", icons::PLAY))
                                                    .clicked()
                                                {
                                                    self.open_project_path(card.path.clone());
                                                }
                                                if ui
                                                    .button(format!("{} Дублировать", icons::COPY))
                                                    .clicked()
                                                    && card.problem.is_none()
                                                {
                                                    self.duplicate_project(&card.path);
                                                }
                                            });
                                            ui.horizontal(|ui| {
                                                if ui
                                                    .button(format!(
                                                        "{} Переименовать",
                                                        icons::PENCIL_SIMPLE
                                                    ))
                                                    .clicked()
                                                    && card.problem.is_none()
                                                {
                                                    self.rename_value = card.name.clone();
                                                    self.rename_project = Some(card.path.clone());
                                                }
                                                if ui
                                                    .button(format!("{} Удалить", icons::TRASH))
                                                    .clicked()
                                                    && card.problem.is_none()
                                                {
                                                    self.delete_project = Some(card.path.clone());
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
            egui::Window::new("Создать новый проект")
                .collapsible(false)
                .resizable(false)
                .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
                .show(ctx, |ui| {
                    ui.set_min_width(430.0);
                    ui.label("Название проекта");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.create_project_name)
                            .desired_width(f32::INFINITY),
                    );
                    ui.add_space(8.0);
                    egui::ComboBox::from_label("Соотношение сторон и разрешение")
                        .selected_text(project_preset_label(self.create_preset))
                        .show_ui(ui, |ui| {
                            for (index, label) in [
                                "16:9 YouTube · 1920×1080",
                                "16:9 4K UHD · 3840×2160",
                                "9:16 Shorts / Reels / TikTok · 1080×1920",
                                "1:1 Квадрат · 1080×1080",
                            ]
                            .iter()
                            .enumerate()
                            {
                                ui.selectable_value(&mut self.create_preset, index, *label);
                            }
                        });
                    egui::ComboBox::from_label("Частота кадров")
                        .selected_text(format!("{} FPS", self.create_fps))
                        .show_ui(ui, |ui| {
                            for fps in [24, 30, 60] {
                                ui.selectable_value(
                                    &mut self.create_fps,
                                    fps,
                                    format!("{fps} FPS"),
                                );
                            }
                        });
                    ui.add_space(12.0);
                    ui.horizontal(|ui| {
                        if ui.button("Создать проект").clicked() {
                            self.create_configured_project();
                        }
                        if ui.button("Отмена").clicked() {
                            self.create_project_open = false;
                        }
                    });
                });
        }
        if let Some(path) = self.rename_project.clone() {
            egui::Window::new("Переименовать проект")
                .collapsible(false)
                .resizable(false)
                .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
                .show(ctx, |ui| {
                    ui.label("Новое название");
                    ui.text_edit_singleline(&mut self.rename_value);
                    ui.horizontal(|ui| {
                        if ui.button("Сохранить название").clicked() {
                            self.rename_project_file(&path, &self.rename_value.clone());
                            self.rename_project = None;
                        }
                        if ui.button("Отмена").clicked() {
                            self.rename_project = None;
                        }
                    });
                });
        }
        if let Some(path) = self.delete_project.clone() {
            egui::Window::new("Удалить проект?")
                .collapsible(false)
                .resizable(false)
                .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
                .show(ctx, |ui| {
                    ui.label("Файл проекта и его обложка будут удалены с диска.");
                    ui.horizontal(|ui| {
                        if ui.button("Удалить безвозвратно").clicked() {
                            self.remove_project_file(&path);
                            self.delete_project = None;
                        }
                        if ui.button("Отмена").clicked() {
                            self.delete_project = None;
                        }
                    });
                });
        }
        if let Some(message) = self.project_load_error.clone() {
            egui::Window::new("Не удалось открыть проект")
                .collapsible(false)
                .resizable(false)
                .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
                .show(ctx, |ui| {
                    ui.set_min_width(420.0);
                    ui.label(message);
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui.button("Выбрать файл проекта…").clicked() {
                            self.project_load_error = None;
                            self.open_project();
                        }
                        if ui.button("Закрыть").clicked() {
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
            Err(_) => {
                self.status = "Список проектов пока занят. Повторите обновление чуть позже.".into()
            }
        }
    }

    fn duplicate_project(&mut self, path: &Path) {
        let Ok(mut document) = read_project_document(path) else {
            self.status = "Не удалось прочитать проект для копирования.".into();
            return;
        };
        let new_name = format!("{} — копия", document.name);
        document.name = new_name.clone();
        let destination = unique_project_path(&new_name);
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
            Err(error) => self.status = format!("Не удалось дублировать проект: {error}"),
        }
    }

    fn rename_project_file(&mut self, old: &Path, new_name: &str) {
        let name = new_name.trim();
        if name.is_empty() {
            self.status = "Введите название проекта.".into();
            return;
        }
        let Ok(mut document) = read_project_document(old) else {
            self.status = "Не удалось прочитать проект.".into();
            return;
        };
        let destination = unique_project_path(name);
        if destination == old {
            self.status = "Такое название уже занято.".into();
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
            Err(error) => self.status = format!("Не удалось переименовать проект: {error}"),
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
        let mut open = self.settings_window_open;
        egui::Window::new("Рабочее пространство и горячие клавиши")
            .open(&mut open).default_width(610.0).resizable(true).vscroll(true).show(ctx, |ui| {
                ui.heading("Интерфейс");
                let mut changed = false;
                let mut media_visible = self.dock_state.as_ref().is_some_and(|state| state.find_tab(&EditorDockTab::Media).is_some());
                if ui.checkbox(&mut media_visible, "Медиатека").changed() {
                    let state = self.dock_state.get_or_insert_with(|| default_editor_dock_state(&self.editor_settings));
                    set_dock_tab_visible(state, EditorDockTab::Media, media_visible);
                    self.editor_settings.show_media_panel = media_visible;
                    changed = true;
                }
                let mut inspector_visible = self.dock_state.as_ref().is_some_and(|state| state.find_tab(&EditorDockTab::Inspector).is_some());
                if ui.checkbox(&mut inspector_visible, "Инспектор").changed() {
                    let state = self.dock_state.get_or_insert_with(|| default_editor_dock_state(&self.editor_settings));
                    set_dock_tab_visible(state, EditorDockTab::Inspector, inspector_visible);
                    self.editor_settings.show_inspector = inspector_visible;
                    changed = true;
                }
                changed |= ui.checkbox(&mut self.editor_settings.single_viewer, "Один viewer: переключать «Источник» / «Монтаж»").changed();
                ui.label(egui::RichText::new("Перетаскивайте вкладки, чтобы стыковать панели; вынесите вкладку за область редактора, чтобы сделать её плавающей. Компоновка сохраняется.").small().color(Color32::GRAY));
                ui.horizontal(|ui| {
                    ui.label("Масштаб интерфейса");
                    changed |= ui.add(egui::Slider::new(&mut self.editor_settings.ui_scale, 0.8..=2.0).show_value(true)).changed();
                });
                if ui.button("Сбросить компоновку").on_hover_text("Вернуть исходное расположение и размеры док-панелей").clicked() {
                    self.reset_editor_layout();
                    changed = true;
                }
                ui.separator();
                ui.heading("Горячие клавиши");
                ui.label("DaVinci-inspired — только отдельные привязки к командам NexoraStudio; это не профиль совместимости с Resolve.");
                ui.label("В этом наборе B сразу разрезает выбранный клип в позиции курсора; это не режим инструмента «лезвие».");
                ui.horizontal(|ui| {
                    if ui.button("NexoraStudio").clicked() {
                        self.editor_settings.shortcuts = user_settings::nexora_shortcuts();
                        self.editor_settings.active_shortcut_preset = "NexoraStudio".into();
                        changed = true;
                    }
                    if ui.button("DaVinci-inspired").clicked() {
                        self.editor_settings.shortcuts = user_settings::davinci_inspired_shortcuts();
                        self.editor_settings.active_shortcut_preset = "DaVinci-inspired".into();
                        changed = true;
                    }
                });
                ui.horizontal(|ui| {
                    ui.label("Поиск");
                    ui.text_edit_singleline(&mut self.shortcut_query);
                    ui.label("Свой набор");
                    ui.text_edit_singleline(&mut self.shortcut_preset_name);
                    if ui.button("Сохранить набор").clicked() {
                        let name = self.shortcut_preset_name.trim();
                        if name.is_empty() { self.shortcut_message = "Введите название набора.".into(); }
                        else {
                            let preset = user_settings::NamedShortcutPreset { name: name.into(), bindings: self.editor_settings.shortcuts.clone() };
                            if let Some(existing) = self.editor_settings.custom_shortcut_presets.iter_mut().find(|p| p.name == name) { *existing = preset; }
                            else { self.editor_settings.custom_shortcut_presets.push(preset); }
                            self.editor_settings.active_shortcut_preset = name.into();
                            changed = true;
                        }
                    }
                });
                let custom = self.editor_settings.custom_shortcut_presets.clone();
                for preset in custom {
                    ui.horizontal(|ui| {
                        ui.label(&preset.name);
                        if ui.small_button("Применить").clicked() {
                            let has_conflicts = preset.bindings.iter().enumerate().any(|(index, binding)|
                                !user_settings::find_conflicts(&preset.bindings, binding, Some(index)).is_empty());
                            if has_conflicts {
                                self.shortcut_message = "В этом наборе есть конфликтующие привязки; набор не применён.".into();
                            } else {
                                self.editor_settings.shortcuts = preset.bindings;
                                self.editor_settings.active_shortcut_preset = preset.name;
                                changed = true;
                            }
                        }
                    });
                }
                ui.separator();
                egui::ScrollArea::vertical().max_height(330.0).show(ui, |ui| {
                    for command in user_settings::SHORTCUT_COMMANDS {
                        if !self.shortcut_query.trim().is_empty() && !command.label.to_lowercase().contains(&self.shortcut_query.to_lowercase()) && !command.category.to_lowercase().contains(&self.shortcut_query.to_lowercase()) { continue; }
                        let binding = self.editor_settings.shortcuts.iter().enumerate().find(|(_, b)| b.command == command.id).map(|(index, binding)| (index, binding.label()));
                        ui.horizontal(|ui| {
                            ui.label(format!("{} · {} · {}", command.category, command.label, command.context));
                            if let Some((index, binding_label)) = binding {
                                ui.label(egui::RichText::new(binding_label).monospace());
                                if ui.small_button("Изменить").clicked() { self.shortcut_capture = Some((command.id.into(), Some(index))); self.shortcut_message = "Нажмите комбинацию клавиш; Esc отменяет.".into(); }
                                if ui.small_button("Сбросить").clicked() {
                                    let defaults = user_settings::nexora_shortcuts();
                                    if let Some(default) = defaults.iter().find(|b| b.command == command.id) {
                                        if user_settings::find_conflicts(&self.editor_settings.shortcuts, default, Some(index)).is_empty() {
                                            self.editor_settings.shortcuts[index] = default.clone();
                                            self.shortcut_message = "Привязка сброшена к NexoraStudio default.".into();
                                            changed = true;
                                        } else {
                                            self.shortcut_message = "Сброс создаст конфликт с другой командой; сначала измените её привязку.".into();
                                        }
                                    }
                                }
                                if ui.small_button("Убрать").on_hover_text("Удалить это сочетание; команда останется доступна через интерфейс").clicked() {
                                    self.editor_settings.shortcuts.remove(index);
                                    changed = true;
                                }
                            } else if ui.small_button("Назначить").clicked() { self.shortcut_capture = Some((command.id.into(), None)); self.shortcut_message = "Нажмите комбинацию клавиш; Esc отменяет.".into(); }
                        });
                    }
                });
                if !self.shortcut_message.is_empty() { ui.label(&self.shortcut_message); }
                if changed { self.mark_editor_settings_changed(); }
            });
        self.settings_window_open = open;
        if !open && self.shortcut_capture.is_some() {
            self.shortcut_capture = None;
            self.shortcut_message = "Назначение отменено: окно настроек закрыто.".into();
        }
    }

    fn draw_menu_bar(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::top("main_menu_bar")
            .exact_height(36.0)
            .frame(
                egui::Frame::new()
                    .fill(theme::BG_RAISED)
                    .inner_margin(egui::Margin::symmetric(10, 2)),
            )
            .show(ctx, |ui| {
                ui.spacing_mut().button_padding = Vec2::new(9.0, 5.0);
                ui.spacing_mut().item_spacing = Vec2::new(6.0, 0.0);
                ui.horizontal_centered(|ui| {
                    ui.label(
                        egui::RichText::new("NexoraStudio")
                            .size(13.5)
                            .strong()
                            .color(theme::TEXT_PRIMARY),
                    )
                    .on_hover_text("NexoraStudio · монтажный редактор");
                    ui.separator();
                    ui.menu_button(
                        egui::RichText::new(format!("{}  Файл", icons::FILE))
                            .size(13.5)
                            .strong()
                            .color(theme::TEXT_PRIMARY),
                        |ui| {
                            if ui.button(format!("{}  Проекты…", icons::FOLDER)).clicked()
                            {
                                self.return_to_projects(ctx);
                                ui.close_menu();
                            }
                            ui.label(format!(
                                "{} · {}",
                                self.project_name,
                                if self.saving_project {
                                    "Сохранение…"
                                } else if self.project_dirty {
                                    "Изменено"
                                } else {
                                    "Сохранено"
                                }
                            ));
                            ui.separator();
                            if ui
                                .button(format!("{}  Импортировать медиа…", icons::FOLDER_PLUS))
                                .clicked()
                            {
                                self.choose_media();
                                ui.close_menu();
                            }
                            if ui.button("Открыть проект…").clicked() {
                                self.open_project();
                                ui.close_menu();
                            }
                            if ui
                                .button(format!(
                                    "{}  Сохранить проект · Ctrl+S",
                                    icons::FLOPPY_DISK
                                ))
                                .clicked()
                            {
                                self.save_project();
                                ui.close_menu();
                            }
                            let can_export = self.has_exportable_video();
                            let export = ui
                                .add_enabled(
                                    can_export
                                        && !self.exporting
                                        && !self.export_choosing
                                        && self.pending_export_path.is_none(),
                                    egui::Button::new(format!("{}  Экспорт MP4…", icons::EXPORT)),
                                )
                                .on_hover_text(if can_export {
                                    "Экспортировать проект в MP4"
                                } else {
                                    "Добавьте доступный видеоклип на таймлайн"
                                });
                            if export.clicked() {
                                self.choose_export();
                                ui.close_menu();
                            }
                            if self.exporting {
                                ui.separator();
                                if ui.button("Отменить экспорт").clicked() {
                                    self.export_cancel.store(true, Ordering::Release);
                                    self.status =
                                        "Останавливаем экспорт и удаляем только временный файл…"
                                            .into();
                                    ui.close_menu();
                                }
                            }
                        },
                    );
                    ui.menu_button(
                        egui::RichText::new(format!("{}  Правка", icons::ARROW_COUNTER_CLOCKWISE))
                            .size(13.5)
                            .strong()
                            .color(theme::TEXT_PRIMARY),
                        |ui| {
                            if ui.button("Отменить · Ctrl+Z").clicked() {
                                self.undo();
                                ui.close_menu();
                            }
                            if ui.button("Повторить · Ctrl+Shift+Z").clicked() {
                                self.redo();
                                ui.close_menu();
                            }
                        },
                    );
                    ui.menu_button(
                        egui::RichText::new(format!("{}  Монтаж", icons::SCISSORS))
                            .size(13.5)
                            .strong()
                            .color(theme::TEXT_PRIMARY),
                        |ui| {
                            ui.menu_button("Инструменты таймлайна", |ui| {
                                if ui.button("Разрезать выбранный клип · S").clicked()
                                {
                                    self.split_selected();
                                    ui.close_menu();
                                }
                                if ui.button("Удалить клип · Delete").clicked() {
                                    self.delete_selected();
                                    ui.close_menu();
                                }
                                if ui.button("Удалить со сдвигом · Shift+Delete").clicked()
                                {
                                    self.ripple_delete_selected();
                                    ui.close_menu();
                                }
                                ui.separator();
                                if ui
                                    .button(if self.snapping {
                                        format!("{} Привязка включена · N", icons::CHECK)
                                    } else {
                                        "Привязка выключена · N".to_string()
                                    })
                                    .clicked()
                                {
                                    self.snapping = !self.snapping;
                                    ui.close_menu();
                                }
                                if ui.button("Вписать таймлайн · Shift+Z").clicked()
                                {
                                    self.timeline_offset = 0.0;
                                    let duration = self.timeline_duration().max(1.0);
                                    self.zoom = (8.0 / duration as f32).clamp(0.25, 20.0);
                                    ui.close_menu();
                                }
                            });
                            ui.menu_button("Воспроизведение", |ui| {
                                let is_playing = if self.active_preview == PreviewTarget::Source {
                                    self.source_playing
                                } else {
                                    self.playing
                                };
                                if ui
                                    .button(if is_playing {
                                        "Пауза · Space"
                                    } else {
                                        "Воспроизвести · Space"
                                    })
                                    .clicked()
                                {
                                    self.toggle_active_playback();
                                    ui.close_menu();
                                }
                                if ui
                                    .button(format!("{} На кадр назад", icons::ARROW_LEFT))
                                    .clicked()
                                {
                                    self.stop_playback();
                                    self.playhead =
                                        (self.playhead - 1.0 / self.fps.max(1) as f64).max(0.0);
                                    self.seek_timeline();
                                    ui.close_menu();
                                }
                                if ui
                                    .button(format!("{} На кадр вперёд", icons::ARROW_RIGHT))
                                    .clicked()
                                {
                                    self.stop_playback();
                                    self.playhead += 1.0 / self.fps.max(1) as f64;
                                    self.seek_timeline();
                                    ui.close_menu();
                                }
                            });
                        },
                    );
                    ui.menu_button(
                        egui::RichText::new(format!("{}  Вид", icons::SIDEBAR))
                            .size(13.5)
                            .strong()
                            .color(theme::TEXT_PRIMARY),
                        |ui| {
                            let mut changed = false;
                            let mut media_visible = self.dock_state.as_ref().is_some_and(|state| {
                                state.find_tab(&EditorDockTab::Media).is_some()
                            });
                            if ui.checkbox(&mut media_visible, "Медиатека").changed() {
                                let state = self.dock_state.get_or_insert_with(|| {
                                    default_editor_dock_state(&self.editor_settings)
                                });
                                set_dock_tab_visible(state, EditorDockTab::Media, media_visible);
                                self.editor_settings.show_media_panel = media_visible;
                                changed = true;
                            }
                            let mut inspector_visible =
                                self.dock_state.as_ref().is_some_and(|state| {
                                    state.find_tab(&EditorDockTab::Inspector).is_some()
                                });
                            if ui.checkbox(&mut inspector_visible, "Инспектор").changed() {
                                let state = self.dock_state.get_or_insert_with(|| {
                                    default_editor_dock_state(&self.editor_settings)
                                });
                                set_dock_tab_visible(
                                    state,
                                    EditorDockTab::Inspector,
                                    inspector_visible,
                                );
                                self.editor_settings.show_inspector = inspector_visible;
                                changed = true;
                            }
                            changed |= ui
                                .checkbox(
                                    &mut self.editor_settings.single_viewer,
                                    "Один монитор: Источник / Монтаж",
                                )
                                .changed();
                            if changed {
                                self.mark_editor_settings_changed();
                            }
                            ui.separator();
                            ui.menu_button("Рабочее пространство", |ui| {
                                for (workspace, _, _) in Workspace::ALL {
                                    let title = match workspace {
                                        Workspace::Media => "Media · Материалы и источник",
                                        Workspace::Cut => "Cut · Быстрая сборка",
                                        Workspace::Edit => "Edit · Монтаж",
                                        Workspace::Fusion => "Fusion · Слои и эффекты",
                                        Workspace::Color => "Color · Цвет",
                                        Workspace::Fairlight => "Fairlight · Звук",
                                        Workspace::Deliver => "Deliver · Экспорт",
                                        Workspace::Photo => "Photo · Изображения",
                                    };
                                    if ui
                                        .selectable_label(self.workspace == workspace, title)
                                        .clicked()
                                    {
                                        self.set_workspace(workspace);
                                        ui.close_menu();
                                    }
                                }
                            });
                        },
                    );
                    ui.menu_button(
                        egui::RichText::new(format!("{}  Настройки", icons::GEAR))
                            .size(13.5)
                            .strong()
                            .color(theme::TEXT_PRIMARY),
                        |ui| {
                            if ui.button("Горячие клавиши…").clicked() {
                                self.settings_window_open = true;
                                ui.close_menu();
                            }
                            if ui.button("Рабочее пространство и масштаб…").clicked()
                            {
                                self.settings_window_open = true;
                                ui.close_menu();
                            }
                            if ui.button("Сбросить компоновку NexoraStudio").clicked()
                            {
                                self.reset_editor_layout();
                                ui.close_menu();
                            }
                        },
                    );
                    ui.menu_button(
                        egui::RichText::new(format!("{}  Справка", icons::INFO))
                            .size(13.5)
                            .strong()
                            .color(theme::TEXT_PRIMARY),
                        |ui| {
                            ui.label("NexoraStudio · монтажный редактор");
                            ui.label("Горячие клавиши настраиваются в окне настроек.");
                            ui.label("Fusion и Photo пока не реализованы.");
                        },
                    );
                    ui.separator();
                    let project_label = if self.project_dirty {
                        format!("{}*", self.project_name)
                    } else {
                        self.project_name.clone()
                    };
                    ui.label(
                        egui::RichText::new(project_label)
                            .size(13.5)
                            .color(theme::TEXT_SECONDARY),
                    )
                    .on_hover_text("Текущий проект");
                });
            });
    }

    fn reset_editor_layout(&mut self) {
        self.editor_settings.reset_layout();
        self.dock_state = Some(default_editor_dock_state(&self.editor_settings));
        self.mark_editor_settings_changed();
    }

    fn draw_editor_dock(&mut self, ctx: &egui::Context) {
        let mut state = self
            .dock_state
            .take()
            .unwrap_or_else(|| default_editor_dock_state(&self.editor_settings));
        set_dock_tab_visible(
            &mut state,
            EditorDockTab::Media,
            self.editor_settings.show_media_panel,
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

    fn draw_media_panel_ui(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.heading("Материалы");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.small_button(icons::FOLDER_PLUS).on_hover_text("Импортировать поддерживаемые файлы из папки (не перемещает и не удаляет исходники)").clicked() { self.choose_media_folder(); }
                if ui.small_button(icons::FOLDER_OPEN).on_hover_text("Выбрать видео- и аудиофайлы").clicked() { self.choose_media(); }
            });
        });
        ui.horizontal(|ui| {
            if ui
                .selectable_label(!self.browser_tab, "Библиотека")
                .clicked()
            {
                self.browser_tab = false;
            }
            if ui
                .selectable_label(self.browser_tab, format!("{} Проводник", icons::FOLDER))
                .clicked()
            {
                self.browser_tab = true;
            }
        });
        if !self.browser_tab {
            egui::ComboBox::from_id_salt("material-category")
                .selected_text(self.material_category.label())
                .width(ui.available_width())
                .show_ui(ui, |ui| {
                    for (category, label) in MaterialCategory::ALL {
                        ui.selectable_value(&mut self.material_category, category, label);
                    }
                });
            ui.add(
                egui::TextEdit::singleline(&mut self.material_search)
                    .hint_text("Поиск материалов по имени…")
                    .desired_width(f32::INFINITY),
            );
            ui.label(
                egui::RichText::new("Локальные файлы · онлайн-каталог не подключён")
                    .size(9.0)
                    .color(Color32::from_gray(135)),
            );
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new("Сортировка:")
                        .size(10.0)
                        .color(Color32::from_gray(145)),
                );
                egui::ComboBox::from_id_salt("material-sort")
                    .selected_text(self.material_sort.label())
                    .show_ui(ui, |ui| {
                        for (sort, label) in MaterialSort::ALL {
                            ui.selectable_value(&mut self.material_sort, sort, label);
                        }
                    });
                let direction_icon = if self.material_sort_asc {
                    icons::ARROW_UP
                } else {
                    icons::ARROW_DOWN
                };
                if ui
                    .small_button(direction_icon)
                    .on_hover_text(if self.material_sort_asc {
                        "Сортировка по возрастанию"
                    } else {
                        "Сортировка по убыванию"
                    })
                    .clicked()
                {
                    self.material_sort_asc = !self.material_sort_asc;
                }
            });
            let bin_choices: Vec<(usize, String, usize)> = self
                .bins
                .iter()
                .enumerate()
                .map(|(index, bin)| (index, bin.name.clone(), bin.media_ids.len()))
                .collect();
            ui.horizontal(|ui| {
                let bin_label = match self.active_bin {
                    Some(index) => bin_choices
                        .iter()
                        .find(|(i, _, _)| *i == index)
                        .map(|(_, name, _)| name.clone())
                        .unwrap_or_else(|| "Все материалы".to_owned()),
                    None => "Все материалы".to_owned(),
                };
                egui::ComboBox::from_id_salt("material-bin")
                    .selected_text(bin_label)
                    .width((ui.available_width() - 58.0).max(60.0))
                    .show_ui(ui, |ui| {
                        if ui
                            .selectable_label(self.active_bin.is_none(), "Все материалы")
                            .clicked()
                        {
                            self.active_bin = None;
                            ui.close_menu();
                        }
                        for (index, name, count) in &bin_choices {
                            let label = format!("{name} · {count}");
                            if ui
                                .selectable_label(self.active_bin == Some(*index), label)
                                .clicked()
                            {
                                self.active_bin = Some(*index);
                                ui.close_menu();
                            }
                        }
                        ui.separator();
                        if ui.button("Новый бин из текущего фильтра").clicked()
                        {
                            let query = self.material_search.trim().to_lowercase();
                            let category = self.material_category;
                            let media_ids: Vec<u64> = self
                                .media
                                .iter()
                                .filter(|asset| {
                                    let matches_category = match category {
                                        MaterialCategory::Video => asset.has_video,
                                        MaterialCategory::Audio => asset.has_audio,
                                        MaterialCategory::Favorites => asset.favorite,
                                        _ => false,
                                    };
                                    matches_category
                                        && (query.is_empty()
                                            || asset.name().to_lowercase().contains(&query))
                                })
                                .map(|asset| asset.id)
                                .collect();
                            self.remember_edit();
                            self.bins.push(MediaBin {
                                name: next_bin_name(&self.bins),
                                media_ids,
                            });
                            self.active_bin = Some(self.bins.len() - 1);
                            self.project_dirty = true;
                            ui.close_menu();
                        }
                    });
                if self.active_bin.is_some_and(|index| index < self.bins.len()) {
                    if ui
                        .small_button(icons::PENCIL_SIMPLE)
                        .on_hover_text("Переименовать бин")
                        .clicked()
                    {
                        if let Some(index) = self.active_bin {
                            self.rename_bin_text = self.bins[index].name.clone();
                        }
                        self.renaming_bin = true;
                        self.pending_delete_bin = false;
                    }
                    if ui
                        .small_button(icons::TRASH)
                        .on_hover_text("Удалить бин (файлы не удаляются)")
                        .clicked()
                    {
                        self.pending_delete_bin = true;
                        self.renaming_bin = false;
                    }
                }
            });
            self.bin_row_rects.clear();
            if !self.bins.is_empty() {
                ui.label(
                    egui::RichText::new("Бины — сюда можно перетащить карточку материала")
                        .size(10.0)
                        .color(theme::TEXT_SECONDARY),
                );
                for index in 0..self.bins.len() {
                    let (name, count) = (
                        self.bins[index].name.clone(),
                        self.bins[index].media_ids.len(),
                    );
                    let response = ui.selectable_label(
                        self.active_bin == Some(index),
                        format!("{name} · {count}"),
                    );
                    self.bin_row_rects.push((index, response.rect));
                    if self.media_drag.is_some() && response.hovered() {
                        ui.painter().rect_stroke(
                            response.rect,
                            2.0,
                            Stroke::new(1.5, theme::ACCENT),
                            egui::StrokeKind::Inside,
                        );
                    }
                    if response.clicked() {
                        self.active_bin = Some(index);
                    }
                }
            }
            if self.active_bin.is_some_and(|index| index < self.bins.len()) {
                if self.renaming_bin {
                    ui.horizontal(|ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut self.rename_bin_text)
                                .desired_width(ui.available_width() - 130.0),
                        );
                        if ui.button("Сохранить").clicked() {
                            let name = self.rename_bin_text.trim().to_owned();
                            if name.is_empty() {
                                self.status = "Имя бина не может быть пустым.".into();
                            } else if let Some(index) =
                                self.active_bin.filter(|i| *i < self.bins.len())
                            {
                                self.remember_edit();
                                self.bins[index].name = name;
                                self.renaming_bin = false;
                                self.project_dirty = true;
                            }
                        }
                        if ui.button("Отмена").clicked() {
                            self.renaming_bin = false;
                        }
                    });
                } else if self.pending_delete_bin {
                    let name = self
                        .active_bin
                        .and_then(|index| self.bins.get(index))
                        .map(|bin| bin.name.clone())
                        .unwrap_or_default();
                    ui.horizontal(|ui| {
                        ui.label(format!("Удалить бин «{name}»? Файлы не пострадают."));
                        if ui.button("Удалить").clicked() {
                            if let Some(index) = self.active_bin.filter(|i| *i < self.bins.len()) {
                                self.remember_edit();
                                self.bins.remove(index);
                            }
                            self.active_bin = None;
                            self.pending_delete_bin = false;
                            self.project_dirty = true;
                        }
                        if ui.button("Отмена").clicked() {
                            self.pending_delete_bin = false;
                        }
                    });
                }
            }
        }
        if self.browser_tab {
            ui.horizontal_wrapped(|ui| {
                for (label, folder) in [
                    (
                        format!("{} Домой", icons::HOUSE),
                        std::env::var_os("HOME").map(PathBuf::from),
                    ),
                    (format!("{} Видео", icons::VIDEO_CAMERA), dirs_video()),
                    (
                        format!("{} Загрузки", icons::DOWNLOAD_SIMPLE),
                        dirs_downloads(),
                    ),
                    (format!("{} Музыка", icons::MUSIC_NOTES), dirs_music()),
                    (format!("{} Изображения", icons::IMAGE), dirs_pictures()),
                    (
                        format!("{} Nexora Media", icons::ROCKET),
                        Some(projects_root()),
                    ),
                ] {
                    if let Some(folder) = folder {
                        if ui.small_button(label).clicked() {
                            self.open_browser_folder(folder);
                        }
                    }
                }
            });
            ui.horizontal(|ui| {
                if ui
                    .small_button(format!("{} Назад", icons::ARROW_LEFT))
                    .clicked()
                {
                    if let Some(parent) = self.browser_path.parent() {
                        self.open_browser_folder(parent.to_path_buf());
                    }
                }
                if ui.small_button("Обновить").clicked() {
                    self.request_browser_scan();
                }
            });
            ui.label(
                egui::RichText::new(self.browser_path.display().to_string())
                    .size(9.0)
                    .color(Color32::from_gray(135)),
            );
            egui::ScrollArea::vertical()
                .id_salt("folder_browser")
                .max_height(280.0)
                .show(ui, |ui| {
                    let entries = self.browser_entries.clone();
                    let shown = entries.len();
                    for entry in entries {
                        let label = if entry.is_dir {
                            format!("{}  {}", icons::FOLDER, entry.name)
                        } else {
                            format!("{}  {}", icons::FILE, entry.name)
                        };
                        let response = ui.allocate_response(
                            Vec2::new(ui.available_width(), 24.0),
                            Sense::click_and_drag(),
                        );
                        ui.painter().text(
                            response.rect.left_center() + Vec2::new(6.0, 0.0),
                            Align2::LEFT_CENTER,
                            label,
                            FontId::proportional(11.0),
                            Color32::from_gray(220),
                        );
                        if response.clicked() && entry.is_dir {
                            self.open_browser_folder(entry.path.clone());
                        }
                        if response.double_clicked() && is_media_path(&entry.path) {
                            let existing = self
                                .media
                                .iter()
                                .find(|media| media.path == entry.path)
                                .map(|media| media.id);
                            if let Some(id) = existing {
                                self.select_source_media(id);
                                self.add_media_to_timeline(id, 0, self.playhead);
                            } else {
                                self.pending_browser_insert
                                    .insert(entry.path.clone(), self.playhead);
                                self.probe_paths(vec![entry.path.clone()]);
                            }
                        } else if response.clicked() && is_media_path(&entry.path) {
                            if let Some(id) = self
                                .media
                                .iter()
                                .find(|media| media.path == entry.path)
                                .map(|media| media.id)
                            {
                                self.select_source_media(id);
                            } else {
                                self.probe_paths(vec![entry.path.clone()]);
                            }
                        }
                        if response.drag_started() && is_media_path(&entry.path) {
                            if let Some(id) = self
                                .media
                                .iter()
                                .find(|media| media.path == entry.path)
                                .map(|media| media.id)
                            {
                                self.media_drag = Some(id);
                            } else {
                                self.pending_drag_path = Some(entry.path.clone());
                                self.probe_paths(vec![entry.path.clone()]);
                            }
                        }
                        response.context_menu(|ui| {
                            if entry.is_dir && ui.button("Открыть папку").clicked() {
                                self.open_browser_folder(entry.path.clone());
                                ui.close_menu();
                            }
                            if is_media_path(&entry.path)
                                && ui.button("Импортировать в проект").clicked()
                            {
                                self.probe_paths(vec![entry.path.clone()]);
                                ui.close_menu();
                            }
                        });
                    }
                    if let Some(hint) =
                        browser_empty_hint(&self.browser_path, shown, self.browser_scan_in_flight)
                    {
                        ui.label(
                            egui::RichText::new(hint)
                                .size(10.0)
                                .color(Color32::from_gray(165)),
                        );
                    }
                });
        } else {
            ui.label(
                egui::RichText::new(self.browser_path.display().to_string())
                    .size(9.0)
                    .color(Color32::from_gray(135)),
            );
            egui::ScrollArea::vertical()
                .id_salt("folder_browser")
                .max_height(150.0)
                .show(ui, |ui| {
                    let entries = self.browser_entries.clone();
                    let shown = entries.len();
                    for entry in entries {
                        let label = if entry.is_dir {
                            format!("{}  {}", icons::FOLDER, entry.name)
                        } else {
                            format!("{}  {}", icons::FILE, entry.name)
                        };
                        let response = ui.selectable_label(false, label);
                        if response.clicked() {
                            if entry.is_dir {
                                self.open_browser_folder(entry.path.clone());
                            } else if is_media_path(&entry.path) {
                                self.probe_paths(vec![entry.path.clone()]);
                            }
                        }
                    }
                    if let Some(hint) =
                        browser_empty_hint(&self.browser_path, shown, self.browser_scan_in_flight)
                    {
                        ui.label(
                            egui::RichText::new(hint)
                                .size(10.0)
                                .color(Color32::from_gray(165)),
                        );
                    }
                });
        }
        ui.separator();
        match self.material_category {
            MaterialCategory::Video => {
                ui.label(
                    egui::RichText::new(
                        "Показываются локальные видео. Импорт изображений пока не поддерживается.",
                    )
                    .size(9.0)
                    .color(Color32::from_gray(145)),
                );
            }
            MaterialCategory::Audio => {
                ui.label(
                    egui::RichText::new(
                        "Локальные аудиофайлы; источник перед добавлением можно прослушать.",
                    )
                    .size(9.0)
                    .color(Color32::from_gray(145)),
                );
            }
            MaterialCategory::Graphics => {
                ui.label("Графические файлы, статичные изображения и оверлеи пока нельзя добавлять как монтажные клипы. Исходники не копируются и не перемещаются.");
            }
            MaterialCategory::Titles => {
                ui.label("Доступны простые текстовые титры в инспекторе выбранного клипа. Импорт шрифтов, цвет титра и графические титры пока не поддерживаются.");
            }
            MaterialCategory::TransitionsEffects => self.draw_material_effects(ui),
            MaterialCategory::ColorLut => {
                ui.label("Яркость, контраст, насыщенность и Lift/Gamma/Gain доступны в рабочей области Color.");
                ui.label("Импорт 3D LUT в формате .cube пока не поддерживается.");
            }
            _ => {}
        }
        if matches!(
            self.material_category,
            MaterialCategory::Video | MaterialCategory::Audio | MaterialCategory::Favorites
        ) {
            let query = self.material_search.trim().to_lowercase();
            let category = self.material_category;
            let bin_ids: Option<Vec<u64>> = self
                .active_bin
                .and_then(|index| self.bins.get(index))
                .map(|bin| bin.media_ids.clone());
            let visible_count = self
                .media
                .iter()
                .filter(|asset| {
                    let matches_category = match category {
                        MaterialCategory::Video => asset.has_video,
                        MaterialCategory::Audio => asset.has_audio,
                        MaterialCategory::Favorites => asset.favorite,
                        _ => false,
                    };
                    matches_category
                        && bin_ids.as_ref().map_or(true, |bin| bin.contains(&asset.id))
                        && (query.is_empty() || asset.name().to_lowercase().contains(&query))
                })
                .count();
            ui.label(
                egui::RichText::new(format!("В проекте · {visible_count} материалов"))
                    .size(10.0)
                    .color(Color32::from_gray(145)),
            );
            if ui.ctx().input(|input| !input.raw.hovered_files.is_empty()) {
                ui.colored_label(
                    Color32::from_rgb(97, 209, 231),
                    "Отпустите, чтобы импортировать файлы",
                );
            }
            if visible_count == 0 {
                ui.label(if category == MaterialCategory::Favorites {
                    "Избранных файлов пока нет — нажмите иконку звезды на карточке материала."
                } else if self.media.is_empty() {
                    "Выберите файлы или папку для фонового импорта. Исходники останутся на диске."
                } else {
                    "В этой категории нет подходящих материалов."
                });
            }
            egui::ScrollArea::vertical().id_salt("project_media").show(ui, |ui| {
            let mut ids: Vec<u64> = self.media.iter().filter(|asset| {
                let matches_category = match category {
                    MaterialCategory::Video => asset.has_video,
                    MaterialCategory::Audio => asset.has_audio,
                    MaterialCategory::Favorites => asset.favorite,
                    _ => false,
                };
                matches_category
                    && bin_ids.as_ref().map_or(true, |bin| bin.contains(&asset.id))
                    && (query.is_empty() || asset.name().to_lowercase().contains(&query))
            }).map(|asset| asset.id).collect();
            self.sort_material_ids(&mut ids);
            for id in ids {
                let Some(asset) = self.media.iter().find(|asset| asset.id == id).cloned() else { continue; };
                let selected = self.selected_media == Some(id);
                let (card, response) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 96.0), Sense::click_and_drag());
                let fill = if selected { Color32::from_rgb(37, 61, 70) } else if response.hovered() { Color32::from_gray(39) } else { Color32::from_gray(31) };
                ui.painter().rect_filled(card, 4.0, fill);
                let thumb = Rect::from_min_size(card.min + Vec2::new(6.0, 6.0), Vec2::new(100.0, 56.0));
                ui.painter().rect_filled(thumb, 2.0, Color32::from_rgb(14, 16, 18));
                let hover_pos = ui.input(|input| input.pointer.hover_pos());
                let hovered_bucket = if asset.has_video && asset.duration > 0.0 {
                    hover_pos
                        .filter(|pos| thumb.contains(*pos))
                        .map(|pos| hover_bucket((pos.x - thumb.min.x) / thumb.width(), asset.duration))
                } else {
                    None
                };
                if let Some((_, at)) = hovered_bucket {
                    self.request_timeline_thumbnail(id, asset.path.clone(), asset.duration, at);
                }
                let texture = hovered_bucket
                    .and_then(|(bucket, _)| self.timeline_thumbnails.get(&(id, bucket)))
                    .or_else(|| self.media_thumbnails.get(&id).and_then(|frames| frames.first()));
                if let Some(texture) = texture {
                    ui.painter().image(texture.id(), thumb, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
                } else {
                    ui.painter().text(thumb.center(), Align2::CENTER_CENTER, if asset.has_video { icons::FILM_STRIP } else { icons::WAVEFORM }, FontId::proportional(22.0), Color32::from_gray(125));
                }
                if let Some((bucket, _)) = hovered_bucket {
                    let at = (bucket as f64 * TIMELINE_THUMBNAIL_INTERVAL_SECS
                        + TIMELINE_THUMBNAIL_INTERVAL_SECS * 0.5)
                        .min((asset.duration - 0.01).max(0.0));
                    ui.painter().text(
                        Pos2::new(thumb.left() + 4.0, thumb.bottom() - 3.0),
                        Align2::LEFT_BOTTOM,
                        format_duration(at),
                        FontId::proportional(9.0),
                        Color32::WHITE,
                    );
                }
                let info_x = thumb.right() + 8.0;
                ui.painter().text(Pos2::new(info_x, card.top() + 15.0), Align2::LEFT_CENTER, asset.name(), FontId::proportional(11.0), Color32::from_gray(232));
                let kind = if asset.has_video { format!("{}×{}  ·  {}", asset.width, asset.height, format_duration(asset.duration)) } else { format!("Аудио  ·  {}", format_duration(asset.duration)) };
                ui.painter().text(Pos2::new(info_x, card.top() + 34.0), Align2::LEFT_CENTER, kind, FontId::proportional(9.0), Color32::from_gray(165));
                let tracks = format!("{} Видео   {} Аудио", if asset.has_video { icons::CHECK } else { icons::MINUS }, if asset.has_audio { icons::CHECK } else { icons::MINUS });
                ui.painter().text(Pos2::new(info_x, card.top() + 50.0), Align2::LEFT_CENTER, tracks, FontId::proportional(9.0), Color32::from_gray(155));
                let favorite_rect = Rect::from_min_size(Pos2::new(card.right() - 32.0, card.top() + 4.0), Vec2::new(25.0, 24.0));
                if ui.put(favorite_rect, egui::Button::new(egui::RichText::new(icons::STAR).color(if asset.favorite { Color32::from_rgb(245, 197, 66) } else { Color32::from_gray(150) }))).on_hover_text(if asset.favorite { "Убрать из избранного" } else { "Добавить в избранное" }).clicked() {
                    if let Some(item) = self.media.iter_mut().find(|item| item.id == id) { item.favorite = !item.favorite; }
                    self.project_dirty = true;
                }
                let add_rect = Rect::from_min_size(Pos2::new(card.right() - 32.0, card.bottom() - 31.0), Vec2::new(25.0, 25.0));
                let add = ui.interact(add_rect, ui.id().with(("add-media", id)), Sense::click());
                ui.painter().rect_filled(add_rect, 3.0, if add.hovered() { Color32::from_rgb(55, 133, 115) } else { Color32::from_rgb(42, 93, 82) });
                ui.painter().text(add_rect.center(), Align2::CENTER_CENTER, "+", FontId::proportional(17.0), Color32::WHITE);
                if add.clicked() { self.add_media_to_timeline(id, 0, self.playhead); }
                if response.clicked() { self.select_source_media(id); }
                if response.double_clicked() { self.select_source_media(id); self.add_media_to_timeline(id, 0, self.playhead); }
                if response.drag_started() { self.media_drag = Some(id); }
                response.context_menu(|ui| {
                    if ui.button("Открыть в мониторе источника").clicked() { self.select_source_media(id); ui.close_menu(); }
                    if ui.button("Добавить на V1 / A1").clicked() { self.add_media_to_timeline(id, 0, self.playhead); ui.close_menu(); }
                    if ui.button("Создать дорожку и добавить").clicked() {
                        if asset.has_video && self.video_tracks < 3 { self.add_video_track(); self.add_media_to_timeline(id, self.video_tracks - 1, self.playhead); }
                        else if !asset.has_video && self.audio_tracks < 3 { self.add_audio_track(); self.add_media_to_timeline(id, self.audio_tracks - 1, self.playhead); }
                        else { self.status = "Достигнут предел в три дорожки этого типа.".into(); }
                        ui.close_menu();
                    }
                    if asset.has_video && ui.button("Создать прокси в кэш").clicked() { self.start_proxy_generation(id, false); ui.close_menu(); }
                    ui.menu_button("Бины", |ui| {
                        let bin_states: Vec<(usize, String, bool)> = self
                            .bins
                            .iter()
                            .enumerate()
                            .map(|(index, bin)| {
                                (index, bin.name.clone(), bin.media_ids.contains(&id))
                            })
                            .collect();
                        if bin_states.is_empty() {
                            ui.label("Бинов пока нет");
                        }
                        for (index, name, member) in bin_states {
                            let label = if member {
                                format!("{} {} — убрать из бина", icons::CHECK, name)
                            } else {
                                format!("{} — добавить в бин", name)
                            };
                            if ui.button(label).clicked() {
                                self.remember_edit();
                                bin_toggle_membership(&mut self.bins, index, id);
                                self.project_dirty = true;
                                ui.close_menu();
                            }
                        }
                        ui.separator();
                        if ui.button("Новый бин с этим материалом").clicked() {
                            self.remember_edit();
                            self.bins.push(MediaBin {
                                name: next_bin_name(&self.bins),
                                media_ids: vec![id],
                            });
                            self.project_dirty = true;
                            ui.close_menu();
                        }
                    });
                    if ui.button("Показать файл в папке").clicked() { reveal_in_file_manager(&asset.path); ui.close_menu(); }
                    if ui.button("Удалить из проекта").clicked() {
                        self.remove_media_from_project(id);
                        ui.close_menu();
                    }
                });
                if response.drag_stopped() && self.media_drag == Some(id) { /* таймлайн обработает отпускание */ }
                ui.add_space(4.0);
            }
        });
        }
    }

    /// Удаляет материал из проекта со всей связанной очисткой кэшей.
    /// Файл на диске не затрагивается; клипы этого материала уходят вместе
    /// с ним (как в контекстном меню медиатеки).
    fn remove_media_from_project(&mut self, id: u64) {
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
        if self.photo_asset_id == Some(id) {
            self.photo_asset_id = None;
            self.photo_texture = None;
            self.photo_decoded_id = None;
            self.photo_error = None;
        }
    }

    fn draw_material_effects(&mut self, ui: &mut egui::Ui) {
        let selected_video_clip = self.selected_clip.and_then(|id| {
            let index = self.clips.iter().position(|clip| clip.id == id)?;
            let has_video = self
                .media
                .iter()
                .any(|asset| asset.id == self.clips[index].media_id && asset.has_video);
            has_video.then_some((id, index))
        });
        ui.label("Эффекты клипа");
        if let Some((clip_id, index)) = selected_video_clip {
            let original = self.clips[index].effect;
            let mut effect = original;
            egui::ComboBox::from_id_salt(("library-clip-effect", clip_id))
                .selected_text(effect.label())
                .width(ui.available_width())
                .show_ui(ui, |ui| {
                    for value in [
                        media::EffectPreset::None,
                        media::EffectPreset::Monochrome,
                        media::EffectPreset::WarmFilm,
                        media::EffectPreset::CoolTone,
                        media::EffectPreset::Vintage,
                        media::EffectPreset::Vignette,
                        media::EffectPreset::Sharpen,
                        media::EffectPreset::SoftFocus,
                    ] {
                        ui.selectable_value(&mut effect, value, value.label());
                    }
                });
            if effect != original {
                self.remember_edit_coalesced();
                self.clips[index].effect = effect;
                self.seek_timeline();
            }
            let mut intensity = self.clips[index].effect_intensity as f32;
            if ui
                .add_enabled(
                    effect != media::EffectPreset::None,
                    egui::Slider::new(&mut intensity, 0.0..=1.0).text("Сила эффекта"),
                )
                .changed()
            {
                self.remember_edit_coalesced();
                self.clips[index].effect_intensity = intensity as f64;
                self.seek_timeline();
            }
        } else {
            ui.label("Выберите видеоклип на таймлайне, чтобы применить эффект.");
        }
        ui.label(egui::RichText::new("Список содержит только реализованные эффекты; выбор сохраняется в проекте и учитывается при рендере.").size(9.0).color(Color32::from_gray(145)));
        ui.separator();
        ui.label("Переходы");
        let next_clip = self.selected_clip.and_then(|selected| {
            let previous = self
                .clips
                .iter()
                .find(|clip| clip.id == selected && clip.track == 0)?;
            self.clips
                .iter()
                .find(|next| next.track == 0 && (previous.end() - next.start).abs() <= 0.02)
                .map(|next| next.id)
        });
        if let Some(next_id) = next_clip {
            if ui.button("Настроить затемнение на стыке V1…").clicked()
            {
                self.transition_target = Some(next_id);
            }
        } else {
            ui.label("Для перехода «затемнение через чёрный» выберите клип V1 перед стыком и нажмите + на таймлайне.");
        }
        ui.label(
            egui::RichText::new("Сейчас поддерживается только этот переход на соседних клипах V1.")
                .size(9.0)
                .color(Color32::from_gray(145)),
        );
    }

    /// Переключение рабочей области: страница Media смотрит источник,
    /// монтажные страницы — таймлайн; Photo/Deliver превью не трогают.
    fn set_workspace(&mut self, workspace: Workspace) {
        self.workspace = workspace;
        match workspace {
            Workspace::Media => {
                self.active_preview = PreviewTarget::Source;
                self.refresh_source_preview();
            }
            Workspace::Cut
            | Workspace::Edit
            | Workspace::Color
            | Workspace::Fusion
            | Workspace::Fairlight => {
                self.active_preview = PreviewTarget::Timeline;
            }
            Workspace::Photo | Workspace::Deliver => {}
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
        if self.editor_settings.single_viewer {
            self.stop_playback();
        }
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
    fn add_media_to_v1_end(&mut self, id: u64) {
        let end = self
            .clips
            .iter()
            .filter(|clip| clip.track == 0)
            .map(|clip| clip.end())
            .fold(0.0, f64::max);
        self.add_media_to_timeline(id, 0, end);
    }

    fn add_media_to_timeline(&mut self, id: u64, track: usize, start: f64) {
        if let Some(asset) = self.media.iter().find(|asset| asset.id == id).cloned() {
            let track = if asset.has_video {
                track.min(self.video_tracks.saturating_sub(1))
            } else {
                self.video_tracks + track.min(self.audio_tracks.saturating_sub(1))
            };
            // Границы размещения и длительности квантуются к кадрам проекта;
            // доступный остаток источника ограничивается целыми кадрами.
            let fps = self.fps.max(1);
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
        let delta = delta_frames as f64 / self.fps.max(1) as f64;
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
        self.source_playhead += delta;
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
        self.source_playing = true;
        let stop = Arc::new(AtomicBool::new(false));
        self.source_stop = Some(stop.clone());
        if asset.has_audio {
            let audio_path = asset.path.clone();
            let audio_stop = stop.clone();
            let seek = at.max(0.0);
            let length = duration.max(0.05);
            thread::spawn(move || {
                let Some(mut player) = start_audio_player(audio_path, seek, length) else {
                    return;
                };
                while !audio_stop.load(Ordering::Acquire)
                    && player.try_wait().ok().flatten().is_none()
                {
                    thread::sleep(std::time::Duration::from_millis(40));
                }
                let _ = player.kill();
                let _ = player.wait();
            });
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
                transition_in: false,
                transition_duration: 0.5,
                link_group: None,
            };
            let fps = if asset.fps.is_finite() && asset.fps >= 1.0 {
                asset.fps.round().min(60.0) as u32
            } else {
                24
            };
            let generation = self.source_generation.fetch_add(1, Ordering::AcqRel) + 1;
            if let Err(error) = media::start_playback_decoder(
                vec![PreviewLayer {
                    path: asset.path,
                    source_at: at.max(0.0),
                    clip,
                    transition_gain: 1.0,
                    fade_in: 0.0,
                    fade_out: 0.0,
                    elapsed: 0.0,
                }],
                duration,
                PreviewTarget::Source,
                fps,
                stop,
                self.frame_tx.clone(),
                generation,
                self.source_decoder.clone(),
                self.repaint_waker(),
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
    fn draw_transform_controls(&mut self, ui: &mut egui::Ui, index: usize, clip_locked: bool) {
        let mut scale = self.clips[index].scale as f32;
        if ui
            .add_enabled(
                !clip_locked,
                egui::Slider::new(&mut scale, 0.5..=2.0).text("Масштаб"),
            )
            .changed()
        {
            self.remember_edit_coalesced();
            self.clips[index].scale = scale as f64;
            self.seek_timeline();
        }
        let mut transform_x = self.clips[index].transform_x as f32;
        if ui
            .add_enabled(
                !clip_locked,
                egui::Slider::new(&mut transform_x, -100.0..=100.0).text("Смещение X (px)"),
            )
            .changed()
        {
            self.remember_edit_coalesced();
            self.clips[index].transform_x = transform_x as f64;
            self.seek_timeline();
        }
        let mut transform_y = self.clips[index].transform_y as f32;
        if ui
            .add_enabled(
                !clip_locked,
                egui::Slider::new(&mut transform_y, -100.0..=100.0).text("Смещение Y (px)"),
            )
            .changed()
        {
            self.remember_edit_coalesced();
            self.clips[index].transform_y = transform_y as f64;
            self.seek_timeline();
        }
        // Ключевые кадры позиции (фаза 1): ключ ставится при текущем времени
        // playhead внутри клипа со значениями слайдеров X/Y; между ключами
        // позиция интерполируется линейно.
        let clip_local_time = (self.playhead - self.clips[index].start)
            .clamp(0.0, self.clips[index].duration.max(0.0));
        let has_keys = !self.clips[index].transform_keys.is_empty();
        ui.horizontal(|ui| {
            if ui
                .add_enabled(!clip_locked, egui::Button::new("Ключевой кадр позиции"))
                .clicked()
            {
                self.remember_edit();
                let key = media::TransformKey {
                    time: clip_local_time,
                    x: self.clips[index].transform_x,
                    y: self.clips[index].transform_y,
                };
                media::upsert_transform_key(&mut self.clips[index].transform_keys, key);
                self.project_dirty = true;
                self.seek_timeline();
            }
            if has_keys {
                let (now_x, now_y) =
                    media::transform_position_at(&self.clips[index], clip_local_time);
                ui.label(format!("сейчас: X {now_x:.0} · Y {now_y:.0}"));
            }
        });
        if has_keys {
            let keys_snapshot: Vec<(usize, f64, f64, f64)> = self.clips[index]
                .transform_keys
                .iter()
                .enumerate()
                .map(|(i, key)| (i, key.time, key.x, key.y))
                .collect();
            for (key_index, key_time, key_x, key_y) in keys_snapshot {
                ui.horizontal(|ui| {
                    ui.label(format!("ключ {key_time:.2}с: X {key_x:.0} · Y {key_y:.0}"));
                    if ui
                        .add_enabled(!clip_locked, egui::Button::new(icons::X))
                        .clicked()
                    {
                        self.remember_edit();
                        media::remove_transform_key(
                            &mut self.clips[index].transform_keys,
                            key_index,
                        );
                        self.project_dirty = true;
                        self.seek_timeline();
                    }
                });
            }
            ui.label(
                egui::RichText::new(
                    "Позиция анимируется линейно между ключами в превью и экспорте; при живом воспроизведении берётся значение на момент старта декодера.",
                )
                .size(10.0)
                .color(theme::TEXT_SECONDARY),
            );
        }
        let mut rotation = self.clips[index].rotation as f32;
        if ui
            .add_enabled(
                !clip_locked,
                egui::Slider::new(&mut rotation, -180.0..=180.0).text("Поворот"),
            )
            .changed()
        {
            self.remember_edit_coalesced();
            self.clips[index].rotation = rotation as f64;
            self.seek_timeline();
        }
    }

    fn draw_effect_controls(
        &mut self,
        ui: &mut egui::Ui,
        index: usize,
        clip_id: u64,
        clip_locked: bool,
    ) {
        let original_effect = self.clips[index].effect;
        let mut selected_effect = original_effect;
        if clip_locked {
            ui.label(format!(
                "Эффект: {} (дорожка заблокирована)",
                original_effect.label()
            ));
        } else {
            egui::ComboBox::from_id_salt(("clip_effect_preset", clip_id))
                .selected_text(selected_effect.label())
                .width(ui.available_width())
                .show_ui(ui, |ui| {
                    for effect in [
                        media::EffectPreset::None,
                        media::EffectPreset::Monochrome,
                        media::EffectPreset::WarmFilm,
                        media::EffectPreset::CoolTone,
                        media::EffectPreset::Vintage,
                        media::EffectPreset::Sharpen,
                        media::EffectPreset::SoftFocus,
                    ] {
                        ui.selectable_value(&mut selected_effect, effect, effect.label());
                    }
                });
        }
        if selected_effect != original_effect {
            self.remember_edit_coalesced();
            self.clips[index].effect = selected_effect;
            self.seek_timeline();
        }
        let mut intensity = self.clips[index].effect_intensity as f32;
        if ui
            .add_enabled(
                !clip_locked && selected_effect != media::EffectPreset::None,
                egui::Slider::new(&mut intensity, 0.0..=1.0).text("Сила эффекта"),
            )
            .changed()
        {
            self.remember_edit_coalesced();
            self.clips[index].effect_intensity = intensity as f64;
            self.seek_timeline();
        }
        ui.label(
            egui::RichText::new("Обрабатывается FFmpeg при просмотре и экспорте.")
                .size(10.0)
                .color(Color32::from_gray(145)),
        );
        ui.separator();
    }

    /// Рабочая область Fusion: композитинг слоёв поверх V1–V3, проходящий
    /// через предпросмотр и экспорт. Нодовый граф не реализован и не
    /// имитируется: доступны непрозрачность слоя, преобразование и эффекты.
    fn draw_fusion_workspace_ui(
        &mut self,
        ui: &mut egui::Ui,
        index: usize,
        clip_id: u64,
        clip_locked: bool,
    ) {
        let (asset_name, track, has_video) = {
            let clip = &self.clips[index];
            let asset = self.media.iter().find(|asset| asset.id == clip.media_id);
            (
                asset
                    .map(|asset| asset.name())
                    .unwrap_or_else(|| "исходник не найден".to_string()),
                clip.track,
                asset.is_some_and(|asset| asset.has_video),
            )
        };
        ui.label(
            egui::RichText::new(format!(
                "{} · {}",
                asset_name,
                track_label(track, self.video_tracks)
            ))
            .strong(),
        );
        ui.label(
            egui::RichText::new(
                "Слои V1–V3 компонуются в предпросмотре и экспорте. Узловой граф Fusion пока не реализован.",
            )
            .size(11.0)
            .color(theme::TEXT_SECONDARY),
        );
        ui.add_space(6.0);
        egui::CollapsingHeader::new(egui::RichText::new("Прозрачность слоя").strong())
            .default_open(true)
            .show(ui, |ui| {
                let mut opacity = self.clips[index].opacity as f32;
                if ui
                    .add_enabled(
                        has_video && !clip_locked,
                        egui::Slider::new(&mut opacity, 0.0..=1.0).text("Непрозрачность"),
                    )
                    .changed()
                {
                    self.remember_edit_coalesced();
                    self.clips[index].opacity = opacity as f64;
                    self.seek_timeline();
                }
                if has_video {
                    ui.label(
                        egui::RichText::new(format!(
                            "Сейчас: {}%",
                            (self.clips[index].opacity * 100.0).round() as u32
                        ))
                        .size(10.0)
                        .color(theme::TEXT_SECONDARY),
                    );
                    if self.clips[index].opacity < 0.999
                        && ui
                            .add_enabled(!clip_locked, egui::Button::new("Непрозрачность 100%"))
                            .clicked()
                    {
                        self.remember_edit();
                        self.clips[index].opacity = 1.0;
                        self.seek_timeline();
                    }
                } else {
                    ui.label(
                        egui::RichText::new("Непрозрачность действует только для видеоклипов.")
                            .size(10.0)
                            .color(theme::TEXT_SECONDARY),
                    );
                }
            });
        egui::CollapsingHeader::new(egui::RichText::new("Преобразование").strong())
            .default_open(true)
            .show(ui, |ui| {
                self.draw_transform_controls(ui, index, clip_locked);
            });
        egui::CollapsingHeader::new(egui::RichText::new("Эффект").strong())
            .default_open(true)
            .show(ui, |ui| {
                self.draw_effect_controls(ui, index, clip_id, clip_locked);
            });
        ui.add_space(12.0);
        ui.label(
            egui::RichText::new(&self.status)
                .size(10.0)
                .color(Color32::from_gray(150)),
        );
    }

    fn draw_color_workspace_ui(
        &mut self,
        ui: &mut egui::Ui,
        index: usize,
        clip_id: u64,
        clip_locked: bool,
    ) {
        let (asset_name, track) = {
            let clip = &self.clips[index];
            let name = self
                .media
                .iter()
                .find(|asset| asset.id == clip.media_id)
                .map(|asset| asset.name())
                .unwrap_or_else(|| "исходник не найден".to_string());
            (name, clip.track)
        };
        ui.label(
            egui::RichText::new(format!(
                "{} · {}",
                asset_name,
                track_label(track, self.video_tracks)
            ))
            .strong(),
        );
        ui.label(
            egui::RichText::new(
                "Коррекция выбранного клипа. Предпросмотр и экспорт выполняет системный FFmpeg; параметры сохраняются в проекте.",
            )
            .size(11.0)
            .color(theme::TEXT_SECONDARY),
        );
        ui.add_space(6.0);
        draw_frame_scopes(ui, self.timeline_rgba.as_deref());
        ui.add_space(6.0);
        egui::CollapsingHeader::new(egui::RichText::new("Коррекция").strong())
            .default_open(true)
            .show(ui, |ui| {
                self.clip_slider(
                    index,
                    ui,
                    "Яркость",
                    -1.0..=1.0,
                    |clip| clip.brightness,
                    |clip, v| clip.brightness = v,
                );
                self.clip_slider(
                    index,
                    ui,
                    "Контраст",
                    0.0..=3.0,
                    |clip| clip.contrast,
                    |clip, v| clip.contrast = v,
                );
                self.clip_slider(
                    index,
                    ui,
                    "Насыщенность",
                    0.0..=3.0,
                    |clip| clip.saturation,
                    |clip, v| clip.saturation = v,
                );
            });
        egui::CollapsingHeader::new(
            egui::RichText::new("Тонирование · тени, средние тона и света").strong(),
        )
        .default_open(true)
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                let mut lift = self.clips[index].lift;
                if !clip_locked && color_wheel_widget(ui, "Lift", &mut lift) {
                    self.remember_edit_coalesced();
                    self.clips[index].lift = lift;
                    self.seek_timeline();
                }
                let mut gamma = self.clips[index].gamma;
                if !clip_locked && color_wheel_widget(ui, "Gamma", &mut gamma) {
                    self.remember_edit_coalesced();
                    self.clips[index].gamma = gamma;
                    self.seek_timeline();
                }
                let mut gain = self.clips[index].gain;
                if !clip_locked && color_wheel_widget(ui, "Gain", &mut gain) {
                    self.remember_edit_coalesced();
                    self.clips[index].gain = gain;
                    self.seek_timeline();
                }
            });
            ui.label(
                egui::RichText::new(
                    "Колесо задаёт оттенок области; маркер в центре — нейтральный тон.",
                )
                .size(10.0)
                .color(theme::TEXT_SECONDARY),
            );
        });
        egui::CollapsingHeader::new(egui::RichText::new("Эффект").strong())
            .default_open(true)
            .show(ui, |ui| {
                self.draw_effect_controls(ui, index, clip_id, clip_locked);
            });
        ui.separator();
        let neutral = clip_grade_is_neutral(&self.clips[index]);
        if ui
            .add_enabled(
                !clip_locked && !neutral,
                egui::Button::new("Сбросить коррекцию клипа"),
            )
            .clicked()
        {
            self.remember_edit();
            reset_clip_grade(&mut self.clips[index]);
            self.seek_timeline();
        }
        if neutral {
            ui.label(
                egui::RichText::new("Коррекция нейтральна: картинка клипа не изменена.")
                    .size(10.0)
                    .color(theme::TEXT_SECONDARY),
            );
        }
        ui.add_space(12.0);
        ui.label(
            egui::RichText::new(&self.status)
                .size(10.0)
                .color(Color32::from_gray(150)),
        );
    }

    /// Рабочая область Fairlight: настоящий микшер дорожек. Громкость
    /// дорожки и мастер умножаются на громкость клипа в предпросмотре
    /// (ffplay) и экспорте; mute/solo/lock — те же TrackControl, что у
    /// заголовков дорожек таймлайна. Живых метров нет: ffplay не отдаёт
    /// сигнал приложению, фиктивные индикаторы не добавляем.
    fn draw_fairlight_workspace_ui(&mut self, ui: &mut egui::Ui, selected: Option<usize>) {
        ui.label(egui::RichText::new("Микшер дорожек").strong());
        ui.label(
            egui::RichText::new(
                "Громкость дорожек и мастер действуют в предпросмотре и экспорте, сохраняются в проекте и участвуют в отмене.",
            )
            .size(11.0)
            .color(theme::TEXT_SECONDARY),
        );
        ui.add_space(6.0);
        egui::CollapsingHeader::new(egui::RichText::new("Мастер").strong())
            .default_open(true)
            .show(ui, |ui| {
                let mut master = self.master_volume as f32;
                if ui
                    .add(egui::Slider::new(&mut master, 0.0..=2.0).text("Уровень мастера"))
                    .changed()
                {
                    self.remember_edit_coalesced();
                    self.master_volume = master as f64;
                }
                if (self.master_volume - 1.0).abs() > f64::EPSILON
                    && ui.button("Мастер в единицу").clicked()
                {
                    self.remember_edit();
                    self.master_volume = 1.0;
                }
            });
        let total_tracks = self.video_tracks + self.audio_tracks;
        self.tracks =
            media::normalize_track_controls(std::mem::take(&mut self.tracks), total_tracks);
        egui::CollapsingHeader::new(egui::RichText::new("Дорожки").strong())
            .default_open(true)
            .show(ui, |ui| {
                for track in 0..total_tracks {
                    let control = self.tracks[track];
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new(track_label(track, self.video_tracks)).strong(),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let lock_fill = if control.locked {
                                Color32::from_rgb(170, 100, 40)
                            } else {
                                theme::BG_RAISED
                            };
                            if ui
                                .add(egui::Button::new("L").fill(lock_fill))
                                .on_hover_text("Заблокировать/разблокировать правки клипов дорожки")
                                .clicked()
                            {
                                self.remember_edit();
                                self.tracks[track].locked = !self.tracks[track].locked;
                            }
                            let solo_fill = if control.solo {
                                Color32::from_rgb(170, 60, 50)
                            } else {
                                theme::BG_RAISED
                            };
                            if ui
                                .add(egui::Button::new("S").fill(solo_fill))
                                .on_hover_text("Соло дорожки")
                                .clicked()
                            {
                                self.remember_edit();
                                self.tracks[track].solo = !self.tracks[track].solo;
                            }
                            let mute_fill = if control.muted {
                                Color32::from_rgb(170, 60, 50)
                            } else {
                                theme::BG_RAISED
                            };
                            if ui
                                .add(egui::Button::new("M").fill(mute_fill))
                                .on_hover_text("Звук дорожки вкл/выкл (предпросмотр и экспорт)")
                                .clicked()
                            {
                                self.remember_edit();
                                self.tracks[track].muted = !self.tracks[track].muted;
                            }
                        });
                    });
                    let mut volume = control.volume as f32;
                    if ui
                        .add(egui::Slider::new(&mut volume, 0.0..=2.0).text("Громкость"))
                        .changed()
                    {
                        self.remember_edit_coalesced();
                        self.tracks[track].volume = volume as f64;
                    }
                    ui.separator();
                }
            });
        egui::CollapsingHeader::new(egui::RichText::new("Выбранный клип").strong())
            .default_open(true)
            .show(ui, |ui| {
                let Some(index) = selected else {
                    ui.label(
                        egui::RichText::new(
                            "Выберите клип на таймлайне — здесь появятся его громкость и итоговая слышимость.",
                        )
                        .size(10.0)
                        .color(theme::TEXT_SECONDARY),
                    );
                    return;
                };
                self.clip_slider(
                    index,
                    ui,
                    "Громкость клипа",
                    0.0..=2.0,
                    |clip| clip.volume,
                    |clip, v| clip.volume = v,
                );
                let clip = &self.clips[index];
                let track_volume = media::control_for(&self.tracks, clip.track).volume;
                let effective = media::audible_volume(clip, &self.tracks, self.master_volume);
                ui.label(
                    egui::RichText::new(format!(
                        "Итог: клип {:.2} × дорожка {:.2} × мастер {:.2} = {:.2}",
                        clip.volume, track_volume, self.master_volume, effective
                    ))
                    .size(10.0)
                    .color(theme::TEXT_SECONDARY),
                );
            });
        ui.add_space(12.0);
        ui.label(
            egui::RichText::new(&self.status)
                .size(10.0)
                .color(Color32::from_gray(150)),
        );
    }

    /// Рабочая область Deliver: страница экспорта поверх существующего
    /// FFmpeg-пути. Пресеты задают реальные параметры render_mp4 (профиль
    /// кодирования и разрешение); временный файл публикуется только при
    /// успешном рендере. Очередь рендера не имитируется — рендер один.
    fn draw_deliver_workspace_ui(&mut self, ui: &mut egui::Ui) {
        let has_video = self.has_exportable_video();
        ui.label(egui::RichText::new("Экспорт MP4").strong());
        ui.label(
            egui::RichText::new(
                "Рендер выполняет системный FFmpeg в фоне; готовый файл появляется только после успешного завершения.",
            )
            .size(11.0)
            .color(theme::TEXT_SECONDARY),
        );
        ui.add_space(6.0);
        egui::CollapsingHeader::new(egui::RichText::new("Формат").strong())
            .default_open(true)
            .show(ui, |ui| {
                let (out_w, out_h) =
                    export_dimensions(self.export_preset, (self.width, self.height));
                ui.label("Контейнер: MP4 (H.264, AAC)");
                ui.label(format!("Видео: {out_w}×{out_h} · {} FPS", self.fps));
                ui.label("Аудио: AAC · 48 кГц · 192 кбит/с");
                ui.label("Слои: V1 снизу, V2 и V3 поверх; звук — с учётом mute/solo, громкостей дорожек и мастера.");
            });
        egui::CollapsingHeader::new(egui::RichText::new("Параметры").strong())
            .default_open(true)
            .show(ui, |ui| {
                ui.label("Профиль кодирования");
                egui::ComboBox::from_id_salt("render_profile")
                    .selected_text(self.render_profile.label())
                    .width(ui.available_width())
                    .show_ui(ui, |ui| {
                        for profile in [
                            media::RenderProfile::Fast,
                            media::RenderProfile::Balanced,
                            media::RenderProfile::Quality,
                        ] {
                            if ui
                                .selectable_value(
                                    &mut self.render_profile,
                                    profile,
                                    profile.label(),
                                )
                                .clicked()
                            {
                                self.export_platform_preset = 0;
                            }
                        }
                    });
                ui.label(
                    egui::RichText::new(
                        "Быстрый профиль выбран по умолчанию, чтобы меньше загружать систему при экспорте 1080p.",
                    )
                    .size(10.0)
                    .color(theme::TEXT_SECONDARY),
                );
                ui.add_space(6.0);
                ui.label("Платформенный пресет");
                let platform_text = match platform_export_preset(self.export_platform_preset) {
                    Some((name, (w, h), _)) => format!("{name} — {w}×{h}"),
                    None => "Нет (вручную)".to_owned(),
                };
                egui::ComboBox::from_id_salt("export_platform_preset")
                    .selected_text(platform_text)
                    .width(ui.available_width())
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut self.export_platform_preset,
                            0,
                            "Нет (вручную)",
                        );
                        for (index, (name, dims, profile)) in
                            PLATFORM_EXPORT_PRESETS.iter().enumerate()
                        {
                            let label = format!("{name} — {}×{}", dims.0, dims.1);
                            if ui
                                .selectable_value(
                                    &mut self.export_platform_preset,
                                    index + 1,
                                    label,
                                )
                                .clicked()
                            {
                                self.export_preset = Some(*dims);
                                self.render_profile = *profile;
                            }
                        }
                    });
                ui.label(
                    egui::RichText::new(
                        "Пресет задаёт разрешение и профиль кодирования. Контейнер всегда MP4 (H.264 + AAC 192 кбит/с).",
                    )
                    .size(10.0)
                    .color(theme::TEXT_SECONDARY),
                );
                ui.add_space(6.0);
                if !self.vaapi_probe_started {
                    self.vaapi_probe_started = true;
                    let slot = self.vaapi_probe.clone();
                    let repaint = self.repaint_context.clone();
                    thread::spawn(move || {
                        let available = media::vaapi_encode_available();
                        if let Ok(mut value) = slot.lock() {
                            *value = Some(available);
                        }
                        wake_gui(&repaint);
                    });
                }
                let vaapi_state = self
                    .vaapi_probe
                    .lock()
                    .map(|value| *value)
                    .unwrap_or(None);
                let _ = ui.add_enabled(
                    vaapi_state == Some(true),
                    egui::Checkbox::new(
                        &mut self.use_vaapi,
                        "Аппаратное кодирование VA-API (h264_vaapi)",
                    ),
                );
                match vaapi_state {
                    Some(true) => {
                        ui.label(
                            egui::RichText::new(
                                "Доступно: найден рендер-узел /dev/dri и энкодер h264_vaapi в FFmpeg. Вместо CRF используется постоянный QP по профилю кодирования.",
                            )
                            .size(10.0)
                            .color(theme::TEXT_SECONDARY),
                        );
                    }
                    Some(false) => {
                        ui.label(
                            egui::RichText::new(
                                "Недоступно: нет доступного рендер-узла /dev/dri или энкодера h264_vaapi в системном FFmpeg — экспорт останется программным.",
                            )
                            .size(10.0)
                            .color(theme::TEXT_SECONDARY),
                        );
                    }
                    None => {
                        ui.ctx().request_repaint();
                        ui.label("Проверка доступности VA-API…");
                    }
                }
                ui.add_space(6.0);
                ui.label("Разрешение вывода");
                let preset_text = match self.export_preset {
                    None => format!("Проектное ({}×{})", self.width, self.height),
                    Some((w, h)) => format!("{w}×{h}"),
                };
                egui::ComboBox::from_id_salt("export_preset")
                    .selected_text(preset_text)
                    .width(ui.available_width())
                    .show_ui(ui, |ui| {
                        if ui
                            .selectable_value(
                                &mut self.export_preset,
                                None,
                                format!("Проектное ({}×{})", self.width, self.height),
                            )
                            .clicked()
                        {
                            self.export_platform_preset = 0;
                        }
                        for preset in [(1920, 1080), (1280, 720), (854, 480)] {
                            if ui
                                .selectable_value(
                                    &mut self.export_preset,
                                    Some(preset),
                                    format!("{}×{}", preset.0, preset.1),
                                )
                                .clicked()
                            {
                                self.export_platform_preset = 0;
                            }
                        }
                    });
                ui.label(
                    egui::RichText::new(
                        "Кадр масштабируется в выбранное разрешение; при несовпадении сторон добавляются чёрные поля.",
                    )
                    .size(10.0)
                    .color(theme::TEXT_SECONDARY),
                );
            });
        egui::CollapsingHeader::new(egui::RichText::new("Рендер").strong())
            .default_open(true)
            .show(ui, |ui| {
                if ui
                    .add_enabled(
                        !self.loudness_measuring,
                        egui::Button::new("Измерить громкость таймлайна"),
                    )
                    .clicked()
                {
                    self.loudness_measuring = true;
                    let clips = self.clips.clone();
                    let assets = self.media.clone();
                    let tracks = self.tracks.clone();
                    let video_tracks = self.video_tracks;
                    let audio_tracks = self.audio_tracks;
                    let master_volume = self.master_volume;
                    let tx = self.events_tx.clone();
                    let repaint = self.repaint_context.clone();
                    self.status = "Замер громкости таймлайна…".into();
                    thread::spawn(move || {
                        let result = media::measure_timeline_loudness(
                            &clips,
                            &assets,
                            video_tracks,
                            audio_tracks,
                            &tracks,
                            master_volume,
                        );
                        let _ = tx.send(AppEvent::LoudnessMeasured(result));
                        wake_gui(&repaint);
                    });
                }
                if self.loudness_measuring {
                    ui.label("Выполняется офлайн-замер ffmpeg loudnorm…");
                }
                if let Some(report) = &self.loudness_report {
                    ui.label(format!(
                        "Интегрированная громкость: {:.1} LUFS · истинный пик {:.1} dBTP · LRA {:.1} LU",
                        report.integrated_lufs, report.true_peak_dbtp, report.lra_lu
                    ));
                }
                ui.label(
                    egui::RichText::new(
                        "Замер офлайн, по аудиомиксу таймлайна с учётом mute/solo, громкостей дорожек и мастера. Живого индикатора уровня в реальном времени нет.",
                    )
                    .size(10.0)
                    .color(theme::TEXT_SECONDARY),
                );
                ui.add_space(6.0);
                if ui
                    .add_enabled(
                        !self.exporting
                            && !self.export_choosing
                            && self.pending_export_path.is_none()
                            && has_video,
                        egui::Button::new("Выбрать файл и начать рендер"),
                    )
                    .clicked()
                {
                    self.export_choose_for_queue = false;
                    self.choose_export();
                }
                if ui
                    .add_enabled(
                        !self.export_choosing && self.pending_export_path.is_none() && has_video,
                        egui::Button::new("Добавить в очередь экспорта"),
                    )
                    .clicked()
                {
                    self.export_choose_for_queue = true;
                    self.choose_export();
                }
                if self.export_choosing {
                    ui.label("Выберите место сохранения в диалоге…");
                }
                if self.exporting {
                    ui.ctx().request_repaint();
                    let fraction = self
                        .export_progress
                        .lock()
                        .map(|progress| *progress)
                        .unwrap_or(0.0);
                    if fraction > 0.001 {
                        ui.label(
                            egui::RichText::new(format!("Рендер: {:.0}%", fraction * 100.0))
                                .strong(),
                        );
                        ui.add(
                            egui::ProgressBar::new(fraction.clamp(0.0, 1.0) as f32)
                                .desired_width(ui.available_width()),
                        );
                    } else {
                        ui.label(
                            "Рендер начался, прогресс появится после первых обработанных кадров…",
                        );
                    }
                    if let Some(started) = self.export_started_at {
                        ui.label(format!(
                            "Прошло: {}",
                            format_export_elapsed(started.elapsed().as_secs_f64())
                        ));
                    }
                    if ui.button("Отменить экспорт").clicked() {
                        self.export_cancel.store(true, Ordering::Release);
                        self.status =
                            "Останавливаем экспорт и удаляем только временный файл…".into();
                    }
                }
                if !has_video {
                    ui.label("Добавьте доступный видеоклип на дорожку V1–V3.");
                }
            });
        if !self.export_queue.is_empty() {
            egui::CollapsingHeader::new(egui::RichText::new("Очередь экспорта").strong())
                .default_open(true)
                .show(ui, |ui| {
                    let items: Vec<(usize, String, String, ExportJobStatus)> = self
                        .export_queue
                        .iter()
                        .enumerate()
                        .map(|(index, item)| {
                            let name = item
                                .path
                                .file_name()
                                .map(|name| name.to_string_lossy().into_owned())
                                .unwrap_or_else(|| item.path.display().to_string());
                            (index, name, item.label.clone(), item.status.clone())
                        })
                        .collect();
                    let rendering_fraction = if self.exporting {
                        self.export_progress
                            .lock()
                            .map(|progress| *progress)
                            .unwrap_or(0.0)
                    } else {
                        0.0
                    };
                    for (index, name, label, status) in items {
                        let status_text = match &status {
                            ExportJobStatus::Pending => "ожидает".to_owned(),
                            ExportJobStatus::Rendering => {
                                format!("рендерится ({:.0}%)", rendering_fraction * 100.0)
                            }
                            ExportJobStatus::Done => "готов".to_owned(),
                            ExportJobStatus::Canceled => "отменён".to_owned(),
                            ExportJobStatus::Failed(error) => format!("ошибка: {error}"),
                        };
                        ui.horizontal(|ui| {
                            ui.label(format!("{status_text} · {name} · {label}"));
                            if status == ExportJobStatus::Pending && ui.button("Убрать").clicked()
                            {
                                self.export_queue.remove(index);
                                self.status = format!("Задание убрано из очереди: {name}");
                            }
                        });
                    }
                    let has_finished = self.export_queue.iter().any(|item| {
                        !matches!(
                            item.status,
                            ExportJobStatus::Pending | ExportJobStatus::Rendering
                        )
                    });
                    if has_finished && ui.button("Очистить завершённые").clicked()
                    {
                        self.export_queue.retain(|item| {
                            matches!(
                                item.status,
                                ExportJobStatus::Pending | ExportJobStatus::Rendering
                            )
                        });
                    }
                });
        }
        egui::CollapsingHeader::new(egui::RichText::new("Результат").strong())
            .default_open(true)
            .show(ui, |ui| {
                if let Some(path) = self.last_export_path.clone().filter(|p| p.is_file()) {
                    ui.label(format!("Готовый файл: {}", path.display()));
                    let bytes = std::fs::metadata(&path).map(|meta| meta.len()).unwrap_or(0);
                    ui.label(format!("Размер: {:.1} МБ", bytes as f64 / 1_000_000.0));
                    ui.horizontal(|ui| {
                        if ui.button("Открыть файл").clicked() {
                            if let Err(error) = Command::new("xdg-open").arg(&path).spawn() {
                                self.status = format!("Не удалось открыть экспорт: {error}");
                            }
                        }
                        if ui.button("Показать в папке").clicked() {
                            reveal_in_file_manager(&path);
                        }
                    });
                } else {
                    ui.label(
                        egui::RichText::new(
                            "Готового экспорта в этой сессии пока нет. Существующий файл на диске рендер не перезаписывает до успешного завершения.",
                        )
                        .size(10.0)
                        .color(theme::TEXT_SECONDARY),
                    );
                }
            });
        ui.add_space(12.0);
        ui.label(
            egui::RichText::new(&self.status)
                .size(10.0)
                .color(Color32::from_gray(150)),
        );
    }

    /// Рабочая область Photo: импорт, просмотр и управление статичными
    /// изображениями проекта. Исходные файлы не изменяются; фото ставится
    /// на таймлайн клипом и далее правится преобразованием, цветом и
    /// эффектами как обычный видеоклип (Edit/Fusion/Color).
    fn draw_photo_workspace_ui(&mut self, ui: &mut egui::Ui) {
        ui.label(egui::RichText::new("Фотоматериалы").strong());
        ui.label(
            egui::RichText::new(
                "Импорт и просмотр изображений. На таймлайне фото становится клипом на 5 секунд; исходный файл не изменяется.",
            )
            .size(11.0)
            .color(theme::TEXT_SECONDARY),
        );
        ui.add_space(6.0);
        if ui.button("Импорт фото…").clicked() {
            self.choose_photo_files();
        }
        ui.add_space(6.0);
        let images: Vec<u64> = self
            .media
            .iter()
            .filter(|asset| asset.is_image)
            .map(|asset| asset.id)
            .collect();
        if images.is_empty() {
            ui.label("В проекте пока нет изображений.");
            ui.label(
                egui::RichText::new(
                    "Их можно также импортировать из медиатеки слева или из папки — фильтр файлов включает изображения.",
                )
                .size(10.0)
                .color(theme::TEXT_SECONDARY),
            );
        } else {
            egui::ScrollArea::vertical()
                .max_height(240.0)
                .show(ui, |ui| {
                    for id in &images {
                        let (name, dims, selected) = {
                            let asset = self.media.iter().find(|asset| asset.id == *id).unwrap();
                            (
                                asset.name(),
                                format!("{}×{}", asset.width, asset.height),
                                self.photo_asset_id == Some(*id),
                            )
                        };
                        ui.horizontal(|ui| {
                            let label = if selected {
                                format!("● {name}")
                            } else {
                                name
                            };
                            ui.label(egui::RichText::new(label).strong().size(12.0));
                            ui.label(
                                egui::RichText::new(dims)
                                    .size(11.0)
                                    .color(theme::TEXT_SECONDARY),
                            );
                        });
                        ui.horizontal(|ui| {
                            if ui.button("Просмотр").clicked() {
                                self.photo_asset_id = Some(*id);
                                self.selected_media = Some(*id);
                            }
                            if ui.button("На таймлайн").clicked() {
                                self.add_media_to_v1_end(*id);
                            }
                            if ui.button("Убрать из проекта").clicked() {
                                self.remove_media_from_project(*id);
                                self.status =
                                    "Изображение убрано из проекта; файл на диске не затронут."
                                        .into();
                            }
                        });
                        ui.separator();
                    }
                });
            if let Some(id) = self.photo_asset_id {
                let info = self
                    .media
                    .iter()
                    .find(|asset| asset.id == id)
                    .map(|asset| (asset.name(), asset.path.display().to_string()));
                if let Some((name, path)) = info {
                    ui.add_space(6.0);
                    ui.label(egui::RichText::new("Выбрано для просмотра").strong());
                    ui.label(name);
                    ui.label(
                        egui::RichText::new(format!(
                            "{path}\nПравки на таймлайне (масштаб, поворот, цвет) не меняют исходный файл."
                        ))
                        .size(10.0)
                        .color(theme::TEXT_SECONDARY),
                    );
                }
            }
        }
        ui.add_space(12.0);
        ui.label(
            egui::RichText::new(&self.status)
                .size(10.0)
                .color(Color32::from_gray(150)),
        );
    }

    /// Центральная область Photo: настоящее декодированное изображение
    /// (FFmpeg, до 1280x720) выбранного фотоматериала, без изменения файла.
    fn draw_photo_viewer_ui(&mut self, ui: &mut egui::Ui) {
        let Some(asset) = self.photo_asset_id.and_then(|id| {
            self.media
                .iter()
                .find(|asset| asset.id == id && asset.is_image)
                .cloned()
        }) else {
            ui.vertical_centered(|ui| {
                ui.add_space((ui.available_height() * 0.3).max(20.0));
                ui.label(
                    egui::RichText::new(icons::FOLDER)
                        .size(38.0)
                        .color(Color32::from_rgb(91, 189, 163)),
                );
                ui.heading("Фотоматериалы");
                ui.label(
                    "Выберите изображение в панели Photo справа или импортируйте новое кнопкой «Импорт фото…».",
                );
            });
            return;
        };
        if self.photo_decoded_id != Some(asset.id) {
            self.photo_decoded_id = Some(asset.id);
            self.photo_texture = None;
            self.photo_size = (0, 0);
            self.photo_error = None;
            match media::decode_still_image(&asset.path, asset.width, asset.height) {
                Ok((rgba, w, h)) => {
                    let image =
                        egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba);
                    self.photo_texture = Some(ui.ctx().load_texture(
                        "photo-frame",
                        image,
                        egui::TextureOptions::LINEAR,
                    ));
                    self.photo_size = (w, h);
                }
                Err(error) => self.photo_error = Some(error),
            }
        }
        ui.label(egui::RichText::new(asset.name()).strong());
        let bytes = std::fs::metadata(&asset.path)
            .map(|meta| meta.len())
            .unwrap_or(0);
        ui.label(format!(
            "{}×{} · {:.1} МБ",
            asset.width,
            asset.height,
            bytes as f64 / 1_000_000.0
        ));
        if let Some(error) = &self.photo_error {
            ui.colored_label(
                theme::ERROR,
                format!("Не удалось декодировать изображение: {error}"),
            );
            return;
        }
        if let Some(texture) = &self.photo_texture {
            let (w, h) = self.photo_size;
            if w > 0 && h > 0 {
                let aspect = w as f32 / h as f32;
                let rect = contain_rect(ui.available_rect_before_wrap(), aspect);
                ui.painter().image(
                    texture.id(),
                    rect,
                    egui::Rect::from_min_max(egui::Pos2::ZERO, egui::Pos2::new(1.0, 1.0)),
                    Color32::WHITE,
                );
            }
        } else {
            ui.label("Декодирование изображения…");
        }
    }

    fn draw_inspector_ui(&mut self, ui: &mut egui::Ui) {
        let title = match self.workspace {
            Workspace::Fusion => "Fusion · Слои и эффекты",
            Workspace::Color => "Color · Грейд",
            Workspace::Fairlight => "Fairlight · Микшер",
            Workspace::Deliver => "Deliver · Экспорт",
            Workspace::Photo => "Photo · Изображения",
            _ => "Инспектор",
        };
        ui.heading(title);
        ui.separator();
        if self.workspace == Workspace::Photo {
            self.draw_photo_workspace_ui(ui);
            return;
        }
        if self.workspace == Workspace::Deliver {
            self.draw_deliver_workspace_ui(ui);
            return;
        }
        if self.workspace == Workspace::Fairlight {
            let selected_index = self
                .selected_clip
                .and_then(|id| self.clips.iter().position(|clip| clip.id == id));
            self.draw_fairlight_workspace_ui(ui, selected_index);
            return;
        }
        let Some(clip_id) = self.selected_clip else {
            ui.label("Выберите клип на таймлайне.");
            return;
        };
        let Some(index) = self.clips.iter().position(|clip| clip.id == clip_id) else {
            return;
        };
        let clip_locked = self.track_locked(self.clips[index].track);
        if clip_locked {
            ui.colored_label(
                Color32::from_rgb(224, 183, 93),
                format!(
                    "Дорожка {} заблокирована — правки клипа отключены.",
                    track_label(self.clips[index].track, self.video_tracks)
                ),
            );
        }
        let asset = self
            .media
            .iter()
            .find(|asset| asset.id == self.clips[index].media_id)
            .cloned();
        if let Some(asset) = asset {
            ui.label(egui::RichText::new(asset.name()).strong());
            ui.label(format!("Длительность источника: {:.2} сек", asset.duration));
            if asset.has_video {
                ui.separator();
                ui.label("Прокси (предпросмотр)");
                let proxy_path = media::proxy_path(&asset.path);
                let proxy_exists = proxy_path.is_file();
                ui.label(if proxy_exists {
                    format!("Готовый прокси в кэше: {}", proxy_path.display())
                } else {
                    "Прокси нет — предпросмотр использует оригинал".to_string()
                });
                let mut use_proxies = self.use_proxies;
                if ui
                    .checkbox(&mut use_proxies, "Использовать прокси, если есть")
                    .changed()
                {
                    self.use_proxies = use_proxies;
                    self.project_dirty = true;
                    self.seek_timeline();
                }
                let generating_this =
                    self.proxy_media_id == Some(asset.id) && self.proxy_worker.is_some();
                if generating_this {
                    let fraction = self
                        .proxy_progress
                        .lock()
                        .map(|progress| *progress)
                        .unwrap_or(0.0);
                    ui.label(format!("Генерация прокси: {:.0}%", fraction * 100.0));
                    ui.add(
                        egui::ProgressBar::new(fraction.clamp(0.0, 1.0) as f32)
                            .desired_width(180.0),
                    );
                    if ui.button("Отменить генерацию прокси").clicked() {
                        self.proxy_cancel.store(true, Ordering::Release);
                        self.status =
                            "Останавливаем генерацию прокси; временный файл будет удалён.".into();
                    }
                } else if ui
                    .button(if proxy_exists {
                        "Пересоздать прокси"
                    } else {
                        "Создать прокси (854px, в кэш)"
                    })
                    .clicked()
                {
                    self.start_proxy_generation(asset.id, proxy_exists);
                }
            }
        }
        if self.workspace == Workspace::Color {
            self.draw_color_workspace_ui(ui, index, clip_id, clip_locked);
            return;
        }
        if self.workspace == Workspace::Fusion {
            self.draw_fusion_workspace_ui(ui, index, clip_id, clip_locked);
            return;
        }
        ui.separator();
        ui.label("Преобразование");
        self.draw_transform_controls(ui, index, clip_locked);
        ui.separator();
        ui.label("Эффекты клипа");
        self.draw_effect_controls(ui, index, clip_id, clip_locked);
        let source_duration = self
            .media
            .iter()
            .find(|asset| asset.id == self.clips[index].media_id)
            .map(|asset| asset.duration)
            .unwrap_or_else(|| {
                let clip = &self.clips[index];
                clip.source_in + clip.duration.max(0.0) * clip_speed_or_one(clip.speed)
            });
        let mut start = self.clips[index].source_in as f32;
        if ui
            .add_enabled(
                !clip_locked,
                egui::Slider::new(&mut start, 0.0..=(source_duration - 0.05).max(0.0) as f32)
                    .text("Начало источника"),
            )
            .changed()
        {
            let clip_id = self.clips[index].id;
            match self.apply_clip_source_start(clip_id, start as f64) {
                Ok(()) => self.seek_timeline(),
                Err(error) => self.status = error,
            }
        }
        ui.label(format!("Позиция: {:.2} сек", self.clips[index].start));
        ui.label(format!("Длина: {:.2} сек", self.clips[index].duration));
        let mut speed = self.clips[index].speed as f32;
        if ui
            .add_enabled(
                !clip_locked,
                egui::Slider::new(&mut speed, 0.25..=4.0).text("Скорость"),
            )
            .changed()
        {
            let clip_id = self.clips[index].id;
            match self.apply_clip_speed(clip_id, speed as f64, true) {
                Ok(()) => self.seek_timeline(),
                Err(error) => self.status = error,
            }
        }
        ui.separator();
        ui.label("Текстовый титр");
        let mut title = self.clips[index].title.clone();
        if ui
            .add_enabled(!clip_locked, egui::TextEdit::singleline(&mut title))
            .changed()
        {
            self.remember_edit_coalesced();
            self.clips[index].title = title;
            self.seek_timeline();
        }
        let mut title_size = self.clips[index].title_size as f32;
        if ui
            .add_enabled(
                !clip_locked,
                egui::Slider::new(&mut title_size, 16.0..=120.0).text("Размер титра"),
            )
            .changed()
        {
            self.remember_edit_coalesced();
            self.clips[index].title_size = title_size as u32;
            self.seek_timeline();
        }
        if linked_counterpart(&self.clips, &self.clips[index], self.video_tracks).is_some() {
            ui.separator();
            ui.label(format!("{} Связанная пара видео/аудио: перемещение, триммы, разрезание, удаление и скорость применяются к обоим клипам.", icons::LINK));
            if ui
                .button(format!("{} Разорвать связь", icons::LINK_BREAK))
                .clicked()
            {
                self.unlink_clip(clip_id);
            }
            if ui
                .button(format!(
                    "{} Убрать аудио (видео останется без звука)",
                    icons::SPEAKER_X
                ))
                .clicked()
            {
                self.remove_clip_audio(clip_id);
            }
        }
        ui.add_space(12.0);
        ui.label(
            egui::RichText::new(&self.status)
                .size(10.0)
                .color(Color32::from_gray(150)),
        );
    }

    fn clip_slider<F, G>(
        &mut self,
        index: usize,
        ui: &mut egui::Ui,
        label: &str,
        range: std::ops::RangeInclusive<f32>,
        get: F,
        set: G,
    ) where
        F: Fn(&Clip) -> f64,
        G: Fn(&mut Clip, f64),
    {
        let mut value = get(&self.clips[index]) as f32;
        let locked = self
            .clips
            .get(index)
            .is_some_and(|clip| self.track_locked(clip.track));
        if ui
            .add_enabled(!locked, egui::Slider::new(&mut value, range).text(label))
            .changed()
        {
            self.remember_edit_coalesced();
            set(&mut self.clips[index], value as f64);
            self.seek_timeline();
        }
    }

    fn draw_viewer_panel_ui(&mut self, ui: &mut egui::Ui) {
        if self.workspace == Workspace::Photo {
            self.draw_photo_viewer_ui(ui);
            return;
        }
        if self.workspace == Workspace::Media {
            ui.colored_label(
                Color32::from_rgb(224, 183, 93),
                "Media: материалы слева, просмотр источника — этот монитор. Двойной клик по карточке добавляет клип на таймлайн.",
            );
        }
        if self.workspace == Workspace::Cut {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("Cut · быстрая сборка").strong());
                let can_assemble = self.selected_media.is_some_and(|id| {
                    self.media
                        .iter()
                        .any(|asset| asset.id == id && asset.has_video && asset.path.is_file())
                });
                if ui
                    .add_enabled(
                        can_assemble,
                        egui::Button::new("Добавить выбранное в конец V1"),
                    )
                    .clicked()
                {
                    if let Some(id) = self.selected_media {
                        self.add_media_to_v1_end(id);
                    }
                }
                ui.label(
                    egui::RichText::new(
                        "Вставляется выбранный материал с его диапазоном In–Out источника.",
                    )
                    .size(11.0)
                    .color(theme::TEXT_SECONDARY),
                );
            });
        }
        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new(format!(
                    "{} · {} клипов",
                    self.project_name,
                    self.clips.len()
                ))
                .strong(),
            );
            ui.separator();
            let transport = |ui: &mut egui::Ui, label: &str, hint: &str, width: f32| {
                ui.add_sized([width, 34.0], egui::Button::new(label))
                    .on_hover_text(hint)
            };
            if transport(ui, icons::SKIP_BACK, "Перейти в начало", 42.0).clicked() {
                self.stop_playback();
                self.playhead = 0.0;
                self.timeline_offset = 0.0;
                self.project_dirty = true;
                self.seek_timeline();
            }
            if transport(ui, "−1 кадр", "На один кадр назад", 62.0).clicked() {
                self.stop_playback();
                self.playhead = (self.playhead - 1.0 / self.fps.max(1) as f64).max(0.0);
                self.project_dirty = true;
                self.seek_timeline();
            }
            let play_label = if self.playing {
                icons::PAUSE
            } else {
                icons::PLAY
            };
            if transport(
                ui,
                play_label,
                if self.playing {
                    "Пауза монтажа"
                } else {
                    "Воспроизвести монтаж"
                },
                42.0,
            )
            .clicked()
            {
                self.toggle_playback();
            }
            if transport(ui, "+1 кадр", "На один кадр вперёд", 62.0).clicked() {
                self.stop_playback();
                self.playhead += 1.0 / self.fps.max(1) as f64;
                self.project_dirty = true;
                self.seek_timeline();
            }
            if transport(ui, icons::SKIP_FORWARD, "Перейти в конец таймлайна", 42.0).clicked()
            {
                self.stop_playback();
                self.playhead = self.timeline_duration();
                self.project_dirty = true;
                self.seek_timeline();
            }
            let loop_button = ui
                .add_sized(
                    [42.0, 34.0],
                    egui::Button::new(icons::REPEAT).fill(if self.loop_playback {
                        theme::ACCENT
                    } else {
                        Color32::TRANSPARENT
                    }),
                )
                .on_hover_text("Зацикленное воспроизведение монтажа");
            if loop_button.clicked() {
                self.loop_playback = !self.loop_playback;
            }
            let timecode_response = ui.add(
                egui::TextEdit::singleline(&mut self.viewer_timecode_text)
                    .desired_width(112.0)
                    .font(egui::FontId::monospace(13.0)),
            );
            if !timecode_response.has_focus() {
                self.viewer_timecode_text = format_timecode(self.playhead, self.fps);
            } else if timecode_response.lost_focus()
                && ui.input(|input| input.key_pressed(egui::Key::Enter))
            {
                match parse_timecode_input(
                    &self.viewer_timecode_text,
                    self.fps,
                    self.playhead,
                    self.timeline_duration(),
                ) {
                    Some(target) => {
                        self.stop_playback();
                        self.playhead = target;
                        self.project_dirty = true;
                        self.seek_timeline();
                    }
                    None => {
                        self.status = "Время: HH:MM:SS:FF, кадры числом или +N/-N кадров.".into();
                    }
                }
            }
            ui.label(
                egui::RichText::new(format!(
                    "/ {}",
                    format_timecode(self.timeline_duration(), self.fps)
                ))
                .monospace()
                .strong(),
            )
            .on_hover_text("Длительность монтажа");
        });
        ui.separator();

        let source_media = self
            .selected_media
            .and_then(|id| self.media.iter().find(|asset| asset.id == id))
            .cloned();
        ui.horizontal_wrapped(|ui| {
            if ui
                .selectable_label(
                    self.active_preview == PreviewTarget::Timeline,
                    "Program · Монтаж",
                )
                .on_hover_text("Показать смонтированный таймлайн (Program)")
                .clicked()
                && self.active_preview != PreviewTarget::Timeline
            {
                if self.editor_settings.single_viewer {
                    self.stop_source_playback();
                }
                self.active_preview = PreviewTarget::Timeline;
                self.seek_timeline();
            }
            if ui
                .selectable_label(
                    self.active_preview == PreviewTarget::Source,
                    "Source · Источник",
                )
                .on_hover_text("Показать выбранный исходник (Source) с его In/Out")
                .clicked()
                && self.active_preview != PreviewTarget::Source
            {
                if self.editor_settings.single_viewer {
                    self.stop_playback();
                }
                self.active_preview = PreviewTarget::Source;
                if let Some(asset) = source_media.as_ref().filter(|asset| asset.has_video) {
                    self.request_frame(
                        PreviewTarget::Source,
                        asset.path.clone(),
                        self.source_playhead,
                        None,
                    );
                }
            }
            if self.active_preview == PreviewTarget::Source {
                ui.separator();
                if let Some(asset) = source_media.as_ref() {
                    let play_button = if self.source_playing {
                        icons::PAUSE
                    } else {
                        icons::PLAY
                    };
                    if ui
                        .add_sized([34.0, 28.0], egui::Button::new(play_button))
                        .on_hover_text(if self.source_playing {
                            "Остановить предпросмотр источника"
                        } else {
                            "Воспроизвести источник"
                        })
                        .clicked()
                    {
                        if self.source_playing {
                            self.stop_source_playback();
                        } else if asset.has_audio || asset.has_video {
                            self.play_source_media(
                                asset.clone(),
                                self.source_playhead,
                                (self.source_out - self.source_playhead).max(0.1),
                            );
                        }
                    }
                    let source_loop_button = ui
                        .add_sized(
                            [34.0, 28.0],
                            egui::Button::new(icons::REPEAT).fill(if self.loop_source {
                                theme::ACCENT
                            } else {
                                Color32::TRANSPARENT
                            }),
                        )
                        .on_hover_text("Зацикленное воспроизведение источника (In–Out)");
                    if source_loop_button.clicked() {
                        self.loop_source = !self.loop_source;
                    }
                    let mut at = self.source_playhead.clamp(0.0, asset.duration);
                    let slider_width = (ui.available_width() - 310.0).max(80.0);
                    if ui
                        .add_sized(
                            [slider_width, 24.0],
                            egui::Slider::new(&mut at, 0.0..=asset.duration).show_value(false),
                        )
                        .changed()
                    {
                        self.stop_source_playback();
                        self.source_playhead = at;
                        if asset.has_video {
                            self.request_frame(PreviewTarget::Source, asset.path.clone(), at, None);
                        }
                    }
                    let source_timecode_response = ui.add(
                        egui::TextEdit::singleline(&mut self.source_timecode_text)
                            .desired_width(86.0)
                            .font(egui::FontId::monospace(13.0)),
                    );
                    if !source_timecode_response.has_focus() {
                        self.source_timecode_text = format_duration(self.source_playhead);
                    } else if source_timecode_response.lost_focus()
                        && ui.input(|input| input.key_pressed(egui::Key::Enter))
                    {
                        match parse_timecode_input(
                            &self.source_timecode_text,
                            self.fps,
                            self.source_playhead,
                            asset.duration,
                        ) {
                            Some(target) => {
                                let was_playing = self.source_playing;
                                self.stop_source_playback();
                                self.source_playhead = target;
                                if was_playing {
                                    let asset = asset.clone();
                                    let span = self.source_out - target;
                                    self.play_source_media(asset, target, span.max(0.1));
                                } else if asset.has_video {
                                    self.request_frame(
                                        PreviewTarget::Source,
                                        asset.path.clone(),
                                        target,
                                        None,
                                    );
                                }
                            }
                            None => {
                                self.status = "Неверный формат времени источника.".into();
                            }
                        }
                    }
                    ui.label(format!("/ {}", format_duration(asset.duration)));
                    if ui
                        .small_button("In")
                        .on_hover_text("Установить начало выделения на текущем кадре")
                        .clicked()
                    {
                        self.source_in = self.source_playhead;
                    }
                    if ui
                        .small_button("Out")
                        .on_hover_text("Установить конец выделения на текущем кадре")
                        .clicked()
                    {
                        self.source_out = self
                            .source_playhead
                            .max(self.source_in + 0.05)
                            .min(asset.duration);
                    }
                    if ui
                        .small_button("Сброс In/Out")
                        .on_hover_text("Выбрать весь источник")
                        .clicked()
                    {
                        self.source_in = 0.0;
                        self.source_out = asset.duration;
                    }
                    if ui
                        .small_button("+ Вставить")
                        .on_hover_text("Вставить выбранный диапазон на таймлайн")
                        .clicked()
                    {
                        self.add_media_to_timeline(
                            asset.id,
                            if asset.has_video {
                                0
                            } else {
                                self.video_tracks
                            },
                            self.playhead,
                        );
                    }
                } else {
                    ui.label("Выберите файл в медиатеке для просмотра.");
                }
            } else {
                ui.separator();
                ui.label(
                    egui::RichText::new(format!(
                        "Курсор монтажа: {}",
                        format_timecode(self.playhead, self.fps)
                    ))
                    .color(Color32::from_gray(170)),
                );
            }
        });
        let active_video_clips: Vec<&Clip> = self
            .clips
            .iter()
            .filter(|clip| {
                clip.track < self.video_tracks
                    && self.playhead >= clip.start
                    && self.playhead < clip.end()
                    && media::video_track_visible(&self.tracks, clip.track, self.video_tracks)
            })
            .collect();
        let active_video_hidden = self.clips.iter().any(|clip| {
            clip.track < self.video_tracks
                && self.playhead >= clip.start
                && self.playhead < clip.end()
                && !media::video_track_visible(&self.tracks, clip.track, self.video_tracks)
        });
        let active_video_online = active_video_clips.iter().any(|clip| {
            self.media
                .iter()
                .find(|asset| asset.id == clip.media_id)
                .is_some_and(|asset| asset.has_video && asset.path.is_file())
        });
        let active_audio = self.clips.iter().any(|clip| {
            clip.track >= self.video_tracks
                && self.playhead >= clip.start
                && self.playhead < clip.end()
        });
        let timeline_has_video = self.clips.iter().any(|clip| clip.track < self.video_tracks);
        let timeline_hint = if active_video_online {
            "Загрузка кадра монтажа…"
        } else if !active_video_clips.is_empty()
            && active_video_clips
                .iter()
                .any(|clip| self.media.iter().all(|asset| asset.id != clip.media_id))
        {
            "Исходник клипа не найден в проекте — перепривяжите медиа"
        } else if !active_video_clips.is_empty()
            && active_video_clips.iter().any(|clip| {
                self.media
                    .iter()
                    .find(|asset| asset.id == clip.media_id)
                    .is_some_and(|asset| !asset.path.is_file())
            })
        {
            "Файл исходника недоступен — перепривяжите медиа или проверьте диск"
        } else if !active_video_clips.is_empty()
            && active_video_clips.iter().all(|clip| {
                self.media
                    .iter()
                    .find(|asset| asset.id == clip.media_id)
                    .is_some_and(|asset| !asset.has_video)
            })
        {
            "В активном клипе нет видеодорожки"
        } else if !active_video_clips.is_empty() {
            "Видеоклип выбран; ожидание кадра или ошибка декодирования"
        } else if active_video_hidden {
            "Видеоклип под курсором есть, но его дорожка скрыта или не в соло — включите глаз в заголовке дорожки"
        } else if active_audio {
            "На этой позиции есть аудио, но нет видеоклипа"
        } else if timeline_has_video {
            "Пустой участок (gap): на этой позиции нет видеоклипа"
        } else {
            "Добавьте видеоклип на таймлайн"
        };
        let source_hint: String = self
            .source_preview_error
            .as_deref()
            .unwrap_or_else(|| {
                if source_media
                    .as_ref()
                    .is_some_and(|asset| !asset.path.is_file())
                {
                    "Файл источника недоступен — перепривяжите медиа"
                } else if source_media.as_ref().is_some_and(|asset| !asset.has_video) {
                    "Выбран аудиофайл — у него нет видеокадра"
                } else if source_media.is_some() {
                    "Загрузка кадра источника…"
                } else {
                    "Выберите видео в медиатеке слева"
                }
            })
            .to_owned();
        let timeline_hint: String = self
            .timeline_preview_error
            .as_deref()
            .unwrap_or(timeline_hint)
            .to_owned();
        // Чёрный кадр в Program не должен маскироваться под норму:
        // - в gap устаревший чёрный кадр (например, после паузы посреди
        //   пустого участка) сбрасываем, чтобы показалась подсказка выше;
        // - при активных видеоклипах под курсором — предупреждающий оверлей.
        let program_frame_black = !self.playing
            && self
                .timeline_rgba
                .as_deref()
                .is_some_and(media::frame_is_effectively_black);
        if program_frame_black && !active_video_online {
            self.timeline_texture = None;
            self.timeline_rgba = None;
        }
        let fade_explains_black = active_video_clips.iter().any(|clip| {
            let (gain, fade_in, _, _) = self.preview_transition_values(clip, self.playhead);
            fade_boundary_black(gain, fade_in)
        });
        let program_black_overlay: Option<(&str, u32)> = if program_frame_black
            && active_video_online
            && !fade_explains_black
        {
            Some(("Чёрный кадр при активных видеоклипах под курсором: проверьте позицию курсора и доступность исходников (ошибки FFmpeg — в статус-строке)", 12))
        } else {
            None
        };
        let source_total = source_media
            .as_ref()
            .map(|asset| asset.duration)
            .unwrap_or(0.0);
        let source_title = format!(
            "ИСТОЧНИК · {} / {}",
            format_duration(self.source_playhead),
            format_duration(source_total)
        );
        let program_title = format!(
            "МОНТАЖ / PROGRAM · {} / {}",
            format_timecode(self.playhead, self.fps),
            format_timecode(self.timeline_duration(), self.fps)
        );
        let preview_height = (ui.available_height() - 8.0).max(120.0);
        ui.allocate_ui_with_layout(
            Vec2::new(ui.available_width(), preview_height),
            Layout::top_down(Align::Min),
            |ui| {
                let dual_view =
                    !self.editor_settings.single_viewer && ui.available_width() >= 760.0;
                if dual_view {
                    ui.columns(2, |columns| {
                        self.preview_panel(
                            &mut columns[0],
                            PreviewTarget::Source,
                            &source_title,
                            self.source_texture.clone(),
                            &source_hint,
                            None,
                            None,
                        );
                        self.preview_panel(
                            &mut columns[1],
                            PreviewTarget::Timeline,
                            &program_title,
                            self.timeline_texture.clone(),
                            &timeline_hint,
                            program_black_overlay,
                            None,
                        );
                    });
                } else {
                    match self.active_preview {
                        PreviewTarget::Source => self.preview_panel(
                            ui,
                            PreviewTarget::Source,
                            &source_title,
                            self.source_texture.clone(),
                            &source_hint,
                            None,
                            None,
                        ),
                        PreviewTarget::Timeline => self.preview_panel(
                            ui,
                            PreviewTarget::Timeline,
                            &program_title,
                            self.timeline_texture.clone(),
                            &timeline_hint,
                            program_black_overlay,
                            None,
                        ),
                    }
                }
            },
        );
    }

    fn draw_timeline_panel_ui(&mut self, ui: &mut egui::Ui) {
        let height = ui.available_height();
        self.timeline_panel(ui, height);
    }

    fn preview_panel(
        &mut self,
        ui: &mut egui::Ui,
        target: PreviewTarget,
        title: &str,
        texture: Option<egui::TextureHandle>,
        hint: &str,
        overlay: Option<(&str, u32)>,
        transform: Option<(f32, f32, f32, f32)>,
    ) {
        let slot = match target {
            PreviewTarget::Source => 0,
            PreviewTarget::Timeline => 1,
        };
        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new(title)
                    .size(10.0)
                    .strong()
                    .color(Color32::from_gray(165)),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label("Просмотр FFmpeg");
                if ui
                    .selectable_label(self.editor_settings.show_safe_zones, "Зоны")
                    .on_hover_text("Безопасные зоны кадра: действие 95% / текст 90% и центр")
                    .clicked()
                {
                    self.editor_settings.show_safe_zones = !self.editor_settings.show_safe_zones;
                    self.editor_settings_dirty = true;
                }
                if self.viewer_zoom[slot] > 1.0 {
                    let reset = ui
                        .small_button("100%")
                        .on_hover_text("Сбросить масштаб вьювера");
                    if reset.clicked() {
                        self.viewer_zoom[slot] = 1.0;
                        self.viewer_pan[slot] = Vec2::ZERO;
                    }
                }
            });
        });
        let height = (ui.available_height() - 20.0).max(100.0);
        let (rect, response) = ui.allocate_exact_size(
            Vec2::new(ui.available_width(), height),
            Sense::click_and_drag(),
        );
        ui.painter()
            .rect_filled(rect, 2.0, Color32::from_rgb(13, 15, 18));
        let mut zoom = self.viewer_zoom[slot];
        let mut pan = self.viewer_pan[slot];
        if response.double_clicked() {
            zoom = 1.0;
            pan = Vec2::ZERO;
        }
        if response.hovered() && ui.ctx().input(|input| input.modifiers.ctrl) {
            let scroll = ui.ctx().input(|input| {
                input
                    .raw
                    .events
                    .iter()
                    .fold(0.0f32, |acc, event| match event {
                        egui::Event::MouseWheel { delta, .. } => acc + delta.y,
                        _ => acc,
                    })
            });
            if scroll != 0.0 {
                if let Some(cursor) = response.hover_pos() {
                    let factor = (scroll * 0.002).exp();
                    let (next_zoom, next_pan) = zoom_at_cursor(rect, zoom, pan, cursor, factor);
                    zoom = next_zoom;
                    pan = next_pan;
                }
            }
        }
        if response.dragged_by(egui::PointerButton::Middle) {
            pan += response.drag_delta();
        }
        if zoom <= 1.0 {
            pan = Vec2::ZERO;
        } else {
            pan.x = pan.x.clamp(-rect.width(), rect.width());
            pan.y = pan.y.clamp(-rect.height(), rect.height());
        }
        self.viewer_zoom[slot] = zoom;
        self.viewer_pan[slot] = pan;
        if let Some(texture) = texture {
            let image_rect = viewer_image_rect(rect, zoom, pan);
            let painter = ui.painter().with_clip_rect(rect);
            let (scale, offset_x, offset_y, rotation) = transform.unwrap_or((1.0, 0.0, 0.0, 0.0));
            let center = image_rect.center()
                + Vec2::new(
                    offset_x * image_rect.width() / 100.0,
                    offset_y * image_rect.height() / 100.0,
                );
            let half = image_rect.size() * (scale.clamp(0.1, 3.0) * 0.5);
            let angle = rotation.to_radians();
            let (sin, cos) = angle.sin_cos();
            let rotate = |point: Vec2| {
                center + Vec2::new(point.x * cos - point.y * sin, point.x * sin + point.y * cos)
            };
            let corners = [
                rotate(Vec2::new(-half.x, -half.y)),
                rotate(Vec2::new(half.x, -half.y)),
                rotate(Vec2::new(half.x, half.y)),
                rotate(Vec2::new(-half.x, half.y)),
            ];
            let mut mesh = egui::Mesh::with_texture(texture.id());
            for (pos, uv) in corners.into_iter().zip([
                Pos2::new(0.0, 0.0),
                Pos2::new(1.0, 0.0),
                Pos2::new(1.0, 1.0),
                Pos2::new(0.0, 1.0),
            ]) {
                mesh.vertices.push(egui::epaint::Vertex {
                    pos,
                    uv,
                    color: Color32::WHITE,
                });
            }
            mesh.indices.extend_from_slice(&[0, 1, 2, 0, 2, 3]);
            painter.add(egui::Shape::mesh(mesh));
            if self.editor_settings.show_safe_zones {
                draw_safe_zones(&painter, image_rect);
            }
            if let Some((text, size)) = overlay.filter(|(text, _)| !text.trim().is_empty()) {
                let font = FontId::proportional(size as f32);
                let galley = painter.layout_no_wrap(text.to_owned(), font.clone(), Color32::WHITE);
                let center = Pos2::new(image_rect.center().x, image_rect.bottom() - 32.0);
                let box_rect =
                    Rect::from_center_size(center, galley.size() + Vec2::new(24.0, 12.0));
                painter.rect_filled(box_rect, 4.0, Color32::from_black_alpha(170));
                painter.text(center, Align2::CENTER_CENTER, text, font, Color32::WHITE);
            }
        } else {
            ui.painter().text(
                rect.center(),
                Align2::CENTER_CENTER,
                hint,
                FontId::proportional(13.0),
                Color32::from_gray(135),
            );
        }
    }

    fn timeline_panel(&mut self, ui: &mut egui::Ui, height: f32) {
        let has_selected_clip = self
            .selected_clip
            .and_then(|id| self.clips.iter().find(|clip| clip.id == id))
            .is_some();
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("ТАЙМЛАЙН").strong());
            ui.separator();
            let add_video = ui
                .add_enabled(self.video_tracks < 3, egui::Button::new("+ V"))
                .on_hover_text(if self.video_tracks < 3 {
                    "Добавить видеодорожку"
                } else {
                    "Уже добавлены V1–V3"
                });
            if add_video.clicked() {
                self.add_video_track();
            }
            let add_audio = ui
                .add_enabled(self.audio_tracks < 3, egui::Button::new("+ A"))
                .on_hover_text(if self.audio_tracks < 3 {
                    "Добавить аудиодорожку"
                } else {
                    "Уже добавлены A1–A3"
                });
            if add_audio.clicked() {
                self.add_audio_track();
            }
            ui.separator();
            let zoom_out = ui
                .add_enabled(self.zoom > 0.251, egui::Button::new("−"))
                .on_hover_text("Уменьшить масштаб таймлайна");
            if zoom_out.clicked() {
                self.zoom = (self.zoom / 1.2).max(0.25);
            }
            ui.label(format!("{:.0}%", self.zoom * 100.0))
                .on_hover_text("Масштаб таймлайна");
            let zoom_in = ui
                .add_enabled(self.zoom < 19.999, egui::Button::new("+"))
                .on_hover_text("Увеличить масштаб таймлайна");
            if zoom_in.clicked() {
                self.zoom = (self.zoom * 1.2).min(20.0);
            }
            let scroll_left = ui
                .add_enabled(
                    self.timeline_offset > 0.0,
                    egui::Button::new(format!("{}10с", icons::ARROW_LEFT)),
                )
                .on_hover_text("Прокрутить таймлайн влево на 10 секунд");
            if scroll_left.clicked() {
                self.timeline_offset = (self.timeline_offset - 10.0).max(0.0);
            }
            if ui
                .small_button(format!("10с{}", icons::ARROW_RIGHT))
                .on_hover_text("Прокрутить таймлайн вправо на 10 секунд")
                .clicked()
            {
                self.timeline_offset += 10.0;
            }
            ui.separator();
            let track_height_label = match self.editor_settings.track_height {
                48.0 => "Компактно · 48 px",
                84.0 => "Крупно · 84 px",
                _ => "Авто",
            };
            ui.menu_button(format!("Дорожки: {track_height_label}"), |ui| {
                if ui
                    .selectable_label(
                        self.editor_settings.track_height == 0.0,
                        "Авто — дорожки заполняют высоту таймлайна",
                    )
                    .clicked()
                {
                    self.editor_settings.track_height = 0.0;
                    self.mark_editor_settings_changed();
                    ui.close_menu();
                }
                if ui
                    .selectable_label(
                        self.editor_settings.track_height == 48.0,
                        "Компактно · 48 px",
                    )
                    .clicked()
                {
                    self.editor_settings.track_height = 48.0;
                    self.mark_editor_settings_changed();
                    ui.close_menu();
                }
                if ui
                    .selectable_label(self.editor_settings.track_height == 84.0, "Крупно · 84 px")
                    .clicked()
                {
                    self.editor_settings.track_height = 84.0;
                    self.mark_editor_settings_changed();
                    ui.close_menu();
                }
            })
            .response
            .on_hover_text("Высота дорожек таймлайна");
        });
        ui.horizontal(|ui| {
            ui.label("Правка:");
            ui.label("Размещение:").on_hover_text("Overwrite заменяет диапазон на затронутых дорожках без сдвига; Insert раздвигает затронутые дорожки в точке курсора (F9 — Insert, F10 — Overwrite)");
            for mode in [EditMode::Overwrite, EditMode::Insert] {
                if ui.selectable_label(self.edit_mode == mode, mode.label()).on_hover_text(match mode {
                    EditMode::Overwrite => "Новые клипы заменяют диапазон на затронутых дорожках; остальные clips не сдвигаются",
                    EditMode::Insert => "Новые клипы раздвигают затронутые дорожки в точке размещения",
                }).clicked() { self.edit_mode = mode; }
            }
            ui.separator();
            ui.label("Инструмент:");
            for tool in [
                TrimTool::Selection,
                TrimTool::Roll,
                TrimTool::Slip,
                TrimTool::Slide,
                TrimTool::Hand,
                TrimTool::Zoom,
            ] {
                if ui.selectable_label(self.trim_tool == tool, tool.label()).on_hover_text(match tool {
                    TrimTool::Selection => "Выбор: перемещение тела клипа и триммы краями (V)",
                    TrimTool::Roll => "Roll: перетаскивание у стыка двигает стык, суммарная длина сохраняется (R; Alt + кнопки влево/вправо — на кадр)",
                    TrimTool::Slip => "Slip: перетаскивание тела меняет исходное окно без сдвига клипа (Y; Ctrl + кнопки влево/вправо — на кадр)",
                    TrimTool::Slide => "Slide: перетаскивание тела двигает клип и соседей без зазоров (T; Shift + кнопки влево/вправо — на кадр)",
                    TrimTool::Hand => "Рука: перетаскивание сдвигает вид таймлайна, клипы не правятся (H)",
                    TrimTool::Zoom => "Масштаб: протяжка выделяет диапазон и увеличивает его; Esc отменяет (Z)",
                }).clicked() { self.trim_tool = tool; }
            }
            if matches!(self.trim_tool, TrimTool::Roll | TrimTool::Slip | TrimTool::Slide) {
                let kind = self.trim_tool;
                if ui.small_button("−1 кадр").on_hover_text(format!("Применить {} на один кадр назад к выбранному клипу", kind.label())).clicked() { self.apply_trim_delta(kind, -1); }
                if ui.small_button("+1 кадр").on_hover_text(format!("Применить {} на один кадр вперёд к выбранному клипу", kind.label())).clicked() { self.apply_trim_delta(kind, 1); }
            }
            let split = ui.add_enabled(has_selected_clip, egui::Button::new(format!("{} Разрезать", icons::SCISSORS)))
                .on_hover_text("Разрезать выбранный клип в позиции курсора · S");
            if split.clicked() { self.split_selected(); }
            let ripple = ui.add_enabled(has_selected_clip, egui::Button::new(format!("{} Со сдвигом", icons::ARROW_FAT_DOWN)))
                .on_hover_text("Удалить выбранный клип и сдвинуть последующие · Shift+Delete");
            if ripple.clicked() { self.ripple_delete_selected(); }
            let delete = ui.add_enabled(has_selected_clip, egui::Button::new(format!("{} Удалить", icons::TRASH)))
                .on_hover_text("Удалить выбранный клип");
            if delete.clicked() { self.delete_selected(); }
            if ui.button("+ Маркер").on_hover_text("Добавить маркер в позиции курсора · M").clicked() { self.add_marker(); }
            let snap = ui.selectable_label(self.snapping, format!("{} Привязка", icons::MAGNET)).on_hover_text("Привязка к сетке · N");
            if snap.clicked() { self.snapping = !self.snapping; }
        });
        let (rect, response) = ui.allocate_exact_size(
            Vec2::new(ui.available_width(), (height - 54.0).max(120.0)),
            Sense::click_and_drag(),
        );
        self.timeline_rect = Some(rect);
        let painter = ui.painter().with_clip_rect(rect);
        painter.rect_filled(rect, 3.0, Color32::from_rgb(22, 25, 29));
        let label_width = TIMELINE_LABEL_WIDTH;
        let ruler_h = TIMELINE_RULER_HEIGHT;
        let track_count = self.video_tracks + self.audio_tracks;
        let lane_h = timeline_lane_height(
            rect.height(),
            ruler_h,
            track_count,
            self.editor_settings.track_height,
        );
        let left = rect.left() + label_width;
        let mut pps = 9.0 * self.zoom;
        let ruler_rect = Rect::from_min_max(
            Pos2::new(left, rect.top()),
            Pos2::new(rect.right(), rect.top() + ruler_h),
        );
        let ruler_response = ui.interact(
            ruler_rect,
            ui.id().with("timeline-ruler"),
            Sense::click_and_drag(),
        );
        let scroll = ui.ctx().input(|input| {
            let pointer = input.pointer.hover_pos();
            if pointer.is_some_and(|point| rect.contains(point)) {
                Some((
                    input.smooth_scroll_delta,
                    input.modifiers.shift,
                    input.modifiers.ctrl || input.modifiers.command,
                    pointer.unwrap(),
                ))
            } else {
                None
            }
        });
        if let Some((delta, shift, zoom_modifier, pointer)) = scroll {
            let scroll_x = if delta.x.abs() > 0.1 {
                delta.x
            } else if shift || !zoom_modifier {
                delta.y
            } else {
                0.0
            };
            if zoom_modifier && delta.y.abs() > 0.1 {
                let anchor_time = timeline_time_at_x(pointer.x, left, self.timeline_offset, pps);
                self.zoom =
                    (self.zoom * if delta.y > 0.0 { 1.08 } else { 1.0 / 1.08 }).clamp(0.25, 20.0);
                pps = 9.0 * self.zoom;
                self.timeline_offset =
                    (anchor_time - timeline_time_at_x(pointer.x, left, 0.0, pps)).max(0.0);
            } else if scroll_x.abs() > 0.1 {
                self.timeline_offset =
                    (self.timeline_offset - scroll_x as f64 / pps as f64).max(0.0);
            }
        }
        if ruler_response.drag_started() {
            self.stop_playback();
            self.timeline_scrubbing = true;
        }
        let ruler_seek_pointer = ui.ctx().input(|input| input.pointer.interact_pos());
        if ruler_response.clicked()
            || ruler_response.dragged()
            || (self.timeline_scrubbing
                && ruler_response.hovered()
                && ui.ctx().input(|input| input.pointer.primary_down()))
        {
            if let Some(pointer) = ruler_seek_pointer {
                self.playhead = timeline_time_at_x(
                    pointer.x.clamp(left, rect.right()),
                    left,
                    self.timeline_offset,
                    pps,
                );
                self.project_dirty = true;
                self.seek_timeline();
            }
        }
        if ruler_response.drag_stopped() || ui.ctx().input(|input| input.pointer.any_released()) {
            self.timeline_scrubbing = false;
        }
        let major_step = [
            0.2_f64, 0.5, 1.0, 2.0, 5.0, 10.0, 15.0, 30.0, 60.0, 120.0, 300.0,
        ]
        .into_iter()
        .find(|step| *step * pps as f64 >= 76.0)
        .unwrap_or(600.0);
        let minor_step = major_step / 5.0;
        let ruler_visible_end = self.timeline_offset + (rect.right() - left) as f64 / pps as f64;
        let first_tick = (self.timeline_offset / minor_step).floor() as i64;
        let last_tick = (ruler_visible_end / minor_step).ceil() as i64;
        for tick in first_tick..=last_tick {
            let time = tick as f64 * minor_step;
            let x = left + ((time - self.timeline_offset) as f32 * pps);
            if x < left || x > rect.right() {
                continue;
            }
            let major = tick.rem_euclid(5) == 0;
            let tick_height = if major { 8.0 } else { 4.0 };
            painter.line_segment(
                [
                    Pos2::new(x, rect.top() + ruler_h - tick_height),
                    Pos2::new(x, rect.top() + ruler_h),
                ],
                Stroke::new(
                    1.0_f32,
                    if major {
                        Color32::from_gray(150)
                    } else {
                        Color32::from_gray(95)
                    },
                ),
            );
            if major {
                let label = if major_step < 1.0 {
                    format!("{time:.1}s")
                } else if time < 60.0 {
                    format!("{time:.0}s")
                } else {
                    format!("{:02}:{:02}", (time / 60.0) as u64, time as u64 % 60)
                };
                painter.text(
                    Pos2::new(x + 4.0, rect.top() + 10.0),
                    Align2::LEFT_CENTER,
                    label,
                    FontId::proportional(9.0),
                    Color32::from_gray(175),
                );
            }
        }
        painter.rect_filled(
            Rect::from_min_max(rect.min, Pos2::new(left, rect.top() + ruler_h)),
            0.0,
            theme::BG_PANEL,
        );
        painter.text(
            Pos2::new(rect.left() + 10.0, rect.top() + 10.0),
            Align2::LEFT_CENTER,
            "ВРЕМЯ",
            FontId::proportional(9.0),
            Color32::from_gray(145),
        );
        painter.line_segment(
            [Pos2::new(left, rect.top()), Pos2::new(left, rect.bottom())],
            Stroke::new(1.0_f32, Color32::from_gray(62)),
        );
        let mut track_action: Option<(usize, u8)> = None;
        for track in 0..track_count {
            let y = rect.top() + ruler_h + track as f32 * lane_h;
            let lane =
                Rect::from_min_size(Pos2::new(rect.left(), y), Vec2::new(rect.width(), lane_h));
            let header =
                Rect::from_min_size(Pos2::new(rect.left(), y), Vec2::new(label_width, lane_h));
            let is_video = track < self.video_tracks;
            let lane_fill = if track % 2 == 0 {
                theme::BG_PANEL
            } else {
                theme::BG_APP
            };
            let accent = if is_video {
                theme::CLIP_VIDEO
            } else {
                theme::CLIP_AUDIO
            };
            painter.rect_filled(lane, 0.0, lane_fill);
            painter.rect_filled(header, 0.0, theme::BG_RAISED);
            let control = media::control_for(&self.tracks, track);
            if control.locked {
                painter.rect_filled(
                    header,
                    0.0,
                    Color32::from_rgba_unmultiplied(140, 70, 35, 80),
                );
            }
            if if is_video {
                control.hidden
            } else {
                control.muted
            } {
                painter.rect_filled(
                    Rect::from_min_size(
                        Pos2::new(left, y),
                        Vec2::new((rect.right() - left).max(0.0), lane_h),
                    ),
                    0.0,
                    Color32::from_black_alpha(85),
                );
            }
            painter.rect_filled(
                Rect::from_min_size(
                    Pos2::new(rect.left() + 8.0, y + 10.0),
                    Vec2::new(3.0, (lane_h - 20.0).max(6.0)),
                ),
                2.0,
                accent,
            );
            let label = if is_video {
                format!("V{}", track + 1)
            } else {
                format!("A{}", track - self.video_tracks + 1)
            };
            let kind = if is_video { "VIDEO" } else { "AUDIO" };
            painter.text(
                Pos2::new(rect.left() + 18.0, y + lane_h * 0.5),
                Align2::LEFT_CENTER,
                label,
                FontId::proportional(12.0),
                Color32::WHITE,
            );
            painter.text(
                Pos2::new(rect.left() + 44.0, y + lane_h * 0.5),
                Align2::LEFT_CENTER,
                kind,
                FontId::proportional(8.0),
                Color32::from_gray(143),
            );
            let button_y = y + 3.0;
            let bx = rect.left() + 82.0;
            let track_button = |ui: &mut egui::Ui,
                                x: f32,
                                label: &str,
                                active: bool,
                                active_fill: Color32,
                                hint: String| {
                ui.put(
                    Rect::from_min_size(Pos2::new(x, button_y), Vec2::new(15.0, 16.0)),
                    egui::Button::new(egui::RichText::new(label).size(10.0)).fill(if active {
                        active_fill
                    } else {
                        Color32::from_rgb(52, 58, 64)
                    }),
                )
                .on_hover_text(hint)
                .clicked()
            };
            if track_button(
                ui,
                bx,
                if control.locked {
                    icons::LOCK
                } else {
                    icons::LOCK_OPEN
                },
                control.locked,
                Color32::from_rgb(170, 100, 40),
                format!(
                    "{}: заблокировать/разблокировать правки дорожки",
                    track_label(track, self.video_tracks)
                ),
            ) {
                track_action = Some((track, 0));
            }
            if track_button(
                ui,
                bx + 17.0,
                if control.muted {
                    icons::SPEAKER_X
                } else {
                    icons::SPEAKER_HIGH
                },
                control.muted,
                Color32::from_rgb(170, 60, 50),
                format!(
                    "{}: звук дорожки вкл/выкл (предпросмотр и экспорт)",
                    track_label(track, self.video_tracks)
                ),
            ) {
                track_action = Some((track, 1));
            }
            if track_button(
                ui,
                bx + 34.0,
                "S",
                control.solo,
                Color32::from_rgb(170, 60, 50),
                format!("{}: соло дорожки", track_label(track, self.video_tracks)),
            ) {
                track_action = Some((track, 2));
            }
            if is_video {
                if track_button(
                    ui,
                    bx + 51.0,
                    if control.hidden {
                        icons::EYE_SLASH
                    } else {
                        icons::EYE
                    },
                    control.hidden,
                    Color32::from_rgb(170, 60, 50),
                    format!(
                        "{}: видимость видео (звук дорожки сохраняется)",
                        track_label(track, self.video_tracks)
                    ),
                ) {
                    track_action = Some((track, 3));
                }
            }
            painter.line_segment(
                [
                    Pos2::new(rect.left(), y + lane_h),
                    Pos2::new(rect.right(), y + lane_h),
                ],
                Stroke::new(1.0_f32, Color32::from_gray(45)),
            );
            painter.line_segment(
                [Pos2::new(left, y), Pos2::new(left, y + lane_h)],
                Stroke::new(1.0_f32, Color32::from_gray(57)),
            );
        }
        if let Some((track, action)) = track_action {
            self.tracks = media::normalize_track_controls(
                std::mem::take(&mut self.tracks),
                self.video_tracks + self.audio_tracks,
            );
            if track < self.tracks.len() {
                self.remember_edit();
                let (name, enabled) = match action {
                    0 => {
                        self.tracks[track].locked = !self.tracks[track].locked;
                        ("Замок", self.tracks[track].locked)
                    }
                    1 => {
                        self.tracks[track].muted = !self.tracks[track].muted;
                        ("Mute", self.tracks[track].muted)
                    }
                    2 => {
                        self.tracks[track].solo = !self.tracks[track].solo;
                        ("Соло", self.tracks[track].solo)
                    }
                    _ => {
                        self.tracks[track].hidden = !self.tracks[track].hidden;
                        ("Скрытие видео", self.tracks[track].hidden)
                    }
                };
                self.status = format!(
                    "Дорожка {}: {} — {}.",
                    track_label(track, self.video_tracks),
                    name,
                    if enabled {
                        "включено"
                    } else {
                        "выключено"
                    }
                );
            }
            self.seek_timeline();
        }
        for tick in first_tick..=last_tick {
            let time = tick as f64 * minor_step;
            let x = left + ((time - self.timeline_offset) as f32 * pps);
            if x < left || x > rect.right() {
                continue;
            }
            let major = tick.rem_euclid(5) == 0;
            painter.line_segment(
                [
                    Pos2::new(x, rect.top() + ruler_h),
                    Pos2::new(x, rect.bottom()),
                ],
                Stroke::new(
                    if major { 0.8_f32 } else { 0.5_f32 },
                    if major {
                        Color32::from_gray(52)
                    } else {
                        Color32::from_gray(37)
                    },
                ),
            );
        }
        let external_file_hovered = ui.ctx().input(|input| !input.raw.hovered_files.is_empty());
        let drag_pointer = ui.ctx().input(|input| input.pointer.hover_pos());
        if self.media_drag.is_some() || self.pending_drag_path.is_some() {
            if let Some(pointer) = drag_pointer.filter(|point| {
                rect.contains(*point) && point.y >= rect.top() + ruler_h && point.x >= left
            }) {
                let target_track = (((pointer.y - rect.top() - ruler_h) / lane_h).floor() as usize)
                    .min(track_count.saturating_sub(1));
                let target_lane = Rect::from_min_size(
                    Pos2::new(
                        rect.left(),
                        rect.top() + ruler_h + target_track as f32 * lane_h,
                    ),
                    Vec2::new(rect.width(), lane_h),
                );
                painter.rect_filled(
                    target_lane,
                    0.0,
                    Color32::from_rgba_unmultiplied(50, 190, 130, 35),
                );
                let x = pointer.x;
                painter.line_segment(
                    [
                        Pos2::new(x, rect.top() + ruler_h),
                        Pos2::new(x, rect.bottom()),
                    ],
                    Stroke::new(2.0_f32, Color32::from_rgb(74, 240, 153)),
                );
            }
        }
        if self.media_drag.is_some() || self.pending_drag_path.is_some() || external_file_hovered {
            painter.rect_stroke(
                rect.shrink(1.0),
                4.0,
                Stroke::new(2.0_f32, Color32::from_rgb(76, 198, 226)),
                egui::StrokeKind::Inside,
            );
            let hint = if self.media_drag.is_some() || self.pending_drag_path.is_some() {
                "Отпустите на дорожку — клип появится в этой позиции"
            } else {
                "Отпустите файлы для импорта в медиатеку"
            };
            painter.text(
                Pos2::new(rect.center().x, rect.top() + ruler_h + 12.0),
                Align2::CENTER_CENTER,
                hint,
                FontId::proportional(11.0),
                Color32::from_rgb(115, 219, 242),
            );
        }
        if self.pending_drag_path.is_some() && self.media_drag.is_none() {
            let released_at = ui.ctx().input(|input| {
                input
                    .pointer
                    .any_released()
                    .then(|| input.pointer.interact_pos())
                    .flatten()
            });
            if let Some(pointer) = released_at {
                if rect.contains(pointer) && pointer.x >= left && pointer.y >= rect.top() + ruler_h
                {
                    let track = (((pointer.y - rect.top() - ruler_h) / lane_h).floor() as usize)
                        .min(track_count.saturating_sub(1));
                    let start = (self.timeline_offset + ((pointer.x - left) / pps).max(0.0) as f64)
                        .max(0.0);
                    if let Some(path) = self.pending_drag_path.take() {
                        self.pending_drop_positions.insert(path, (track, start));
                    }
                } else {
                    self.pending_drag_path = None;
                }
            }
        }
        if let Some(media_id) = self.media_drag {
            let released_at = ui.ctx().input(|input| {
                input
                    .pointer
                    .any_released()
                    .then(|| input.pointer.interact_pos())
                    .flatten()
            });
            if let Some(pointer) = released_at {
                let bin_index = self
                    .bin_row_rects
                    .iter()
                    .find(|(_, row)| row.contains(pointer))
                    .map(|(index, _)| *index);
                if let Some(index) = bin_index {
                    let name = self
                        .bins
                        .get(index)
                        .map(|bin| bin.name.clone())
                        .unwrap_or_default();
                    if self
                        .bins
                        .get(index)
                        .is_some_and(|bin| bin.media_ids.contains(&media_id))
                    {
                        self.status = format!("Материал уже находится в бине «{name}».");
                    } else {
                        self.remember_edit();
                        add_media_to_bin(&mut self.bins, index, media_id);
                        self.project_dirty = true;
                        self.status = format!("Добавлено в бин «{name}».");
                    }
                } else if rect.contains(pointer)
                    && pointer.x >= left
                    && pointer.y >= rect.top() + ruler_h
                {
                    if let Some(asset) = self
                        .media
                        .iter()
                        .find(|asset| asset.id == media_id)
                        .cloned()
                    {
                        let requested_track =
                            (((pointer.y - rect.top() - ruler_h) / lane_h).floor() as usize)
                                .min(track_count.saturating_sub(1));
                        let track = if asset.has_video {
                            requested_track.min(self.video_tracks.saturating_sub(1))
                        } else {
                            self.video_tracks
                                + requested_track
                                    .saturating_sub(self.video_tracks)
                                    .min(self.audio_tracks.saturating_sub(1))
                        };
                        let mut start = (self.timeline_offset
                            + ((pointer.x - left) / pps).max(0.0) as f64)
                            .max(0.0);
                        if self.snapping {
                            let target = self
                                .clips
                                .iter()
                                .flat_map(|clip| [clip.start, clip.end()])
                                .min_by(|a, b| (a - start).abs().total_cmp(&(b - start).abs()));
                            if let Some(target) = target {
                                if (target - start).abs() < 0.12 {
                                    start = target;
                                }
                            }
                        }
                        self.selected_media = Some(asset.id);
                        let relative_track = if asset.has_video {
                            requested_track
                        } else {
                            track - self.video_tracks
                        };
                        self.add_media_to_timeline(asset.id, relative_track, start);
                    }
                }
                self.media_drag = None;
                self.pending_drag_path = None;
            }
        }
        let mut hit_rects: Vec<(u64, Rect, egui::Response)> = Vec::new();
        let mut clip_action: Option<(u64, u8)> = None;
        let visible_end = self.timeline_offset + (rect.right() - left).max(0.0) as f64 / pps as f64;
        let clips_snapshot: Vec<Clip> = self
            .clips
            .iter()
            .filter(|clip| {
                clip.end() >= self.timeline_offset
                    && clip.start <= visible_end
                    && clip.track < track_count
            })
            .cloned()
            .collect();
        let mut timeline_thumbnail_requests = Vec::new();
        for clip in &clips_snapshot {
            let track = clip.track.min(track_count.saturating_sub(1));
            let y = rect.top() + ruler_h + track as f32 * lane_h + 4.0;
            let x = left + (clip.start - self.timeline_offset) as f32 * pps;
            let width = (clip.duration as f32 * pps).max(16.0);
            let clip_rect = Rect::from_min_size(Pos2::new(x, y), Vec2::new(width, lane_h - 8.0));
            if !clip_rect.intersects(rect) {
                continue;
            }
            let selected = self.selected_clip == Some(clip.id);
            let asset_name = self
                .media
                .iter()
                .find(|asset| asset.id == clip.media_id)
                .map(Media::name)
                .unwrap_or_else(|| "Источник отсутствует".into());
            let tint = if track < self.video_tracks {
                theme::CLIP_VIDEO
            } else {
                theme::CLIP_AUDIO
            };
            let tint = if self.track_locked(track) {
                tint.gamma_multiply(0.55)
            } else {
                tint
            };
            painter.rect_filled(clip_rect, 3.0, tint);
            if track < self.video_tracks {
                if let Some(asset) = self.media.iter().find(|asset| asset.id == clip.media_id) {
                    if let Some(frames) = self.media_thumbnails.get(&asset.id) {
                        let visible_clip = clip_rect.intersect(rect);
                        let image_painter = painter.with_clip_rect(visible_clip);
                        let tile_width = (clip_rect.height() * 16.0 / 9.0).max(28.0);
                        let first_tile_x = clip_rect.left()
                            + ((visible_clip.left() - clip_rect.left()) / tile_width).floor()
                                * tile_width;
                        let mut tile_x = first_tile_x;
                        while tile_x < visible_clip.right() {
                            let tile = Rect::from_min_size(
                                Pos2::new(tile_x, clip_rect.top()),
                                Vec2::new(tile_width, clip_rect.height()),
                            );
                            let clip_offset =
                                ((tile.center().x - clip_rect.left()) / pps).max(0.0) as f64;
                            let source_at = clip.source_in + clip_offset * clip.speed;
                            let frame_index =
                                timeline_thumbnail_index(source_at, asset.duration, frames.len());
                            let bucket = timeline_thumbnail_bucket(source_at, asset.duration);
                            let key = (asset.id, bucket);
                            if let Some(texture) = self.timeline_thumbnails.get(&key) {
                                image_painter.image(
                                    texture.id(),
                                    tile,
                                    Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                                    Color32::from_white_alpha(220),
                                );
                            } else {
                                if let Some(texture) = frames.get(frame_index) {
                                    image_painter.image(
                                        texture.id(),
                                        tile,
                                        Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                                        Color32::from_white_alpha(190),
                                    );
                                }
                                if !self.pending_timeline_thumbnail_keys.contains(&key)
                                    && !self.failed_timeline_thumbnail_keys.contains(&key)
                                {
                                    timeline_thumbnail_requests.push((
                                        asset.id,
                                        asset.path.clone(),
                                        asset.duration,
                                        source_at,
                                    ));
                                }
                            }
                            tile_x += tile_width;
                        }
                        painter.rect_filled(clip_rect, 3.0, Color32::from_black_alpha(75));
                    }
                }
            } else if let Some(texture) = self
                .media
                .iter()
                .find(|asset| asset.id == clip.media_id)
                .and_then(|asset| self.media_waveforms.get(&asset.id))
            {
                let media_duration = self
                    .media
                    .iter()
                    .find(|asset| asset.id == clip.media_id)
                    .map(|asset| asset.duration)
                    .unwrap_or(0.0);
                let (uv_start, uv_end) = waveform_clip_uv(clip, media_duration);
                painter.with_clip_rect(clip_rect).image(
                    texture.id(),
                    clip_rect,
                    Rect::from_min_max(Pos2::new(uv_start, 0.0), Pos2::new(uv_end, 1.0)),
                    Color32::WHITE,
                );
            }
            let label_height = clip_rect.height().min(16.0).max(10.0);
            painter.rect_filled(
                Rect::from_min_size(clip_rect.min, Vec2::new(clip_rect.width(), label_height)),
                2.0,
                Color32::from_black_alpha(150),
            );
            let clip_painter = painter.with_clip_rect(clip_rect);
            clip_painter.text(
                clip_rect.left_center()
                    + Vec2::new(6.0, -clip_rect.height() * 0.5 + label_height * 0.5),
                Align2::LEFT_CENTER,
                asset_name,
                FontId::proportional(9.0),
                Color32::WHITE,
            );
            if clip_rect.width() > 78.0 {
                clip_painter.text(
                    clip_rect.right_center()
                        + Vec2::new(-5.0, -clip_rect.height() * 0.5 + label_height * 0.5),
                    Align2::RIGHT_CENTER,
                    format!("{:.1}s", clip.duration),
                    FontId::proportional(8.0),
                    Color32::from_gray(205),
                );
            }
            painter.rect_stroke(
                clip_rect,
                3.0,
                Stroke::new(
                    if selected { 2.0_f32 } else { 1.0_f32 },
                    if selected {
                        Color32::from_rgb(225, 245, 255)
                    } else {
                        tint.gamma_multiply(1.2_f32)
                    },
                ),
                egui::StrokeKind::Inside,
            );
            if selected && clip_rect.width() >= 12.0 {
                for handle_x in [clip_rect.left() + 2.0, clip_rect.right() - 4.0] {
                    let handle = Rect::from_min_size(
                        Pos2::new(handle_x, clip_rect.center().y - 9.0),
                        Vec2::new(2.0, 18.0_f32.min(clip_rect.height() - 8.0).max(6.0)),
                    );
                    painter.rect_filled(handle, 1.0, Color32::WHITE);
                }
            }
            if clip_rect.width() >= 24.0
                && linked_counterpart(&self.clips, clip, self.video_tracks).is_some()
            {
                let link_center = Pos2::new(clip_rect.right() - 11.0, clip_rect.top() + 9.0);
                let link_color = Color32::from_rgb(125, 211, 252);
                painter.rect_stroke(
                    Rect::from_center_size(link_center + Vec2::new(-2.5, 0.0), Vec2::new(8.0, 6.0)),
                    2.0,
                    Stroke::new(1.2, link_color),
                    egui::StrokeKind::Inside,
                );
                painter.rect_stroke(
                    Rect::from_center_size(link_center + Vec2::new(2.5, 0.0), Vec2::new(8.0, 6.0)),
                    2.0,
                    Stroke::new(1.2, link_color),
                    egui::StrokeKind::Inside,
                );
            }
            let clip_response = ui.interact(
                clip_rect,
                ui.id().with(("clip-menu", clip.id)),
                Sense::click_and_drag(),
            );
            hit_rects.push((clip.id, clip_rect, clip_response.clone()));
            if let Some(pointer) = ui
                .ctx()
                .input(|input| input.pointer.hover_pos())
                .filter(|pointer| clip_rect.contains(*pointer))
            {
                if pointer.x <= clip_rect.left() + 8.0 || pointer.x >= clip_rect.right() - 8.0 {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
                }
            }
            let clip_linked = linked_counterpart(&self.clips, clip, self.video_tracks).is_some();
            let clip_media_has_audio = self
                .media
                .iter()
                .find(|asset| asset.id == clip.media_id)
                .map(|asset| asset.has_audio)
                .unwrap_or(false);
            let clip_is_video_side = clip.track < self.video_tracks;
            let clip_audio_removable = clip_linked || (clip_is_video_side && clip_media_has_audio);
            clip_response.context_menu(|ui| {
                let muted = clip.volume <= 0.0;
                if ui
                    .button(format!("{} Разрезать здесь", icons::SCISSORS))
                    .clicked()
                {
                    clip_action = Some((clip.id, 4));
                    ui.close_menu();
                }
                if ui
                    .button(format!(
                        "{} Удалить со сдвигом (Ripple)",
                        icons::ARROW_FAT_DOWN
                    ))
                    .clicked()
                {
                    clip_action = Some((clip.id, 5));
                    ui.close_menu();
                }
                if ui.button(format!("{} Дублировать", icons::COPY)).clicked() {
                    clip_action = Some((clip.id, 3));
                    ui.close_menu();
                }
                if ui
                    .button(format!(
                        "{} {}",
                        if muted {
                            icons::SPEAKER_HIGH
                        } else {
                            icons::SPEAKER_X
                        },
                        if muted {
                            "Включить звук"
                        } else {
                            "Отключить звук"
                        }
                    ))
                    .clicked()
                {
                    clip_action = Some((clip.id, 8));
                    ui.close_menu();
                }
                if ui
                    .button(format!("{} Изменить скорость", icons::GAUGE))
                    .clicked()
                {
                    clip_action = Some((clip.id, 9));
                    ui.close_menu();
                }
                if ui.button(format!("{} Удалить", icons::TRASH)).clicked() {
                    clip_action = Some((clip.id, 6));
                    ui.close_menu();
                }
                if clip_is_video_side && clip_media_has_audio && !clip_linked {
                    if ui
                        .button(format!("{} Отсоединить аудио", icons::LINK))
                        .clicked()
                    {
                        clip_action = Some((clip.id, 2));
                        ui.close_menu();
                    }
                }
                if clip_linked {
                    if ui
                        .button(format!("{} Разорвать связь", icons::LINK_BREAK))
                        .clicked()
                    {
                        clip_action = Some((clip.id, 10));
                        ui.close_menu();
                    }
                }
                if clip_audio_removable {
                    if ui
                        .button(format!("{} Убрать аудио с таймлайна", icons::SPEAKER_X))
                        .clicked()
                    {
                        clip_action = Some((clip.id, 11));
                        ui.close_menu();
                    }
                }
            });
        }
        for (media_id, path, duration, source_at) in timeline_thumbnail_requests {
            self.request_timeline_thumbnail(media_id, path, duration, source_at);
        }
        let mut open_transition: Option<u64> = None;
        let mut adjacent_video_clips: Vec<&Clip> = self
            .clips
            .iter()
            .filter(|clip| {
                clip.track == 0
                    && self
                        .media
                        .iter()
                        .any(|asset| asset.id == clip.media_id && asset.has_video)
            })
            .collect();
        adjacent_video_clips.sort_by(|left, right| left.start.total_cmp(&right.start));
        for pair in adjacent_video_clips.windows(2) {
            let (left_clip, right_clip) = (pair[0], pair[1]);
            if (left_clip.end() - right_clip.start).abs() > 0.02 {
                continue;
            }
            let x = left + ((right_clip.start - self.timeline_offset) as f32 * pps);
            if x < rect.left() || x > rect.right() {
                continue;
            }
            let y = rect.top() + ruler_h + lane_h * 0.5;
            let button_rect = Rect::from_center_size(Pos2::new(x, y), Vec2::splat(24.0));
            let label = if right_clip.transition_in {
                icons::CHECK
            } else {
                "+"
            };
            let button = ui.put(button_rect, egui::Button::new(label)).on_hover_text(
                if right_clip.transition_in {
                    "Изменить переход"
                } else {
                    "Добавить переход между клипами"
                },
            );
            if button.clicked() {
                open_transition = Some(right_clip.id);
            }
        }
        if let Some(target) = open_transition {
            self.transition_target = Some(target);
        }
        if let Some((id, action)) = clip_action {
            self.selected_clip = Some(id);
            match action {
                1 => {
                    if let Some(media_id) = self
                        .clips
                        .iter()
                        .find(|clip| clip.id == id)
                        .map(|clip| clip.media_id)
                    {
                        self.select_source_media(media_id);
                    }
                }
                2 => self.detach_audio(id),
                3 => self.duplicate_clip(id),
                4 => self.split_selected(),
                5 => self.ripple_delete_selected(),
                6 => self.delete_selected(),
                7 => {
                    if let Some(path) = self
                        .clips
                        .iter()
                        .find(|clip| clip.id == id)
                        .and_then(|clip| self.media.iter().find(|asset| asset.id == clip.media_id))
                        .map(|asset| asset.path.clone())
                    {
                        reveal_in_file_manager(&path);
                    }
                }
                8 => {
                    let locked = self
                        .clips
                        .iter()
                        .find(|clip| clip.id == id)
                        .is_some_and(|clip| self.track_locked(clip.track));
                    if locked {
                        self.status = "Дорожка заблокирована: громкость клипа не изменена.".into();
                    } else {
                        self.remember_edit();
                        if let Some(clip) = self.clips.iter_mut().find(|clip| clip.id == id) {
                            clip.volume = if clip.volume > 0.0 { 0.0 } else { 1.0 };
                        }
                        self.seek_timeline();
                    }
                }
                9 => {
                    if let Some(clip) = self.clips.iter().find(|clip| clip.id == id).cloned() {
                        let new_speed = match (clip.speed * 100.0).round() as i32 {
                            100 => 125,
                            125 => 150,
                            150 => 50,
                            _ => 100,
                        } as f64
                            / 100.0;
                        match self.apply_clip_speed(id, new_speed, false) {
                            Ok(()) => self.status = format!("Скорость клипа: {:.2}×", new_speed),
                            Err(error) => self.status = error,
                        }
                        self.seek_timeline();
                    }
                }
                10 => self.unlink_clip(id),
                11 => self.remove_clip_audio(id),
                _ => {}
            }
        }
        for marker in &self.markers {
            let x = left + (marker.at - self.timeline_offset) as f32 * pps;
            if x < left || x > rect.right() {
                continue;
            }
            let color = Color32::from_rgb(marker.color[0], marker.color[1], marker.color[2]);
            painter.line_segment(
                [Pos2::new(x, rect.top() + 2.0), Pos2::new(x, rect.bottom())],
                Stroke::new(1.4_f32, color),
            );
            painter.circle_filled(Pos2::new(x, rect.top() + 3.0), 4.0, color);
            painter.text(
                Pos2::new(x + 5.0, rect.top() + 16.0),
                Align2::LEFT_CENTER,
                &marker.label,
                FontId::proportional(9.0),
                color,
            );
        }
        if self.trim_tool != TrimTool::Selection {
            if let Some(clip) = self
                .selected_clip
                .and_then(|id| self.clips.iter().find(|candidate| candidate.id == id))
            {
                let highlight = Color32::from_rgb(245, 197, 66);
                for edge_time in [clip.start, clip.end()] {
                    let x = left + ((edge_time - self.timeline_offset) as f32 * pps);
                    if x >= left && x <= rect.right() {
                        painter.line_segment(
                            [
                                Pos2::new(x, rect.top() + ruler_h),
                                Pos2::new(x, rect.bottom()),
                            ],
                            Stroke::new(2.0_f32, highlight),
                        );
                    }
                }
                painter.text(
                    Pos2::new(left + 6.0, rect.top() + ruler_h + 10.0),
                    Align2::LEFT_CENTER,
                    format!("Инструмент: {}", self.trim_tool.label()),
                    FontId::proportional(10.0),
                    highlight,
                );
            }
        }
        let play_x = left + (self.playhead - self.timeline_offset) as f32 * pps;
        let playhead_color = theme::PLAYHEAD;
        painter.line_segment(
            [
                Pos2::new(play_x, rect.top()),
                Pos2::new(play_x, rect.bottom()),
            ],
            Stroke::new(1.5_f32, playhead_color),
        );
        if (left..=rect.right()).contains(&play_x) {
            painter.add(egui::Shape::convex_polygon(
                vec![
                    Pos2::new(play_x - 6.0, rect.top()),
                    Pos2::new(play_x + 6.0, rect.top()),
                    Pos2::new(play_x, rect.top() + 9.0),
                ],
                playhead_color,
                Stroke::NONE,
            ));
            let badge_center_x = play_x.clamp(left + 43.0, rect.right() - 43.0);
            let badge = Rect::from_center_size(
                Pos2::new(badge_center_x, rect.top() + ruler_h * 0.5),
                Vec2::new(82.0, 17.0),
            );
            painter.rect_filled(badge, 3.0, Color32::from_rgb(92, 42, 42));
            painter.text(
                badge.center(),
                Align2::CENTER_CENTER,
                format_timecode(self.playhead, self.fps),
                FontId::monospace(9.0),
                Color32::WHITE,
            );
        }
        let clips_draggable = !matches!(self.trim_tool, TrimTool::Hand | TrimTool::Zoom);
        if let Some((clip_id, clip_rect, _)) = hit_rects
            .iter()
            .find(|(_, _, clip_response)| clip_response.drag_started() && clips_draggable)
        {
            if let Some(pointer) = ui.ctx().input(|input| input.pointer.interact_pos()) {
                if clip_rect.contains(pointer) {
                    let dragged = self.clips.iter().find(|clip| clip.id == *clip_id).cloned();
                    if let Some(dragged) = dragged {
                        if let Some(error) = self.clip_edit_error(&dragged) {
                            self.status = error;
                        } else {
                            self.stop_playback();
                            self.remember_edit();
                            self.selected_clip = Some(*clip_id);
                            let edge = 8.0;
                            let near_left = pointer.x < clip_rect.left() + edge;
                            let near_right = pointer.x > clip_rect.right() - edge;
                            let (mode, roll_left_id) = match self.trim_tool {
                                TrimTool::Selection => (
                                    if near_left {
                                        DragMode::TrimStart
                                    } else if near_right {
                                        DragMode::TrimEnd
                                    } else {
                                        DragMode::Move
                                    },
                                    None,
                                ),
                                TrimTool::Hand | TrimTool::Zoom => (DragMode::Move, None),
                                TrimTool::Slip => (DragMode::Slip, None),
                                TrimTool::Slide => (DragMode::Slide, None),
                                TrimTool::Roll => {
                                    if near_right {
                                        match right_neighbor_clip(&self.clips, &dragged) {
                                            Some(_) => (DragMode::Roll, Some(dragged.id)),
                                            None => (DragMode::Move, None),
                                        }
                                    } else if near_left {
                                        match left_neighbor_clip(&self.clips, &dragged) {
                                            Some(left) => (DragMode::Roll, Some(left.id)),
                                            None => (DragMode::Move, None),
                                        }
                                    } else {
                                        (DragMode::Move, None)
                                    }
                                }
                            };
                            let media_duration = |media_id: u64| {
                                self.media
                                    .iter()
                                    .find(|asset| asset.id == media_id)
                                    .map(|asset| asset.duration)
                                    .unwrap_or(f64::MAX)
                            };
                            let linked =
                                linked_counterpart(&self.clips, &dragged, self.video_tracks).map(
                                    |partner| {
                                        (
                                            partner.id,
                                            DragSnapshot {
                                                start: partner.start,
                                                source_in: partner.source_in,
                                                duration: partner.duration,
                                                speed: partner.speed,
                                                track: partner.track,
                                                source_duration: media_duration(partner.media_id),
                                            },
                                        )
                                    },
                                );
                            let baseline = self.clips.clone();
                            self.drag = Some(DragState {
                                clip_id: *clip_id,
                                mode,
                                pointer_x: pointer.x,
                                start: dragged.start,
                                source_in: dragged.source_in,
                                duration: dragged.duration,
                                track: dragged.track,
                                linked,
                                baseline,
                                roll_left_id,
                            });
                        }
                    }
                }
            }
        }
        if matches!(self.trim_tool, TrimTool::Hand | TrimTool::Zoom) {
            let pointer = ui.ctx().input(|input| input.pointer.interact_pos());
            let primary_down = ui.ctx().input(|input| input.pointer.primary_down());
            let escape = ui.ctx().input(|input| input.key_pressed(egui::Key::Escape));
            match self.view_drag {
                Some(ViewDrag::Pan { last_x }) => {
                    if primary_down && !escape {
                        if let Some(pos) = pointer {
                            self.timeline_offset = (self.timeline_offset
                                - (pos.x - last_x) as f64 / pps as f64)
                                .max(0.0);
                            self.view_drag = Some(ViewDrag::Pan { last_x: pos.x });
                        }
                    } else {
                        self.view_drag = None;
                    }
                }
                Some(ViewDrag::Zoom {
                    start_x,
                    start_time,
                }) => {
                    if let Some(pos) = pointer {
                        if (pos.x - start_x).abs() >= 4.0 {
                            let band = Rect::from_min_max(
                                Pos2::new(start_x.min(pos.x), rect.top()),
                                Pos2::new(start_x.max(pos.x), rect.bottom()),
                            );
                            painter.rect_stroke(
                                band,
                                0.0,
                                Stroke::new(1.0, theme::ACCENT),
                                egui::StrokeKind::Inside,
                            );
                        }
                    }
                    if !primary_down || pointer.is_none() {
                        if !escape {
                            if let Some(pos) = pointer {
                                let end_time =
                                    timeline_time_at_x(pos.x, left, self.timeline_offset, pps);
                                if let Some((from, zoom)) =
                                    zoom_range(start_time, end_time, rect.right() - left)
                                {
                                    self.timeline_offset = from;
                                    self.zoom = zoom;
                                }
                            }
                        }
                        self.view_drag = None;
                    }
                }
                None => {
                    if primary_down {
                        if let Some(pos) = pointer {
                            let below_ruler = pos.y >= rect.top() + ruler_h;
                            let started = response.drag_started()
                                || hit_rects.iter().any(|(_, _, r)| r.drag_started());
                            if below_ruler && rect.contains(pos) && started {
                                self.view_drag = Some(match self.trim_tool {
                                    TrimTool::Hand => ViewDrag::Pan { last_x: pos.x },
                                    _ => ViewDrag::Zoom {
                                        start_x: pos.x,
                                        start_time: timeline_time_at_x(
                                            pos.x,
                                            left,
                                            self.timeline_offset,
                                            pps,
                                        ),
                                    },
                                });
                            }
                        }
                    }
                }
            }
            if !primary_down {
                self.view_drag = None;
            }
            let cursor = match self.trim_tool {
                TrimTool::Hand => {
                    if matches!(self.view_drag, Some(ViewDrag::Pan { .. })) {
                        egui::CursorIcon::Grabbing
                    } else {
                        egui::CursorIcon::Grab
                    }
                }
                _ => egui::CursorIcon::Crosshair,
            };
            if pointer.is_some_and(|pos| rect.contains(pos)) {
                ui.ctx().set_cursor_icon(cursor);
            }
        } else {
            self.view_drag = None;
        }
        if response.dragged()
            || hit_rects
                .iter()
                .any(|(_, _, clip_response)| clip_response.dragged())
        {
            if let (Some(pointer), Some(drag)) = (
                ui.ctx().input(|input| input.pointer.interact_pos()),
                self.drag.clone(),
            ) {
                if matches!(drag.mode, DragMode::Roll | DragMode::Slip | DragMode::Slide) {
                    let delta = (pointer.x - drag.pointer_x) as f64 / pps as f64;
                    let media_duration = |media_id: u64| {
                        self.media
                            .iter()
                            .find(|asset| asset.id == media_id)
                            .map(|asset| asset.duration)
                            .unwrap_or(f64::MAX)
                    };
                    let result = match drag.mode {
                        DragMode::Roll => match drag.roll_left_id {
                            Some(left_id) => roll_edit_at(
                                &drag.baseline,
                                left_id,
                                delta,
                                self.fps,
                                &media_duration,
                                self.video_tracks,
                                &self.tracks,
                            ),
                            None => {
                                Err("Roll: перетаскивайте клип у стыка со смежным клипом.".into())
                            }
                        },
                        DragMode::Slip => slip_clip_by(
                            &drag.baseline,
                            drag.clip_id,
                            delta,
                            self.fps,
                            &media_duration,
                            self.video_tracks,
                            &self.tracks,
                        ),
                        _ => slide_clip_by(
                            &drag.baseline,
                            drag.clip_id,
                            delta,
                            self.fps,
                            &media_duration,
                            self.video_tracks,
                            &self.tracks,
                        ),
                    };
                    match result {
                        Ok(clips) => self.clips = clips,
                        Err(error) => self.status = error,
                    }
                }
            }
        }
        if response.dragged()
            || hit_rects
                .iter()
                .any(|(_, _, clip_response)| clip_response.dragged())
        {
            if let (Some(pointer), Some(drag)) = (
                ui.ctx().input(|input| input.pointer.interact_pos()),
                self.drag.clone().filter(|drag| {
                    matches!(
                        drag.mode,
                        DragMode::Move | DragMode::TrimStart | DragMode::TrimEnd
                    )
                }),
            ) {
                let delta = (pointer.x - drag.pointer_x) as f64 / pps as f64;
                let source_duration = self
                    .clips
                    .iter()
                    .find(|clip| clip.id == drag.clip_id)
                    .and_then(|clip| self.media.iter().find(|asset| asset.id == clip.media_id))
                    .map(|asset| asset.duration)
                    .unwrap_or(f64::MAX);
                let mut moved_start = (drag.start + delta).max(0.0);
                if self.snapping && matches!(drag.mode, DragMode::Move) {
                    let mut targets = vec![0.0, self.playhead];
                    for other in self.clips.iter().filter(|clip| clip.id != drag.clip_id) {
                        targets.extend([other.start, other.end()]);
                    }
                    if let Some(target) = targets
                        .into_iter()
                        .min_by(|a, b| (a - moved_start).abs().total_cmp(&(b - moved_start).abs()))
                    {
                        if (target - moved_start).abs() < 0.12 {
                            moved_start = target;
                        }
                    }
                }
                if let Some(current) = self.clips.iter().find(|clip| clip.id == drag.clip_id) {
                    let current_track = current.track;
                    let is_video = clip_drag_is_video(
                        self.media
                            .iter()
                            .find(|asset| asset.id == current.media_id)
                            .map(|asset| asset.has_video),
                        current_track,
                        self.video_tracks,
                    );
                    let target_track = if matches!(drag.mode, DragMode::Move) {
                        let requested = (((pointer.y - rect.top() - ruler_h) / lane_h).floor()
                            as isize)
                            .clamp(0, (track_count as isize - 1).max(0))
                            as usize;
                        if is_video {
                            requested.min(self.video_tracks.saturating_sub(1))
                        } else {
                            self.video_tracks
                                + requested
                                    .saturating_sub(self.video_tracks)
                                    .min(self.audio_tracks.saturating_sub(1))
                        }
                    } else {
                        current_track
                    };
                    let (candidate_start, candidate_source_in, candidate_duration) = match drag.mode
                    {
                        DragMode::Move => (moved_start, drag.source_in, drag.duration),
                        DragMode::TrimStart => drag_trim_start_values(
                            drag.start,
                            drag.source_in,
                            drag.duration,
                            current.speed,
                            delta,
                        ),
                        DragMode::TrimEnd => drag_trim_end_values(
                            drag.start,
                            drag.source_in,
                            drag.duration,
                            current.speed,
                            source_duration,
                            delta,
                        ),
                        // Сюда попадают только Move/Trim (см. фильтр выше);
                        // Roll/Slip/Slide обслуживаются baseline-блоком.
                        DragMode::Roll | DragMode::Slip | DragMode::Slide => {
                            (drag.start, drag.source_in, drag.duration)
                        }
                    };
                    if target_track == 0
                        && v1_clip_conflicts(
                            &self.clips,
                            drag.clip_id,
                            candidate_start,
                            candidate_duration,
                        )
                    {
                        self.status = "Эта позиция недоступна: клипы V1 не могут перекрываться. Переместите указатель в свободное место или на V2/V3.".into();
                    } else {
                        let drag_orig = DragSnapshot {
                            start: drag.start,
                            source_in: drag.source_in,
                            duration: drag.duration,
                            speed: current.speed,
                            track: drag.track,
                            source_duration,
                        };
                        let mut linked_candidate: Option<(u64, f64, f64, f64, usize)> = None;
                        let mut linked_error: Option<String> = None;
                        if let Some((partner_id, partner_orig)) = drag.linked {
                            match linked_drag_candidate(drag.mode, drag_orig, (candidate_start, candidate_source_in, candidate_duration), partner_orig, delta) {
                                Some((partner_start, partner_source_in, partner_duration, partner_track)) => {
                                    if partner_track == 0 && v1_clip_conflicts(&self.clips, partner_id, partner_start, partner_duration) {
                                        linked_error = Some("Связанный видеоклип не помещается на V1 в этой позиции — пара не изменена.".into());
                                    } else {
                                        linked_candidate = Some((partner_id, partner_start, partner_source_in, partner_duration, partner_track));
                                    }
                                }
                                None => linked_error = Some("Операция изменит связанную пару по-разному и нарушит синхронизацию — пара не изменена. Разорвите связь, если нужно редактировать клипы по отдельности.".into()),
                            }
                        }
                        if let Some(error) = linked_error {
                            self.status = error;
                        } else {
                            if let Some(clip) =
                                self.clips.iter_mut().find(|clip| clip.id == drag.clip_id)
                            {
                                clip.track = target_track;
                                clip.start = candidate_start;
                                clip.source_in = candidate_source_in;
                                clip.duration = candidate_duration;
                            }
                            if let Some((
                                partner_id,
                                partner_start,
                                partner_source_in,
                                partner_duration,
                                partner_track,
                            )) = linked_candidate
                            {
                                if let Some(partner) =
                                    self.clips.iter_mut().find(|clip| clip.id == partner_id)
                                {
                                    partner.track = partner_track;
                                    partner.start = partner_start;
                                    partner.source_in = partner_source_in;
                                    partner.duration = partner_duration;
                                }
                            }
                        }
                    }
                }
            }
        }
        if response.drag_stopped()
            || hit_rects
                .iter()
                .any(|(_, _, clip_response)| clip_response.drag_stopped())
        {
            if let Some(drag) = self.drag.take() {
                if matches!(drag.mode, DragMode::Move)
                    && ui.ctx().input(|input| input.modifiers.alt)
                {
                    self.finish_alt_drag_duplicate(&drag);
                }
            }
            self.seek_timeline();
        }
        if let (Some(id), Some(pointer)) = (
            self.media_drag,
            ui.ctx().input(|input| input.pointer.hover_pos()),
        ) {
            if let Some(asset) = self.media.iter().find(|asset| asset.id == id) {
                let layer = ui.ctx().layer_painter(egui::LayerId::new(
                    egui::Order::Tooltip,
                    egui::Id::new("media-drag-ghost"),
                ));
                let ghost =
                    Rect::from_min_size(pointer + Vec2::new(16.0, 16.0), Vec2::new(210.0, 44.0));
                layer.rect_filled(ghost, 6.0, Color32::from_rgba_unmultiplied(28, 58, 52, 235));
                layer.rect_stroke(
                    ghost,
                    6.0,
                    Stroke::new(1.5_f32, Color32::from_rgb(81, 228, 157)),
                    egui::StrokeKind::Inside,
                );
                layer.text(
                    ghost.left_center() + Vec2::new(10.0, -5.0),
                    Align2::LEFT_CENTER,
                    asset.name(),
                    FontId::proportional(11.0),
                    Color32::WHITE,
                );
                layer.text(
                    ghost.left_center() + Vec2::new(10.0, 12.0),
                    Align2::LEFT_CENTER,
                    format!("{} сек", format_duration(asset.duration)),
                    FontId::proportional(9.0),
                    Color32::from_gray(190),
                );
            }
        }
        if self.media_drag.is_none() {
            if let (Some(path), Some(pointer)) = (
                self.pending_drag_path.as_ref(),
                ui.ctx().input(|input| input.pointer.hover_pos()),
            ) {
                let layer = ui.ctx().layer_painter(egui::LayerId::new(
                    egui::Order::Tooltip,
                    egui::Id::new("browser-drag-ghost"),
                ));
                let ghost =
                    Rect::from_min_size(pointer + Vec2::new(16.0, 16.0), Vec2::new(210.0, 44.0));
                layer.rect_filled(ghost, 6.0, Color32::from_rgba_unmultiplied(28, 58, 52, 235));
                layer.rect_stroke(
                    ghost,
                    6.0,
                    Stroke::new(1.5_f32, Color32::from_rgb(81, 228, 157)),
                    egui::StrokeKind::Inside,
                );
                layer.text(
                    ghost.left_center() + Vec2::new(10.0, 0.0),
                    Align2::LEFT_CENTER,
                    path.file_name().unwrap_or_default().to_string_lossy(),
                    FontId::proportional(11.0),
                    Color32::WHITE,
                );
                layer.text(
                    ghost.left_center() + Vec2::new(10.0, 15.0),
                    Align2::LEFT_CENTER,
                    "Подготовка медиа…",
                    FontId::proportional(9.0),
                    Color32::from_gray(190),
                );
            }
        }
        if response.clicked()
            || hit_rects
                .iter()
                .any(|(_, _, clip_response)| clip_response.clicked())
        {
            if let Some(pointer) = ui
                .ctx()
                .input(|input| input.pointer.interact_pos())
                .filter(|pointer| pointer.y >= rect.top() + ruler_h && pointer.x >= left)
            {
                self.playhead = timeline_time_at_x(pointer.x, left, self.timeline_offset, pps);
                self.project_dirty = true;
                if let Some((id, _, _)) = hit_rects
                    .iter()
                    .find(|(_, clip_rect, _)| clip_rect.contains(pointer))
                {
                    self.selected_clip = Some(*id);
                }
                self.seek_timeline();
            }
        }
    }

    fn request_frame(
        &mut self,
        target: PreviewTarget,
        path: PathBuf,
        at: f64,
        grade: Option<ColorGrade>,
    ) {
        let path = if target == PreviewTarget::Source {
            self.media
                .iter()
                .find(|asset| asset.path == path)
                .map(|asset| self.preview_path_for(asset))
                .unwrap_or(path)
        } else {
            path
        };
        match target {
            PreviewTarget::Source => self.source_preview_error = None,
            PreviewTarget::Timeline => self.timeline_preview_error = None,
        }
        let generation = match target {
            PreviewTarget::Source => self.source_generation.fetch_add(1, Ordering::AcqRel) + 1,
            PreviewTarget::Timeline => self.timeline_generation.fetch_add(1, Ordering::AcqRel) + 1,
        };
        self.frame_requests.push(FrameRequest {
            target,
            path,
            at,
            generation,
            grade,
            layers: Vec::new(),
        });
    }

    fn request_timeline_composite(&mut self, at: f64, layers: Vec<PreviewLayer>) {
        self.timeline_preview_error = None;
        let generation = self.timeline_generation.fetch_add(1, Ordering::AcqRel) + 1;
        self.frame_requests.push(FrameRequest {
            target: PreviewTarget::Timeline,
            path: PathBuf::new(),
            at,
            generation,
            grade: None,
            layers,
        });
    }

    fn preview_transition_values(&self, clip: &Clip, at: f64) -> (f64, f64, f64, f64) {
        let has_previous = self.clips.iter().any(|previous| {
            previous.id != clip.id
                && previous.track == clip.track
                && (previous.end() - clip.start).abs() <= 0.02
        });
        let fade_in = if clip.transition_in && has_previous {
            clip.transition_duration.min(clip.duration * 0.5).max(0.01)
        } else {
            0.0
        };
        let fade_out = self
            .clips
            .iter()
            .find(|next| {
                next.track == clip.track
                    && next.transition_in
                    && (next.start - clip.end()).abs() <= 0.02
            })
            .map(|next| next.transition_duration.min(clip.duration * 0.5).max(0.01))
            .unwrap_or(0.0);
        let elapsed = (at - clip.start).max(0.0);
        let mut gain = 1.0_f64;
        if fade_in > 0.0 && elapsed < fade_in {
            gain = gain.min((elapsed / fade_in).clamp(0.0, 1.0));
        }
        if fade_out > 0.0 && elapsed > clip.duration - fade_out {
            gain = gain.min(((clip.duration - elapsed) / fade_out).clamp(0.0, 1.0));
        }
        (gain, fade_in, fade_out, elapsed)
    }

    fn seek_timeline(&mut self) {
        if self.playing {
            self.stop_playback();
        }
        self.active_preview = PreviewTarget::Timeline;
        let mut layers: Vec<PreviewLayer> = self
            .clips
            .iter()
            .filter(|clip| {
                clip.track < self.video_tracks
                    && self.playhead >= clip.start
                    && self.playhead < clip.end()
                    && media::video_track_visible(&self.tracks, clip.track, self.video_tracks)
            })
            .filter_map(|clip| {
                let asset = self
                    .media
                    .iter()
                    .find(|asset| asset.id == clip.media_id && asset.has_video)?;
                if !asset.path.is_file() {
                    return None;
                }
                let (transition_gain, fade_in, fade_out, elapsed) =
                    self.preview_transition_values(clip, self.playhead);
                Some(PreviewLayer {
                    path: self.preview_path_for(asset),
                    source_at: preview_source_at(clip, asset.duration, self.playhead),
                    clip: clip.clone(),
                    transition_gain,
                    fade_in,
                    fade_out,
                    elapsed,
                })
            })
            .collect();
        layers.sort_by_key(|layer| layer.clip.track);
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
        let lane_h = timeline_lane_height(
            rect.height(),
            ruler_h,
            track_count,
            self.editor_settings.track_height,
        );
        let track =
            (((pointer.y - rect.top() - ruler_h) / lane_h).floor() as usize).min(track_count - 1);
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

    fn draw_transition_dialog(&mut self, ctx: &egui::Context) {
        let Some(target_id) = self.transition_target else {
            return;
        };
        let Some(next) = self.clips.iter().find(|clip| clip.id == target_id).cloned() else {
            self.transition_target = None;
            return;
        };
        let previous = self
            .clips
            .iter()
            .filter(|clip| clip.track == next.track && (clip.end() - next.start).abs() <= 0.02)
            .max_by(|left, right| left.start.total_cmp(&right.start))
            .cloned();
        let Some(previous) = previous else {
            self.transition_target = None;
            return;
        };
        let max_duration = (previous.duration.min(next.duration) * 0.5).clamp(0.05, 2.0);
        let mut duration = next.transition_duration.clamp(0.05, max_duration);
        let mut open = true;
        let mut action: Option<bool> = None;
        let mut close_clicked = false;
        egui::Window::new("Переход между клипами")
            .id(egui::Id::new("clip-transition-dialog"))
            .collapsible(false).resizable(false).open(&mut open)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.set_min_width(300.0);
                ui.label("Затемнение через чёрный цвет");
                ui.label(egui::RichText::new("Изображение и звук V1 плавно гаснут и проявляются на стыке.").color(Color32::from_gray(165)));
                ui.add(egui::Slider::new(&mut duration, 0.05..=max_duration).text("Длительность, сек"));
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.button(if next.transition_in { "Обновить" } else { "Добавить переход" }).clicked() { action = Some(true); }
                    if next.transition_in && ui.button("Убрать").clicked() { action = Some(false); }
                    if ui.button("Закрыть").clicked() { close_clicked = true; }
                });
                ui.label(egui::RichText::new("Эффект сохраняется в проекте и применяется в предпросмотре и при экспорте MP4.").size(10.0).color(Color32::from_gray(145)));
            });
        if close_clicked {
            open = false;
        }
        if let Some(enabled) = action {
            self.remember_edit();
            if let Some(clip) = self.clips.iter_mut().find(|clip| clip.id == target_id) {
                clip.transition_in = enabled;
                clip.transition_duration = duration;
            }
            self.project_dirty = true;
            self.status = if enabled {
                "Переход добавлен.".into()
            } else {
                "Переход удалён.".into()
            };
            self.seek_timeline();
            self.transition_target = None;
        } else if !open {
            self.transition_target = None;
        }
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
                    let choose = ui.add_enabled(self.relinking_media.is_none(), egui::Button::new(if self.relinking_media == Some(id) { "Поиск файла…" } else { "Выбрать файл…" }));
                    if choose.clicked() { self.choose_relink_file(id); }
                    if ui.button("Позже").clicked() {
                        self.missing_media.remove(0);
                        self.status = "Проект открыт. Некоторые источники пока не подключены.".into();
                    }
                });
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

    fn choose_photo_files(&self) {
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
                    "Изображения",
                    &[
                        "png", "jpg", "jpeg", "webp", "bmp", "gif", "tif", "tiff", "avif",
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
            .unwrap_or_else(|| project_path_for_name(&self.project_name));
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
            .unwrap_or_else(|| project_path_for_name(&self.project_name));
        self.active_project_path = Some(path.clone());
        self.last_autosave = Instant::now();
        self.saving_project = true;
        self.status = "Сохранение проекта…".into();
        self.next_project_save_id = self.next_project_save_id.saturating_add(1);
        let save_id = self.next_project_save_id;
        let document = self.project_document();
        self.project_dirty = false;
        let thumbnail = self.timeline_rgba.clone();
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
            version: 8,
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
        self.project_name = "Новый проект".into();
        self.active_project_path = Some(unique_project_path(&self.project_name));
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
        self.fps = 24;
        self.undo_stack.clear();
        self.redo_stack.clear();
        self.last_coalesced_edit = None;
        self.last_autosave = Instant::now();
        self.project_dirty = false;
        self.status = "Новый проект готов к монтажу.".into();
        self.save_project();
    }

    fn create_configured_project(&mut self) {
        self.missing_media.clear();
        let presets = [(1920, 1080), (3840, 2160), (1080, 1920), (1080, 1080)];
        let (width, height) = presets[self.create_preset.min(presets.len() - 1)];
        let name = self.create_project_name.trim();
        self.project_name = if name.is_empty() {
            "Новый проект".into()
        } else {
            name.to_owned()
        };
        self.width = width;
        self.height = height;
        self.fps = self.create_fps;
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
        self.active_project_path = Some(unique_project_path(&self.project_name));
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
                    if ui.button("Отмена").clicked() {
                        action = Some(false);
                    }
                });
            });
        if let Some(approved) = action {
            self.pending_export_path = None;
            if approved {
                self.start_export_to(path);
            } else {
                self.status = "Экспорт отменён; существующий файл не изменён.".into();
            }
        }
    }

    /// Добавить задание в очередь экспорта со снимком текущих параметров.
    /// Если рендер сейчас не выполняется, задание запускается сразу.
    fn enqueue_export(&mut self, path: PathBuf) {
        if path.is_dir() {
            self.status = "Не удалось начать экспорт: выбрана папка вместо файла.".into();
            return;
        }
        let (width, height) = export_dimensions(self.export_preset, (self.width, self.height));
        let request = ExportRequest {
            clips: self.clips.clone(),
            assets: self.media.clone(),
            width,
            height,
            fps: self.fps,
            video_tracks: self.video_tracks,
            audio_tracks: self.audio_tracks,
            tracks: self.tracks.clone(),
            master_volume: self.master_volume,
            profile: self.render_profile,
            use_vaapi: self.use_vaapi,
        };
        let label = format!("{width}×{height} · {}", self.render_profile.label());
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
        self.status = format!("Добавлено в очередь экспорта: {file_name}");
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

    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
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
            || self.transition_target.is_some()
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
            self.playhead = (self.playhead - 1.0 / self.fps.max(1) as f64).max(0.0);
            self.project_dirty = true;
            self.seek_timeline();
        }
        if self.shortcut_pressed(ctx, "frame_forward") {
            self.stop_playback();
            self.playhead += 1.0 / self.fps.max(1) as f64;
            self.project_dirty = true;
            self.seek_timeline();
        }
        if self.shortcut_pressed(ctx, "split_clip") {
            self.split_selected();
        }
        if self.shortcut_pressed(ctx, "ripple_delete") {
            self.ripple_delete_selected();
        } else if self.shortcut_pressed(ctx, "delete_clip") {
            self.delete_selected();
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
            self.zoom = (self.zoom * 1.15).min(20.0);
        }
        if self.shortcut_pressed(ctx, "zoom_out") {
            self.zoom = (self.zoom / 1.15).max(0.25);
        }
        if self.shortcut_pressed(ctx, "fit_timeline") {
            self.timeline_offset = 0.0;
            let duration = self.timeline_duration().max(1.0);
            self.zoom = (8.0 / duration as f32).clamp(0.25, 20.0);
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
        for clip in self
            .clips
            .iter_mut()
            .filter(|clip| clip.start >= removed.end() - 0.001)
        {
            clip.start = (clip.start - removed.duration).max(0.0);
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
        self.status = if has_partner {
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
            self.start_playback_for_cursor();
            self.last_tick = Instant::now();
        }
    }

    fn advance_playback(&mut self) {
        let now = Instant::now();
        if self.playing {
            self.playhead += now
                .duration_since(self.last_tick)
                .as_secs_f64()
                .clamp(0.0, 1.0);
            let duration = self.timeline_duration();
            if self.loop_playback && duration > 0.0 && self.playhead >= duration {
                self.playhead %= duration;
                self.timeline_offset = 0.0;
                self.playback_clip_ids.clear();
                self.playback_audio_clip_ids.clear();
                self.playback_audio_volumes.clear();
                self.start_playback_for_cursor();
            }
            self.project_dirty = true;
            if self.playhead > self.timeline_offset + 35.0 {
                self.timeline_offset = self.playhead - 30.0;
            }
            let (video_ids, audio_ids, audio_volumes) =
                self.playback_clip_signatures(self.playhead);
            if video_ids != self.playback_clip_ids
                || audio_ids != self.playback_audio_clip_ids
                || audio_volumes != self.playback_audio_volumes
            {
                self.start_playback_for_cursor();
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

    fn playback_clip_signatures(&self, at: f64) -> (Vec<u64>, Vec<u64>, Vec<(u64, u32)>) {
        let active = self.active_playback_clips(at);
        let video_ids = active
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
                (clip.id, millis)
            })
            .collect();
        (video_ids, audio_ids, audio_volumes)
    }

    fn active_video_layers(&self, at: f64) -> Vec<PreviewLayer> {
        let mut layers: Vec<PreviewLayer> = self
            .clips
            .iter()
            .filter(|clip| {
                clip.track < self.video_tracks
                    && at >= clip.start
                    && at < clip.end()
                    && media::video_track_visible(&self.tracks, clip.track, self.video_tracks)
            })
            .filter_map(|clip| {
                let asset = self.media.iter().find(|asset| {
                    asset.id == clip.media_id && asset.has_video && asset.path.is_file()
                })?;
                let (transition_gain, fade_in, fade_out, elapsed) =
                    self.preview_transition_values(clip, at);
                Some(PreviewLayer {
                    path: self.preview_path_for(asset),
                    source_at: preview_source_at(clip, asset.duration, at),
                    clip: clip.clone(),
                    transition_gain,
                    fade_in,
                    fade_out,
                    elapsed,
                })
            })
            .collect();
        layers.sort_by_key(|layer| layer.clip.track);
        layers
    }

    fn start_playback_for_cursor(&mut self) {
        let active_clips = self.active_playback_clips(self.playhead);
        let (video_ids, audio_ids, audio_volumes) = self.playback_clip_signatures(self.playhead);
        let video_changed = video_ids != self.playback_clip_ids;
        let volumes_changed = audio_volumes != self.playback_audio_volumes;
        let audio_changed = audio_ids != self.playback_audio_clip_ids || volumes_changed;
        if !video_changed && !audio_changed {
            return;
        }
        self.playback_clip_ids = video_ids;
        self.playback_audio_clip_ids = audio_ids;
        self.playback_audio_volumes = audio_volumes;

        if video_changed {
            self.stop_video_playback_stream();
            let boundary = self
                .clips
                .iter()
                .filter(|clip| clip.track < self.video_tracks)
                .flat_map(|clip| [clip.start, clip.end()])
                .filter(|time| *time > self.playhead + 0.0001)
                .min_by(f64::total_cmp)
                .unwrap_or_else(|| self.timeline_duration());
            let segment_duration = (boundary - self.playhead).max(0.05);
            let generation = self.timeline_generation.fetch_add(1, Ordering::AcqRel) + 1;
            let stopped = Arc::new(AtomicBool::new(false));
            self.playback_stop = Some(stopped.clone());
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
            ) {
                self.status = format!("Не удалось запустить предпросмотр: {error}");
            }
        }

        if audio_changed {
            let active_audio: HashSet<u64> = self.playback_audio_clip_ids.iter().copied().collect();
            let stale_audio: Vec<u64> = self
                .audio_players
                .keys()
                .filter(|id| !active_audio.contains(id))
                .copied()
                .collect();
            for id in stale_audio {
                if let Some(mut player) = self.audio_players.remove(&id) {
                    let _ = player.kill();
                    let _ = player.wait();
                }
            }
            if volumes_changed {
                // Громкость изменилась посреди воспроизведения: перезапустить
                // потоки, иначе ffplay продолжит со старым значением.
                for (_, mut player) in self.audio_players.drain() {
                    let _ = player.kill();
                    let _ = player.wait();
                }
            }
            let audible_clips: Vec<Clip> = active_clips
                .into_iter()
                .filter(|clip| {
                    media::audible_volume(clip, &self.tracks, self.master_volume) > 0.0001
                        && media::track_audio_audible(&self.tracks, clip.track, self.video_tracks)
                })
                .collect();
            for clip in audible_clips {
                if self.audio_players.contains_key(&clip.id) {
                    continue;
                }
                let Some(asset) = self
                    .media
                    .iter()
                    .find(|asset| asset.id == clip.media_id && asset.has_audio)
                else {
                    continue;
                };
                let source_at = clip.source_in + (self.playhead - clip.start).max(0.0) * clip.speed;
                let remaining = (clip.end() - self.playhead).max(0.05) * clip.speed;
                let seek = format!("{source_at:.3}");
                let duration = format!("{remaining:.3}");
                let audio_transition = if clip.track == 0 && asset.has_video {
                    let (_, fade_in, fade_out, elapsed) =
                        self.preview_transition_values(&clip, self.playhead);
                    media::audio_transition_gain_filter(clip.duration, elapsed, fade_in, fade_out)
                } else {
                    String::new()
                };
                let audio_filter = format!(
                    "atempo={:.3},volume={:.3}{audio_transition}",
                    clip.speed.clamp(0.5, 2.0),
                    media::audible_volume(&clip, &self.tracks, self.master_volume).clamp(0.0, 8.0)
                );
                match Command::new("ffplay")
                    .args([
                        "-nodisp",
                        "-autoexit",
                        "-loglevel",
                        "error",
                        "-ss",
                        &seek,
                        "-t",
                        &duration,
                        "-af",
                        &audio_filter,
                    ])
                    .arg(&asset.path)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                {
                    Ok(child) => {
                        self.audio_players.insert(clip.id, child);
                    }
                    Err(error) => {
                        self.status = format!(
                            "Видео запущено; аудио одного из клипов недоступно (ffplay): {error}"
                        )
                    }
                }
            }
        }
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
        for (_, mut child) in self.audio_players.drain() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    fn stop_playback_streams(&mut self) {
        self.stop_video_playback_stream();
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

/// Скопы Color: гистограмма яркости и RGB-парад по текущему кадру Program.
fn draw_frame_scopes(ui: &mut egui::Ui, rgba: Option<&[u8]>) {
    ui.label(egui::RichText::new("Гистограмма программы").strong());
    let (rect, _) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), 118.0), egui::Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, 3.0, Color32::from_rgb(17, 19, 23));
    let Some(rgba) = rgba.filter(|data| !data.is_empty()) else {
        painter.text(
            rect.center(),
            Align2::CENTER_CENTER,
            "Нет кадра программы — подвигайте курсор по таймлайну.",
            FontId::proportional(11.0),
            Color32::from_gray(140),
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
        egui::RichText::new(
            "Слева — яркость, справа — каналы RGB. Прозрачные области не учитываются.",
        )
        .size(10.0)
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

fn viewer_image_rect(viewer: Rect, zoom: f32, pan: Vec2) -> Rect {
    let fit = contain_rect(viewer, FRAME_WIDTH as f32 / FRAME_HEIGHT as f32);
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

fn project_path_for_name(name: &str) -> PathBuf {
    unique_project_path(name)
}

fn unique_project_path(name: &str) -> PathBuf {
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
        "Новый проект"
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
                    0,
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

fn project_preset_label(index: usize) -> &'static str {
    [
        "16:9 YouTube · 1920×1080",
        "16:9 4K UHD · 3840×2160",
        "9:16 Shorts / Reels / TikTok · 1080×1920",
        "1:1 Квадрат · 1080×1080",
    ]
    .get(index)
    .copied()
    .unwrap_or("16:9 YouTube · 1920×1080")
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
fn browser_empty_hint(path: &Path, entry_count: usize, scan_in_flight: bool) -> Option<String> {
    if entry_count > 0 || scan_in_flight {
        return None;
    }
    if !path.exists() {
        Some(format!("Папка не существует: {}\nВ тестовом/изолированном окружении HOME и XDG могут указывать на временный каталог — это ожидаемо, личные файлы не затрагиваются. Выберите папку кнопкой «Открыть папку».", path.display()))
    } else if !path.is_dir() {
        Some(format!("Это не папка: {}", path.display()))
    } else if std::fs::read_dir(path).is_err() {
        Some(format!(
            "Не удалось прочитать папку (нет доступа): {}",
            path.display()
        ))
    } else {
        Some("В этой папке нет медиафайлов (показаны только папки и медиа). Выберите другую папку или перетащите в окно файлы для импорта.".into())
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

fn start_audio_player(path: PathBuf, at: f64, duration: f64) -> Option<Child> {
    let seek = format!("{:.3}", at.max(0.0));
    let duration = format!("{:.3}", duration.max(0.05));
    Command::new("ffplay")
        .args([
            "-nodisp",
            "-autoexit",
            "-loglevel",
            "error",
            "-ss",
            &seek,
            "-t",
            &duration,
        ])
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .ok()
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

fn format_timecode(seconds: f64, fps: u32) -> String {
    let fps = fps.clamp(1, 120) as u64;
    let total_frames = (seconds.max(0.0) * fps as f64).floor() as u64;
    let total_seconds = total_frames / fps;
    let frame = total_frames % fps;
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
fn parse_timecode_input(input: &str, fps: u32, current: f64, duration: f64) -> Option<f64> {
    let fps = fps.max(1) as i64;
    let text = input.trim();
    if text.is_empty() {
        return None;
    }
    let relative_sign = if text.starts_with('-') { -1.0 } else { 1.0 };
    let relative_rest = text.strip_prefix('+').or_else(|| text.strip_prefix('-'));
    let absolute_frames = |fields: [i64; 4]| -> Option<i64> {
        let [hours, minutes, secs, frames] = fields;
        if minutes > 59 || secs > 59 || frames >= fps {
            return None;
        }
        Some((hours * 3600 + minutes * 60 + secs) * fps + frames)
    };
    let seconds = if let Some(rest) = relative_rest {
        if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let frames: i64 = rest.parse().ok()?;
        current + relative_sign * frames as f64 / fps as f64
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
        absolute_frames(fields)? as f64 / fps as f64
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
        absolute_frames(fields)? as f64 / fps as f64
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
        clip_drag_is_video, collect_media_files, counterpart_source_start_values,
        counterpart_trim_end_keep, counterpart_trimmed_start_values, destination_must_be_confirmed,
        drag_trim_end_values, drag_trim_start_values, format_timecode, frame_histograms,
        insert_clips_at, link_group_issues, linked_counterpart, linked_delete_ids,
        linked_drag_candidate, linked_partner_lookup, looks_like_project_file, next_marker_number,
        overwrite_clips_range, parse_xdg_user_dirs, quantize_frame_time, read_project_document,
        restore_missing_audio_partners, retimed_duration, retimed_pair_durations, roll_edit_at,
        safe_zone_rect, shift_audio_tracks_for_video_insertion, shuttle_step_rate, slide_clip_by,
        slip_clip_by, source_start_trim, split_clip_at, split_clip_with_linked,
        timeline_lane_height, timeline_thumbnail_bucket, timeline_thumbnail_index,
        timeline_time_at_x, timeline_x_at_time, trimmed_start_at, v1_clip_conflicts,
        waveform_clip_uv, Clip, DragMode, DragSnapshot, EditMode, KadrixApp, Media, MediaBin,
        PartnerLookup, ProjectDocument, TimelineMarker, TrackControl, TrimTool, Workspace,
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
            transition_in: false,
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
            transition_in: true,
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
                },
                TrackControl {
                    locked: false,
                    muted: true,
                    solo: true,
                    hidden: false,
                    volume: 0.5,
                },
            ],
            use_proxies: true,
            bins: Vec::new(),
            master_volume: 1.0,
            width: 1920,
            height: 1080,
            fps: 24,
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
        assert_eq!(project.fps, 24);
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
    fn workspace_selection_serializes_and_defaults_unknown_values_to_edit() {
        for (workspace, _, _) in Workspace::ALL {
            assert_eq!(
                Workspace::from_settings_key(workspace.settings_key()),
                workspace
            );
        }
        assert_eq!(Workspace::from_settings_key("unknown"), Workspace::Edit);
    }

    #[test]
    fn timecode_uses_the_project_frame_rate() {
        assert_eq!(format_timecode(61.5, 30), "00:01:01:15");
        assert_eq!(format_timecode(1.0, 24), "00:00:01:00");
    }

    #[test]
    fn timecode_input_parses_absolute_relative_and_rejects_invalid() {
        use super::parse_timecode_input;
        let frames = |input: &str, current: f64| {
            parse_timecode_input(input, 25, current, 600.0).map(|s| (s * 25.0).round() as i64)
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
    fn zoom_range_fits_range_and_clamps() {
        use super::zoom_range;
        assert_eq!(zoom_range(10.0, 20.0, 900.0), Some((10.0, 10.0)));
        assert_eq!(zoom_range(20.0, 10.0, 900.0), Some((10.0, 10.0)));
        assert_eq!(zoom_range(0.0, 1000.0, 900.0), Some((0.0, 0.25)));
        assert_eq!(zoom_range(5.0, 5.0, 900.0), None);
        assert_eq!(zoom_range(0.0, 10.0, 0.0), None);
        assert_eq!(zoom_range(-5.0, 5.0, 900.0), Some((0.0, 20.0)));
    }

    #[test]
    fn viewer_zoom_keeps_cursor_point_and_clamps() {
        use super::{viewer_image_rect, zoom_at_cursor, Pos2, Rect, Vec2};
        let viewer = Rect::from_min_size(Pos2::new(0.0, 0.0), Vec2::new(800.0, 600.0));
        let fit = viewer_image_rect(viewer, 1.0, Vec2::ZERO);
        assert_eq!(fit.center(), viewer.center());
        let cursor = Pos2::new(600.0, 150.0);
        let (zoom, pan) = zoom_at_cursor(viewer, 1.0, Vec2::ZERO, cursor, 2.0);
        assert_eq!(zoom, 2.0);
        let after = viewer_image_rect(viewer, zoom, pan);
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
            transition_in: false,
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
            transition_in: false,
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
    fn fade_boundary_black_only_at_fade_start() {
        use super::fade_boundary_black;
        assert!(fade_boundary_black(0.0, 0.5));
        assert!(fade_boundary_black(0.001, 0.5));
        assert!(!fade_boundary_black(0.5, 0.5));
        assert!(!fade_boundary_black(0.0, 0.0));
        assert!(!fade_boundary_black(1.0, 0.5));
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
            transition_in: false,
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
    fn timeline_lane_height_auto_fills_panel_and_caps_never_overflow() {
        // «Авто»: свободная высота делится поровну между дорожками.
        assert_eq!(timeline_lane_height(228.0, 28.0, 2, 0.0), 100.0);
        assert_eq!(timeline_lane_height(228.0, 28.0, 4, 0.0), 50.0);
        // Cap меньше автоматической высоты ограничивает дорожки...
        assert_eq!(timeline_lane_height(228.0, 28.0, 2, 48.0), 48.0);
        // ...но никогда не растягивает их сверх панели.
        assert_eq!(timeline_lane_height(228.0, 28.0, 4, 84.0), 50.0);
        // Минимум сохраняет заголовки читаемыми, в том числе без дорожек.
        assert_eq!(timeline_lane_height(100.0, 28.0, 6, 0.0), 24.0);
        assert_eq!(timeline_lane_height(228.0, 28.0, 2, 10.0), 24.0);
        assert_eq!(timeline_lane_height(228.0, 28.0, 0, 48.0), 24.0);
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
            transition_in: true,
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
            fps: 24,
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
        let hint = browser_empty_hint(&root, 0, false).unwrap();
        assert!(hint.contains("нет медиафайлов"));
        assert!(browser_empty_hint(&root, 3, false).is_none());
        assert!(browser_empty_hint(&root, 0, true).is_none());
        let missing = root.join("нет такой папки");
        assert!(browser_empty_hint(&missing, 0, false)
            .unwrap()
            .contains("не существует"));
        let file = root.join("файл.txt");
        std::fs::write(&file, b"x").unwrap();
        assert!(browser_empty_hint(&file, 0, false)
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
                25,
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
            },
        );
        super::media::upsert_transform_key(
            &mut clips[0].transform_keys,
            super::media::TransformKey {
                time: 2.0,
                x: 0.0,
                y: 0.0,
            },
        );
        super::media::upsert_transform_key(
            &mut clips[0].transform_keys,
            super::media::TransformKey {
                time: 4.0,
                x: 120.0,
                y: 0.0,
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
            fps: 24,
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
        assert_eq!(quantize_frame_time(0.061, 25), 0.08);
        assert_eq!(quantize_frame_time(1.0, 25), 1.0);
        assert_eq!(quantize_frame_time(0.0, 25), 0.0);
        assert_eq!(quantize_frame_time(f64::NAN, 25), 0.0);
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
        assert!(slip_clip_by(&clips, 10, 1.0, 25, &|_| 100.0, 1, &locked_video).is_err());
    }

    #[test]
    fn roll_moves_cut_point_and_preserves_total_duration() {
        let clips = vec![op_clip(1, 0, 0.0, 10.0, 4.0), op_clip(2, 0, 4.0, 20.0, 4.0)];
        let result = roll_edit_at(&clips, 1, 1.0, 25, &|_| 100.0, 1, &[]).unwrap();
        assert_eq!(op_clip_by_id(&result, 1).duration, 5.0);
        let right = op_clip_by_id(&result, 2);
        assert_eq!(
            (right.start, right.source_in, right.duration, right.end()),
            (5.0, 21.0, 3.0, 8.0)
        );
        // Слишком большой сдвиг влево убьёт левый клип — отказ.
        assert!(roll_edit_at(&clips, 1, -5.0, 25, &|_| 100.0, 1, &[]).is_err());
        // Зазор между клипами — roll неприменим.
        let gapped = vec![op_clip(1, 0, 0.0, 10.0, 4.0), op_clip(2, 0, 5.0, 20.0, 4.0)];
        assert!(roll_edit_at(&gapped, 1, 1.0, 25, &|_| 100.0, 1, &[]).is_err());
        // Нет ручки источника после конца левого клипа — отказ.
        assert!(roll_edit_at(&clips, 1, 1.0, 25, &|_| 13.0, 1, &[]).is_err());
    }

    #[test]
    fn roll_applies_to_linked_pair_atomically() {
        let asset = import_test_asset(true, true);
        let mut clips = linked_pair_fixture();
        clips.extend(added_media_clips(&asset, 0, 4.0, 0.0, 4.0, 1, 1, 20));
        let result = roll_edit_at(&clips, 10, 1.0, 25, &|_| 100.0, 1, &[]).unwrap();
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
        let result = slip_clip_by(&clips, 1, 1.0, 25, &|_| 100.0, 1, &[]).unwrap();
        assert_eq!(
            (
                op_clip_by_id(&result, 1).start,
                op_clip_by_id(&result, 1).source_in,
                op_clip_by_id(&result, 1).duration
            ),
            (4.0, 11.0, 4.0)
        );
        assert!(slip_clip_by(&clips, 1, -20.0, 25, &|_| 100.0, 1, &[]).is_err());
        assert!(slip_clip_by(&clips, 1, 1.0, 25, &|_| 13.0, 1, &[]).is_err());
    }

    #[test]
    fn slide_moves_clip_and_trims_neighbors_without_gaps() {
        let clips = vec![
            op_clip(1, 0, 0.0, 0.0, 4.0),
            op_clip(2, 0, 4.0, 10.0, 4.0),
            op_clip(3, 0, 8.0, 20.0, 4.0),
        ];
        let result = slide_clip_by(&clips, 2, 1.0, 25, &|_| 100.0, 1, &[]).unwrap();
        assert_eq!(op_clip_by_id(&result, 1).duration, 5.0);
        assert_eq!(op_clip_by_id(&result, 2).start, 5.0);
        let right = op_clip_by_id(&result, 3);
        assert_eq!(
            (right.start, right.source_in, right.duration, right.end()),
            (9.0, 21.0, 3.0, 12.0)
        );
        assert!(slide_clip_by(&clips, 2, -5.0, 25, &|_| 100.0, 1, &[]).is_err());
        // Первый клип не имеет левого соседа — slide отказывается.
        assert!(slide_clip_by(&clips, 1, 1.0, 25, &|_| 100.0, 1, &[]).is_err());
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
            transition_in: false,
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
            25,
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
        let bold_family =
            &definitions.families[&egui::FontFamily::Name("NotoSans-Bold".into())];
        assert!(
            bold_family.iter().any(|name| name != "NotoSans-Bold"),
            "heading family must fall back to Phosphor so icons are not squares"
        );
        // Constructing Fonts parses every bundled font face; a corrupt or
        // unsupported font file panics here instead of at application startup.
        let _fonts = egui::epaint::text::Fonts::new(1.0, 1024, definitions);
    }
}
